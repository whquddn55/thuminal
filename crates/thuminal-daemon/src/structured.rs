//! claude 구조화 채팅 세션: TUI 대신 `claude --print --input-format stream-json --output-format stream-json` 로 돌며
//! stdout 의 `stream_event`(`content_block_delta` 등)를 실시간으로 받아 [`ChatItem`] 조각으로 바꾼다.
//!
//! - 대화 상태([`ChatState`])는 데몬 메모리에 있고, 바뀔 때마다 `AgentChatPatch` 이벤트로 조각 하나씩 흘려보낸다.
//!   `agent_chat` 요청은 지금 스냅숏(처음 읽을 때 · 패치를 놓쳤을 때)을 준다. 기록(jsonl) 읽기 경로는 TUI 세션과
//!   되살린 세션의 첫 대화를 채우는 데 그대로 남는다 (`Manager::agent_chat`).
//! - 화면의 입력 · 질문 · 권한 승인 · 중단 · 모델 · 권한 모드 · 되감기는 이 모듈이 claude CLI 의 stdin JSON 과
//!   `control_request`/`control_response` 로 주고받는다. `claude_stream` 이 프레임과 자식 프로세스를 다룬다.
//! - 원본(터미널) 보기는 TUI 가 없으므로 같은 대화를 읽기 좋은 글로 그린 가상 터미널 엔진으로 보여 준다.
//!   터미널 화면은 붙기(`attach`) · 저장본(`snapshot`) · 출력(`Frame::Output`)을 그대로 쓴다.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use thuminal_engine::{EngineConfig, EngineFactory, TerminalEngine};
use thuminal_protocol::{
    AGENT_TEXT_MAX, AgentState, AgentUsage, ChatControlOp, ChatItem, ChatPatch, ChatStatus, ClaudeCommand, ClaudeModel,
    ClaudeProfileModel, ErrorCode, Event, Frame, PendingRequest, Response, ResponseResult, ServerMessage, SessionId, SessionInfo,
    SessionState, SnapshotFormat, TerminalColors, clip_text,
};
use tokio::sync::{broadcast, oneshot};
use tracing::{debug, info, warn};

use crate::claude_models;
use crate::claude_stream::{self, Capabilities, ClaudeProcess, ControlIds, StreamFrame, TokenUsage};
use crate::session::{Cmd, ConnId, Outbox, SessionHandle, now_ms};


/// 구조화 세션을 띄우는 데 필요한 것 (프로세스는 다시 시작할 때 이 값들로 같은 인자 · 환경을 만든다)
#[derive(Debug, Clone)]
pub struct StructuredConfig {
    /// `shell.rs` `claude_spawn` 이 만든 공통 인자 (프로파일 args · settings · plugin-dir · 팀 · skip · stream-json 플래그)
    pub common_args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub env_remove: Vec<String>,
    pub cwd: Option<PathBuf>,
    /// 프로파일 이름 (상태 줄에 보이고 사용량 캐시를 찾는다)
    pub profile: Option<String>,
    /// 프로파일 공급자 사용량 조회 주소
    pub usage_url: Option<String>,
    /// 데몬 데이터 폴더 (`usage-cache` 가 들어 있다)
    pub home: PathBuf,
    /// 데몬 옆의 CLI 실행 파일 (`agent usage-fetch-profile` 를 띄운다)
    pub cli: Option<PathBuf>,
    pub plugin_dir: Option<PathBuf>,
    /// 세션 기본 제목 (명령 이름). 대화를 새로 시작하면 이 제목으로 돌아간다
    pub base_title: String,
    pub profile_models: Vec<ClaudeProfileModel>,
    /// 실행 인자에서 찾은 생각 강도 · 로그인 계정
    pub initial_effort: Option<String>,
    pub account: Option<String>,
}

#[derive(Debug, Default)]
pub struct Outcome {
    pub patches: Vec<ChatPatch>,
    /// claude 에 보낼 제어 요청 `(subtype, params)`
    pub controls: Vec<(String, Value)>,
    /// claude stdin 으로 바로 쓸 `control_response` (모르는 제어 요청에 오류 답)
    pub replies: Vec<Value>,
    /// 터미널 원본 로그에 쓸 글 (줄 끝 `\n`)
    pub logs: Vec<String>,
    pub agent: AgentChange,
    /// 세션 제목을 바꾼다 (지난 기록에서 읽은 제목 등)
    pub title: Option<String>,
    /// 세션 제목을 기본 제목(명령 이름)으로 되돌린다
    pub reset_title: bool,
}

#[derive(Debug, Default, Clone)]
pub struct AgentChange {
    pub state: Option<AgentState>,
    pub session_id: Option<String>,
    pub transcript: Option<String>,
    pub model: Option<String>,
    pub permission_mode: Option<String>,
    pub tool_name: Option<Option<String>>,
    pub prompt: Option<String>,
    /// `Some(None)` 이면 비운다 (`last_assistant_message` 도 같다)
    pub last_assistant_message: Option<Option<String>>,
    pub turn_ended_at: Option<Option<u64>>,
    pub interrupted: Option<bool>,
    /// `Some(true)` 면 요약 중 시작 때, `Some(false)` 면 비운다
    pub compacting: Option<bool>,
    pub tool_failed: bool,
    pub usage: Option<AgentUsage>,
}

impl AgentChange {
    fn is_empty(&self) -> bool {
        self.state.is_none()
            && self.session_id.is_none()
            && self.transcript.is_none()
            && self.model.is_none()
            && self.permission_mode.is_none()
            && self.tool_name.is_none()
            && self.prompt.is_none()
            && self.last_assistant_message.is_none()
            && self.turn_ended_at.is_none()
            && self.interrupted.is_none()
            && self.compacting.is_none()
            && !self.tool_failed
            && self.usage.is_none()
    }
}

#[derive(Debug, Clone)]
struct SentMessage {
    text: String,
    images: Vec<String>,
    is_slash: bool,
}

#[derive(Debug, Clone)]
enum BlockState {
    Text { id: String },
    Thinking { id: String },
    ToolUse { id: String, name: String, json: String },
}

#[derive(Debug, Clone)]
struct StreamingMessage {
    message_id: String,
    blocks: BTreeMap<u64, BlockState>,
    first_item: Option<String>,
    pending_tokens: Option<u64>,
}

/// 구조화 세션의 대화 상태. 매니저와 세션 actor 가 같이 들고 있다
pub struct ChatState {
    pub epoch: u64,
    /// 화면에 내보낸 패치 · 스냅숏 번호 (`AgentChat.offset`/`stamp` 와 `agent_chat_patch.seq`)
    pub seq: u64,
    pub items: Vec<ChatItem>,
    pub status: ChatStatus,
    pub pending: Vec<PendingRequest>,
    pub commands: Vec<ClaudeCommand>,
    pub models: Vec<ClaudeModel>,
    pub capabilities: Capabilities,
    pub usage: AgentUsage,
    pub session_id: Option<String>,
    /// 대화 기록(jsonl)에서 처음 한 번 채웠는지
    pub seeded: bool,
    pub seeded_transcript: Option<String>,
    /// 모르는 프레임을 버리지 않고 최근 것 몇 개만 기억한다
    pub unknown_frames: Vec<Value>,
    model_names: HashMap<String, String>,
    streaming: Option<StreamingMessage>,
    streamed: HashSet<String>,
    sent: HashMap<String, SentMessage>,
    last_assistant_text: String,
    turn_first_item: Option<String>,
    turn_tokens_attached: bool,
    interrupt_requested: bool,
    account: Option<String>,
    profile_models: Vec<ClaudeProfileModel>,
    /// claude 에게 실제 적용값(`get_settings` 의 `applied`)을 받았다. 그 뒤로는 답 프레임의 모델로 상태를 덮지 않는다:
    /// 답하는 중에 모델을 바꾸면 그 턴의 남은 프레임은 끝까지 옛 모델로 온다
    applied: bool,
}

impl Default for ChatState {
    fn default() -> Self {
        Self::new()
    }
}

impl ChatState {
    pub fn new() -> Self {
        Self {
            epoch: 0,
            seq: 0,
            items: Vec::new(),
            status: ChatStatus::default(),
            pending: Vec::new(),
            commands: Vec::new(),
            models: Vec::new(),
            capabilities: Capabilities::default(),
            usage: AgentUsage::default(),
            session_id: None,
            seeded: false,
            seeded_transcript: None,
            unknown_frames: Vec::new(),
            model_names: HashMap::new(),
            streaming: None,
            streamed: HashSet::new(),
            sent: HashMap::new(),
            last_assistant_text: String::new(),
            turn_first_item: None,
            turn_tokens_attached: false,
            interrupt_requested: false,
            account: None,
            profile_models: Vec::new(),
            applied: false,
        }
    }

    /// 세션을 띄우기 전에 프로파일 · 계정 · 초기 생각 강도를 넣는다
    pub fn configure(&mut self, account: Option<String>, profile_models: Vec<ClaudeProfileModel>, effort: Option<String>) {
        self.account = account;
        for m in &profile_models {
            let id = m.id.trim();
            if !id.is_empty() {
                let name = if m.name.trim().is_empty() { id } else { m.name.trim() };
                self.model_names.insert(id.to_string(), name.to_string());
            }
        }
        self.profile_models = profile_models;
        if let Some(e) = effort.filter(|e| !e.trim().is_empty()) {
            self.status.effort = Some(e.clone());
            self.usage.effort = Some(e);
        }
    }

    /// 기록(jsonl)에서 이어서 채운다 (되살린 세션 · 구조화 세션 첫 기록). 바뀐 것이 있으면 패치 번호를 올린다
    pub fn seed_from_transcript(&mut self, path: &str) {
        if self.seeded && self.seeded_transcript.as_deref() == Some(path) {
            return;
        }
        if self.session_id.is_some() {
            // 새 대화(`/clear` · `/resume`) 뒤 아직 새 기록이 없는 세션이면 옛 기록을 채우지 않는다
            let stem = Path::new(path).file_stem().and_then(|s| s.to_str()).unwrap_or("");
            if let Some(sid) = self.session_id.as_deref()
                && stem != sid
                && !self.items.is_empty()
            {
                return;
            }
        }
        let Ok(chat) = crate::chat::read(path, None, 0) else {
            self.seeded = true;
            self.seeded_transcript = Some(path.to_string());
            return;
        };
        if !chat.items.is_empty() {
            self.items = chat.items;
            if chat.status.model.is_some() && !self.applied {
                self.status.model = chat.status.model;
            }
            if chat.status.effort.is_some() && !self.applied {
                self.status.effort = chat.status.effort;
            }
            if chat.status.context_tokens.is_some() {
                self.status.context_tokens = chat.status.context_tokens;
            }
            if chat.status.context_window.is_some() {
                self.status.context_window = chat.status.context_window;
            }
            self.refresh_usage(&mut Outcome::default());
            self.seq = self.seq.saturating_add(1);
        }
        self.seeded = true;
        self.seeded_transcript = Some(path.to_string());
    }

    pub fn transcript_token(&self, session: SessionId) -> String {
        format!("structured:{}:{}", session.0, self.epoch)
    }

    /// `agent_chat` 응답. caller 가 가진 자리(transcript · offset · stamp)가 지금과 같으면 늘어난 조각이 없다고 하고,
    /// 아니면 전체 스냅숏(reset)을 준다
    pub fn snapshot(&self, session: SessionId, known: Option<(&str, u64, &str)>, tail: u32) -> thuminal_protocol::AgentChat {
        let token = self.transcript_token(session);
        let stamp = self.seq.to_string();
        let matches = known.is_some_and(|(t, off, st)| t == token.as_str() && off == self.seq && st == stamp.as_str());
        if matches {
            return thuminal_protocol::AgentChat {
                transcript: token,
                offset: self.seq,
                reset: false,
                more: false,
                items: Vec::new(),
                stamp,
                status: self.status.clone(),
                seq: self.seq,
                structured: true,
                pending: self.pending.clone(),
            };
        }
        let mut items = self.items.clone();
        let mut more = false;
        if tail > 0 && items.len() > tail as usize {
            items.drain(..items.len() - tail as usize);
            more = true;
        }
        thuminal_protocol::AgentChat {
            transcript: token,
            offset: self.seq,
            reset: true,
            more,
            items,
            stamp,
            status: self.status.clone(),
            seq: self.seq,
            structured: true,
            pending: self.pending.clone(),
        }
    }

    fn model_name(&self, id: &str) -> Option<String> {
        if let Some(n) = self.model_names.get(id) {
            return Some(n.clone());
        }
        let base = id.trim_end_matches("[1m]");
        if base != id
            && let Some(n) = self.model_names.get(base)
        {
            return Some(n.clone());
        }
        self.profile_models
            .iter()
            .find(|m| m.id == id)
            .map(|m| if m.name.trim().is_empty() { m.id.clone() } else { m.name.clone() })
    }

    fn refresh_usage(&mut self, out: &mut Outcome) {
        let before = self.usage.clone();
        let model = self.status.model.clone();
        if let Some(m) = model.as_deref().filter(|m| !m.starts_with('<') && !m.is_empty()) {
            if self.usage.model_id.as_deref() != Some(m) {
                let name = self.model_name(m).or_else(|| Some(m.to_string()));
                self.usage.model_id = Some(m.to_string());
                self.usage.model_name = name;
            } else if self.usage.model_name.is_none() {
                let name = self.model_name(m);
                self.usage.model_name = name;
            }
        }
        if let Some(e) = self.status.effort.clone().filter(|e| !e.is_empty()) {
            self.usage.effort = Some(e);
        }
        if let Some(t) = self.status.context_tokens {
            self.usage.context_tokens = Some(t);
        }
        if let Some(w) = self.status.context_window.filter(|w| *w > 0) {
            self.usage.context_size = Some(w);
        }
        if let (Some(t), Some(s)) = (self.usage.context_tokens, self.usage.context_size)
            && s > 0
        {
            self.usage.context_pct = Some(((t as f64 / s as f64) * 100.0).round().clamp(0.0, 100.0) as u32);
        }
        if let Some(a) = self.account.clone() {
            self.usage.account = Some(a);
        }
        if before != self.usage {
            out.agent.usage = Some(self.usage.clone());
        }
    }

    fn push_status(&mut self, out: &mut Outcome, before: ChatStatus) {
        if before != self.status {
            out.patches.push(ChatPatch::Status { status: self.status.clone() });
        }
        self.refresh_usage(out);
    }

    fn emit_pending(&mut self, out: &mut Outcome) {
        out.patches.push(ChatPatch::Pending { requests: self.pending.clone() });
    }

    /// 조각을 같은 종류 · id 자리로 바꿔 끼운다 (없으면 뒤에 붙인다)
    pub fn put_item(&mut self, item: ChatItem, out: &mut Outcome) {
        let key = item_key(&item);
        if let Some(pos) = self.items.iter().position(|i| item_key(i) == key) {
            self.items[pos] = item.clone();
        } else {
            self.items.push(item.clone());
        }
        out.patches.push(ChatPatch::Upsert { item });
    }

    fn has_item(&self, ty: u8, id: &str) -> bool {
        self.items.iter().any(|i| item_key(i) == (ty, id.to_string()))
    }

    fn note_turn_item(&mut self, id: &str) {
        if self.turn_first_item.is_none() {
            self.turn_first_item = Some(id.to_string());
        }
    }

    fn first_item(&mut self, id: &str) {
        let mut attach: Option<u64> = None;
        if let Some(st) = self.streaming.as_mut() {
            if st.first_item.is_none() {
                st.first_item = Some(id.to_string());
            }
            if st.first_item.as_deref() == Some(id) {
                attach = st.pending_tokens;
            }
        }
        if let Some(n) = attach {
            self.turn_tokens_attached = true;
            set_output_tokens_partial(&mut self.items, id, n);
        }
        self.note_turn_item(id);
    }

    fn attach_output_tokens(&mut self, id: &str, n: u64, out: &mut Outcome) {
        let key = self.items.iter().position(|i| item_key(i).1 == id);
        let Some(pos) = key else { return };
        if set_output_tokens_at(&mut self.items, pos, n) {
            let item = self.items[pos].clone();
            out.patches.push(ChatPatch::Upsert { item });
        }
        if self.streaming.as_ref().is_some_and(|s| s.first_item.as_deref() == Some(id)) {
            self.turn_tokens_attached = true;
        }
    }

    /// 화면이 보낸 글을 기록해 둔다 (claude 가 `command_lifecycle` 시작이나 에코로 되돌려 줄 때 사용자 조각을 만든다)
    pub fn note_sent(&mut self, uuid: String, text: String, images: Vec<String>, is_slash: bool) {
        self.sent.insert(uuid, SentMessage { text, images, is_slash });
    }

    pub fn cancel_sent(&mut self, uuid: &str) {
        self.sent.remove(uuid);
    }

    pub fn note_interrupt(&mut self) {
        self.interrupt_requested = true;
    }

    /// 답을 기다리는 제어 요청을 목록에서 뺀다
    pub fn remove_pending(&mut self, request_id: &str) -> (Option<PendingRequest>, Outcome) {
        let mut out = Outcome::default();
        let Some(pos) = self.pending.iter().position(|p| p.id == request_id) else {
            return (None, out);
        };
        let req = self.pending.remove(pos);
        self.emit_pending(&mut out);
        (Some(req), out)
    }

    /// 화면이 물어 온 `control_request`(권한 · 질문 · 다이얼로그)를 목록에 넣는다
    fn add_pending(&mut self, req: PendingRequest, out: &mut Outcome) {
        if let Some(existing) = self.pending.iter_mut().find(|p| p.id == req.id) {
            *existing = req;
        } else {
            self.pending.push(req);
        }
        self.emit_pending(out);
    }

    /// 대화를 새로 시작했다: 조각 · 대기 요청을 비우고 버전을 올린다 (`/clear` · `/resume` · 되감기)
    fn reset_conversation(&mut self, new_session_id: Option<String>, keep_items: bool, out: &mut Outcome) {
        if !keep_items {
            self.items.clear();
        }
        self.epoch = self.epoch.saturating_add(1);
        self.streaming = None;
        self.streamed.clear();
        self.sent.clear();
        self.pending.clear();
        self.seeded = false;
        self.seeded_transcript = None;
        self.session_id = new_session_id;
        self.turn_first_item = None;
        self.turn_tokens_attached = false;
        self.last_assistant_text.clear();
        out.reset_title = true;
        if !keep_items {
            let before = self.status.clone();
            self.status.context_tokens = None;
            self.status.context_window = None;
            self.usage.context_tokens = None;
            self.usage.context_pct = None;
            if before != self.status {
                out.patches.push(ChatPatch::Status { status: self.status.clone() });
            }
        }
        out.patches.push(ChatPatch::Reset);
        self.emit_pending(out);
        self.refresh_usage(out);
    }

    /// `initialize` 응답: 능력 · 명령 · 모델 목록과 권한 모드를 읽고 컨텍스트 · 사용량을 묻는다
    pub fn apply_initialize(&mut self, outer: &Value, cwd: &Path, plugin_dir: Option<&Path>, out: &mut Outcome) {
        let caps = Capabilities::from_initialize(outer);
        if let Some(m) = caps.permission_mode.clone() {
            out.agent.permission_mode = Some(m);
        }
        self.capabilities = caps;
        let mut commands = claude_models::commands_from_value(outer);
        claude_models::locate_commands(&mut commands, cwd, plugin_dir);
        if !commands.is_empty() {
            self.commands = commands;
        }
        let models = claude_models::models_from_value(outer);
        if !models.is_empty() {
            for m in &models {
                if !m.resolved.is_empty() {
                    self.model_names.insert(m.resolved.clone(), m.label.clone());
                }
                if !m.value.is_empty() {
                    self.model_names.insert(m.value.clone(), m.label.clone());
                }
            }
            self.models = models;
        }
        out.controls.push(("get_settings".into(), json!({})));
        out.controls.push(("get_context_usage".into(), json!({})));
        out.controls.push(("get_usage".into(), usage_request_params()));
    }

    /// `get_settings` 응답의 `applied`: claude 가 지금 실제로 쓰는 모델 · 생각 강도. 스트림에는 강도가 실리지 않아 여기서만 안다.
    /// 강도를 받지 않는 모델이면 `effort` 가 null 이다. `applied` 가 없는 옛 claude 면 None
    pub fn apply_settings(&mut self, body: &Value, out: &mut Outcome) -> Option<(String, Option<String>)> {
        let applied = body.get("applied")?;
        let model = applied.get("model").and_then(Value::as_str).filter(|m| !m.is_empty())?.to_string();
        let effort = applied.get("effort").and_then(Value::as_str).filter(|e| !e.is_empty()).map(str::to_string);
        self.applied = true;
        self.set_model_status(model.clone(), out);
        if self.status.effort != effort || self.usage.effort != effort {
            let before = self.status.clone();
            self.status.effort = effort.clone();
            self.usage.effort = effort.clone();
            self.push_status(out, before);
            out.agent.usage = Some(self.usage.clone());
        }
        Some((model, effort))
    }

    /// `set_model` 응답 · slash 명령 글이 알린 모델을 상태 · 사용량에 반영한다
    pub fn set_model_status(&mut self, model: String, out: &mut Outcome) {
        let before = self.status.clone();
        self.status.model = Some(model.clone());
        if self.usage.model_id.as_deref() != Some(model.as_str()) {
            let name = self.model_name(&model).or_else(|| Some(model.clone()));
            self.usage.model_id = Some(model.clone());
            self.usage.model_name = name;
            out.agent.usage = Some(self.usage.clone());
        }
        self.push_status(out, before);
        out.agent.model = Some(model);
    }

    pub fn set_effort_status(&mut self, effort: String, out: &mut Outcome) {
        let before = self.status.clone();
        self.status.effort = Some(effort.clone());
        self.usage.effort = Some(effort);
        out.agent.usage = Some(self.usage.clone());
        self.push_status(out, before);
    }

    pub fn set_permission_mode(&mut self, mode: String, out: &mut Outcome) {
        out.agent.permission_mode = Some(mode);
    }

    /// `get_context_usage` 응답 (`totalTokens`, `maxTokens`, `percentage`)
    pub fn apply_context_usage(&mut self, body: &Value, out: &mut Outcome) {
        let before = self.status.clone();
        let num = |k: &str| body.get(k).and_then(|v| v.as_u64().or_else(|| v.as_f64().map(|f| f.max(0.0) as u64)));
        if let Some(total) = num("totalTokens").filter(|n| *n > 0) {
            self.status.context_tokens = Some(total);
        }
        // maxTokens 는 auto-compact 창 크기다 (퍼센트의 기준). 전체 모델 창(modelUsage.contextWindow)보다 이 값을 쓴다
        if let Some(max) = num("maxTokens").filter(|n| *n > 0) {
            self.status.context_window = Some(max);
            self.usage.context_size = Some(max);
        }
        if let Some(p) = body.get("percentage").and_then(|v| v.as_f64()) {
            self.usage.context_pct = Some(p.clamp(0.0, 100.0).round() as u32);
        }
        self.push_status(out, before);
    }

    /// `get_usage` · `rate_limit_event` · 상태 줄 모양의 한도 정보를 사용량에 넣는다.
    /// `get_usage` 의 `rate_limits.*.resets_at` 은 ISO 8601 문자열이고 `utilization` 은 이미 0~100 이다.
    pub fn apply_usage_body(&mut self, body: &Value, out: &mut Outcome) {
        let before = self.usage.clone();
        let rl = body.get("rate_limits").or_else(|| body.get("rate_limit_info")).unwrap_or(body);
        if rl.is_object() {
            if let Some(m) = rl.get("five_hour") {
                if let Some(p) = usage_percentage(m) {
                    self.usage.five_hour_pct = Some(p);
                }
                if let Some(r) = usage_reset_at(m) {
                    self.usage.five_hour_resets = Some(r);
                }
            }
            if let Some(m) = rl.get("seven_day") {
                if let Some(p) = usage_percentage(m) {
                    self.usage.seven_day_pct = Some(p);
                }
                if let Some(r) = usage_reset_at(m) {
                    self.usage.seven_day_resets = Some(r);
                }
            }
            // 예전 상태 줄·가짜 응답의 `spend_limit` 모양
            if let Some(m) = rl.get("spend_limit").filter(|m| m.is_object()) {
                if let Some(p) = m.get("used_percentage").and_then(|x| x.as_f64()) {
                    self.usage.spend_pct = Some(p.max(0.0).round() as u32);
                }
                if let Some(r) = usage_reset_at(m) {
                    self.usage.spend_resets = Some(r);
                }
                let cents = |k: &str| m.get(k).and_then(|x| x.as_f64()).map(|f| (f.max(0.0) * 100.0).round() as u64);
                if let Some(u) = cents("used_usd") {
                    self.usage.spend_used_cents = Some(u);
                }
                if let Some(l) = cents("limit_usd") {
                    self.usage.spend_limit_cents = Some(l);
                }
                if let Some(p) = m.get("period").and_then(Value::as_str) {
                    self.usage.spend_period = Some(p.to_string());
                }
            }
        }
        // `/usage` 를 받은 공급자의 `spend` 객체 (금액은 최소 단위 정수 + 자릿수)
        let spend = body
            .get("usage")
            .and_then(|u| u.get("spend"))
            .or_else(|| body.get("spend"))
            .or_else(|| rl.get("spend"))
            .filter(|s| s.is_object() && s.get("enabled").and_then(Value::as_bool) != Some(false));
        if let Some(s) = spend {
            let used = s.get("used").and_then(|m| (m.get("currency").and_then(Value::as_str).is_none_or(|c| c == "USD")).then(|| amount_cents(m)).flatten());
            let limit = s.get("limit").and_then(|m| (m.get("currency").and_then(Value::as_str).is_none_or(|c| c == "USD")).then(|| amount_cents(m)).flatten());
            if let (Some(used), Some(limit)) = (used, limit) {
                self.usage.spend_used_cents = Some(used);
                self.usage.spend_limit_cents = Some(limit);
                self.usage.spend_pct = (limit > 0).then(|| ((used as f64 / limit as f64) * 100.0).round() as u32);
                self.usage.spend_period = Some("monthly".into());
            }
        }
        // `get_usage` 응답의 `rate_limits.extra_usage` (또는 예전 `/usage` 응답의 `extra_usage`) 은 센트다
        if let Some(e) = rl.get("extra_usage").or_else(|| body.get("extra_usage")).filter(|e| e.is_object()) {
            let disabled = e.get("is_enabled").and_then(Value::as_bool) == Some(false);
            let other_currency = e.get("currency").and_then(Value::as_str).is_some_and(|c| c != "USD");
            if !disabled && !other_currency {
                let n = |k: &str| e.get(k).and_then(|x| x.as_f64()).map(|f| f.max(0.0).round() as u64);
                if let (Some(used), Some(limit)) = (n("used_credits"), n("monthly_limit")) {
                    self.usage.spend_used_cents = Some(used);
                    self.usage.spend_limit_cents = Some(limit);
                    self.usage.spend_pct = (limit > 0).then(|| ((used as f64 / limit as f64) * 100.0).round() as u32);
                    self.usage.spend_period = Some("monthly".into());
                } else if let Some(p) = e.get("utilization").and_then(|x| x.as_f64()) {
                    self.usage.spend_pct = Some(p.max(0.0).round() as u32);
                    self.usage.spend_period = Some("monthly".into());
                }
            }
        }
        if before != self.usage {
            out.agent.usage = Some(self.usage.clone());
        }
    }

    /// 프로파일 사용량 캐시(`usage-cache/profile-<이름>.json`)의 rolling · weekly · monthly 를 반영한다
    pub fn apply_profile_usage_json(&mut self, body: &Value, out: &mut Outcome) {
        let before = self.usage.clone();
        let v = body.get("usage").unwrap_or(body);
        let pct = |m: &Value| m.get("percent").and_then(|x| x.as_f64()).map(|f| f.clamp(0.0, 100.0).round() as u32);
        let resets = |m: &Value| m.get("resetsAt").and_then(|x| x.as_str()).and_then(parse_iso_secs);
        if let Some(m) = v.get("rolling") {
            if let Some(p) = pct(m) {
                self.usage.five_hour_pct = Some(p);
            }
            if let Some(r) = resets(m) {
                self.usage.five_hour_resets = Some(r);
            }
        }
        if let Some(m) = v.get("weekly") {
            if let Some(p) = pct(m) {
                self.usage.seven_day_pct = Some(p);
            }
            if let Some(r) = resets(m) {
                self.usage.seven_day_resets = Some(r);
            }
        }
        if let Some(m) = v.get("monthly") {
            if let Some(p) = pct(m) {
                self.usage.spend_pct = Some(p);
            }
            if let Some(r) = resets(m) {
                self.usage.spend_resets = Some(r);
            }
            self.usage.spend_period = Some("monthly".into());
        }
        if before != self.usage {
            out.agent.usage = Some(self.usage.clone());
        }
    }

    /// `rate_limit_event` 한 줄. `rateLimitType` · `utilization`(0~1) · `resetsAt`(초)
    pub fn apply_rate_limit_event(&mut self, v: &Value, out: &mut Outcome) {
        let before = self.usage.clone();
        let info = v.get("rate_limit_info").unwrap_or(v);
        let kind = info
            .get("rateLimitType")
            .or_else(|| info.get("rate_limit_type"))
            .or_else(|| info.get("type"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let pct = info
            .get("utilization")
            .or_else(|| info.get("percent"))
            .and_then(|x| x.as_f64())
            .map(|f| if f <= 1.0 { (f * 100.0).round() } else { f.round() })
            .map(|f| f.clamp(0.0, 100.0) as u32);
        let resets = usage_reset_at(info);
        if kind.contains("five_hour") || kind.contains("5h") {
            if let Some(p) = pct {
                self.usage.five_hour_pct = Some(p);
            }
            if let Some(r) = resets {
                self.usage.five_hour_resets = Some(r);
            }
        } else if kind.contains("seven_day") || kind.contains("7d") || kind.contains("weekly") {
            // opus · sonnet 전용 한도는 7일 전체 한도 자리를 쓰지 않는다
            if !kind.contains("opus") && !kind.contains("sonnet") {
                if let Some(p) = pct {
                    self.usage.seven_day_pct = Some(p);
                }
                if let Some(r) = resets {
                    self.usage.seven_day_resets = Some(r);
                }
            }
        }
        if before != self.usage {
            out.agent.usage = Some(self.usage.clone());
        }
    }

    /// claude stdout 한 줄을 대화 상태에 반영한다 (제어 응답은 actor 가 먼저 가로챈다)
    pub fn handle_frame(&mut self, frame: &StreamFrame) -> Outcome {
        let mut out = Outcome::default();
        match frame {
            StreamFrame::System(v) => self.on_system(v, &mut out),
            StreamFrame::StreamEvent(v) => self.on_stream_event(v, &mut out),
            StreamFrame::Assistant(v) => self.on_assistant(v, &mut out),
            StreamFrame::User(v) => self.on_user(v, &mut out),
            StreamFrame::Result(v) => self.on_result(v, &mut out),
            StreamFrame::RateLimit(v) => self.apply_rate_limit_event(v, &mut out),
            StreamFrame::ControlRequest(v) => self.on_control_request(v, &mut out),
            StreamFrame::ControlCancelRequest(v) => self.on_control_cancel(v, &mut out),
            StreamFrame::ConversationReset(v) => self.on_conversation_reset(v, &mut out),
            StreamFrame::CommandLifecycle(v) => self.on_command_lifecycle(v, &mut out),
            StreamFrame::ControlResponse(_) => {}
            StreamFrame::Other(v) => {
                if self.unknown_frames.len() >= 16 {
                    self.unknown_frames.remove(0);
                }
                self.unknown_frames.push(v.clone());
                debug!(frame_type = ?v.get("type"), "unknown claude frame");
            }
        }
        out
    }

    fn on_system(&mut self, v: &Value, out: &mut Outcome) {
        let subtype = v.get("subtype").and_then(Value::as_str).unwrap_or("");
        let id = v.get("uuid").and_then(Value::as_str).unwrap_or("");
        let at = claude_stream::timestamp_ms(v);
        match subtype {
            "init" => {
                let caps = Capabilities::from_init(v);
                let mode = caps.permission_mode.clone();
                if !caps.names.is_empty() {
                    self.capabilities.names = caps.names;
                }
                if let Some(version) = caps.claude_code_version {
                    self.capabilities.claude_code_version = Some(version);
                }
                if mode.is_some() {
                    self.capabilities.permission_mode = mode.clone();
                }
                if let Some(sid) = v.get("session_id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    let changed = self.session_id.as_deref() != Some(sid);
                    self.session_id = Some(sid.to_string());
                    if changed {
                        out.agent.session_id = Some(sid.to_string());
                    }
                }
                if let Some(mode) = mode {
                    out.agent.permission_mode = Some(mode);
                }
                if let Some(model) = v.get("model").and_then(Value::as_str).filter(|m| !m.is_empty() && !m.starts_with('<')) {
                    let before = self.status.clone();
                    if self.status.model.as_deref() != Some(model) {
                        self.status.model = Some(model.to_string());
                    }
                    out.agent.model = Some(model.to_string());
                    self.push_status(out, before);
                }
                if let Some(model) = v.get("model").and_then(Value::as_str) {
                    out.logs.push(format!("\x1b[2mclaude 구조화 세션 · {}\x1b[0m\n", model));
                }
                out.controls.push(("get_context_usage".into(), json!({})));
                out.controls.push(("get_usage".into(), usage_request_params()));
            }
            "status" => {
                // 계획 승인처럼 claude 가 스스로 권한 모드를 바꾸면 여기로만 알린다
                if let Some(mode) = v.get("permissionMode").and_then(Value::as_str).filter(|m| !m.is_empty()) {
                    self.capabilities.permission_mode = Some(mode.to_string());
                    out.agent.permission_mode = Some(mode.to_string());
                }
                match v.get("status").and_then(Value::as_str) {
                    Some("compacting") => out.agent.compacting = Some(true),
                    status if status.is_none() && v.get("compact_result").is_some() => out.agent.compacting = Some(false),
                    _ => {}
                }
                if let Some(error) = v.get("compact_error").and_then(Value::as_str).filter(|e| !e.trim().is_empty()) {
                    let at = at.max(now_ms());
                    let nid = if id.is_empty() { format!("compact_err:{at}") } else { id.to_string() };
                    self.put_item(ChatItem::Notice { id: nid, at, kind: "error".into(), text: error.to_string() }, out);
                }
            }
            "compact_boundary" => {
                let before = self.status.clone();
                if let Some(n) = v.pointer("/compactMetadata/postTokens").and_then(Value::as_u64).filter(|n| *n > 0) {
                    self.status.context_tokens = Some(n);
                }
                self.push_status(out, before);
                out.agent.compacting = Some(false);
                let nid = if id.is_empty() { format!("compact:{at}") } else { id.to_string() };
                self.put_item(ChatItem::Notice { id: nid, at, kind: "compact".into(), text: String::new() }, out);
                out.logs.push("── 대화 압축 ──\n".into());
            }
            "informational" => {
                let content = v.get("content").and_then(Value::as_str).unwrap_or("");
                if !content.trim().is_empty() {
                    let (text, _) = crate::chat::clip(content, crate::chat::RESULT_MAX);
                    let nid = if id.is_empty() { format!("info:{at}") } else { id.to_string() };
                    self.put_item(ChatItem::Notice { id: nid, at, kind: "info".into(), text }, out);
                }
            }
            "api_error" => {
                let content = v.get("content").and_then(Value::as_str).unwrap_or("");
                let msg = v.pointer("/error/message").and_then(Value::as_str).unwrap_or(content);
                if !msg.is_empty() {
                    let (text, _) = crate::chat::clip(msg, crate::chat::RESULT_MAX);
                    let nid = if id.is_empty() { format!("err:{at}") } else { id.to_string() };
                    self.put_item(ChatItem::Notice { id: nid, at, kind: "error".into(), text: text.clone() }, out);
                    out.logs.push(format!("\x1b[31m{text}\x1b[0m\n"));
                }
            }
            "local_command" | "local_command_output" => {
                let content = v.get("content").and_then(Value::as_str).unwrap_or("");
                if !content.is_empty() {
                    let tagged = content.contains("<local-command-stdout>") || content.contains("<local-command-stderr>") || content.contains("<command-name>");
                    if tagged {
                        let clean = crate::chat::strip_ansi(content);
                        self.parse_command_text(&clean, out);
                        for item in crate::chat::user_items(id, at, content, Vec::new(), None) {
                            self.put_item(item, out);
                        }
                    } else {
                        // stream-json 의 `system/local_command_output`: 슬래시 명령이 출력한 글 (`content`)
                        let clean = crate::chat::strip_ansi(content);
                        let (text, _) = crate::chat::clip(clean.trim(), crate::chat::RESULT_MAX);
                        if !text.is_empty() {
                            let nid = if id.is_empty() { format!("cmdout:{at}") } else { id.to_string() };
                            out.logs.push(format!("\x1b[2m{text}\x1b[0m\n"));
                            self.parse_command_text(&text, out);
                            self.put_item(ChatItem::Notice { id: nid, at, kind: "command_output".into(), text }, out);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn on_stream_event(&mut self, v: &Value, out: &mut Outcome) {
        if v.get("parent_tool_use_id").is_some_and(|p| !p.is_null()) {
            return;
        }
        let Some(event) = claude_stream::stream_event(v) else { return };
        let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
        match kind {
            "message_start" => {
                let msg = event.get("message").unwrap_or(&Value::Null);
                let mid = msg.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                if mid.is_empty() {
                    return;
                }
                let model = msg.get("model").and_then(Value::as_str).filter(|m| !m.is_empty() && !m.starts_with('<'));
                let usage = TokenUsage::from_usage(msg.get("usage"));
                let before = self.status.clone();
                if let Some(model) = model.filter(|_| !self.applied) {
                    self.status.model = Some(model.to_string());
                    out.agent.model = Some(model.to_string());
                }
                // 마지막 요청이 쓴 컨텍스트 (입력 + 캐시). 응답이 흘러나오기 전에 바로 보인다
                if usage.context_tokens() > 0 {
                    self.status.context_tokens = Some(usage.context_tokens());
                }
                self.push_status(out, before);
                self.streamed.insert(mid.clone());
                self.streaming = Some(StreamingMessage { message_id: mid, blocks: BTreeMap::new(), first_item: None, pending_tokens: None });
            }
            "content_block_start" => {
                let Some(idx) = event.get("index").and_then(Value::as_u64) else { return };
                let block = event.get("content_block").unwrap_or(&Value::Null);
                let Some(mid) = self.streaming.as_ref().map(|s| s.message_id.clone()) else { return };
                let at = claude_stream::timestamp_ms(v);
                let at = if at == 0 { now_ms() } else { at };
                match block.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        let id = format!("msg:{mid}:{idx}");
                        if let Some(st) = self.streaming.as_mut() {
                            st.blocks.insert(idx, BlockState::Text { id });
                        }
                    }
                    Some("thinking") => {
                        let id = format!("msg:{mid}:{idx}");
                        if let Some(st) = self.streaming.as_mut() {
                            st.blocks.insert(idx, BlockState::Thinking { id });
                        }
                    }
                    Some("tool_use") => {
                        let tool_id = block.get("id").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| format!("msg:{mid}:{idx}"));
                        let name = block.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                        let input = block.get("input").filter(|v| v.is_object()).map(crate::chat::clip_input).unwrap_or_else(|| json!({}));
                        if let Some(st) = self.streaming.as_mut() {
                            st.blocks.insert(idx, BlockState::ToolUse { id: tool_id.clone(), name: name.clone(), json: String::new() });
                        }
                        self.first_item(&tool_id);
                        self.put_item(ChatItem::ToolUse { id: tool_id, at, name: name.clone(), input, output_tokens: None }, out);
                        out.agent.tool_name = Some(Some(name));
                    }
                    _ => {}
                }
            }
            "content_block_delta" => {
                let Some(idx) = event.get("index").and_then(Value::as_u64) else { return };
                let delta = event.get("delta").unwrap_or(&Value::Null);
                let dkind = delta.get("type").and_then(Value::as_str).unwrap_or("");
                let block = self.streaming.as_ref().and_then(|s| s.blocks.get(&idx)).cloned();
                let Some(block) = block else { return };
                let at = claude_stream::timestamp_ms(v);
                let at = if at == 0 { now_ms() } else { at };
                match (block, dkind) {
                    (BlockState::Text { id }, "text_delta") => {
                        let piece = delta.get("text").and_then(Value::as_str).unwrap_or("");
                        if piece.is_empty() {
                            return;
                        }
                        self.first_item(&id);
                        append_item_text(&mut self.items, &id, 1, at, piece);
                        if let Some(item) = self.items.iter().find(|i| item_key(*i) == (1, id.clone())).cloned() {
                            out.patches.push(ChatPatch::Upsert { item });
                        }
                    }
                    (BlockState::Thinking { id }, "thinking_delta") => {
                        let piece = delta.get("thinking").and_then(Value::as_str).unwrap_or("");
                        if piece.is_empty() {
                            return;
                        }
                        self.first_item(&id);
                        append_item_text(&mut self.items, &id, 2, at, piece);
                        if let Some(item) = self.items.iter().find(|i| item_key(*i) == (2, id.clone())).cloned() {
                            out.patches.push(ChatPatch::Upsert { item });
                        }
                    }
                    (BlockState::ToolUse { .. }, "input_json_delta") => {
                        let piece = delta.get("partial_json").and_then(Value::as_str).unwrap_or("");
                        if let Some(st) = self.streaming.as_mut()
                            && let Some(BlockState::ToolUse { json, .. }) = st.blocks.get_mut(&idx)
                        {
                            json.push_str(piece);
                        }
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                let Some(idx) = event.get("index").and_then(Value::as_u64) else { return };
                let block = self.streaming.as_ref().and_then(|s| s.blocks.get(&idx)).cloned();
                let Some(block) = block else { return };
                match block {
                    BlockState::Text { id } => {
                        let item = self.items.iter().find(|i| item_key(*i) == (1, id.clone())).cloned();
                        if let Some(ChatItem::Assistant { text, .. }) = item {
                            self.last_assistant_text = text.clone();
                            out.logs.push(format!("{text}\n"));
                        }
                    }
                    BlockState::Thinking { .. } => {}
                    BlockState::ToolUse { id, name, json } => {
                        let parsed = if json.trim().is_empty() { None } else { serde_json::from_str::<Value>(&json).ok() };
                        let has_parsed = parsed.is_some();
                        let input = parsed.as_ref().map(crate::chat::clip_input).unwrap_or_else(|| json!({}));
                        if let Some(pos) = self.items.iter().position(|i| item_key(i) == (3, id.clone())) {
                            if let ChatItem::ToolUse { input: cur, .. } = &mut self.items[pos] {
                                if has_parsed || cur.as_object().is_none_or(|o| o.is_empty()) {
                                    *cur = input.clone();
                                }
                            }
                            let item = self.items[pos].clone();
                            out.patches.push(ChatPatch::Upsert { item });
                        }
                        out.logs.push(format!("\x1b[2m● {}({})\x1b[0m\n", name, summarize_tool_input(&name, &input)));
                    }
                }
            }
            "message_delta" => {
                let usage = TokenUsage::from_usage(event.get("usage"));
                let before = self.status.clone();
                let used = usage.context_tokens();
                if used > 0 {
                    self.status.context_tokens = Some(used);
                }
                let n = usage.output;
                let first = self.streaming.as_mut().and_then(|s| {
                    if n > 0 {
                        s.pending_tokens = Some(n);
                    }
                    s.first_item.clone()
                });
                if let Some(id) = first
                    && n > 0
                {
                    if let Some(pos) = self.items.iter().position(|i| item_key(i).1 == id)
                        && set_output_tokens_at(&mut self.items, pos, n)
                    {
                        let item = self.items[pos].clone();
                        out.patches.push(ChatPatch::Upsert { item });
                    }
                    self.turn_tokens_attached = true;
                }
                self.push_status(out, before);
            }
            _ => {}
        }
    }

    fn on_assistant(&mut self, v: &Value, out: &mut Outcome) {
        if v.get("parent_tool_use_id").is_some_and(|p| !p.is_null()) {
            return;
        }
        let msg = v.get("message").unwrap_or(&Value::Null);
        let mid = msg.get("id").and_then(Value::as_str).unwrap_or("");
        let model = msg.get("model").and_then(Value::as_str).unwrap_or("");
        let is_error = v.get("isApiErrorMessage").and_then(Value::as_bool).unwrap_or(false);
        let at = claude_stream::timestamp_ms(v);
        let at = if at == 0 { now_ms() } else { at };
        let line_uuid = v.get("uuid").and_then(Value::as_str).unwrap_or(mid);
        if is_error {
            let parts = msg.get("content").and_then(Value::as_array).cloned().unwrap_or_default();
            let text = parts
                .iter()
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n");
            if !text.trim().is_empty() {
                let (text, _) = crate::chat::clip(&text, crate::chat::RESULT_MAX);
                self.put_item(ChatItem::Notice { id: line_uuid.to_string(), at, kind: "error".into(), text: text.clone() }, out);
                out.logs.push(format!("\x1b[31m{text}\x1b[0m\n"));
            }
            return;
        }
        let valid_model = !model.is_empty() && !model.starts_with('<');
        if valid_model && !self.applied {
            let before = self.status.clone();
            if self.status.model.as_deref() != Some(model) {
                self.status.model = Some(model.to_string());
            }
            out.agent.model = Some(model.to_string());
            self.push_status(out, before);
        }
        if let Some(effort) = v.get("effort").and_then(Value::as_str).filter(|e| !e.is_empty()) {
            let before = self.status.clone();
            self.status.effort = Some(effort.to_string());
            self.push_status(out, before);
        }
        let usage = TokenUsage::from_usage(msg.get("usage"));
        let before = self.status.clone();
        if usage.context_tokens() > 0 {
            self.status.context_tokens = Some(usage.context_tokens());
        }
        self.push_status(out, before);
        let tokens = claude_stream::output_tokens(v);
        let streamed = self.streamed.contains(mid);
        if streamed {
            if let Some(n) = tokens {
                let first = self.streaming.as_mut().and_then(|s| {
                    s.pending_tokens = Some(n);
                    s.first_item.clone()
                });
                if let Some(id) = first {
                    self.attach_output_tokens(&id, n, out);
                }
            }
            return;
        }
        // 조각 이벤트 없이 온 응답(옛 cli · 합성 응답)은 최종 줄에서 조각을 만든다
        let parts = msg.get("content").and_then(Value::as_array).cloned().unwrap_or_default();
        let mut first_created: Option<String> = None;
        for (i, p) in parts.iter().enumerate() {
            let part_id = format!("asst:{line_uuid}:{i}");
            match p.get("type").and_then(Value::as_str) {
                Some("text") => {
                    let text = p.get("text").and_then(Value::as_str).unwrap_or("");
                    if text.trim().is_empty() {
                        continue;
                    }
                    first_created.get_or_insert_with(|| part_id.clone());
                    self.note_turn_item(&part_id);
                    self.put_item(ChatItem::Assistant { id: part_id, at, text: text.to_string(), output_tokens: None }, out);
                    self.last_assistant_text = text.to_string();
                    out.logs.push(format!("{text}\n"));
                }
                Some("thinking") => {
                    let text = p.get("thinking").and_then(Value::as_str).unwrap_or("");
                    if text.trim().is_empty() {
                        continue;
                    }
                    first_created.get_or_insert_with(|| part_id.clone());
                    self.note_turn_item(&part_id);
                    self.put_item(ChatItem::Thinking { id: part_id, at, text: text.to_string(), output_tokens: None }, out);
                }
                Some("tool_use") => {
                    let Some(tool) = p.get("id").and_then(Value::as_str) else { continue };
                    let name = p.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                    let input = p.get("input").map(crate::chat::clip_input).unwrap_or_else(|| json!({}));
                    first_created.get_or_insert_with(|| tool.to_string());
                    self.note_turn_item(tool);
                    self.put_item(ChatItem::ToolUse { id: tool.to_string(), at, name: name.clone(), input: input.clone(), output_tokens: None }, out);
                    out.agent.tool_name = Some(Some(name.clone()));
                    out.logs.push(format!("\x1b[2m● {}({})\x1b[0m\n", name, summarize_tool_input(&name, &input)));
                }
                _ => {}
            }
        }
        if let (Some(n), Some(id)) = (tokens, first_created) {
            self.attach_output_tokens(&id, n, out);
        }
    }

    fn on_user(&mut self, v: &Value, out: &mut Outcome) {
        if v.get("parent_tool_use_id").is_some_and(|p| !p.is_null()) {
            return;
        }
        let flag = |k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(false);
        // `isSynthetic`: 스킬 본문 같은 claude 가 끼워 넣은 사용자 줄. 기록에서는 `isMeta` 로 남지만 stream-json 에는 `isSynthetic` 으로 온다
        if flag("isMeta") || flag("isSynthetic") || flag("isSidechain") || flag("isCompactSummary") || flag("isVisibleInTranscriptOnly") {
            return;
        }
        let uuid = v.get("uuid").and_then(Value::as_str).unwrap_or("").to_string();
        let at = claude_stream::timestamp_ms(v);
        let at = if at == 0 { now_ms() } else { at };
        let content = v.pointer("/message/content").cloned().unwrap_or(Value::Null);
        let (mut texts, mut results) = (Vec::new(), Vec::new());
        match &content {
            Value::String(s) => texts.push(s.clone()),
            Value::Array(parts) => {
                for p in parts {
                    match p.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            if let Some(t) = p.get("text").and_then(Value::as_str) {
                                texts.push(t.to_string());
                            }
                        }
                        Some("tool_result") => results.push(p.clone()),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        for block in results {
            let Some(tool) = block.get("tool_use_id").and_then(Value::as_str) else { continue };
            let item = claude_stream::tool_result_item(tool, at, &block);
            if let ChatItem::ToolResult { text, is_error, truncated, .. } = &item {
                let first = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").to_string();
                let shown: String = if first.chars().count() > 160 { first.chars().take(160).collect::<String>() + "…" } else { first };
                out.logs.push(format!("\x1b[2m  ↳ {}{}\x1b[0m\n", if *is_error { "오류: " } else { "" }, shown));
                let _ = truncated;
                if *is_error {
                    out.agent.tool_failed = true;
                }
            }
            self.put_item(item, out);
            out.agent.tool_name = Some(None);
        }
        let text = texts.join("\n");
        if text.trim().is_empty() && v.pointer("/message/content").is_some_and(|c| c.as_array().is_some_and(|a| !a.is_empty())) {
            return;
        }
        if !text.trim().is_empty() {
            let sent = if uuid.is_empty() { None } else { self.sent.remove(&uuid) };
            if let Some(sent) = sent {
                if sent.is_slash {
                    // 보낼 때 명령 줄을 이미 넣었다. 되돌려 온 에코는 다시 넣지 않는다
                } else if !self.has_item(0, &uuid) {
                    self.add_user_item(uuid.clone(), at, sent.text, sent.images, out);
                }
            } else {
                let items = crate::chat::user_items(&uuid, at, &text, Vec::new(), None);
                for item in items {
                    let key = item_key(&item);
                    if !self.items.iter().any(|i| item_key(i) == key) {
                        self.put_item(item.clone(), out);
                        log_item(&item, out);
                    }
                }
            }
        }
    }

    fn add_user_item(&mut self, id: String, at: u64, text: String, images: Vec<String>, out: &mut Outcome) {
        let item = ChatItem::User { id, at, text, images, parent: None };
        log_item(&item, out);
        self.put_item(item, out);
    }

    fn on_result(&mut self, v: &Value, out: &mut Outcome) {
        let subtype = v.get("subtype").and_then(Value::as_str).unwrap_or("");
        let is_error = v.get("is_error").and_then(Value::as_bool).unwrap_or(false);
        let uuid = v.get("uuid").and_then(Value::as_str).unwrap_or("").to_string();
        let at = claude_stream::timestamp_ms(v);
        let at = if at == 0 { now_ms() } else { at };
        let interrupted = subtype == "error_during_execution" && self.interrupt_requested;
        let failed = !interrupted && (is_error || subtype != "success");
        let duration_ms = v.get("duration_ms").and_then(Value::as_u64).unwrap_or(0);
        let usage = TokenUsage::from_usage(v.get("usage"));
        // 모델별 컨텍스트 창 크기 (result.modelUsage[*].contextWindow). `usage` 는 턴 전체 합이라 컨텍스트 양으로 쓰지 않는다
        if let Some(models) = v.get("modelUsage").and_then(Value::as_object) {
            let before = self.status.clone();
            let current = self.status.model.as_deref();
            let picked = models
                .iter()
                .find(|(id, info)| Some(id.as_str()) == current || (current.is_some() && info.get("canonicalModel").and_then(Value::as_str) == current))
                .or_else(|| models.iter().next());
            if let Some((id, info)) = picked {
                if self.status.model.as_deref().is_none_or(|m| m.is_empty() || m.starts_with('<')) {
                    self.status.model = Some(id.clone());
                }
                if let Some(cw) = info.get("contextWindow").and_then(Value::as_u64).filter(|w| *w > 0)
                    && self.status.context_window.is_none()
                {
                    // auto-compact 창(get_context_usage.maxTokens)을 알기 전에만 전체 창을 대신 쓴다
                    self.status.context_window = Some(cw);
                    self.usage.context_size = Some(cw);
                    if let Some(canonical) = info.get("canonicalModel").and_then(Value::as_str) {
                        let name = self.model_name(canonical).unwrap_or_else(|| canonical.to_string());
                        self.model_names.insert(id.clone(), name);
                    }
                }
            }
            self.push_status(out, before);
        }
        if usage.output > 0 && !self.turn_tokens_attached {
            if let Some(id) = self.turn_first_item.clone() {
                self.attach_output_tokens(&id, usage.output, out);
            }
        }
        if let Some(sid) = v.get("session_id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            self.session_id = Some(sid.to_string());
        }
        // 턴에 걸린 시간 알림 (화면이 tok/s 와 걸린 시간을 보여 준다)
        let turn_id = if uuid.is_empty() { format!("turn:{at}") } else { format!("turn:{uuid}") };
        self.put_item(ChatItem::Notice { id: turn_id, at, kind: "turn".into(), text: duration_ms.to_string() }, out);
        if failed {
            let msg = v
                .get("result")
                .and_then(Value::as_str)
                .or_else(|| v.get("error").and_then(Value::as_str))
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(subtype)
                .to_string();
            let (text, _) = crate::chat::clip(&msg, crate::chat::RESULT_MAX);
            let nid = if uuid.is_empty() { format!("res:{at}") } else { uuid.clone() };
            self.put_item(ChatItem::Notice { id: nid, at, kind: "error".into(), text: text.clone() }, out);
            out.logs.push(format!("\x1b[31m{text}\x1b[0m\n"));
        }
        if duration_ms > 0 {
            let secs = duration_ms as f64 / 1000.0;
            let toks = if usage.output > 0 { format!(" · {} tok/s", ((usage.output as f64 / secs).round()) as u64) } else { String::new() };
            out.logs.push(format!("\x1b[2m── 턴 끝 {:.1}초{}{} ──\x1b[0m\n", secs, if usage.output > 0 { format!(" · 출력 {} 토큰", usage.output) } else { String::new() }, toks));
        }
        let now = now_ms();
        if let Some(result_text) = v.get("result").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
            if !failed {
                out.agent.last_assistant_message = Some(Some(result_text.to_string()));
            }
        } else if !self.last_assistant_text.trim().is_empty() {
            out.agent.last_assistant_message = Some(Some(self.last_assistant_text.clone()));
        }
        // 백그라운드 서브에이전트가 허락을 기다리는 중이면 턴이 끝나도 부름은 남는다
        if self.pending.is_empty() {
            out.agent.state = Some(if failed { AgentState::Failed } else { AgentState::Idle });
            out.agent.tool_name = Some(None);
        }
        out.agent.turn_ended_at = Some(Some(now));
        out.agent.compacting = Some(false);
        out.agent.interrupted = Some(interrupted || self.interrupt_requested);
        self.interrupt_requested = false;
        self.streaming = None;
        self.streamed.clear();
        self.turn_first_item = None;
        self.turn_tokens_attached = false;
        // 입력창에 친 `/model` · `/effort` 도 턴 하나로 끝난다. 실제 적용값을 다시 묻는다
        out.controls.push(("get_settings".into(), json!({})));
        if !failed {
            out.controls.push(("get_context_usage".into(), json!({})));
            out.controls.push(("get_usage".into(), usage_request_params()));
        }
    }

    fn on_conversation_reset(&mut self, v: &Value, out: &mut Outcome) {
        let new_id = v
            .get("new_conversation_id")
            .or_else(|| v.get("session_id"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let changed = self.session_id != new_id;
        self.reset_conversation(new_id.clone(), false, out);
        if changed
            && let Some(sid) = new_id
        {
            out.agent.session_id = Some(sid);
        }
        out.logs.push("── 새 대화 ──\n".into());
    }

    fn on_command_lifecycle(&mut self, v: &Value, out: &mut Outcome) {
        let uuid = v.get("command_uuid").and_then(Value::as_str).unwrap_or("");
        let state = v.get("state").and_then(Value::as_str).unwrap_or("");
        match state {
            "started" => {
                // 슬래시 명령은 에코가 뒤늦게 와도 다시 넣지 않게 보낸 표시를 남겨 둔다 (completed · cancelled 가 지운다)
                let is_slash = self.sent.get(uuid).is_some_and(|s| s.is_slash);
                let sent = if is_slash { None } else { self.sent.remove(uuid) };
                self.turn_first_item = None;
                self.turn_tokens_attached = false;
                self.interrupt_requested = false;
                self.last_assistant_text.clear();
                if let Some(sent) = sent
                    && !sent.is_slash
                {
                    let now = now_ms();
                    self.add_user_item(uuid.to_string(), now, sent.text, sent.images, out);
                }
            }
            "cancelled" | "completed" => {
                self.sent.remove(uuid);
            }
            _ => {}
        }
    }

    fn on_control_request(&mut self, v: &Value, out: &mut Outcome) {
        let request_id = v.get("request_id").and_then(Value::as_str).unwrap_or("").to_string();
        let req = v.get("request").unwrap_or(&Value::Null);
        let subtype = req.get("subtype").and_then(Value::as_str).unwrap_or("");
        match subtype {
            "can_use_tool" => {
                let tool = req
                    .get("tool_name")
                    .or_else(|| req.get("display_name"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let is_question = tool.as_deref().is_some_and(crate::manager::is_question_tool);
                let is_plan = tool.as_deref() == Some("ExitPlanMode");
                let requires = req.get("requires_user_interaction").and_then(Value::as_bool).unwrap_or(false) || is_question || is_plan;
                let input = req.get("input").cloned().unwrap_or_else(|| req.clone());
                let pending = PendingRequest {
                    id: request_id.clone(),
                    kind: subtype.to_string(),
                    tool_name: tool.clone(),
                    tool_use_id: req.get("tool_use_id").and_then(Value::as_str).map(str::to_string),
                    input: input.clone(),
                    description: req.get("description").and_then(Value::as_str).map(str::to_string),
                    requires_user_interaction: requires,
                };
                // 도구 호출 조각이 아직 없으면(권한 요청이 먼저 온 경우) 도구 호출을 만들어 화면이 이름을 알게 한다
                if let (Some(tool), Some(tid)) = (tool.clone(), pending.tool_use_id.clone())
                    && !self.has_item(3, &tid)
                {
                    let at = now_ms();
                    self.put_item(ChatItem::ToolUse { id: tid, at, name: tool.clone(), input, output_tokens: None }, out);
                }
                self.add_pending(pending, out);
                out.agent.state = Some(AgentState::NeedsAttention);
                if let Some(t) = tool {
                    out.agent.tool_name = Some(Some(t));
                }
                out.logs.push("\x1b[33m사용자 확인을 기다려요\x1b[0m\n".into());
            }
            other => {
                out.replies.push(claude_stream::control_response_error(&request_id, &format!("지원하지 않는 제어 요청이에요: {other}")));
                warn!(event = "structured_unknown_control_request", subtype = other);
            }
        }
    }

    fn on_control_cancel(&mut self, v: &Value, out: &mut Outcome) {
        let Some(rid) = v.get("request_id").and_then(Value::as_str) else { return };
        if let Some(pos) = self.pending.iter().position(|p| p.id == rid) {
            self.pending.remove(pos);
            self.emit_pending(out);
            if self.pending.is_empty() {
                out.agent.state = Some(AgentState::Working);
                out.agent.tool_name = Some(None);
            }
        }
    }

    /// slash 명령의 답 글에서 모델 · 생각 강도를 읽어 상태 줄에 반영한다 (`/model` · `/effort` · `/context`)
    fn parse_command_text(&mut self, text: &str, out: &mut Outcome) {
        let before = self.status.clone();
        crate::chat::status_from_output(text, &mut self.status);
        if self.status.model.as_deref() != before.model.as_deref()
            && let Some(m) = self.status.model.clone()
        {
            out.agent.model = Some(m);
        }
        self.push_status(out, before);
    }
}

fn item_key(item: &ChatItem) -> (u8, String) {
    match item {
        ChatItem::User { id, .. } => (0, id.clone()),
        ChatItem::Assistant { id, .. } => (1, id.clone()),
        ChatItem::Thinking { id, .. } => (2, id.clone()),
        ChatItem::ToolUse { id, .. } => (3, id.clone()),
        ChatItem::ToolResult { id, .. } => (4, id.clone()),
        ChatItem::Notice { id, .. } => (5, id.clone()),
    }
}

fn log_item(item: &ChatItem, out: &mut Outcome) {
    match item {
        ChatItem::User { text, .. } => out.logs.push(format!("\x1b[36m❯\x1b[0m {text}\n")),
        ChatItem::Notice { kind, text, .. } => match kind.as_str() {
            "command" => out.logs.push(format!("\x1b[2m{text}\x1b[0m\n")),
            "command_output" | "shell_output" => out.logs.push(format!("\x1b[2m{text}\x1b[0m\n")),
            "compact" => out.logs.push("── 대화 압축 ──\n".into()),
            "interrupted" => out.logs.push("\x1b[2m중단\x1b[0m\n".into()),
            "error" => out.logs.push(format!("\x1b[31m{text}\x1b[0m\n")),
            _ => {
                if !text.is_empty() {
                    out.logs.push(format!("{text}\n"));
                }
            }
        },
        _ => {}
    }
}

fn append_item_text(items: &mut Vec<ChatItem>, id: &str, ty: u8, at: u64, piece: &str) {
    let target = (ty, id.to_string());
    for existing in items.iter_mut() {
        if item_key(existing) == target {
            match existing {
                ChatItem::Assistant { text, .. } | ChatItem::Thinking { text, .. } => text.push_str(piece),
                _ => {}
            }
            return;
        }
    }
    if ty == 1 {
        items.push(ChatItem::Assistant { id: id.to_string(), at, text: piece.to_string(), output_tokens: None });
    } else {
        items.push(ChatItem::Thinking { id: id.to_string(), at, text: piece.to_string(), output_tokens: None });
    }
}

fn set_output_tokens_at(items: &mut [ChatItem], pos: usize, n: u64) -> bool {
    match &mut items[pos] {
        ChatItem::Assistant { output_tokens, .. } | ChatItem::Thinking { output_tokens, .. } | ChatItem::ToolUse { output_tokens, .. } => {
            if *output_tokens == Some(n) {
                return false;
            }
            *output_tokens = Some(n);
            true
        }
        _ => false,
    }
}

fn set_output_tokens_partial(items: &mut Vec<ChatItem>, id: &str, n: u64) {
    if let Some(pos) = items.iter().position(|i| item_key(i).1 == id) {
        set_output_tokens_at(items, pos, n);
    }
}

fn summarize_tool_input(name: &str, input: &Value) -> String {
    let s = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let line = match name {
        "Bash" => {
            let desc = s("description");
            let pick = if desc.is_empty() { s("command") } else { desc };
            pick.chars().take(80).collect::<String>()
        }
        "Read" | "Write" | "Edit" | "MultiEdit" => s("file_path"),
        "Grep" | "Glob" => [s("pattern"), s("path")].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" "),
        "WebFetch" => s("url"),
        "WebSearch" => s("query"),
        "Skill" => [s("skill"), s("args")].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" "),
        "AskUserQuestion" => input
            .get("questions")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(|q| q.get("question"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        _ => input.as_object().and_then(|o| o.values().find_map(|v| v.as_str())).unwrap_or("").to_string(),
    };
    let line = line.split('\n').next().unwrap_or("").to_string();
    let _ = name;
    if line.chars().count() > 100 {
        line.chars().take(100).collect::<String>() + "…"
    } else {
        line
    }
}

/// 대화 주제와 상관없는 내장 슬래시 명령. 제목 요약을 요청하지 않는다
const NON_TASK_SLASH: &[&str] = &["clear", "compact", "model", "effort", "context", "exit", "resume", "rename", "usage", "help", "status", "config"];

/// 세션 제목 요약에 넘길 글. 내장 슬래시 명령이면 None.
/// 스킬 · 사용자 명령(`/플러그인:이름 인자`)은 명령 이름을 빼고 인자만 쓴다 (인자가 없으면 플러그인 이름을 뺀 명령 이름)
fn title_description(text: &str) -> Option<String> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    let Some(rest) = t.strip_prefix('/') else { return Some(t.to_string()) };
    let mut parts = rest.splitn(2, char::is_whitespace);
    let name = parts.next().unwrap_or("");
    let args = parts.next().unwrap_or("").trim();
    if NON_TASK_SLASH.contains(&name) {
        return None;
    }
    let body = if args.is_empty() { name.rsplit(':').next().unwrap_or(name) } else { args };
    (!body.trim().is_empty()).then(|| body.trim().to_string())
}

/// `initialize` 요청. 다이얼로그 종류는 이 호스트가 그리지 않는다고 알린다 (빈 목록이면 CLI 가 그런 창을 띄우지 않고 자신의 기본 흐름으로 간다)
fn initialize_params() -> Value {
    json!({ "supportedDialogKinds": [] })
}

/// `get_usage` 요청. `skip_behaviors` 를 켜지 않으면 CLI 가 매번 최근 7일 transcript 전체를 읽어 모양 분석을 한다
fn usage_request_params() -> Value {
    json!({ "skip_behaviors": true })
}

/// 생각 강도 제어 요청 파라미터 (`apply_flag_settings`). CLI 설정 키는 `effortLevel` 이다
fn effort_flag_settings(effort: &str) -> Value {
    json!({ "settings": { "effortLevel": effort } })
}

/// 한도 객체의 쓴 비율 (%). `get_usage` 의 `utilization` 은 이미 0~100 이고 상태 줄 모양의 `used_percentage` 도 0~100 이다
fn usage_percentage(m: &Value) -> Option<u32> {
    m.get("used_percentage")
        .or_else(|| m.get("utilization"))
        .or_else(|| m.get("utilization_precise"))
        .or_else(|| m.get("percent"))
        .and_then(|x| x.as_f64())
        .map(|f| f.clamp(0.0, 100.0).round() as u32)
}

/// 한도가 다시 차는 때 (유닉스 초). ISO 8601 문자열(`get_usage`)과 초·밀리초 숫자(`rate_limit_event`) 둘 다 받는다
fn usage_reset_at(m: &Value) -> Option<u64> {
    parse_reset_value(m.get("resets_at").or_else(|| m.get("resetsAt"))?)
}

fn parse_reset_value(v: &Value) -> Option<u64> {
    match v {
        Value::String(s) => parse_iso_secs(s),
        Value::Number(n) => n.as_u64().map(|n| if n > 1_000_000_000_000 { n / 1000 } else { n }),
        _ => None,
    }
}

/// 금액 객체(`amount_minor`, `exponent`, `currency`)를 USD 센트로
fn amount_cents(m: &Value) -> Option<u64> {
    if m.get("currency").and_then(Value::as_str).is_some_and(|c| c != "USD") {
        return None;
    }
    let minor = m.get("amount_minor")?.as_f64()?;
    let exp = m.get("exponent").and_then(Value::as_i64).unwrap_or(2) as i32;
    Some((minor * 10f64.powi(2 - exp)).max(0.0).round() as u64)
}

fn parse_iso_secs(s: &str) -> Option<u64> {
    let s = s.trim();
    let s = s.strip_suffix('Z').or_else(|| s.strip_suffix("+00:00"))?;
    let (date, time) = s.split_once('T')?;
    let mut d = date.split('-').map(|x| x.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let (hms, _) = time.split_once('.').unwrap_or((time, ""));
    let mut t = hms.split(':').map(|x| x.parse::<i64>().ok());
    let (hh, mm, ss) = (t.next()??, t.next()??, t.next()??);
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(((days * 24 + hh) * 60 + mm) * 60 + ss).ok()
}

// ---- 세션 actor ----

struct PendingControl {
    reply: Option<oneshot::Sender<Result<Value, String>>>,
    kind: String,
    extra: Option<String>,
}

struct Actor {
    id: SessionId,
    info: Arc<Mutex<SessionInfo>>,
    state: Arc<Mutex<ChatState>>,
    engine: Box<dyn TerminalEngine>,
    events: broadcast::Sender<Event>,
    config: StructuredConfig,
    process: Option<ClaudeProcess>,
    generation: u64,
    tx: mpsc::Sender<Cmd>,
    subscribers: Vec<(ConnId, Outbox)>,
    controls: ControlIds,
    pending_controls: HashMap<String, PendingControl>,
    /// 세션의 기본 제목 (명령 이름). 대화를 새로 시작하면 이 제목으로 돌아간다
    base_title: String,
    /// 제목 요약을 이미 요청했거나 지난 기록에서 읽은 대화의 버전 (`ChatState.epoch`)
    title_requested_epoch: Option<u64>,
    exited: bool,
    /// claude 가 마지막으로 알린 실제 모델 · 강도 (프로세스를 띄울 때마다 비운다)
    last_applied: Option<(String, Option<String>)>,
}

/// 구조화 claude 세션을 시작한다. `process` 는 이미 띄운 claude(초기 인자로 띄운 것)다
#[allow(clippy::too_many_arguments)]
pub fn start(
    id: SessionId,
    info: SessionInfo,
    process: ClaudeProcess,
    engine: Arc<dyn EngineFactory>,
    events: broadcast::Sender<Event>,
    restore: crate::session::Restore,
    colors: Option<TerminalColors>,
    state: Arc<Mutex<ChatState>>,
    config: StructuredConfig,
) -> SessionHandle {
    let info = Arc::new(Mutex::new(info));
    let (tx, rx) = mpsc::channel::<Cmd>();
    let actor_tx = tx.clone();
    let actor_info = info.clone();
    let actor_state = state.clone();
    thread::Builder::new()
        .name(format!("structured-{id}"))
        .spawn(move || {
            let (cols, rows, has_title) = {
                let i = actor_info.lock().unwrap();
                (i.cols, i.rows, i.title != config.base_title)
            };
            let base_title = config.base_title.clone();
            let mut engine = match engine.create(EngineConfig { cols, rows, ..Default::default() }) {
                Ok(e) => e,
                Err(e) => {
                    warn!(event = "engine_create_failed", session = id.0, error = %e);
                    return;
                }
            };
            if let Some(c) = &colors {
                let _ = engine.set_default_colors(c);
            }
            if let Some(replay) = restore.replay {
                engine.feed(&replay);
                engine.feed("\r\n\x1b[2m── thuminal: 이전 화면을 되살렸어요 ──\x1b[0m\r\n".as_bytes());
                engine.take_replies();
                engine.take_events();
            }
            let mut actor = Actor {
                id,
                info: actor_info,
                state: actor_state,
                engine,
                events,
                config,
                process: Some(process),
                generation: 1,
                tx: actor_tx,
                subscribers: Vec::new(),
                controls: ControlIds::new(),
                pending_controls: HashMap::new(),
                base_title,
                // 이어 가는 대화가 기록에서 제목을 읽어 왔으면 첫 글에서 다시 요약하지 않는다
                title_requested_epoch: has_title.then_some(0),
                exited: false,
                last_applied: None,
            };
            actor.log_text("── claude 구조화 대화 세션 ──\n");
            actor.start_readers();
            actor.send_control_now("initialize", initialize_params(), None, "initialize", None);
            actor.run(rx);
        })
        .expect("구조화 세션 스레드");
    SessionHandle { info, cmd: tx, chat: Some(state) }
}

impl Actor {
    fn run(mut self, rx: mpsc::Receiver<Cmd>) {
        loop {
            let Ok(cmd) = rx.recv() else { break };
            match cmd {
                Cmd::StructuredLine(gen_id, line) => {
                    if gen_id != self.generation || self.exited {
                        continue;
                    }
                    self.on_line(&line);
                }
                Cmd::StructuredStderr(gen_id, line) => {
                    if gen_id != self.generation || self.exited {
                        continue;
                    }
                    if !line.trim().is_empty() && !line.contains("unrecognized_model") {
                        self.log_text(&format!("\x1b[2m{line}\x1b[0m\n"));
                    }
                }
                Cmd::StructuredEof(gen_id) => {
                    if gen_id != self.generation || self.exited {
                        continue;
                    }
                    self.on_process_end();
                }
                Cmd::StructuredSend { text, images, uuid, priority, reply } => {
                    let r = self.on_send(text, images, uuid, priority);
                    let _ = reply.send(r);
                }
                Cmd::StructuredAnswer { request_id, behavior, updated_input, message, reply } => {
                    let r = self.on_answer(&request_id, &behavior, updated_input, message);
                    let _ = reply.send(r);
                }
                Cmd::StructuredControl { op, reply } => {
                    let r = self.on_control(op, Some(reply));
                    let _ = r;
                }
                Cmd::StructuredShellDone { generation, uuid, body, code } => {
                    if generation != self.generation {
                        continue;
                    }
                    let (body, _) = crate::chat::clip(&body, crate::chat::RESULT_MAX);
                    let mut out = Outcome::default();
                    {
                        let mut st = self.state.lock().unwrap();
                        st.put_item(ChatItem::Notice { id: format!("{uuid}:out"), at: now_ms(), kind: "shell_output".into(), text: body.clone() }, &mut out);
                    }
                    if !body.is_empty() {
                        out.logs.push(format!("\x1b[2m{body}\x1b[0m\n"));
                    }
                    if let Some(c) = code.filter(|c| *c != 0) {
                        out.logs.push(format!("\x1b[2m(종료 코드 {c})\x1b[0m\n"));
                    }
                    self.finish(out);
                }
                Cmd::Attach { conn, tx, format, req_id } => self.attach(conn, tx, format, req_id),
                Cmd::Detach { conn } => {
                    self.subscribers.retain(|(c, _)| *c != conn);
                    self.sync_attached();
                }
                Cmd::Input(data) => {
                    // 원본(터미널) 보기는 읽기용 로그다. Esc · ⌃C 만 중단으로 받는다
                    if data.iter().any(|b| *b == 0x1b || *b == 0x03) {
                        let _ = self.on_control(ChatControlOp::Interrupt { cancel_queued: false }, None);
                    }
                }
                Cmd::Resize { cols, rows, reply } => {
                    let r = self.engine.resize(cols, rows).map_err(|e| e.to_string());
                    if r.is_ok() {
                        let mut i = self.info.lock().unwrap();
                        i.cols = cols;
                        i.rows = rows;
                    }
                    let _ = reply.send(r);
                }
                Cmd::ReadScreen { format, scrollback, reply } => {
                    let _ = reply.send(self.engine.read_screen(format, scrollback).map_err(|e| e.to_string()));
                }
                Cmd::Snapshot { format, reply } => {
                    let _ = reply.send(self.engine.snapshot(format).map_err(|e| e.to_string()));
                }
                Cmd::SetColors(colors) => {
                    let _ = self.engine.set_default_colors(&colors);
                }
                Cmd::Kill => {
                    self.kill_process();
                }
                Cmd::Stop => break,
                // 일반 세션 전용 명령은 여기 오지 않는다 (구조화 세션은 Structured* 를 쓴다)
                Cmd::Output(_) | Cmd::Exited(_) => {}
            }
        }
    }

    fn write_output(&mut self, bytes: Vec<u8>) {
        self.subscribers.retain(|(_, tx)| tx.send(Frame::Output { session: self.id, data: bytes.clone() }).is_ok());
        self.engine.feed(&bytes);
        let _ = self.engine.take_replies();
        let _ = self.engine.take_events();
        let mut i = self.info.lock().unwrap();
        i.last_output_at = now_ms();
    }

    fn log_text(&mut self, text: &str) {
        let mut s = text.replace("\r\n", "\n").replace('\n', "\r\n");
        if !s.ends_with("\r\n") {
            s.push_str("\r\n");
        }
        self.write_output(s.into_bytes());
    }

    fn start_readers(&mut self) {
        let gen_id = self.generation;
        let id = self.id.0;
        let base_tx = self.tx.clone();
        let (stdout, stderr) = match self.process.as_mut() {
            Some(p) => (p.stdout.take(), p.stderr.take()),
            None => return,
        };
        if let Some(stdout) = stdout {
            let tx = base_tx.clone();
            let _ = thread::Builder::new().name(format!("structured-out-{id}")).spawn(move || {
                use std::io::BufRead;
                let mut rd = std::io::BufReader::with_capacity(64 * 1024, stdout);
                let mut line = String::new();
                loop {
                    line.clear();
                    match rd.read_line(&mut line) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            if tx.send(Cmd::StructuredLine(gen_id, line.clone())).is_err() {
                                break;
                            }
                        }
                    }
                }
                let _ = tx.send(Cmd::StructuredEof(gen_id));
            });
        }
        if let Some(stderr) = stderr {
            let tx = base_tx;
            let _ = thread::Builder::new().name(format!("structured-err-{id}")).spawn(move || {
                use std::io::BufRead;
                let rd = std::io::BufReader::new(stderr);
                for line in rd.lines() {
                    let Ok(line) = line else { break };
                    if tx.send(Cmd::StructuredStderr(gen_id, line)).is_err() {
                        break;
                    }
                }
            });
        }
    }

    fn on_line(&mut self, line: &str) {
        let Some(frame) = claude_stream::parse_frame(line) else {
            let t = line.trim();
            if !t.is_empty() {
                debug!(session = self.id.0, "non-json claude line");
            }
            return;
        };
        if let StreamFrame::ControlResponse(v) = &frame {
            self.on_control_response(v.clone());
            return;
        }
        let refresh_usage = matches!(&frame, StreamFrame::System(v) if v.get("subtype").and_then(Value::as_str) == Some("init"))
            || matches!(&frame, StreamFrame::Result(_));
        let outcome = {
            let mut st = self.state.lock().unwrap();
            st.handle_frame(&frame)
        };
        self.finish(outcome);
        if refresh_usage {
            self.refresh_profile_usage();
        }
    }

    /// 프로파일 공급자 사용량 캐시를 상태 줄 값에 넣고, 오래됐으면 뒤에서 `thuminal agent usage-fetch-profile` 를 띄운다
    fn refresh_profile_usage(&mut self) {
        let (Some(profile), Some(url)) = (self.config.profile.clone(), self.config.usage_url.clone()) else { return };
        let name: String = profile.chars().map(|c| if c.is_ascii_alphanumeric() || ".-_".contains(c) { c } else { '_' }).collect();
        let path = self.config.home.join("usage-cache").join(format!("profile-{name}.json"));
        let cache: Value = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let same_url = cache.get("url").and_then(Value::as_str) == Some(url.as_str());
        if same_url
            && let Some(usage) = cache.get("usage").filter(|u| u.is_object())
        {
            let mut out = Outcome::default();
            {
                let mut st = self.state.lock().unwrap();
                st.apply_profile_usage_json(usage, &mut out);
            }
            self.finish(out);
        }
        let fetched = if same_url { cache.get("fetched").and_then(Value::as_u64).unwrap_or(0) } else { 0 };
        let tried = if same_url { cache.get("tried").and_then(Value::as_u64).unwrap_or(0) } else { 0 };
        if now.saturating_sub(fetched.max(tried)) < 60 {
            return;
        }
        let Some(cli) = self.config.cli.clone() else { return };
        let token = self.config.env.get("ANTHROPIC_AUTH_TOKEN").cloned().unwrap_or_default();
        let mut cmd = std::process::Command::new(cli);
        cmd.args(["agent", "usage-fetch-profile"]).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        cmd.env_remove("THUMINAL_SOCKET");
        cmd.env("THUMINAL_HOME", &self.config.home);
        cmd.env("THUMINAL_USAGE_URL", &url);
        cmd.env("THUMINAL_AGENT_PROFILE", &profile);
        if !token.is_empty() {
            cmd.env("ANTHROPIC_AUTH_TOKEN", token);
        }
        let _ = cmd.spawn();
    }

    fn finish(&mut self, mut out: Outcome) {
        if !out.patches.is_empty() {
            let seq = {
                let mut st = self.state.lock().unwrap();
                st.seq = st.seq.saturating_add(1);
                st.seq
            };
            let ops = std::mem::take(&mut out.patches);
            let _ = self.events.send(Event::AgentChatPatch { session: self.id, seq, ops });
        }
        if !out.agent.is_empty() {
            self.apply_agent(&out.agent);
        }
        if let Some(title) = out.title.take() {
            self.apply_title(title);
            let epoch = self.state.lock().unwrap().epoch;
            self.title_requested_epoch = Some(epoch);
        } else if out.reset_title {
            self.apply_title(self.base_title.clone());
            self.title_requested_epoch = None;
        }
        for line in out.logs.drain(..) {
            self.log_text(&line);
        }
        for reply in out.replies.drain(..) {
            let _ = self.write_json_value(&reply);
        }
        let controls = std::mem::take(&mut out.controls);
        for (subtype, params) in controls {
            self.send_control_now(&subtype, params, None, &subtype, None);
        }
    }

    fn apply_title(&self, title: String) {
        let changed = {
            let mut i = self.info.lock().unwrap();
            if i.title == title {
                None
            } else {
                i.title = title;
                Some(i.clone())
            }
        };
        if let Some(session) = changed {
            let _ = self.events.send(Event::SessionUpdated { session });
        }
    }

    fn apply_agent(&self, c: &AgentChange) {
        let mut found_transcript = None;
        let mut changed = {
            let mut i = self.info.lock().unwrap();
            let now = now_ms();
            let Some(a) = i.agent.as_mut() else { return };
            let before = a.clone();
            if let Some(mut state) = c.state {
                // 묻던 것에 답했다. 턴이 이미 끝났으면 백그라운드 서브에이전트가 물은 것이라 본체는 쉬는 중이다
                if state == AgentState::Working && c.turn_ended_at.is_none() && a.turn_ended_at.is_some() {
                    state = AgentState::Idle;
                }
                if state != AgentState::NeedsAttention {
                    a.asking_agent = None;
                }
                if a.state != state {
                    a.state = state;
                    a.updated_at = now;
                }
            }
            if let Some(sid) = &c.session_id
                && a.session_id.as_deref() != Some(sid.as_str())
            {
                a.session_id = Some(sid.clone());
            }
            if let Some(t) = &c.transcript
                && a.transcript.as_deref() != Some(t.as_str())
            {
                a.transcript = Some(t.clone());
                found_transcript = Some(t.clone());
                a.image_count = 0;
                a.draft_images = 0;
            }
            // 플러그인 훅 알림을 기다리지 않고 세션 id 로 기록 경로를 스스로 찾는다 (지난 대화 목록 · 서브에이전트 · 배경 작업 · 되감기)
            if a.transcript.is_none()
                && let Some(sid) = a.session_id.as_deref()
                && let Some(path) = find_structured_transcript(&self.config.env, sid)
            {
                let path = path.to_string_lossy().into_owned();
                a.transcript = Some(path.clone());
                found_transcript = Some(path);
                a.image_count = 0;
                a.draft_images = 0;
            }
            if let Some(m) = &c.model {
                a.model = Some(m.clone());
            }
            if let Some(m) = &c.permission_mode {
                a.permission_mode = Some(m.clone());
            }
            if let Some(t) = &c.tool_name {
                a.tool_name = t.clone();
            }
            if let Some(p) = &c.prompt {
                a.prompt = clip_text(p, AGENT_TEXT_MAX);
            }
            if let Some(m) = &c.last_assistant_message {
                a.last_assistant_message = m.as_deref().and_then(|s| clip_text(s, AGENT_TEXT_MAX));
            }
            if let Some(t) = c.turn_ended_at {
                a.turn_ended_at = t;
            }
            if let Some(b) = c.interrupted {
                a.interrupted = b;
            }
            if let Some(b) = c.compacting {
                a.compacting_since = b.then_some(now);
            }
            if c.tool_failed {
                a.tool_failed_at = Some(now);
            }
            if let Some(u) = &c.usage {
                a.usage = Some(u.clone());
            }
            if *a == before {
                None
            } else {
                Some(i.clone())
            }
        };
        // 새 기록을 알게 되면 그 기록에 이미 정해진 제목(claude 제목 · 사용자 이름)을 쓴다
        if let Some(path) = found_transcript {
            let current = self.info.lock().unwrap().title.clone();
            if current == self.base_title
                && let Some(title) = crate::chat::transcript_title(Path::new(&path))
            {
                let updated = {
                    let mut i = self.info.lock().unwrap();
                    if i.title == self.base_title && i.title != title {
                        i.title = title;
                        Some(i.clone())
                    } else {
                        None
                    }
                };
                if let Some(session) = updated {
                    changed = Some(session);
                }
            }
        }
        if let Some(session) = changed {
            let _ = self.events.send(Event::SessionUpdated { session });
        }
    }

    fn write_json_value(&mut self, value: &Value) -> Result<(), String> {
        let Some(p) = self.process.as_mut() else {
            return Err("claude 프로세스가 떠 있지 않아요".into());
        };
        p.write_json(value).map_err(|e| format!("claude 에 보내지 못했어요: {e}"))
    }

    fn send_control_now(
        &mut self,
        subtype: &str,
        params: Value,
        reply: Option<oneshot::Sender<Result<Value, String>>>,
        kind: &str,
        extra: Option<String>,
    ) {
        let id = self.controls.next_id();
        let frame = claude_stream::control_request(&id, subtype, params);
        self.pending_controls.insert(id.clone(), PendingControl { reply, kind: kind.to_string(), extra });
        if let Err(e) = self.write_json_value(&frame) {
            if let Some(pc) = self.pending_controls.remove(&id)
                && let Some(r) = pc.reply
            {
                let _ = r.send(Err(e.clone()));
            }
            self.log_text(&format!("\x1b[31m{e}\x1b[0m\n"));
        }
    }

    /// 첫 사용자 글에서 세션 제목을 claude 에게 요약해 달라고 한다 (한 대화에 한 번, 새 대화를 시작하면 다시).
    /// claude 는 `generate_session_title` 제어 요청에 짧은 제목을 돌려주고 기록에 `ai-title` 로 남긴다
    fn request_title(&mut self, text: &str) {
        let Some(description) = title_description(text) else { return };
        let epoch = self.state.lock().unwrap().epoch;
        if self.title_requested_epoch == Some(epoch) || self.process.is_none() {
            return;
        }
        self.title_requested_epoch = Some(epoch);
        // 짧은 낱말만 넘기면 claude 가 제목을 만들지 않을 때가 있어 요청 문장으로 감싼다 (주된 언어로 제목을 만든다)
        let description = if description.chars().any(|c| ('가'..='힣').contains(&c)) {
            format!("사용자 요청: {description}")
        } else {
            format!("User request: {description}")
        };
        let (description, _) = crate::chat::clip(&description, 2000);
        self.send_control_now(
            "generate_session_title",
            json!({ "description": description, "persist": true }),
            None,
            "generate_session_title",
            Some(epoch.to_string()),
        );
    }

    fn on_control_response(&mut self, v: Value) {
        let rid = v.get("response").and_then(|r| r.get("request_id")).and_then(Value::as_str).unwrap_or("").to_string();
        let Some(pc) = self.pending_controls.remove(&rid) else {
            debug!(session = self.id.0, "control response without waiter");
            return;
        };
        let success = v.pointer("/response/subtype").and_then(Value::as_str) == Some("success");
        if !success {
            let error = v
                .pointer("/response/error")
                .and_then(Value::as_str)
                .unwrap_or("claude 가 제어 요청을 거절했어요")
                .to_string();
            if pc.kind == "generate_session_title" {
                let epoch = self.state.lock().unwrap().epoch;
                if pc.extra.as_deref().and_then(|e| e.parse::<u64>().ok()) == Some(epoch) {
                    self.title_requested_epoch = None;
                }
            }
            // 적용값을 알려 주지 않는 옛 claude: 강도는 바꿔 달라고 한 값을 믿는다
            if pc.kind == "get_settings" {
                if let Some(want) = pc.extra {
                    let mut out = Outcome::default();
                    self.state.lock().unwrap().set_effort_status(want.clone(), &mut out);
                    self.keep_pick(None, Some(Some(&want)));
                    self.finish(out);
                }
                if let Some(r) = pc.reply {
                    let _ = r.send(Ok(Value::Null));
                }
                return;
            }
            if let Some(r) = pc.reply {
                let _ = r.send(Err(error.clone()));
            }
            // 제목 요약 실패는 대화에 보이는 오류가 아니다 (다음 글에서 다시 시도한다)
            if pc.kind != "initialize" && pc.kind != "generate_session_title" {
                self.log_text(&format!("\x1b[31m{error}\x1b[0m\n"));
            }
            return;
        }
        let body = v.pointer("/response/response").cloned().unwrap_or(Value::Null);
        let mut out = Outcome::default();
        let kind = pc.kind.clone();
        match kind.as_str() {
            "initialize" => {
                let cwd = self.config.cwd.clone().unwrap_or_else(|| PathBuf::from("/"));
                let plugin_dir = self.config.plugin_dir.clone();
                let mut st = self.state.lock().unwrap();
                st.apply_initialize(&v, &cwd, plugin_dir.as_deref(), &mut out);
                // 프로파일은 공급자가 달라 목록도 다르다
                if self.config.profile.is_none() {
                    claude_models::remember(&st.models);
                }
            }
            "set_model" => {
                let model = body.get("model").and_then(Value::as_str).map(str::to_string).or(pc.extra.clone());
                if let Some(model) = model {
                    self.keep_pick(Some((pc.extra.as_deref() != Some("default")).then_some(model.as_str())), None);
                    if let Some((m, _)) = self.last_applied.as_mut() {
                        *m = model.clone();
                    }
                    let mut st = self.state.lock().unwrap();
                    st.set_model_status(model, &mut out);
                }
                // 모델마다 받는 강도와 컨텍스트 창이 다르다
                out.controls.push(("get_settings".into(), json!({})));
                out.controls.push(("get_context_usage".into(), json!({})));
            }
            "set_permission_mode" => {
                let mode = body.get("mode").and_then(Value::as_str).map(str::to_string).or(pc.extra.clone());
                if let Some(mode) = mode {
                    let mut st = self.state.lock().unwrap();
                    st.set_permission_mode(mode, &mut out);
                }
            }
            "apply_flag_settings" => {
                // claude 는 모르는 강도나 그 모델이 받지 않는 강도에도 성공이라고 답한다. 실제 적용값을 물어 견준 뒤에 답을 돌려준다
                self.send_control_now("get_settings", json!({}), pc.reply, "get_settings", pc.extra);
                return;
            }
            "get_settings" => {
                // 뒤이어 바꾸는 요청이 남아 있으면 이 값은 곧 낡는다 (그 요청이 끝나며 다시 묻는다)
                let stale = self.pending_controls.values().any(|p| matches!(p.kind.as_str(), "set_model" | "apply_flag_settings"));
                if !stale {
                    let applied = self.state.lock().unwrap().apply_settings(&body, &mut out);
                    if let Some(now) = applied {
                        // 띄운 뒤 처음 받은 값은 기본값이다. 그 뒤에 바뀐 것만 고른 것으로 남긴다
                        if let Some(old) = self.last_applied.replace(now.clone()) {
                            let model = (old.0 != now.0).then_some(Some(now.0.as_str()));
                            let effort = (old.1 != now.1 && (old.0 == now.0 || pc.extra.is_some())).then_some(now.1.as_deref());
                            self.keep_pick(model, effort);
                        }
                        if let Some(want) = pc.extra.as_deref()
                            && now.1.as_deref() != Some(want)
                        {
                            self.finish(out);
                            if let Some(r) = pc.reply {
                                let _ = r.send(Err(format!("이 모델은 생각 강도 {want} 를 쓸 수 없어요")));
                            }
                            return;
                        }
                    } else if let Some(want) = pc.extra.clone() {
                        self.state.lock().unwrap().set_effort_status(want, &mut out);
                    }
                }
            }
            "get_context_usage" => {
                let mut st = self.state.lock().unwrap();
                st.apply_context_usage(&body, &mut out);
            }
            "get_usage" => {
                let mut st = self.state.lock().unwrap();
                st.apply_usage_body(&body, &mut out);
            }
            "generate_session_title" => {
                let epoch = self.state.lock().unwrap().epoch;
                let current = pc.extra.as_deref().and_then(|e| e.parse::<u64>().ok()).is_none_or(|e| e == epoch);
                if current {
                    match body.get("title").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()) {
                        Some(title) => out.title = Some(title.to_string()),
                        None => self.title_requested_epoch = None,
                    }
                }
            }
            _ => {}
        }
        if let Some(r) = pc.reply {
            let _ = r.send(Ok(body));
        }
        self.finish(out);
    }

    /// 이 세션에서 고른 모델 · 강도를 세션 명령(`--model` · `--effort`)에 남긴다. 되감기 · `/resume` · 데몬 재시작으로 claude 를
    /// 다시 띄워도 이어진다. 바깥 Option 이 None 이면 그대로 두고, 안쪽이 None 이면 뺀다 (기본값으로 돌아간다)
    fn keep_pick(&self, model: Option<Option<&str>>, effort: Option<Option<&str>>) {
        let mut i = self.info.lock().unwrap();
        if let Some(v) = model {
            crate::manager::set_arg(&mut i.command, "--model", v);
        }
        if let Some(v) = effort {
            crate::manager::set_arg(&mut i.command, "--effort", v);
        }
    }

    fn on_process_end(&mut self) {
        if self.exited {
            return;
        }
        let code = {
            let Some(p) = self.process.as_mut() else { return };
            let deadline = Instant::now() + Duration::from_millis(800);
            loop {
                match p.child.try_wait() {
                    Ok(Some(status)) => break status.code(),
                    Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
                    _ => {
                        p.kill_tree();
                        break None;
                    }
                }
            }
        };
        self.exited = true;
        let died = self.process.take();
        drop(died);
        for (_, pc) in self.pending_controls.drain() {
            if let Some(r) = pc.reply {
                let _ = r.send(Err("claude 세션이 끝났어요".into()));
            }
        }
        self.mark_exited(code);
    }

    fn mark_exited(&mut self, code: Option<i32>) {
        // 글을 한 번도 보내지 않은 대화는 기록 파일이 없어 이어 갈 수 없다
        let sid = self.state.lock().unwrap().session_id.clone();
        let resume_id = sid.filter(|s| valid_session_arg(s) && find_structured_transcript(&self.config.env, s).is_some());
        let session = {
            let mut i = self.info.lock().unwrap();
            i.state = SessionState::Exited { code };
            i.resume_id = resume_id;
            i.clone()
        };
        self.exited = true;
        info!(event = "session_exited", session = self.id.0, code, structured = true);
        let _ = self.events.send(Event::SessionUpdated { session });
        let _ = self.events.send(Event::SessionExited { session: self.id, code });
        self.log_text(&format!("\n── claude 가 끝났어요 ({}) ──\n", code.map_or("알 수 없음".into(), |c| c.to_string())));
    }

    fn kill_process(&mut self) {
        if let Some(mut p) = self.process.take() {
            p.kill_tree();
        }
        self.generation = self.generation.saturating_add(1);
        for (_, pc) in self.pending_controls.drain() {
            if let Some(r) = pc.reply {
                let _ = r.send(Err("세션을 멈췄어요".into()));
            }
        }
        if !self.exited {
            self.mark_exited(None);
        }
    }

    /// 프로세스를 다시 띄운다 (`/resume` · 되감기 · fork). 살아 있던 프로세스는 먼저 끝낸다
    fn restart_process(&mut self, resume: Option<&str>, resume_at: Option<&str>, fork: bool) -> Result<(), String> {
        if let Some(mut old) = self.process.take() {
            old.kill_tree();
        }
        self.generation = self.generation.saturating_add(1);
        for (_, pc) in self.pending_controls.drain() {
            if let Some(r) = pc.reply {
                let _ = r.send(Err("claude 세션이 다시 시작됐어요".into()));
            }
        }
        self.last_applied = None;
        let mut args = self.config.common_args.clone();
        // 처음 띄울 때 받은 인자와 그 뒤에 고른 모델 · 강도도 이어 준다
        args.extend(crate::manager::session_args(&self.info.lock().unwrap().command));
        if let Some(sid) = resume {
            args.push("--resume".into());
            args.push(sid.to_string());
            if let Some(at) = resume_at {
                args.push("--resume-session-at".into());
                args.push(at.to_string());
            }
            if fork {
                args.push("--fork-session".into());
            }
        }
        let new = claude_stream::spawn_claude(&args, &self.config.env, &self.config.env_remove, self.config.cwd.as_deref())
            .map_err(|e| format!("claude 를 다시 시작하지 못했어요: {e}"))?;
        self.exited = false;
        {
            let mut i = self.info.lock().unwrap();
            i.state = SessionState::Running;
            i.resume_id = None;
        }
        self.process = Some(new);
        self.start_readers();
        self.send_control_now("initialize", initialize_params(), None, "initialize", None);
        Ok(())
    }

    fn on_send(&mut self, text: String, images: Vec<String>, uuid: Option<String>, priority: Option<String>) -> Result<(), String> {
        let uuid = uuid.filter(|u| !u.trim().is_empty()).unwrap_or_else(claude_stream::new_uuid);
        let trimmed = text.trim();
        // 셸 모드(`!명령`): claude 대신 세션 폴더 셸에서 돌리고 출력을 알림으로 낸다.
        // 세션 actor 를 막지 않게 따로 스레드에서 돌리고, 끝나면 `StructuredShellDone` 으로 받는다
        if let Some(cmd) = text.strip_prefix('!').filter(|_| images.is_empty()) {
            let now = now_ms();
            let mut out = Outcome::default();
            {
                let mut st = self.state.lock().unwrap();
                st.put_item(ChatItem::User { id: uuid.clone(), at: now, text: text.clone(), images: Vec::new(), parent: None }, &mut out);
            }
            out.logs.push(format!("\x1b[36m❯\x1b[0m {text}\n"));
            self.finish(out);
            let cmd = cmd.trim().to_string();
            let cwd = self.config.cwd.clone();
            let env = self.config.env.clone();
            let env_remove = self.config.env_remove.clone();
            let tx = self.tx.clone();
            let generation = self.generation;
            let done_uuid = uuid.clone();
            thread::Builder::new()
                .name("structured-shell".into())
                .spawn(move || {
                    let (body, code) = run_shell_command(&cmd, cwd.as_deref(), &env, &env_remove);
                    let _ = tx.send(Cmd::StructuredShellDone { generation, uuid: done_uuid, body, code });
                })
                .map_err(|e| format!("셸 명령을 시작하지 못했어요: {e}"))?;
            return Ok(());
        }
        // `/resume <id>` 는 데몬이 프로세스를 `--resume` 으로 다시 띄운다
        if let Some(rest) = trimmed.strip_prefix("/resume")
            && (rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            let id = rest.trim();
            let now = now_ms();
            let mut out = Outcome::default();
            {
                let mut st = self.state.lock().unwrap();
                st.put_item(ChatItem::Notice { id: uuid.clone(), at: now, kind: "command".into(), text: format!("/resume{suffix}", suffix = if id.is_empty() { String::new() } else { format!(" {id}") }) }, &mut out);
            }
            out.logs.push(format!("\x1b[2m/resume {id}\x1b[0m\n"));
            self.finish(out);
            if id.is_empty() {
                return Err("이어 갈 대화 id 를 적어 주세요".into());
            }
            if !valid_session_arg(id) {
                return Err("대화 id 모양이 아니에요".into());
            }
            return self.resume_to(id);
        }
        // `/exit` 는 세션을 끝낸다
        if trimmed == "/exit" {
            let now = now_ms();
            let mut out = Outcome::default();
            {
                let mut st = self.state.lock().unwrap();
                st.put_item(ChatItem::Notice { id: uuid.clone(), at: now, kind: "command".into(), text: "/exit".into() }, &mut out);
            }
            self.finish(out);
            self.kill_process();
            return Ok(());
        }
        let is_slash = trimmed.starts_with('/');
        let priority = priority
            .filter(|p| matches!(p.as_str(), "now" | "next" | "later"))
            .unwrap_or_else(|| "now".to_string());
        let mut payloads = Vec::new();
        let mut image_ids = Vec::new();
        for path in &images {
            let payload = claude_stream::image_payload(path)?;
            payloads.push(payload);
            image_ids.push(format!("paste:{path}"));
        }
        let frame = claude_stream::user_message(&text, &payloads, &uuid, &priority);
        self.write_json_value(&frame)?;
        let mut out = Outcome::default();
        {
            let mut st = self.state.lock().unwrap();
            st.note_sent(uuid.clone(), text.clone(), image_ids, is_slash);
            // 슬래시 명령은 기록에 사용자 글로 남지 않으므로 보내는 순간 명령 줄을 만든다 (에코는 무시한다)
            if is_slash {
                st.put_item(ChatItem::Notice { id: format!("cmd:{uuid}"), at: now_ms(), kind: "command".into(), text: trimmed.to_string() }, &mut out);
            }
        }
        if is_slash {
            out.logs.push(format!("\x1b[2m{trimmed}\x1b[0m\n"));
        }
        let prompt = if is_slash { trimmed.to_string() } else { text.clone() };
        out.agent.state = Some(AgentState::Working);
        out.agent.prompt = Some(prompt);
        out.agent.last_assistant_message = Some(None);
        out.agent.tool_name = Some(None);
        out.agent.turn_ended_at = Some(None);
        out.agent.interrupted = Some(false);
        self.finish(out);
        self.request_title(trimmed);
        Ok(())
    }

    fn on_answer(&mut self, request_id: &str, behavior: &str, updated_input: Option<Value>, message: Option<String>) -> Result<(), String> {
        let (req, mut out) = {
            let mut st = self.state.lock().unwrap();
            st.remove_pending(request_id)
        };
        let Some(req) = req else {
            return Err("기다리는 요청을 찾지 못했어요".into());
        };
        let frame = if behavior == "allow" {
            let input = updated_input.unwrap_or_else(|| req.input.clone());
            claude_stream::control_allow(request_id, input)
        } else {
            claude_stream::control_deny(request_id, message.as_deref().unwrap_or("사용자가 거절했어요"))
        };
        if let Err(e) = self.write_json_value(&frame) {
            // 답을 전하지 못했으면 요청을 되돌려 둔다
            let mut st = self.state.lock().unwrap();
            let mut back = Outcome::default();
            if !st.pending.iter().any(|p| p.id == req.id) {
                st.pending.push(req.clone());
            }
            st.emit_pending(&mut back);
            drop(st);
            self.finish(back);
            return Err(e);
        }
        let remaining = {
            let st = self.state.lock().unwrap();
            st.pending.len()
        };
        if remaining == 0 {
            out.agent.state = Some(AgentState::Working);
            out.agent.tool_name = Some(None);
        }
        let answer = if behavior == "allow" { "허용" } else { "거절" };
        out.logs.push(format!("\x1b[2m{answer}: {}\x1b[0m\n", req.tool_name.as_deref().unwrap_or(&req.kind)));
        self.finish(out);
        Ok(())
    }

    fn on_control(&mut self, op: ChatControlOp, reply: Option<oneshot::Sender<Result<Value, String>>>) -> Result<(), String> {
        match op {
            ChatControlOp::SetModel { model } => {
                self.send_control_now("set_model", json!({ "model": model.clone() }), reply, "set_model", Some(model));
            }
            ChatControlOp::SetPermissionMode { mode } => {
                let mode = if mode == "manual" { "default".to_string() } else { mode };
                self.send_control_now("set_permission_mode", json!({ "mode": mode.clone() }), reply, "set_permission_mode", Some(mode));
            }
            ChatControlOp::SetEffort { effort } => {
                self.send_control_now("apply_flag_settings", effort_flag_settings(&effort), reply, "apply_flag_settings", Some(effort));
            }
            ChatControlOp::Interrupt { cancel_queued } => {
                self.state.lock().unwrap().note_interrupt();
                self.send_control_now("interrupt", json!({ "cancel_queued": cancel_queued }), reply, "interrupt", None);
            }
            ChatControlOp::CancelMessage { message_uuid } => {
                self.state.lock().unwrap().cancel_sent(&message_uuid);
                self.send_control_now("cancel_async_message", json!({ "message_uuid": message_uuid }), reply, "cancel_async_message", None);
            }
            ChatControlOp::ContextUsage => {
                self.send_control_now("get_context_usage", json!({}), reply, "get_context_usage", None);
            }
            ChatControlOp::RewindFiles { user_message_id, dry_run } => {
                self.send_control_now(
                    "rewind_files",
                    json!({ "user_message_id": user_message_id, "dry_run": dry_run }),
                    reply,
                    "rewind_files",
                    None,
                );
            }
            ChatControlOp::Rewind { user_message_id } => {
                let r = self.rewind_conversation(user_message_id.as_deref(), false);
                if let Some(tx) = reply {
                    let _ = tx.send(r.map(|()| json!({})));
                }
            }
            ChatControlOp::Fork { at } => {
                let r = self.rewind_conversation(at.as_deref(), true);
                if let Some(tx) = reply {
                    let _ = tx.send(r.map(|()| json!({})));
                }
            }
            ChatControlOp::Resume { session_id } => {
                let r = self.resume_to(&session_id);
                if let Some(tx) = reply {
                    let _ = tx.send(r.map(|()| json!({})));
                }
            }
            ChatControlOp::StopTask { task_id } => {
                self.send_control_now("stop_task", json!({ "task_id": task_id }), reply, "stop_task", None);
            }
            ChatControlOp::Raw { subtype, params } => {
                let kind = format!("raw:{subtype}");
                self.send_control_now(&subtype, params, reply, &kind, None);
            }
        }
        Ok(())
    }

    /// 되감기 · fork: 지금 세션을 `--resume <id> [--resume-session-at <uuid>] [--fork-session]` 으로 다시 띄운다.
    /// `--resume-session-at` 은 그 항목까지 포함해서 이어 간다. 되감기는 고른 사용자 글 **앞 항목**(`parentUuid`)까지 이어
    /// 그 글과 뒤를 버리고(첫 글이면 새 대화로 띄운다), fork 는 고른 사용자 글까지 포함해 새 세션으로 복제한다
    fn rewind_conversation(&mut self, at: Option<&str>, fork: bool) -> Result<(), String> {
        let info = self.info.lock().unwrap().clone();
        let sid = {
            let st = self.state.lock().unwrap();
            st.session_id.clone()
        }
        .or(info.agent.as_ref().and_then(|a| a.session_id.clone()))
        .filter(|s| valid_session_arg(s));
        let target = at.map(str::to_string);
        // 고른 글을 기록에서 찾는다. 못 찾은 채 띄우면 앞 맥락이 통째로 사라지거나 claude 가 바로 끝나므로 그대로 둔다
        // (`!명령` 은 claude 에 보내지 않아 기록에 없다)
        let spot = match (&sid, target.as_deref()) {
            (Some(sid), Some(t)) => {
                let transcript = info
                    .agent
                    .as_ref()
                    .and_then(|a| a.transcript.clone())
                    .filter(|p| Path::new(p).is_file())
                    .map(PathBuf::from)
                    .or_else(|| find_structured_transcript(&self.config.env, sid));
                match transcript.as_deref().and_then(|p| find_in_chain(p, t)) {
                    Some(s) => Some(s),
                    None => return Err("고른 글이 claude 대화 기록에 없어 되돌릴 수 없어요".into()),
                }
            }
            _ => None,
        };
        let (resume, resume_at) = if fork {
            let Some(sid) = sid.clone() else { return Err("이어 갈 대화 id 가 없어요".into()) };
            (Some(sid), spot.map(|s| s.uuid))
        } else if target.is_some() {
            let Some(sid) = sid.clone() else { return Err("이어 갈 대화 id 가 없어요".into()) };
            // 고른 사용자 글의 앞 항목까지 이어 가면 그 글부터 뒤가 버려진다. 첫 글이면 앞이 없어 새 대화다
            match spot.and_then(|s| s.prev) {
                Some(prev) => (Some(sid), Some(prev)),
                None => (None, None),
            }
        } else {
            (None, None)
        };
        self.restart_process(resume.as_deref(), resume_at.as_deref(), fork)?;
        if fork && let Some(sid) = &resume {
            // 복제한 대화는 글을 보내기 전까지 기록 파일이 없다. 그 전에 데몬이 다시 떠도 같은 자리에서 다시 복제하게 명령에 남긴다
            let mut i = self.info.lock().unwrap();
            let mut command = crate::manager::without_conversation_args(&i.command);
            command.extend(["--resume".to_string(), sid.clone()]);
            if let Some(at) = &resume_at {
                command.extend(["--resume-session-at".to_string(), at.clone()]);
            }
            command.push("--fork-session".into());
            i.command = command;
        }
        let mut out = Outcome::default();
        {
            let mut st = self.state.lock().unwrap();
            st.pending.clear();
            st.sent.clear();
            st.streaming = None;
            st.streamed.clear();
            st.turn_first_item = None;
            st.turn_tokens_attached = false;
            st.last_assistant_text.clear();
            if let Some(target) = target.as_deref() {
                if let Some(pos) = st.items.iter().position(|i| matches!(i, ChatItem::User { id, .. } if id.as_str() == target)) {
                    // fork 는 고른 글까지(포함) 새 갈래로 남긴다. 되감기는 그 글부터 지운다
                    st.items.truncate(if fork { pos + 1 } else { pos });
                }
            } else if !fork {
                st.items.clear();
            }
            if resume.is_none() {
                // 앞이 없는 첫 글 되감기 · 전체 되감기: 새 세션으로 시작한다
                st.session_id = None;
            }
            st.epoch = st.epoch.saturating_add(1);
            st.seeded = true;
            st.seeded_transcript = None;
            let before = st.status.clone();
            st.status.context_tokens = None;
            st.usage.context_tokens = None;
            st.usage.context_pct = None;
            if before != st.status {
                out.patches.push(ChatPatch::Status { status: st.status.clone() });
            }
            out.patches.push(ChatPatch::Reset);
            st.emit_pending(&mut out);
            st.refresh_usage(&mut out);
            out.logs.push(if fork { "── 새 대화로 복제했어요 ──\n".into() } else { "── 대화를 되감았어요 ──\n".into() });
        }
        self.finish(out);
        Ok(())
    }

    /// 지난 대화 id 로 이어 간다 (`/resume <id>`)
    fn resume_to(&mut self, target: &str) -> Result<(), String> {
        if !valid_session_arg(target) {
            return Err("대화 id 모양이 아니에요".into());
        }
        let prev_transcript = self.info.lock().unwrap().agent.as_ref().and_then(|a| a.transcript.clone());
        self.restart_process(Some(target), None, false)?;
        let mut out = Outcome::default();
        let sibling = prev_transcript
            .as_deref()
            .map(|t| Path::new(t).with_file_name(format!("{target}.jsonl")).to_string_lossy().into_owned());
        {
            let mut st = self.state.lock().unwrap();
            st.reset_conversation(Some(target.to_string()), false, &mut out);
            if let Some(path) = sibling.clone().filter(|p| Path::new(p).is_file()) {
                st.seed_from_transcript(&path);
            }
        }
        out.agent.session_id = Some(target.to_string());
        if let Some(path) = sibling.filter(|p| Path::new(p).is_file()) {
            if let Some(title) = crate::chat::transcript_title(Path::new(&path)) {
                out.title = Some(title);
            }
            out.agent.transcript = Some(path);
        }
        out.logs.push(format!("\x1b[2m/resume {target}\x1b[0m\n"));
        self.finish(out);
        Ok(())
    }

    fn attach(&mut self, conn: ConnId, tx: Outbox, format: SnapshotFormat, req_id: u64) {
        let reply = |result| Frame::json(&ServerMessage::Response { id: req_id, result });
        match self.engine.snapshot(format) {
            Ok(data) => {
                let _ = tx.send(Frame::Snapshot { session: self.id, format, data });
                self.subscribers.retain(|(c, _)| *c != conn);
                self.subscribers.push((conn, tx.clone()));
                let session = self.sync_attached();
                let _ = tx.send(reply(ResponseResult::Ok(Response::Attached { session })));
                info!(event = "session_attached", session = self.id.0, conn, ?format);
            }
            Err(e) => {
                let _ = tx.send(reply(ResponseResult::Err(thuminal_protocol::ErrorBody {
                    code: ErrorCode::InvalidRequest,
                    message: e.to_string(),
                })));
            }
        }
    }

    fn sync_attached(&self) -> SessionInfo {
        let mut i = self.info.lock().unwrap();
        i.attached = self.subscribers.len() as u32;
        i.clone()
    }
}

fn valid_session_arg(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// claude 설정 폴더의 기록 폴더들에서 세션 id 의 기록 파일을 찾는다 (훅이 경로를 아직 안 알려 줬을 때)
pub(crate) fn find_structured_transcript(env: &BTreeMap<String, String>, sid: &str) -> Option<PathBuf> {
    if !valid_session_arg(sid) {
        return None;
    }
    let dir = env
        .get("CLAUDE_CONFIG_DIR")
        .filter(|v| !v.is_empty())
        .cloned()
        .map(PathBuf::from)
        .or_else(|| std::env::var("CLAUDE_CONFIG_DIR").ok().filter(|v| !v.is_empty()).map(PathBuf::from))
        .or_else(|| thuminal_protocol::paths::user_home().map(|h| h.join(".claude")))?;
    for e in std::fs::read_dir(dir.join("projects")).ok()?.flatten() {
        let p = e.path().join(format!("{sid}.jsonl"));
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// 기록에서 찾은 사용자 글
#[derive(Debug, PartialEq, Eq)]
struct ChainSpot {
    /// 기록에 남은 uuid. 턴에 끼어든 글은 보낸 uuid 와 다르다
    uuid: String,
    /// 앞 체인 항목(`parentUuid`). 첫 글이면 None
    prev: Option<String>,
}

/// 기록에서 사용자 글 `user_uuid` 를 찾는다. 없으면 None (첫 글인 것과 가른다)
fn find_in_chain(path: &Path, user_uuid: &str) -> Option<ChainSpot> {
    use std::io::BufRead;
    let f = std::fs::File::open(path).ok()?;
    let mut prev: Option<String> = None;
    for line in std::io::BufReader::new(f).split(b'\n') {
        let line = line.ok()?;
        let Ok(v) = serde_json::from_slice::<Value>(&line) else { continue };
        let uuid = v.get("uuid").and_then(Value::as_str);
        // 턴에 끼어든 글(`queued_command`)은 보낸 uuid 를 `attachment.source_uuid` 에 둔다
        let sent = v.pointer("/attachment/source_uuid").and_then(Value::as_str);
        if let Some(uuid) = uuid.filter(|u| *u == user_uuid || sent == Some(user_uuid)) {
            let parent = v.get("parentUuid").and_then(Value::as_str).filter(|s| !s.is_empty());
            return Some(ChainSpot { uuid: uuid.to_string(), prev: parent.map(str::to_string).or(prev) });
        }
        if v.get("isSidechain").and_then(Value::as_bool) == Some(true) || v.get("isMeta").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        if matches!(v.get("type").and_then(Value::as_str), Some("user" | "assistant" | "system" | "attachment"))
            && let Some(u) = v.get("uuid").and_then(Value::as_str)
        {
            prev = Some(u.to_string());
        }
    }
    None
}

/// 셸 모드(`!`) 명령을 세션 폴더에서 돌린다. 환경은 데몬이 물려준 정리된 환경을 쓴다
fn run_shell_command(line: &str, cwd: Option<&Path>, env: &BTreeMap<String, String>, env_remove: &[String]) -> (String, Option<i32>) {
    if line.is_empty() {
        return (String::new(), Some(0));
    }
    #[cfg(windows)]
    let mut cmd = {
        let mut c = std::process::Command::new(crate::shell::powershell());
        c.args(["-NoLogo", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", line]);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let shell = env.get("SHELL").cloned().or_else(|| std::env::var("SHELL").ok()).filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/sh".into());
        let mut c = std::process::Command::new(shell);
        c.args(["-lc", line]);
        c
    };
    if let Some(dir) = cwd.filter(|d| d.is_dir()) {
        cmd.current_dir(dir);
    }
    for k in env_remove {
        cmd.env_remove(k);
    }
    cmd.envs(env).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let Ok(mut child) = cmd.spawn() else {
        return ("명령을 실행하지 못했어요".into(), None);
    };
    // 자식이 끝나기를 기다리는 동안 출력을 같이 읽는다 (파이프가 차서 자식이 멈추는 교착을 막는다)
    let (out_tx, out_rx) = mpsc::channel::<String>();
    if let Some(mut so) = child.stdout.take() {
        let _ = thread::Builder::new().name("structured-shell-out".into()).spawn(move || {
            use std::io::Read;
            let mut s = String::new();
            let _ = so.read_to_string(&mut s);
            let _ = out_tx.send(s);
        });
    }
    let (err_tx, err_rx) = mpsc::channel::<String>();
    if let Some(mut se) = child.stderr.take() {
        let _ = thread::Builder::new().name("structured-shell-err".into()).spawn(move || {
            use std::io::Read;
            let mut s = String::new();
            let _ = se.read_to_string(&mut s);
            let _ = err_tx.send(s);
        });
    }
    let deadline = Instant::now() + Duration::from_secs(120);
    let code = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s.code(),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            _ => {
                claude_stream::kill_tree(&mut child);
                break None;
            }
        }
    };
    let mut text = out_rx.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
    let err = err_rx.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
    if !err.trim().is_empty() {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&err);
    }
    (text.trim_end_matches('\n').to_string(), code)
}

/// 계정(이메일)을 claude 로그인 정보 파일에서 읽는다. 공급자 사용량을 쓰는 프로파일은 다른 계정이라 표시하지 않는다
pub fn account_from_files(home: &Path, env: &BTreeMap<String, String>, has_usage_url: bool) -> Option<String> {
    if has_usage_url {
        return None;
    }
    let dir = env
        .get("CLAUDE_CONFIG_DIR")
        .filter(|v| !v.is_empty())
        .cloned()
        .or_else(|| std::env::var("CLAUDE_CONFIG_DIR").ok().filter(|v| !v.is_empty()))
        .map(PathBuf::from)
        .or_else(|| thuminal_protocol::paths::user_home().map(|h| h.join(".claude")))?;
    let p = dir.join(".claude.json");
    let p = if p.exists() { p } else { home.join(".claude.json") };
    let bytes = std::fs::read(p).ok()?;
    let v: Value = serde_json::from_slice(&bytes).ok()?;
    v.pointer("/oauthAccount/emailAddress").and_then(Value::as_str).filter(|s| !s.trim().is_empty()).map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(state: &mut ChatState, frame: Value) -> Outcome {
        let f = claude_stream::parse_frame(&frame.to_string()).expect("frame");
        state.handle_frame(&f)
    }

    #[test]
    fn streams_text_deltas_and_tool_calls() {
        let mut st = ChatState::new();
        let out = feed(&mut st, json!({"type":"system","subtype":"init","session_id":"s-1","model":"claude-sonnet-5-5","permissionMode":"default","capabilities":["ui_surface_v1"]}));
        assert_eq!(st.session_id.as_deref(), Some("s-1"));
        assert_eq!(out.agent.permission_mode.as_deref(), Some("default"));
        assert!(out.controls.iter().any(|(s, _)| s == "get_context_usage"));

        // 요청 시작 때 받은 사용량으로 컨텍스트가 바로 보인다
        let out = feed(&mut st, json!({"type":"stream_event","parent_tool_use_id":null,"event":{"type":"message_start","message":{"id":"m1","model":"claude-sonnet-5-5","usage":{"input_tokens":10,"cache_read_input_tokens":90}}}}));
        assert_eq!(st.status.context_tokens, Some(100));
        assert!(out.patches.iter().any(|p| matches!(p, ChatPatch::Status { status } if status.context_tokens == Some(100))));
        feed(&mut st, json!({"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}}));
        let out = feed(&mut st, json!({"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"생각"}}}));
        assert!(matches!(out.patches.last(), Some(ChatPatch::Upsert { item: ChatItem::Thinking { text, .. } }) if text.as_str() == "생각"));
        feed(&mut st, json!({"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}}));
        let out = feed(&mut st, json!({"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"안녕"}}}));
        assert!(matches!(out.patches.last(), Some(ChatPatch::Upsert { item: ChatItem::Assistant { text, .. } }) if text.as_str() == "안녕"));
        let out = feed(&mut st, json!({"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"toolu_1","name":"Bash","input":{}}}}));
        assert!(matches!(out.patches.last(), Some(ChatPatch::Upsert { item: ChatItem::ToolUse { id, name, .. } }) if id.as_str() == "toolu_1" && name.as_str() == "Bash"));
        feed(&mut st, json!({"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"command\":\"ls\"}"}}}));
        let out = feed(&mut st, json!({"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_stop","index":2}}));
        assert!(matches!(out.patches.last(), Some(ChatPatch::Upsert { item: ChatItem::ToolUse { input, .. } }) if input["command"] == json!("ls")));
        let out = feed(&mut st, json!({"type":"stream_event","parent_tool_use_id":null,"event":{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":7}}}));
        assert_eq!(st.status.context_tokens, Some(100));
        let _ = out;
        // 도구 결과는 사용자 줄에서 온다
        let out = feed(&mut st, json!({"type":"user","uuid":"u-res","parent_tool_use_id":null,"message":{"content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"a.txt","is_error":false}]}}));
        assert!(matches!(out.patches.last(), Some(ChatPatch::Upsert { item: ChatItem::ToolResult { id, text, .. } }) if id.as_str() == "toolu_1" && text.as_str() == "a.txt"));
        // 결과 줄이 턴 알림 · 상태를 마무리한다
        let out = feed(&mut st, json!({"type":"result","subtype":"success","uuid":"r1","duration_ms":2100,"is_error":false,"result":"다 했어요","session_id":"s-1","usage":{"input_tokens":500,"cache_read_input_tokens":500,"output_tokens":7},"modelUsage":{"claude-sonnet-5-5":{"contextWindow":200000}}}));
        assert_eq!(out.agent.state, Some(AgentState::Idle));
        assert!(matches!(out.agent.turn_ended_at, Some(Some(_))));
        assert_eq!(st.status.context_window, Some(200000));
        // result.usage 는 턴 전체 사용량이라 컨텍스트 양을 덮지 않는다
        assert_eq!(st.status.context_tokens, Some(100));
        assert!(st.items.iter().any(|i| matches!(i, ChatItem::Notice { kind, text, .. } if kind.as_str() == "turn" && text.as_str() == "2100")));
    }

    #[test]
    fn dedupes_replayed_user_message_and_handles_pending() {
        let mut st = ChatState::new();
        st.note_sent("u-1".into(), "고쳐 줘".into(), vec![], false);
        let out = feed(&mut st, json!({"type":"command_lifecycle","command_uuid":"u-1","state":"started"}));
        assert!(matches!(out.patches.last(), Some(ChatPatch::Upsert { item: ChatItem::User { id, text, .. } }) if id.as_str() == "u-1" && text.as_str() == "고쳐 줘"));
        let out = feed(&mut st, json!({"type":"user","uuid":"u-1","parent_tool_use_id":null,"message":{"role":"user","content":"고쳐 줘"}}));
        assert!(out.patches.is_empty(), "에코는 두 번 넣지 않는다");
        // 슬래시 명령은 lifecycle 이 먼저 와도 되돌려 온 에코를 사용자 글로 다시 넣지 않는다
        st.note_sent("u-2".into(), "/model opus".into(), vec![], true);
        feed(&mut st, json!({"type":"command_lifecycle","command_uuid":"u-2","state":"started"}));
        let out = feed(&mut st, json!({"type":"user","uuid":"u-2","parent_tool_use_id":null,"message":{"role":"user","content":"/model opus"}}));
        assert!(out.patches.is_empty());
        // AskUserQuestion 제어 요청은 답을 기다리는 목록에 든다
        let out = feed(&mut st, json!({"type":"control_request","request_id":"req-1","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","tool_use_id":"toolu_q","input":{"questions":[{"question":"A?","options":[{"label":"A"}]}]},"requires_user_interaction":true}}));
        assert_eq!(out.agent.state, Some(AgentState::NeedsAttention));
        assert!(matches!(out.patches.last(), Some(ChatPatch::Pending { requests }) if requests.len() == 1 && requests[0].requires_user_interaction));
        let (req, out) = st.remove_pending("req-1");
        assert_eq!(req.unwrap().tool_name.as_deref(), Some("AskUserQuestion"));
        assert!(matches!(out.patches.last(), Some(ChatPatch::Pending { requests }) if requests.is_empty()));
    }

    #[test]
    fn reads_usage_and_rate_limits() {
        let mut st = ChatState::new();
        st.configure(Some("a@b.c".into()), vec![], None);
        let mut out = Outcome::default();
        st.apply_context_usage(&json!({"totalTokens":30000,"maxTokens":1000000,"percentage":3}), &mut out);
        assert_eq!((st.status.context_tokens, st.status.context_window), (Some(30000), Some(1000000)));
        // maxTokens 는 auto-compact 창 크기다. 이것을 퍼센트 기준으로 쓴다
        st.apply_context_usage(&json!({"totalTokens":136436,"maxTokens":400000,"percentage":34}), &mut out);
        assert_eq!(
            (st.status.context_tokens, st.status.context_window, st.usage.context_size, st.usage.context_pct),
            (Some(136436), Some(400000), Some(400000), Some(34))
        );
        st.apply_usage_body(&json!({"rate_limits":{"five_hour":{"used_percentage":12,"resets_at":100},"seven_day":{"used_percentage":34}}}), &mut out);
        assert_eq!((st.usage.five_hour_pct, st.usage.five_hour_resets, st.usage.seven_day_pct), (Some(12), Some(100), Some(34)));
        // 실제 get_usage 응답: utilization 은 0~100, resets_at 은 ISO 문자열, 초과 사용량은 extra_usage(센트)
        let iso = "2026-12-21T15:00:00Z";
        st.apply_usage_body(
            &json!({"rate_limits":{
                "five_hour":{"utilization":0.4,"resets_at":iso},
                "seven_day":{"utilization":34,"resets_at":iso},
                "extra_usage":{"is_enabled":true,"monthly_limit":210000,"used_credits":26634.0,"currency":"USD"}
            }}),
            &mut out,
        );
        assert_eq!(st.usage.five_hour_pct, Some(0), "0.4% 를 40% 로 부풀리지 않는다");
        assert_eq!(st.usage.five_hour_resets, parse_iso_secs(iso));
        assert_eq!(st.usage.seven_day_pct, Some(34));
        assert_eq!(
            (st.usage.spend_used_cents, st.usage.spend_limit_cents, st.usage.spend_pct, st.usage.spend_period.as_deref()),
            (Some(26634), Some(210000), Some(13), Some("monthly"))
        );
        st.apply_rate_limit_event(&json!({"rate_limit_info":{"rateLimitType":"five_hour","utilization":0.5,"resetsAt":200}}), &mut out);
        assert_eq!((st.usage.five_hour_pct, st.usage.five_hour_resets), (Some(50), Some(200)));
        assert_eq!(st.usage.account.as_deref(), Some("a@b.c"));
    }

    #[test]
    fn slash_output_updates_status_and_shows_notice() {
        let mut st = ChatState::new();
        let out = feed(&mut st, json!({"type":"system","subtype":"local_command_output","uuid":"o1","content":"Set model to `Opus 5.5` and saved"}));
        assert_eq!(st.status.model.as_deref(), Some("Opus 5.5"));
        assert!(out.patches.iter().any(|p| matches!(p, ChatPatch::Upsert { item: ChatItem::Notice { kind, text, .. } } if kind == "command_output" && text.contains("Opus 5.5"))));
        // 평범한 답 글은 슬래시 출력처럼 상태를 바꾸지 않는다
        let mut st = ChatState::new();
        st.status.model = Some("old".into());
        feed(&mut st, json!({"type":"stream_event","parent_tool_use_id":null,"event":{"type":"message_start","message":{"id":"m2","model":"claude-sonnet-5-5","usage":{}}}}));
        feed(&mut st, json!({"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}}));
        feed(&mut st, json!({"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Set model to `Opus 5.5`"}}}));
        feed(&mut st, json!({"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_stop","index":0}}));
        assert_ne!(st.status.model.as_deref(), Some("Opus 5.5"));
    }

    #[test]
    fn applied_settings_win_over_frames_of_running_turn() {
        let mut st = ChatState::new();
        let mut out = Outcome::default();
        st.apply_settings(&json!({"applied":{"model":"claude-haiku-5-5","effort":"medium"}}), &mut out);
        assert_eq!((st.status.model.as_deref(), st.status.effort.as_deref()), (Some("claude-haiku-5-5"), Some("medium")), "첫 글을 보내기 전에도 안다");
        assert_eq!(out.agent.usage.as_ref().and_then(|u| u.effort.as_deref()), Some("medium"));
        // 답하는 중에 바꿨다: 안내 글의 `별칭 (id)` 는 id 로 읽고, 그 턴의 남은 프레임(옛 모델)은 상태를 되돌리지 않는다
        feed(&mut st, json!({"type":"system","subtype":"local_command_output","uuid":"o","content":"Set model to `sonnet (claude-sonnet-5-6)`"}));
        assert_eq!(st.status.model.as_deref(), Some("claude-sonnet-5-6"));
        st.set_model_status("claude-sonnet-5-6".into(), &mut Outcome::default());
        feed(&mut st, json!({"type":"stream_event","parent_tool_use_id":null,"event":{"type":"message_start","message":{"id":"m","model":"claude-haiku-5-5","usage":{}}}}));
        feed(&mut st, json!({"type":"assistant","uuid":"a","parent_tool_use_id":null,"message":{"id":"m","model":"claude-haiku-5-5","content":[{"type":"text","text":"hi"}]}}));
        assert_eq!((st.status.model.as_deref(), st.usage.model_id.as_deref()), (Some("claude-sonnet-5-6"), Some("claude-sonnet-5-6")));
        // 강도를 받지 않는 모델
        st.apply_settings(&json!({"applied":{"model":"m-x","effort":null}}), &mut Outcome::default());
        assert_eq!((st.status.effort.as_deref(), st.usage.effort.as_deref()), (None, None));
        assert!(st.apply_settings(&json!({}), &mut Outcome::default()).is_none());
    }

    #[test]
    fn status_frame_reports_permission_mode() {
        let mut st = ChatState::new();
        let out = feed(&mut st, json!({"type":"system","subtype":"status","status":null,"permissionMode":"plan"}));
        assert_eq!(out.agent.permission_mode.as_deref(), Some("plan"));
    }

    #[test]
    fn effort_and_usage_control_params_use_cli_names() {
        assert_eq!(effort_flag_settings("low")["settings"]["effortLevel"], json!("low"));
        assert_eq!(usage_request_params()["skip_behaviors"], json!(true));
    }

    #[cfg(unix)]
    #[test]
    fn shell_mode_reads_large_output_without_deadlock() {
        let env = BTreeMap::from([("SHELL".to_string(), "/bin/sh".to_string())]);
        let start = Instant::now();
        let (body, code) = run_shell_command("head -c 200000 /dev/zero | tr '\\0' x", None, &env, &[]);
        assert_eq!(code, Some(0));
        assert_eq!(body.len(), 200_000);
        assert!(start.elapsed() < Duration::from_secs(5), "파이프가 찼다고 120초 기다리면 안 된다");
    }

    #[test]
    fn finds_previous_chain_entry_and_transcript() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("s.jsonl");
        std::fs::write(
            &p,
            concat!(
                "{\"type\":\"user\",\"uuid\":\"u1\",\"parentUuid\":null,\"message\":{\"content\":\"first\"}}\n",
                "{\"type\":\"assistant\",\"uuid\":\"a1\",\"parentUuid\":\"u1\",\"message\":{\"id\":\"m\",\"content\":[]}}\n",
                "{\"type\":\"user\",\"uuid\":\"u2\",\"parentUuid\":\"a1\",\"message\":{\"content\":\"second\"}}\n",
                "{\"type\":\"attachment\",\"uuid\":\"q1\",\"parentUuid\":\"u2\",\"attachment\":{\"type\":\"queued_command\",\"source_uuid\":\"sent\"}}\n"
            ),
        )
        .unwrap();
        let spot = |uuid: &str, prev: Option<&str>| Some(ChainSpot { uuid: uuid.into(), prev: prev.map(Into::into) });
        assert_eq!(find_in_chain(&p, "u1"), spot("u1", None));
        assert_eq!(find_in_chain(&p, "u2"), spot("u2", Some("a1")));
        // 끼어든 글은 기록에 남은 uuid 로 바꿔 준다
        assert_eq!(find_in_chain(&p, "sent"), spot("q1", Some("u2")));
        assert_eq!(find_in_chain(&p, "missing"), None);
        // 설정 폴더의 기록 폴더에서 세션 id 로 찾는다
        let config = tempfile::tempdir().unwrap();
        let proj = config.path().join("projects").join("-w");
        std::fs::create_dir_all(&proj).unwrap();
        let t = proj.join("sid-1.jsonl");
        std::fs::write(&t, "").unwrap();
        let env = BTreeMap::from([("CLAUDE_CONFIG_DIR".to_string(), config.path().to_string_lossy().into_owned())]);
        assert_eq!(find_structured_transcript(&env, "sid-1"), Some(t));
        assert_eq!(find_structured_transcript(&env, "no-such"), None);
    }

    #[test]
    fn synthetic_skill_user_message_is_ignored() {
        let mut st = ChatState::new();
        // 스킬 도구가 끼워 넣은 본문은 stream-json 에서 isSynthetic 으로 온다 (기록에서는 isMeta)
        let out = feed(
            &mut st,
            json!({"type":"user","uuid":"u-skill","isSynthetic":true,"message":{"role":"user","content":[{"type":"text","text":"Base directory for this skill: /tmp/x"}]}}),
        );
        assert!(st.items.is_empty());
        assert!(!out.patches.iter().any(|p| matches!(p, ChatPatch::Upsert { item: ChatItem::User { .. } })));
        // 사용자가 보낸 글은 그대로 남는다
        let out = feed(&mut st, json!({"type":"user","uuid":"u-real","message":{"role":"user","content":[{"type":"text","text":"해 줘"}]}}));
        assert!(matches!(out.patches.last(), Some(ChatPatch::Upsert { item: ChatItem::User { text, .. } }) if text == "해 줘"));
    }

    #[test]
    fn title_description_uses_skill_args_and_skips_builtin_commands() {
        assert_eq!(title_description("로그인 오류 고쳐 줘").as_deref(), Some("로그인 오류 고쳐 줘"));
        assert_eq!(title_description("/clear"), None);
        assert_eq!(title_description("/model opus"), None);
        assert_eq!(title_description("/thuminal:new-work 새 기능 추가").as_deref(), Some("새 기능 추가"));
        assert_eq!(title_description("/thuminal:new-work").as_deref(), Some("new-work"));
        assert_eq!(title_description("   "), None);
    }

    #[test]
    fn snapshot_resyncs_by_version() {
        let mut st = ChatState::new();
        st.put_item(ChatItem::Assistant { id: "a1".into(), at: 0, text: "hi".into(), output_tokens: None }, &mut Outcome::default());
        st.seq = 3;
        let token = st.transcript_token(SessionId(5));
        let c = st.snapshot(SessionId(5), Some((token.as_str(), 3, "3")), 400);
        assert!(!c.reset && c.items.is_empty() && c.structured && c.seq == 3);
        let c = st.snapshot(SessionId(5), Some((token.as_str(), 2, "2")), 400);
        assert!(c.reset && c.items.len() == 1 && c.pending.is_empty());
        let c = st.snapshot(SessionId(5), Some((token.as_str(), 3, "3")), 1);
        assert!(!c.reset && c.seq == 3);
    }
}
