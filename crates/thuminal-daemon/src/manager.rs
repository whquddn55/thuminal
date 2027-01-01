//! 세션 목록을 들고, 요청을 세션 actor 에 나눠 준다.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use thuminal_engine::EngineFactory;
use thuminal_protocol::{
    AgentInfo, AgentSettings, AgentState, ChatControlOp, ClaudeProfile, CreateSession, ErrorBody, ErrorCode, Event, KeyStep, ScreenFormat, SessionId,
    SessionInfo, SessionState, SnapshotFormat, TEAM_LEADER_LABEL, TEAM_PANE_LABEL, TerminalColors, valid_profile_alias, valid_profile_name,
};
use thuminal_pty::{PtySystem, SpawnSpec};
use tokio::sync::{broadcast, oneshot};
use tracing::{info, warn};

use crate::session::{self, Cmd, ConnId, Outbox, Restore, SessionHandle, StructuredRestore, now_ms};
use crate::shell::ShellIntegration;

/// 데몬 환경에서 셸로 물려주지 않을 변수 앞머리.
/// 데몬을 띄운 터미널(예: Orca 안의 셸, tmux)의 정보가 새 세션에 새지 않게 한다.
const SCRUBBED_ENV_PREFIXES: &[&str] = &["ORCA_", "THUMINAL_", "CLAUDE_CODE_", "CLAUDECODE", "TMUX"];

/// Linux AppImage 가 앱을 켜며 넣는 것. zsh 는 `ARGV0` 이 있으면 부르는 명령마다 이름을 그것으로 바꾼다
const APPIMAGE_ENV: &[&str] = &["APPDIR", "APPIMAGE", "APPIMAGE_EXTRACT_AND_RUN", "ARGV0", "GTK_THEME", "OWD"];

/// AppImage 는 앱 묶음 안을 가리키는 변수(`PYTHONHOME` · `LD_LIBRARY_PATH` · `PATH` …)도 남긴다. 그대로 물려주면 터미널에서
/// python 이 뜨지 않고 다른 프로그램이 묶음의 라이브러리를 쓴다. 묶음 안 경로만 덜어 낸다. (바꿀 것, 지울 이름)
pub(crate) fn without_appimage(vars: &BTreeMap<String, String>) -> (BTreeMap<String, String>, Vec<String>) {
    let (mut env, mut remove) = (BTreeMap::new(), Vec::new());
    let Some(dir) = vars.get("APPDIR").map(|d| d.trim_end_matches('/')).filter(|d| !d.is_empty()) else { return (env, remove) };
    let inside = |p: &str| p.strip_prefix(dir).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
    for (k, v) in vars {
        if APPIMAGE_ENV.contains(&k.as_str()) {
            remove.push(k.clone());
        } else if v.split(':').any(inside) {
            let kept: Vec<&str> = v.split(':').filter(|p| !p.is_empty() && !inside(p)).collect();
            if kept.is_empty() {
                remove.push(k.clone());
            } else {
                env.insert(k.clone(), kept.join(":"));
            }
        }
    }
    (env, remove)
}

/// `SendKeys` 의 한 걸음이 기다릴 수 있는 가장 긴 때
const KEY_WAIT_MAX_MS: u32 = 2_000;

/// 훅 알림 하나 (`Request::ReportAgent` 의 필드)
#[derive(Debug, Clone, Default)]
pub struct AgentReport {
    pub kind: String,
    pub profile: Option<String>,
    pub event: String,
    pub agent_session_id: Option<String>,
    pub transcript: Option<String>,
    pub prompt: Option<String>,
    pub last_assistant_message: Option<String>,
    pub tool_name: Option<String>,
    pub notification_type: Option<String>,
    pub source: Option<String>,
    pub model: Option<String>,
    pub cwd: Option<String>,
    pub agent_id: Option<String>,
    pub pid: Option<u32>,
    pub background: Option<Vec<thuminal_protocol::BackgroundTask>>,
}

/// 세션 셸에서 돌고 있는 claude 프로세스 (`Manager::claims_report`)
#[derive(Debug, Clone, Copy)]
struct ClaudeProc {
    pid: u32,
    /// SessionStart 를 보냈다. 그 전에는 폴더를 믿는지 묻는 창 등이 떠 있을 수 있다
    started: bool,
    since: u64,
}

/// 에이전트가 막 떠서 아무것도 하지 않은 상태
fn new_agent(kind: &str, profile: Option<String>, now: u64) -> AgentInfo {
    AgentInfo {
        kind: kind.into(),
        profile,
        session_id: None,
        transcript: None,
        state: AgentState::Idle,
        updated_at: now,
        prompt: None,
        last_assistant_message: None,
        tool_name: None,
        model: None,
        turn_ended_at: None,
        cwd: None,
        interrupted: false,
        image_count: 0,
        draft_images: 0,
        background_tasks: 0,
        background: Vec::new(),
        asking_agent: None,
        tool_count: 0,
        tool_failed_at: None,
        usage: None,
        compacting_since: None,
        permission_mode: None,
    }
}

/// 아직 시작하지 않은 claude 가 묻는 창을 띄웠다고 데몬이 만들어 둔 상태인지 (`check_claudes`)
fn is_launch_prompt(a: &AgentInfo) -> bool {
    a.kind == "claude" && a.session_id.is_none() && a.state == AgentState::NeedsAttention
}

/// 앞 데몬이 지난 턴을 알고 있었는지. 0.4.2 까지는 다시 시작하면 턴이 끝난 때를 잊었다. 그때 안 읽음이 아니던 옛 답이
/// 기록에서 되살아나며 새로 안 읽음이 되지 않게 가른다
fn knew_turn(old: &SessionInfo) -> bool {
    old.agent.as_ref().is_some_and(|a| a.turn_ended_at.is_some() || !matches!(a.state, AgentState::Idle))
}

/// 껐다 켠 대화에 지난 턴이 어떻게 끝났는지 되살린다. 바뀐 때도 그 턴이 끝난 때로 둔다 (방금 일한 것처럼 보이지 않게)
pub(crate) fn resume_turn(a: &mut AgentInfo, turn: &crate::last_turn::LastTurn) {
    use crate::last_turn::End;
    use thuminal_protocol::{AGENT_TEXT_MAX, clip_text};
    a.state = if turn.end == End::Failed { AgentState::Failed } else { AgentState::Idle };
    a.interrupted = turn.end == End::Interrupted;
    a.turn_ended_at = Some(turn.at);
    a.updated_at = turn.at;
    a.last_assistant_message = turn.said.as_deref().and_then(|s| clip_text(s, AGENT_TEXT_MAX));
    a.prompt = turn.prompt.as_deref().and_then(|s| clip_text(s, AGENT_TEXT_MAX));
}

/// Antigravity CLI 에이전트 종류 (`AgentInfo.kind`). 기록 모양 · 이어 붙이기가 claude 와 다르다 (`agy.rs`)
pub(crate) const AGY: &str = "agy";

/// 묻는 도구: 이 도구의 PreToolUse 는 사용자 답을 기다리는 것이다 (Orca `isAskUserQuestionTool` 과 같다)
pub(crate) fn is_question_tool(name: &str) -> bool {
    let n: String = name.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase();
    n == "askuserquestion" || n == "requestuserinput"
}

/// 멈춘 뒤 이 안에 오는 도구 훅은 지난 턴의 늦은 알림으로 본다 (Orca `INTERRUPTED_DONE_LATE_WORKING_SUPPRESSION_MS`)
const LATE_TOOL_HOOK_AFTER_INTERRUPT_MS: u64 = 15_000;

/// 훅 알림 하나로 에이전트 정보를 바꾼다. 상태 규칙은 Orca 의 claude 훅 처리를 따른다
/// (`src/shared/agent-hook-listener/providers/claude-events.ts`, `compatible-lifecycle-events.ts`):
/// - UserPromptSubmit, PostToolUse, PostToolUseFailure, PreToolUse → 일하는 중 (묻는 도구의 PreToolUse 는 부름)
/// - PermissionRequest → 부름
/// - Notification: `permission_prompt`/`elicitation_dialog` 면 부름, `idle_prompt` 면 기다림, 그 밖은 그대로
/// - Stop → 기다림, StopFailure → 실패. 둘 다 턴 끝난 때를 남긴다. SessionStart(compact 말고) → 기다림, 지난 턴 글을 비운다
/// - PreToolUse 마다 도구 수를 하나 더하고, PostToolUseFailure 는 실패한 때를 남긴다 (새 세션이면 둘 다 지운다)
/// - PreCompact → 요약 중 표시 (상태는 그대로). Notification 말고 다음 훅이 오면 지운다
/// - SessionEnd → 에이전트 없음. 모르는 훅 → 상태는 그대로 두고 세션 id 만 받는다
/// - agy 는 claude 훅 이름으로 바꿔 알린다 (`thuminal agent report --kind agy`). PreToolUse 훅을 걸지 않아(권한 묻기에 끼어든다)
///   도구 수는 PostToolUse 마다 센다
/// - 데몬이 멈춤(Esc · ⌃C)을 알아챈 뒤 15초 안에 온 도구 훅은 지난 턴의 늦은 알림으로 보고 버린다 (`interrupt.rs`)
/// - 서브에이전트가 보낸 훅(`agent_id`)은 턴의 상태를 바꾸지 않는다: 백그라운드 서브에이전트는 본체가 답을 끝낸 뒤에도 도구를 쓴다.
///   서브에이전트가 허락을 물으면 부름이고, 그 서브에이전트가 다시 일하면 푼다. 그사이 본체가 답을 끝내도 부름은 남는다
/// - Stop 의 백그라운드 작업 목록을 남긴다. 그 작업이 끝나 저절로 온 UserPromptSubmit 은 사용자가 시킨 말이 아니다
pub fn next_agent(prev: Option<AgentInfo>, r: AgentReport, now: u64) -> Option<AgentInfo> {
    use thuminal_protocol::{AGENT_TEXT_MAX, clip_text};
    if r.event == "SessionEnd" {
        return None;
    }
    let mut a = prev.unwrap_or_else(|| new_agent(&r.kind, r.profile.clone(), now));
    let sub = r.agent_id.filter(|s| !s.is_empty());
    a.kind = r.kind;
    a.profile = r.profile;
    if r.agent_session_id.is_some() {
        a.session_id = r.agent_session_id;
    }
    if r.transcript.is_some() {
        // 새 기록(/clear 등)이면 그림도 새로 센다 (데몬이 1초 안에 다시 센다)
        if r.transcript != a.transcript {
            a.image_count = 0;
            a.draft_images = 0;
        }
        a.transcript = r.transcript;
    }
    // 서브에이전트는 다른 폴더에서 돌기도 한다. 되살릴 폴더는 본체 것이다
    if r.cwd.is_some() && sub.is_none() {
        a.cwd = r.cwd;
    }
    let tool = r.tool_name.filter(|t| !t.is_empty());
    // 멈춘 뒤 늦게 도착한 도구 훅이 다시 "일하는 중" 으로 돌리지 않게 한다 (Orca 와 같다: 15초)
    let late_after_interrupt = a.interrupted
        && a.state == AgentState::Idle
        && a.turn_ended_at.is_some_and(|t| now.saturating_sub(t) < LATE_TOOL_HOOK_AFTER_INTERRUPT_MS);
    if late_after_interrupt && matches!(r.event.as_str(), "PreToolUse" | "PostToolUse" | "PostToolUseFailure") {
        return Some(a);
    }
    if let Some(sub) = sub {
        subagent_hook(&mut a, sub, &r.event, tool, now);
        return Some(a);
    }
    if matches!(r.event.as_str(), "SessionStart" | "UserPromptSubmit" | "Stop" | "StopFailure") && r.source.as_deref() != Some("compact") {
        a.interrupted = false;
    }
    if let Some(tasks) = r.background {
        a.background_tasks = tasks.len() as u32;
        a.background = tasks;
    }
    // 요약은 PreCompact 에서 PostCompact 까지다. 멈춰서 PostCompact 가 오지 않아도 다음 훅이 오면 끝난 것으로 본다
    if r.event == "PreCompact" {
        a.compacting_since = Some(now);
    } else if r.event != "Notification" {
        a.compacting_since = None;
    }
    let state = match r.event.as_str() {
        "SessionStart" if r.source.as_deref() == Some("compact") => None,
        "SessionStart" => {
            a.prompt = None;
            a.background_tasks = 0;
            a.background.clear();
            a.asking_agent = None;
            a.last_assistant_message = None;
            a.tool_name = None;
            a.turn_ended_at = None;
            a.tool_count = 0;
            a.tool_failed_at = None;
            if r.model.is_some() {
                a.model = r.model;
            }
            Some(AgentState::Idle)
        }
        "UserPromptSubmit" => {
            let typed = r.prompt.as_deref().filter(|p| !crate::last_turn::is_not_typed(p));
            if let Some(p) = typed.and_then(|p| clip_text(p, AGENT_TEXT_MAX)) {
                a.prompt = Some(p);
            }
            a.last_assistant_message = None;
            a.turn_ended_at = None;
            // 저절로 이어진 턴이면 다른 서브에이전트가 묻던 창은 그대로 떠 있다
            if a.asking_agent.is_some() && typed.is_none() && r.prompt.is_some() {
                None
            } else {
                a.asking_agent = None;
                a.tool_name = None;
                Some(AgentState::Working)
            }
        }
        "PreToolUse" => {
            let asks = tool.as_deref().is_some_and(is_question_tool);
            a.tool_count = a.tool_count.saturating_add(1);
            if asks {
                a.asking_agent = None;
            }
            // 서브에이전트가 묻는 창은 본체가 다른 도구를 써도 떠 있다
            if a.asking_agent.is_some() {
                None
            } else {
                a.tool_name = tool.or(a.tool_name.take());
                Some(if asks { AgentState::NeedsAttention } else { AgentState::Working })
            }
        }
        "PostToolUse" | "PostToolUseFailure" => {
            if a.kind == AGY {
                a.tool_count = a.tool_count.saturating_add(1);
            }
            if r.event == "PostToolUseFailure" {
                a.tool_failed_at = Some(now);
            }
            if a.asking_agent.is_some() {
                None
            } else {
                a.tool_name = tool.or(a.tool_name.take());
                Some(AgentState::Working)
            }
        }
        "PermissionRequest" => {
            a.asking_agent = None;
            a.tool_name = tool.or(a.tool_name.take());
            Some(AgentState::NeedsAttention)
        }
        "Notification" => match r.notification_type.as_deref() {
            Some("permission_prompt" | "elicitation_dialog") => Some(AgentState::NeedsAttention),
            // 쉬고 있다는 알림이 실패 표시나 서브에이전트가 묻는 것을 지우지 않게 한다
            Some("idle_prompt") => (a.state != AgentState::Failed && a.asking_agent.is_none()).then_some(AgentState::Idle),
            _ => None,
        },
        "Stop" | "StopFailure" => {
            if let Some(m) = r.last_assistant_message.as_deref().and_then(|m| clip_text(m, AGENT_TEXT_MAX)) {
                a.last_assistant_message = Some(m);
            }
            a.turn_ended_at = Some(now);
            if a.asking_agent.is_some() {
                None
            } else {
                a.tool_name = None;
                Some(if r.event == "StopFailure" { AgentState::Failed } else { AgentState::Idle })
            }
        }
        _ => None,
    };
    if let Some(s) = state {
        set_state(&mut a, s, now);
    }
    Some(a)
}

fn set_state(a: &mut AgentInfo, state: AgentState, now: u64) {
    if a.state != state {
        a.state = state;
        a.updated_at = now;
    }
}

/// 서브에이전트 `sub` 가 보낸 훅 (규칙은 [`next_agent`])
fn subagent_hook(a: &mut AgentInfo, sub: String, event: &str, tool: Option<String>, now: u64) {
    match event {
        "PreToolUse" => a.tool_count = a.tool_count.saturating_add(1),
        "PostToolUseFailure" => a.tool_failed_at = Some(now),
        "PermissionRequest" | "PostToolUse" | "SubagentStop" => {}
        _ => return,
    }
    if event == "PermissionRequest" || (event == "PreToolUse" && tool.as_deref().is_some_and(is_question_tool)) {
        a.tool_name = tool;
        a.asking_agent = Some(sub);
        return set_state(a, AgentState::NeedsAttention, now);
    }
    match a.state {
        // 허락을 받았거나(다시 도구를 쓴다) 거절당하고 끝났다. 누가 물었는지 모르는 부름은 턴이 끝났으면 서브에이전트의 것이다
        AgentState::NeedsAttention if a.asking_agent.as_deref() == Some(sub.as_str()) || (a.asking_agent.is_none() && a.turn_ended_at.is_some()) => {
            answered(a, now);
        }
        // 본체가 기다리는(백그라운드가 아닌) 서브에이전트가 지금 쓰는 도구
        AgentState::Working if event != "SubagentStop" => a.tool_name = tool.or(a.tool_name.take()),
        _ => {}
    }
}

/// 묻던 것에 답했다. 본체의 턴이 끝나 있었으면(백그라운드 서브에이전트가 물었다) 쉬는 중으로, 아니면 다시 일하는 중으로 돌린다
pub(crate) fn answered(a: &mut AgentInfo, now: u64) {
    a.asking_agent = None;
    a.tool_name = None;
    set_state(a, if a.turn_ended_at.is_some() { AgentState::Idle } else { AgentState::Working }, now);
}

/// 되살린 셸에 칠 에이전트 이어 붙이기 명령. claude 는 `claude --resume <id>` (프로파일이면 별칭 명령 `<alias> --resume <id>`),
/// agy 는 `agy --conversation <id>`
fn resume_input(a: &AgentInfo, profiles: &[ClaudeProfile]) -> Option<Vec<u8>> {
    let program = match a.kind.as_str() {
        "claude" => {
            let profile = a.profile.as_deref().filter(|p| valid_profile_name(*p)).and_then(|name| profiles.iter().find(|p| p.name.as_str() == name));
            match profile {
                Some(p) if valid_profile_alias(&p.alias) => format!("{} --resume", p.alias),
                _ => "claude --resume".to_string(),
            }
        }
        AGY => "agy --conversation".to_string(),
        _ => return None,
    };
    // 메시지를 한 번도 보내지 않은 claude 는 기록 파일이 없어 이어 붙일 수 없다 ("No conversation found")
    if a.transcript.as_deref().is_some_and(|t| !Path::new(t).exists()) {
        return None;
    }
    let sid = a.session_id.as_ref().filter(|sid| !sid.is_empty() && sid.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))?;
    // claude 는 이어 붙이면 기본 모델 · 강도로 돌아간다. 그 대화가 쓰던 것을 이어 준다 (프로파일의 모델은 실행기가 환경으로 정한다)
    let mut keep = String::new();
    if let Some(u) = a.usage.as_ref().filter(|_| a.kind == "claude" && a.profile.is_none()) {
        let word = |s: &str| s.chars().all(|c| c.is_ascii_alphanumeric() || "-_.[]".contains(c));
        // `claude-opus-5-5[1m]` 의 괄호를 셸이 파일 이름 무늬로 읽지 않게 따옴표로 싼다
        if let Some(m) = u.model_id.as_deref().filter(|m| m.starts_with("claude-") && word(m)) {
            keep.push_str(&format!(" --model '{m}'"));
        }
        if let Some(e) = u.effort.as_deref().filter(|e| !e.is_empty() && word(e)) {
            keep.push_str(&format!(" --effort {e}"));
        }
    }
    Some(format!("{program} {sid}{keep}\r").into_bytes())
}

/// 셸 입력 한 줄을 낱말로 나눈다. 셸 문법(파이프 · 리다이렉트 · 치환 …)이 있으면 None (사용자가 원하는 것은 셸이다)
fn claude_shell_words(line: &str) -> Option<Vec<String>> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.contains(['\n', '|', ';', '&', '<', '>', '`', '$', '(', ')', '{', '}', '*', '?', '#']) {
        return None;
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut word = false;
    let mut chars = trimmed.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                word = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(x) => cur.push(x),
                        None => return None,
                    }
                }
            }
            '"' => {
                word = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(x) => cur.push(x),
                            None => return None,
                        },
                        Some(x) => cur.push(x),
                        None => return None,
                    }
                }
            }
            '\\' => {
                word = true;
                match chars.next() {
                    Some(x) => cur.push(x),
                    None => return None,
                }
            }
            c if c.is_whitespace() => {
                if word {
                    out.push(std::mem::take(&mut cur));
                    word = false;
                }
            }
            other => {
                word = true;
                cur.push(other);
            }
        }
    }
    if word {
        out.push(cur);
    }
    if out.is_empty() { None } else { Some(out) }
}

/// claude 명령 인자에서 구조화 세션이 직접 다루는 것(`--resume` · `--fork-session` · `--session-id` · `--effort`)을 뺀 나머지
#[derive(Debug, Default, Clone)]
struct ExtraClaudeArgs {
    resume: Option<String>,
    resume_at: Option<String>,
    fork: bool,
    session_id: Option<String>,
    rest: Vec<String>,
    effort: Option<String>,
}

/// claude 명령에서 처음 띄울 때 한 번만 뜻이 있는 인자(어느 대화를 열지)를 뺀다. 되살릴 때는 기록된 대화 id 로 `--resume` 하므로
/// 남겨 두면 다른 대화를 열거나(`--continue`) 다시 뜰 때마다 또 갈라진다(`--fork-session`)
pub(crate) fn without_conversation_args(command: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut it = command.iter().peekable();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-c" | "--continue" | "--fork-session" => {}
            "-r" | "--resume" | "--resume-session-at" | "--session-id" => {
                it.next_if(|v| !v.starts_with('-'));
            }
            _ if ["--resume=", "--resume-session-at=", "--session-id="].iter().any(|p| a.starts_with(p)) => {}
            _ => out.push(a.clone()),
        }
    }
    out
}

/// 명령에서 값 하나를 받는 인자를 바꾼다. None 이면 뺀다
pub(crate) fn set_arg(command: &mut Vec<String>, name: &str, value: Option<&str>) {
    let mut out = Vec::new();
    let mut it = std::mem::take(command).into_iter();
    while let Some(a) = it.next() {
        if a == name {
            it.next();
        } else if !a.strip_prefix(name).is_some_and(|r| r.starts_with('=')) {
            out.push(a);
        }
    }
    if let Some(v) = value {
        out.extend([name.to_string(), v.to_string()]);
    }
    *command = out;
}

/// 대화를 여는 명령이 아닌 claude 하위 명령 (`claude --help`, 2.1.358)
const CLAUDE_SUBCOMMANDS: &[&str] = &[
    "accept-program", "agents", "attach", "auth", "auto-mode", "doctor", "gateway", "import", "install", "kill", "logs", "mcp", "plugin", "plugins", "purge", "respawn", "rm",
    "setup-token", "stop", "ultrareview", "update", "upgrade",
];
/// 터미널에서만 뜻이 있는 인자: 한 번 찍고 끝나거나, 고르는 창 · 다른 화면을 띄운다
const CLAUDE_TERMINAL_FLAGS: &[&str] = &[
    "-p", "--print", "-h", "--help", "-v", "--version", "--bg", "--background", "--cloud", "--desktop", "--teleport", "--remote-control", "--tmux", "--ide", "--from-pr", "--input-format",
    "--output-format",
];
/// 값을 받지 않는 인자. 이 뒤의 낱말은 시킨 말이다
const CLAUDE_SWITCHES: &[&str] = &[
    "-c", "--continue", "--fork-session", "--dangerously-skip-permissions", "--allow-dangerously-skip-permissions", "--verbose", "--chrome", "--no-chrome", "--brief", "--bare", "--safe-mode",
    "--restricted", "--strict-mcp-config", "--disable-slash-commands",
];

/// claude 인자(프로그램 이름 뒤)를 구조화 대화로 띄울 수 있으면 (시킨 말을 뺀 인자, 시킨 말). 터미널에서 띄워야 하면 None.
/// stream-json 입력에서는 claude 가 인자로 준 시킨 말을 읽지 않으므로 떼어 내 첫 메시지로 보낸다
fn structured_args(args: &[String]) -> Option<(Vec<String>, Option<String>)> {
    if args.first().is_some_and(|a| CLAUDE_SUBCOMMANDS.contains(&a.as_str())) {
        return None;
    }
    for (i, a) in args.iter().enumerate() {
        if CLAUDE_TERMINAL_FLAGS.contains(&a.split('=').next().unwrap_or(a)) {
            return None;
        }
        // 값 없는 `-r` 은 지난 대화를 고르는 창이다
        if matches!(a.as_str(), "-r" | "--resume") && args.get(i + 1).is_none_or(|v| v.starts_with('-')) {
            return None;
        }
    }
    let mut rest = args.to_vec();
    let Some(last) = rest.last().filter(|l| !l.is_empty() && !l.starts_with('-')).cloned() else { return Some((rest, None)) };
    let prev = rest.len().checked_sub(2).and_then(|i| rest.get(i));
    // `--add-dir a b` 처럼 값을 여럿 받는 인자가 있어, 앞이 값인지 모르면 시킨 말로 보지 않는다
    let values = rest.iter().any(|a| matches!(a.split('=').next(), Some("--add-dir" | "--allowedTools" | "--allowed-tools" | "--disallowedTools" | "--disallowed-tools" | "--mcp-config" | "--tools" | "--betas" | "--file")));
    let is_prompt = match prev {
        None => true,
        Some(p) if p == "--" => true,
        Some(p) if p.starts_with('-') => p.contains('=') || CLAUDE_SWITCHES.contains(&p.as_str()),
        Some(_) => !values,
    };
    if !is_prompt {
        return Some((rest, None));
    }
    rest.pop();
    if rest.last().is_some_and(|a| a == "--") {
        rest.pop();
    }
    Some((rest, Some(last)))
}

/// 구조화 세션의 claude 를 다시 띄울 때 이어 줄 인자: 세션 명령에서 프로그램 이름과 대화를 고르는 인자를 뺀 것
pub(crate) fn session_args(command: &[String]) -> Vec<String> {
    parse_claude_args(&without_conversation_args(command.get(1..).unwrap_or_default())).rest
}

fn parse_claude_args(args: &[String]) -> ExtraClaudeArgs {
    let mut out = ExtraClaudeArgs::default();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        let take = |i: &mut usize| -> Option<String> {
            *i += 1;
            args.get(*i).cloned()
        };
        if a == "--resume" || a == "-r" {
            if let Some(v) = take(&mut i) {
                out.resume = Some(v);
            }
        } else if let Some(v) = a.strip_prefix("--resume=") {
            out.resume = Some(v.to_string());
        } else if a == "--resume-session-at" {
            if let Some(v) = take(&mut i) {
                out.resume_at = Some(v);
            }
        } else if let Some(v) = a.strip_prefix("--resume-session-at=") {
            out.resume_at = Some(v.to_string());
        } else if a == "--fork-session" {
            out.fork = true;
        } else if a == "--session-id" {
            if let Some(v) = take(&mut i) {
                out.session_id = Some(v);
            }
        } else if let Some(v) = a.strip_prefix("--session-id=") {
            out.session_id = Some(v.to_string());
        } else if a == "--effort" {
            if let Some(v) = take(&mut i) {
                out.effort = Some(v.clone());
                out.rest.push(a.clone());
                out.rest.push(v);
            }
        } else if let Some(v) = a.strip_prefix("--effort=") {
            out.effort = Some(v.to_string());
            out.rest.push(a.clone());
        } else {
            out.rest.push(a.clone());
        }
        i += 1;
    }
    out
}

fn find_effort_arg(args: &[String]) -> Option<String> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--effort" {
            if let Some(v) = args.get(i + 1) {
                return Some(v.clone());
            }
        } else if let Some(v) = args[i].strip_prefix("--effort=") {
            return Some(v.to_string());
        }
        i += 1;
    }
    None
}

/// claude 프로세스가 환경 변수로 받은 것과 같은 프로파일 설정에서 사용할 계정
fn account_of(home: &Path, env: &BTreeMap<String, String>, has_usage_url: bool) -> Option<String> {
    crate::structured::account_from_files(home, env, has_usage_url)
}

pub struct Manager {
    sessions: Mutex<BTreeMap<SessionId, SessionHandle>>,
    next_id: AtomicU64,
    engine: Arc<dyn EngineFactory>,
    pty: Arc<dyn PtySystem>,
    pub events: broadcast::Sender<Event>,
    socket: PathBuf,
    shell: ShellIntegration,
    /// 모든 세션 엔진의 기본색 (`terminal-colors.json`)
    colors: Mutex<Option<TerminalColors>>,
    colors_file: PathBuf,
    /// 에이전트 대화 기록에서 찾은 붙인 그림 (세션마다)
    images: crate::images::Images,
    /// 대화 기록이 자랐는지 볼 때 견주는 지난 (기록 경로, 크기) (세션마다, `check_chats`)
    chat_sizes: Mutex<BTreeMap<SessionId, (String, u64)>>,
    /// 요약(compact)을 시작한 때의 기록 크기 (세션마다). 요약이 끝나면 claude 가 그 뒤에 명령 줄을 쓴다 (`check_chats`)
    compact_marks: Mutex<BTreeMap<SessionId, u64>>,
    /// 대화 보기 입력창에 쓰다 만 글 (세션마다, `chat-drafts.json`). 데몬이 다시 뜨면 되살린 세션 번호로 옮긴다
    drafts: Mutex<BTreeMap<SessionId, thuminal_protocol::ChatDraft>>,
    drafts_file: PathBuf,
    /// 저장소마다 하나씩 있는 티켓 보드 (`tickets.sqlite`)
    tickets: crate::tickets::Tickets,
    /// 데몬 데이터 폴더 (구조화 세션의 사용량 캐시 · 프로파일)
    home: PathBuf,
    /// 구조화 세션에 `SendText`(CLI `term send` 같은 키 입력)로 들어온 글을 줄 단위로 모아 보낸다 (세션마다)
    line_inputs: Mutex<BTreeMap<SessionId, String>>,
    /// `SendKeys` 를 세션마다 한 번에 하나씩 넣는 차례 (여러 화면이 보낸 키가 섞이지 않게)
    typing: Mutex<BTreeMap<SessionId, Arc<tokio::sync::Mutex<()>>>>,
    /// 티켓 상태에 맞춰 워크트리 그룹을 옮긴다
    workspace: Arc<thuminal_workspace::Workspace>,
    /// 세션마다 돌고 있는 claude 프로세스 (훅과 실행기가 번호를 알려 준다)
    claudes: Mutex<BTreeMap<SessionId, ClaudeProc>>,
    /// 데몬을 다시 시작하며 이어 붙인 세션 가운데 아직 SessionStart 가 오지 않은 것. 안 읽은 답을 안 읽은 채로 잇는다
    resuming: Mutex<std::collections::BTreeSet<SessionId>>,
}

fn not_found(id: SessionId) -> ErrorBody {
    ErrorBody { code: ErrorCode::NotFound, message: format!("세션을 찾지 못했어요: {id}") }
}

fn internal(msg: impl ToString) -> ErrorBody {
    ErrorBody { code: ErrorCode::Internal, message: msg.to_string() }
}

impl Manager {
    pub fn new(engine: Arc<dyn EngineFactory>, pty: Arc<dyn PtySystem>, socket: PathBuf, shell: ShellIntegration, home: &Path, workspace: Arc<thuminal_workspace::Workspace>) -> Self {
        let colors_file = home.join("terminal-colors.json");
        let colors = std::fs::read(&colors_file).ok().and_then(|b| serde_json::from_slice(&b).ok());
        let drafts_file = home.join("chat-drafts.json");
        // 지난번 데몬의 세션 번호로 들고 있다. `restore` 가 새 번호로 옮기고, 되살리지 않은 세션 것은 버린다
        let drafts = std::fs::read(&drafts_file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Self {
            sessions: Mutex::new(BTreeMap::new()),
            next_id: AtomicU64::new(1),
            engine,
            pty,
            events: broadcast::channel(1024).0,
            socket,
            shell,
            colors: Mutex::new(colors),
            colors_file,
            images: Default::default(),
            chat_sizes: Default::default(),
            compact_marks: Default::default(),
            drafts: Mutex::new(drafts),
            drafts_file,
            tickets: crate::tickets::Tickets::open(&home.join("tickets.sqlite")).expect("tickets.sqlite 를 열지 못했어요"),
            home: home.to_path_buf(),
            line_inputs: Mutex::new(BTreeMap::new()),
            typing: Mutex::new(BTreeMap::new()),
            workspace,
            claudes: Default::default(),
            resuming: Default::default(),
        }
    }

    // ---- 저장소 티켓 보드 ----

    /// 티켓 연결·상태가 바뀌었다. 워크트리를 상태 그룹으로 옮기고 사이드바에 알린다
    pub fn sync_ticket_groups(&self, repo: &str) {
        if let Ok(assign) = self.tickets.worktree_status(repo) {
            if self.workspace.sync_ticket_groups(repo, &assign).is_ok() {
                let _ = self.events.send(Event::WorkspaceChanged);
            }
        }
    }

    pub fn ticket(&self, op: thuminal_protocol::TicketOp) -> Result<thuminal_protocol::Response, ErrorBody> {
        use thuminal_protocol::{Response, TicketOp};
        let changed = |repo: &str| {
            let _ = self.events.send(Event::TicketsChanged { repo: repo.to_string() });
        };
        match op {
            TicketOp::Board { repo, repo_path } => self.tickets.board(&repo, &repo_path).map(|board| Response::TicketBoard { board }),
            TicketOp::Ticket { key } => self.tickets.ticket(&key).map(|detail| Response::Ticket { detail }),
            TicketOp::Create { repo, repo_path, title, body, kind, status, priority, due } => {
                let out = self.tickets.create(&repo, &repo_path, &title, &body, kind.as_deref(), status.as_deref(), priority, due)?;
                changed(&repo);
                Ok(Response::Ticket { detail: out })
            }
            TicketOp::Update { key, title, body, kind, priority, due, expect_updated_at } => {
                let out = self.tickets.update(&key, &title, &body, &kind, priority, due, expect_updated_at.as_deref())?;
                changed(&out.ticket.repo);
                Ok(Response::Ticket { detail: out })
            }
            TicketOp::Move { key, status, expect_updated_at } => {
                let out = self.tickets.move_ticket(&key, &status, expect_updated_at.as_deref())?;
                self.sync_ticket_groups(&out.ticket.repo);
                changed(&out.ticket.repo);
                Ok(Response::Ticket { detail: out })
            }
            TicketOp::Comment { key, body } => {
                let out = self.tickets.comment(&key, &body)?;
                changed(&out.ticket.repo);
                Ok(Response::Ticket { detail: out })
            }
            TicketOp::LinkWorktree { key, path, repo } => {
                let out = self.tickets.link_worktree(&key, &path, &repo)?;
                self.sync_ticket_groups(&out.ticket.repo);
                changed(&out.ticket.repo);
                Ok(Response::Ticket { detail: out })
            }
            TicketOp::UnlinkWorktree { key, path } => {
                let out = self.tickets.unlink_worktree(&key, &path)?;
                self.sync_ticket_groups(&out.ticket.repo);
                changed(&out.ticket.repo);
                Ok(Response::Ticket { detail: out })
            }
            TicketOp::Delete { key } => {
                let repo = self.tickets.ticket(&key)?.ticket.repo;
                self.tickets.delete(&key)?;
                self.sync_ticket_groups(&repo);
                changed(&repo);
                Ok(Response::Ok)
            }
        }
    }

    // ---- 대화 보기의 쓰다 만 글 ----

    pub fn chat_draft(&self, id: SessionId) -> Result<thuminal_protocol::ChatDraft, ErrorBody> {
        self.handle(id)?;
        Ok(self.drafts.lock().unwrap().get(&id).cloned().unwrap_or_default())
    }

    /// 쓰다 만 글을 바꾼다. 들고 있는 것보다 옛것이면 들고 있는 것을 돌려준다 (두 기기에서 쓰면 나중에 고친 쪽이 이긴다)
    pub fn set_chat_draft(&self, id: SessionId, draft: thuminal_protocol::ChatDraft) -> Result<thuminal_protocol::ChatDraft, ErrorBody> {
        self.handle(id)?;
        let mut all = self.drafts.lock().unwrap();
        if let Some(cur) = all.get(&id)
            && cur.updated_at > draft.updated_at
        {
            return Ok(cur.clone());
        }
        let same = all.get(&id).is_some_and(|c| c.text == draft.text && c.images == draft.images);
        if draft.text.is_empty() && draft.images.is_empty() {
            all.remove(&id);
        } else {
            all.insert(id, draft.clone());
        }
        self.save_drafts(&all);
        drop(all);
        if !same {
            let _ = self.events.send(Event::ChatDraftChanged { session: id, draft: draft.clone() });
        }
        Ok(draft)
    }

    fn save_drafts(&self, all: &BTreeMap<SessionId, thuminal_protocol::ChatDraft>) {
        let tmp = self.drafts_file.with_extension("json.tmp");
        let r = std::fs::write(&tmp, serde_json::to_vec(all).unwrap()).and_then(|_| std::fs::rename(&tmp, &self.drafts_file));
        if let Err(e) = r {
            tracing::warn!(event = "chat_drafts_save_failed", error = %e);
        }
    }

    pub fn engine_name(&self) -> &'static str {
        self.engine.name()
    }

    pub fn len(&self) -> usize {
        self.sessions.lock().unwrap().len()
    }

    fn handle(&self, id: SessionId) -> Result<SessionHandle, ErrorBody> {
        self.sessions.lock().unwrap().get(&id).cloned().ok_or_else(|| not_found(id))
    }

    fn send(&self, id: SessionId, cmd: Cmd) -> Result<(), ErrorBody> {
        self.handle(id)?.cmd.send(cmd).map_err(|_| internal("세션 스레드가 끝났어요"))
    }

    pub fn create(&self, req: CreateSession) -> Result<SessionInfo, ErrorBody> {
        self.create_with(req, Restore::default(), None)
    }

    /// 세션을 띄우고, `input` 이 있으면 셸이 첫 출력을 낸 뒤 입력하고 Enter 를 친다 (되살리기 입력과 같은 방식).
    /// `input` 이 `claude …` · 프로파일 별칭 명령 한 줄이면 셸 대신 claude 구조화 세션으로 띄운다 (프로토콜 부 버전 24 부터)
    /// 그때 `prompt` 가 있으면 처음 시킬 말로 넘긴다
    pub fn create_with_input(&self, req: CreateSession, input: Option<String>, prompt: Option<String>) -> Result<SessionInfo, ErrorBody> {
        let words = input.as_deref().and_then(claude_shell_words);
        let prompt = prompt.filter(|p| !p.trim().is_empty() && words.as_ref().is_some_and(|w| self.shell.claude_command(w).is_some()));
        if req.command.is_empty()
            && let Some(line) = input.as_deref().map(str::trim).filter(|l| !l.is_empty())
            && let Some(words) = claude_shell_words(line)
            && self.shell.claude_command(&words).is_some()
            && structured_args(&words[1..]).is_some()
            && (req.structured == Some(true) || (req.structured != Some(false) && self.shell.settings().claude.structured))
        {
            let mut req = req;
            req.command = words;
            req.structured = Some(true);
            let info = self.create_with(req, Restore::default(), None)?;
            if let Some(text) = prompt {
                let (reply, _) = oneshot::channel();
                self.send(info.id, Cmd::StructuredSend { text, images: Vec::new(), uuid: None, priority: None, reply })?;
            }
            return Ok(info);
        }
        let input = input.filter(|i| !i.is_empty()).map(|i| match prompt {
            Some(p) => format!("{} {}\r", i.trim_end(), crate::shell::prompt_arg(&p)).into_bytes(),
            None => format!("{i}\r").into_bytes(),
        });
        self.create_with(req, Restore { replay: None, input, structured: None }, None)
    }

    /// 이 세션이 구조화 claude 세션인지
    pub(crate) fn is_structured(&self, id: SessionId) -> bool {
        self.handle(id).ok().is_some_and(|h| h.chat.is_some())
    }

    /// 데몬이 띄우는 프로세스(세션 · `exec`)의 환경: 바깥에서 물려받은 `THUMINAL_*` 등은 지우고 ([`SCRUBBED_ENV_PREFIXES`]),
    /// AppImage 가 넣은 것을 걷어 내고 ([`without_appimage`]), 안의 CLI 가 이 데몬에 붙게 소켓 · 데이터 폴더 · CLI 경로를 넣는다.
    /// (넣을 것, 지울 이름)
    pub(crate) fn child_env(&self) -> (BTreeMap<String, String>, Vec<String>) {
        let vars = std::env::vars_os().map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_string_lossy().into_owned())).collect();
        let (mut env, mut env_remove) = without_appimage(&vars);
        env_remove.extend(vars.into_keys().filter(|k| SCRUBBED_ENV_PREFIXES.iter().any(|p| k.starts_with(p))));
        env.insert("THUMINAL_SOCKET".into(), self.socket.to_string_lossy().into_owned());
        // 위에서 바깥의 THUMINAL_* 를 지우므로 넘기지 않으면 기본 폴더의 다른 데몬을 찾는다.
        // 소켓은 경로가 길면 다른 폴더에 있으므로 (`Paths::socket`) 소켓 자리에서 데이터 폴더를 짐작하지 않는다
        env.insert("THUMINAL_HOME".into(), self.home.to_string_lossy().into_owned());
        // 에이전트 훅이 부를 CLI (데몬 실행 파일 옆에 있다)
        if let Some(cli) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join(format!("thuminal{}", std::env::consts::EXE_SUFFIX)))).filter(|p| p.exists()) {
            env.insert("THUMINAL_CLI".into(), cli.to_string_lossy().into_owned());
        }
        (env, env_remove)
    }

    fn create_with(&self, req: CreateSession, restore: Restore, restored_from: Option<SessionId>) -> Result<SessionInfo, ErrorBody> {
        let id = SessionId(self.next_id.fetch_add(1, Ordering::Relaxed));
        let claude_cmd = self.shell.claude_command(&req.command);
        let forced_restore = restore.structured.is_some();
        // 대화를 여는 명령만 구조화로 띄운다 (`claude mcp list` · `claude -p …` 는 터미널에서 돈다)
        let chat_args = claude_cmd.as_ref().and_then(|_| structured_args(&req.command[1..]));
        let structured = match req.structured {
            Some(false) => false,
            Some(true) => chat_args.is_some() || forced_restore,
            None => forced_restore || (chat_args.is_some() && self.shell.settings().claude.structured),
        };
        if structured {
            let mut req = req;
            let mut prompt = None;
            if let Some((args, p)) = chat_args {
                req.command.truncate(1);
                req.command.extend(args);
                prompt = p;
            }
            let info = self.create_structured(id, req, restore, restored_from)?;
            if let Some(text) = prompt {
                let (reply, _) = oneshot::channel();
                self.send(info.id, Cmd::StructuredSend { text, images: Vec::new(), uuid: None, priority: None, reply })?;
            }
            return Ok(info);
        }
        let mut req = req;
        let (mut env, mut env_remove) = self.child_env();
        env.insert("TERM".into(), "xterm-256color".into());
        env.insert("COLORTERM".into(), "truecolor".into());
        env.insert("TERM_PROGRAM".into(), "thuminal".into());
        // 링크에 주소를 붙여 내게 한다 (OSC 8). claude 는 TERM_PROGRAM 이 아는 터미널이 아니면 이것이 있어야 붙인다.
        // 줄이 잘려도 주소가 칸마다 붙어 있어 화면 글자에서 찾는 것보다 확실하다
        env.insert("FORCE_HYPERLINK".into(), "1".into());
        env.insert("THUMINAL_SESSION_ID".into(), id.to_string());
        let mut command = req.command.clone();
        self.shell.apply(&mut command, &mut env);
        env.extend(req.env.clone());
        // 프로파일 토큰을 쓰면 API 키는 물려주지 않는다 (실행기와 같다)
        if env.contains_key("ANTHROPIC_AUTH_TOKEN") {
            env.remove("ANTHROPIC_API_KEY");
            if !env_remove.iter().any(|k| k == "ANTHROPIC_API_KEY") {
                env_remove.push("ANTHROPIC_API_KEY".into());
            }
        }
        // 에이전트 팀원: claude 가 아는 칸 번호를 정해 `TMUX_PANE` 으로 준다 (teams.rs)
        if req.labels.contains_key(TEAM_LEADER_LABEL) {
            let pane = req.labels.entry(TEAM_PANE_LABEL.into()).or_insert_with(|| format!("%{}", id.0)).clone();
            env.insert("TMUX_PANE".into(), pane);
        }

        let cols = req.cols.max(2);
        let rows = req.rows.max(2);
        let spec = SpawnSpec { command, cwd: req.cwd.clone().map(PathBuf::from), env, env_remove, cols, rows };
        let spawned = self.pty.spawn(&spec).map_err(|e| ErrorBody { code: ErrorCode::SpawnFailed, message: e.to_string() })?;
        let pid = spawned.child.pid();
        let cwd = spec
            .cwd
            .clone()
            .or_else(thuminal_protocol::paths::user_home)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let title = req.command.first().map(|c| c.rsplit(['/', '\\']).next().unwrap_or(c).to_string()).unwrap_or_else(|| {
            std::env::var("SHELL").ok().and_then(|s| s.rsplit('/').next().map(str::to_string)).unwrap_or_else(|| "shell".into())
        });
        let now = now_ms();
        let info = SessionInfo {
            id,
            title,
            cwd,
            command: req.command,
            cols,
            rows,
            pid,
            state: SessionState::Running,
            created_at: now,
            last_output_at: now,
            attached: 0,
            labels: req.labels,
            agent: None,
            restored_from,
            bell_at: 0,
            structured: false,
            seen_at: 0,
            worked_at: 0,
            last_prompt: None,
            resume_id: None,
        };
        let colors = self.colors.lock().unwrap().clone();
        let handle = session::start(id, info.clone(), spawned, self.engine.clone(), self.events.clone(), restore, colors);
        self.sessions.lock().unwrap().insert(id, handle);
        info!(event = "session_created", session = id.0, pid, cols, rows, command = ?info.command);
        let _ = self.events.send(Event::SessionCreated { session: info.clone() });
        Ok(info)
    }

    /// claude 구조화 세션을 띄운다 (`--print --input-format stream-json --output-format stream-json`).
    /// 프로파일 · 권한 · 팀 · 플러그인 · 상태 줄 설정은 `ShellIntegration::claude_spawn` 이 실행기 스크립트와 같은 계산으로 넘긴다
    fn create_structured(&self, id: SessionId, req: CreateSession, restore: Restore, restored_from: Option<SessionId>) -> Result<SessionInfo, ErrorBody> {
        let mut req = req;
        let restore_info = restore.structured.clone().unwrap_or_default();
        // 명령 첫 낱말에서 프로파일 별칭 · 기본 claude 를 알아낸다
        let (profile_from_cmd, args_from_cmd) = match self.shell.claude_command(&req.command) {
            Some(Some(name)) => (Some(name), req.command[1..].to_vec()),
            Some(None) => (None, req.command[1..].to_vec()),
            None => (None, req.command.clone()),
        };
        let env_profile = req.env.get("THUMINAL_AGENT_PROFILE").cloned().filter(|n| valid_profile_name(n));
        let profile_name_raw = profile_from_cmd
            .or_else(|| restore_info.profile.clone())
            .or(env_profile)
            .filter(|n| valid_profile_name(n));
        let profile = profile_name_raw.as_deref().and_then(|n| self.shell.profile(n));
        let profile_name = profile.as_ref().map(|p| p.name.clone());
        let (mut env, mut env_remove) = self.child_env();
        if !env.contains_key("PATH")
            && let Ok(path) = std::env::var("PATH")
        {
            env.insert("PATH".into(), path);
        }
        env.insert("TERM".into(), "xterm-256color".into());
        env.insert("COLORTERM".into(), "truecolor".into());
        env.insert("TERM_PROGRAM".into(), "thuminal".into());
        env.insert("FORCE_HYPERLINK".into(), "1".into());
        env.insert("THUMINAL_SESSION_ID".into(), id.to_string());
        env.extend(req.env.clone());
        // 에이전트 팀원: claude 로 보이는 가짜 tmux 칸 번호
        if req.labels.contains_key(TEAM_LEADER_LABEL) {
            let pane = req.labels.entry(TEAM_PANE_LABEL.into()).or_insert_with(|| format!("%{}", id.0)).clone();
            env.insert("TMUX_PANE".into(), pane);
        }
        let plan = self.shell.claude_spawn(profile.as_ref(), &env);
        env.extend(plan.env);
        env_remove.extend(plan.remove);
        // 프로파일 토큰을 쓰면 API 키는 물려주지 않는다
        if env.contains_key("ANTHROPIC_AUTH_TOKEN") {
            env.remove("ANTHROPIC_API_KEY");
            if !env_remove.iter().any(|k| k == "ANTHROPIC_API_KEY") {
                env_remove.push("ANTHROPIC_API_KEY".into());
            }
        }
        env_remove.sort();
        env_remove.dedup();
        // 되살리는 대화: 글을 한 번도 보내지 않았으면(복제한 직후도) id 는 있어도 기록 파일이 없어 claude 가 바로 끝난다
        // (`resume_input` 과 같다). 그때는 처음 명령 그대로 띄우고, 기록이 있으면 명령에서 대화를 고르는 인자를 뺀다
        // 알려진 기록 경로는 복제하기 전 대화의 것일 수 있어 파일 이름(대화 id)까지 본다
        let known = |id: &str| restore_info.seed_transcript.as_deref().is_some_and(|t| Path::new(t).file_stem().is_some_and(|n| n == id));
        let recorded = restore_info
            .resume
            .clone()
            .filter(|s| !s.is_empty() && (known(s) || crate::structured::find_structured_transcript(&env, s).is_some()));
        let args_from_cmd = if recorded.is_some() {
            req.command = without_conversation_args(&req.command);
            without_conversation_args(&args_from_cmd)
        } else {
            args_from_cmd
        };
        let extra = parse_claude_args(&args_from_cmd);
        let resume = recorded.or(extra.resume.clone()).filter(|s| !s.is_empty());
        let resume_at = restore_info.resume_at.clone().or(extra.resume_at.clone()).filter(|s| !s.is_empty());
        let fork = restore_info.fork || extra.fork;
        let common_args = plan.args.clone();
        let mut args = common_args.clone();
        if let Some(sid) = resume.as_deref() {
            args.push("--resume".into());
            args.push(sid.to_string());
            if let Some(at) = resume_at.as_deref() {
                args.push("--resume-session-at".into());
                args.push(at.to_string());
            }
            if fork {
                args.push("--fork-session".into());
            }
        } else if let Some(sid) = extra.session_id.as_deref().filter(|s| !s.is_empty()) {
            args.push("--session-id".into());
            args.push(sid.to_string());
        }
        args.extend(extra.rest.clone());
        let cwd_path = req
            .cwd
            .as_deref()
            .filter(|c| !c.is_empty())
            .map(PathBuf::from)
            .or_else(thuminal_protocol::paths::user_home)
            .or_else(|| std::env::current_dir().ok());
        let cwd = cwd_path.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let process = crate::claude_stream::spawn_claude(&args, &env, &env_remove, cwd_path.as_deref())
            .map_err(|e| ErrorBody { code: ErrorCode::SpawnFailed, message: format!("claude 를 띄우지 못했어요: {e}") })?;
        let pid = process.pid();
        let now = now_ms();
        let usage_url = profile.as_ref().and_then(|p| self.shell.profile_usage_url_for(p));
        let profile_models = profile.as_ref().map(|p| p.models.clone()).unwrap_or_default();
        let initial_effort = extra.effort.clone().or_else(|| find_effort_arg(&common_args));
        let account = account_of(&self.home, &env, usage_url.is_some());
        let state = Arc::new(Mutex::new(crate::structured::ChatState::new()));
        {
            let mut st = state.lock().unwrap();
            st.configure(account.clone(), profile_models.clone(), initial_effort.clone());
            if let Some(seed) = restore_info.seed_transcript.as_deref().filter(|p| Path::new(p).is_file()) {
                st.seed_from_transcript(seed);
            }
            if let Some(sid) = resume.as_deref() {
                st.session_id = Some(sid.to_string());
            }
        }
        let base_title = req
            .command
            .first()
            .map(|c| c.rsplit(['/', '\\']).next().unwrap_or(c).to_string())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "claude".into());
        // 이어 가는 대화면 기록에 claude 가 정해 둔 제목을 처음부터 쓴다
        let transcript = restore_info
            .seed_transcript
            .clone()
            .or_else(|| resume.as_deref().and_then(|sid| crate::structured::find_structured_transcript(&env, sid)).map(|p| p.to_string_lossy().into_owned()));
        let title = transcript.as_deref().and_then(|p| crate::chat::transcript_title(Path::new(p))).unwrap_or_else(|| base_title.clone());
        let mut agent = AgentInfo {
            session_id: resume.clone(),
            transcript: restore_info.seed_transcript.clone(),
            cwd: Some(cwd.clone()),
            ..new_agent("claude", profile_name.clone(), now)
        };
        // 지난 턴이 어떻게 끝났는지도 기록에서 잇는다. 갈라져 나온 대화(fork)는 기록 중간에서 시작하므로 뺀다
        let turn = transcript.as_deref().filter(|_| !restore_info.fork).and_then(|p| crate::last_turn::read(Path::new(p)));
        if let Some(turn) = &turn {
            resume_turn(&mut agent, turn);
        }
        let ended_at = turn.map_or(0, |t| t.at);
        let info = SessionInfo {
            id,
            title,
            cwd: cwd.clone(),
            command: req.command.clone(),
            cols: req.cols.max(2),
            rows: req.rows.max(2),
            pid,
            state: SessionState::Running,
            created_at: now,
            last_output_at: now,
            attached: 0,
            labels: req.labels.clone(),
            agent: Some(agent),
            restored_from,
            bell_at: 0,
            structured: true,
            // 사용자가 옛 대화를 연 것이면 그 답은 새로 온 것이 아니다. 되살린 세션은 본 때를 이어받는다 (`carry_work`)
            seen_at: if restored_from.is_none() { ended_at } else { 0 },
            worked_at: 0,
            last_prompt: None,
            resume_id: None,
        };
        let config = crate::structured::StructuredConfig {
            common_args,
            env,
            env_remove,
            cwd: cwd_path,
            profile: profile_name,
            usage_url,
            home: self.home.clone(),
            cli: std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join(format!("thuminal{}", std::env::consts::EXE_SUFFIX)))).filter(|p| p.is_file()),
            plugin_dir: self.shell.plugin_dir(),
            base_title,
            profile_models,
            initial_effort,
            account,
        };
        let colors = self.colors.lock().unwrap().clone();
        let handle = crate::structured::start(
            id,
            info.clone(),
            process,
            self.engine.clone(),
            self.events.clone(),
            Restore { replay: restore.replay, input: None, structured: None },
            colors,
            state,
            config,
        );
        self.sessions.lock().unwrap().insert(id, handle);
        if let Some(pid) = pid {
            self.claudes.lock().unwrap().insert(id, ClaudeProc { pid, started: false, since: now });
        }
        info!(event = "session_created", session = id.0, pid, cols = info.cols, rows = info.rows, command = ?info.command, structured = true, profile = ?info.agent.as_ref().and_then(|a| a.profile.clone()));
        let _ = self.events.send(Event::SessionCreated { session: info.clone() });
        Ok(info)
    }

    pub fn list(&self) -> Vec<SessionInfo> {
        self.sessions.lock().unwrap().values().map(|h| h.info.lock().unwrap().clone()).collect()
    }

    pub fn info(&self, id: SessionId) -> Result<SessionInfo, ErrorBody> {
        Ok(self.handle(id)?.info.lock().unwrap().clone())
    }

    pub fn attach(&self, id: SessionId, conn: ConnId, tx: Outbox, format: SnapshotFormat, req_id: u64) -> Result<(), ErrorBody> {
        if format == SnapshotFormat::Native && !self.engine.supports_native_snapshot() {
            return Err(ErrorBody { code: ErrorCode::InvalidRequest, message: "이 데몬 엔진은 고유 저장본을 만들지 못해요. vt 를 써 주세요".into() });
        }
        self.send(id, Cmd::Attach { conn, tx, format, req_id })
    }

    pub fn detach(&self, id: SessionId, conn: ConnId) -> Result<(), ErrorBody> {
        self.send(id, Cmd::Detach { conn })
    }

    /// 연결이 끊기면 모든 세션에서 뗀다
    pub fn detach_all(&self, conn: ConnId) {
        for h in self.sessions.lock().unwrap().values() {
            let _ = h.cmd.send(Cmd::Detach { conn });
        }
    }

    pub fn input(&self, id: SessionId, data: Vec<u8>) -> Result<(), ErrorBody> {
        if self.is_structured(id) {
            // 원본(터미널) 보기는 읽기용 로그다. Esc · ⌃C 만 중단으로 받는다
            if data.iter().any(|b| *b == 0x1b || *b == 0x03) {
                let (reply, _rx) = oneshot::channel();
                let _ = self.send(id, Cmd::StructuredControl { op: ChatControlOp::Interrupt { cancel_queued: false }, reply });
            }
            return Ok(());
        }
        // 앱이 붙여넣은 그림 경로면 적어 두었다가 입력창의 `[Image #N]` 과 짝짓는다 (보내기 전 그림, images.rs)
        if memchr::memmem::find(&data, b"thuminal-paste").is_some() {
            let paths = crate::images::pasted_paths(&data);
            if !paths.is_empty() {
                self.images.note_paste(id, paths);
            }
        }
        if data.contains(&b'\r') {
            self.note_shell_work(id);
        }
        self.send(id, Cmd::Input(data))
    }

    /// 구조화 세션에 사용자 글을 보낸다 (`chat_send` 요청)
    pub async fn chat_send(
        &self,
        id: SessionId,
        text: String,
        images: Vec<String>,
        uuid: Option<String>,
        priority: Option<String>,
    ) -> Result<(), ErrorBody> {
        let h = self.handle(id)?;
        if h.chat.is_none() {
            return Err(ErrorBody { code: ErrorCode::InvalidRequest, message: "구조화 claude 세션이 아니에요".into() });
        }
        let (reply, rx) = oneshot::channel();
        h.cmd
            .send(Cmd::StructuredSend { text, images, uuid, priority, reply })
            .map_err(|_| internal("세션 스레드가 끝났어요"))?;
        rx.await.map_err(internal)?.map_err(|message| ErrorBody { code: ErrorCode::InvalidRequest, message })
    }

    /// 구조화 세션이 답을 기다리는 제어 요청에 답한다 (`chat_answer` 요청)
    pub async fn chat_answer(
        &self,
        id: SessionId,
        request_id: String,
        behavior: String,
        updated_input: Option<serde_json::Value>,
        message: Option<String>,
    ) -> Result<(), ErrorBody> {
        let h = self.handle(id)?;
        if h.chat.is_none() {
            return Err(ErrorBody { code: ErrorCode::InvalidRequest, message: "구조화 claude 세션이 아니에요".into() });
        }
        let (reply, rx) = oneshot::channel();
        h.cmd
            .send(Cmd::StructuredAnswer { request_id, behavior, updated_input, message, reply })
            .map_err(|_| internal("세션 스레드가 끝났어요"))?;
        rx.await.map_err(internal)?.map_err(|message| ErrorBody { code: ErrorCode::InvalidRequest, message })
    }

    /// 구조화 세션에 claude 제어 요청을 보낸다 (`chat_control` 요청). claude 의 응답 `response` 를 돌려준다
    pub async fn chat_control(&self, id: SessionId, op: ChatControlOp) -> Result<serde_json::Value, ErrorBody> {
        let h = self.handle(id)?;
        if h.chat.is_none() {
            return Err(ErrorBody { code: ErrorCode::InvalidRequest, message: "구조화 claude 세션이 아니에요".into() });
        }
        let (reply, rx) = oneshot::channel();
        h.cmd.send(Cmd::StructuredControl { op, reply }).map_err(|_| internal("세션 스레드가 끝났어요"))?;
        // CLI 가 답하지 않는 제어 요청을 무한히 기다리지 않는다 (Orca 와 같은 30초)
        match tokio::time::timeout(std::time::Duration::from_secs(30), rx).await {
            Ok(res) => res.map_err(internal)?.map_err(|message| ErrorBody { code: ErrorCode::InvalidRequest, message }),
            Err(_) => Err(internal("claude 가 제어 요청에 답하지 않아요")),
        }
    }

    /// `SendText` 요청: 보통 세션은 터미널에 글을 넣는다. 구조화 세션은 키 입력처럼 들어온 글을 줄 단위로 모아
    /// Enter(`\r` · `\n`)에서 한 메시지로 보낸다 (CLI `term send` 가 글과 Enter 를 따로 보내기 때문이다)
    pub async fn send_text(&self, id: SessionId, text: String) -> Result<(), ErrorBody> {
        if self.is_structured(id) {
            if text.contains('\x03') || text.contains('\x1b') {
                if text.contains('\x03') || text.trim() == "\x1b" {
                    let _ = self.chat_control(id, ChatControlOp::Interrupt { cancel_queued: false }).await;
                }
                return Ok(());
            }
            let lines: Vec<String> = {
                let mut all = self.line_inputs.lock().unwrap();
                let buf = all.entry(id).or_default();
                buf.push_str(&text);
                let mut out = Vec::new();
                while let Some(pos) = buf.find(['\r', '\n']) {
                    let line = buf[..pos].to_string();
                    buf.drain(..=pos);
                    out.push(line);
                }
                out
            };
            for line in lines {
                if !line.trim().is_empty() {
                    self.chat_send(id, line, Vec::new(), None, None).await?;
                }
            }
            return Ok(());
        }
        self.input(id, text.into_bytes())
    }

    /// `SendKeys` 요청: 글 · 키를 틈을 두고 차례로 넣는다. 보낸 화면이 닫혀도 끝까지 넣는다
    pub async fn send_keys(&self, id: SessionId, keys: Vec<KeyStep>, asked_at: Option<u64>) -> Result<(), ErrorBody> {
        self.handle(id)?;
        let turn = self.typing.lock().unwrap().entry(id).or_default().clone();
        let _turn = turn.lock().await;
        let asking = || {
            self.info(id)
                .map(|i| i.agent.is_some_and(|a| a.state == AgentState::NeedsAttention && Some(a.updated_at) == asked_at))
        };
        if asked_at.is_some() && !asking()? {
            return Ok(());
        }
        for k in keys {
            self.send_text(id, k.text).await?;
            tokio::time::sleep(Duration::from_millis(k.wait_ms.min(KEY_WAIT_MAX_MS).into())).await;
        }
        // 답했다는 훅이 올 때까지 다음 차례를 잡아 둔다. 그 전에 들어온 두 번째 답이 아직 묻는 줄 알고 들어가지 않게
        if asked_at.is_some() {
            for _ in 0..20 {
                if !asking()? {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
        Ok(())
    }

    pub async fn resize(&self, id: SessionId, cols: u16, rows: u16) -> Result<SessionInfo, ErrorBody> {
        let (reply, rx) = oneshot::channel();
        self.send(id, Cmd::Resize { cols: cols.max(2), rows: rows.max(2), reply })?;
        rx.await.map_err(internal)?.map_err(internal)?;
        let info = self.info(id)?;
        let _ = self.events.send(Event::SessionUpdated { session: info.clone() });
        Ok(info)
    }

    pub async fn read_screen(&self, id: SessionId, format: ScreenFormat, scrollback: bool) -> Result<String, ErrorBody> {
        let (reply, rx) = oneshot::channel();
        self.send(id, Cmd::ReadScreen { format, scrollback, reply })?;
        rx.await.map_err(internal)?.map_err(internal)
    }

    pub fn set_labels(&self, id: SessionId, labels: BTreeMap<String, String>) -> Result<SessionInfo, ErrorBody> {
        let info = {
            let h = self.handle(id)?;
            let mut i = h.info.lock().unwrap();
            for (k, v) in labels {
                if v.is_empty() {
                    i.labels.remove(&k);
                } else {
                    i.labels.insert(k, v);
                }
            }
            i.clone()
        };
        let _ = self.events.send(Event::SessionUpdated { session: info.clone() });
        Ok(info)
    }

    /// 이 알림이 이 세션에서 지금 돌고 있는 claude 의 것인지 본다. 아니면 버린다:
    /// - 앞 데몬이 갑자기 죽어 뒤늦게 끝나는 claude (되살린 claude 와 세션 번호가 같다)
    /// - claude 가 도구로 띄운 claude (바깥 claude 의 세션 번호를 물려받는다)
    ///
    /// 돌고 있던 claude 를 ⌃Z 로 멈춰 두고 새로 띄웠으면 새 claude 가 넘겨받는다. 번호를 알려 주지 않으면(옛 CLI, agy) 모두 받는다
    fn claims_report(&self, id: SessionId, r: &AgentReport) -> bool {
        let launch = matches!(r.event.as_str(), "Launch" | "LaunchEnd");
        let Some(pid) = r.pid else { return !launch };
        let mut claudes = self.claudes.lock().unwrap();
        if r.event == "LaunchEnd" {
            // claude 가 SessionStart 를 보내기 전에 끝났다. 묻는 창이 있었으면 `check_claudes` 가 화면을 보고 지운다
            if claudes.get(&id).is_some_and(|c| c.pid == pid && !c.started) {
                claudes.remove(&id);
            }
            return true;
        }
        let known = claudes.get(&id).copied().filter(|c| crate::sys::alive(c.pid));
        let mine = match known {
            None => true,
            Some(c) if c.pid == pid => true,
            Some(c) => {
                let within = crate::sys::is_within(pid, c.pid);
                // 실행기 · 데몬이 알린 것은 claude 를 감싼 프로세스이기도 하다 (Windows 의 셸, npm 래퍼)
                let wrapped = !c.started && within;
                let takes_over = match r.event.as_str() {
                    "Launch" => true,
                    "SessionStart" => r.source.as_deref() != Some("compact"),
                    "UserPromptSubmit" => r.prompt.as_deref().is_some_and(|p| !crate::last_turn::is_not_typed(p)),
                    _ => false,
                };
                wrapped || (takes_over && !within)
            }
        };
        // 이 컴퓨터에서 보이지 않는 번호(컨테이너 안)는 지켜볼 수 없다
        if mine && r.event != "SessionEnd" && crate::sys::alive(pid) {
            let started = !launch || known.is_some_and(|c| c.pid == pid && c.started);
            let since = known.filter(|c| c.pid == pid).map_or_else(now_ms, |c| c.since);
            claudes.insert(id, ClaudeProc { pid, started, since });
        }
        mine
    }

    /// 에이전트 훅 알림으로 세션의 에이전트 상태를 바꾼다. 바뀐 것이 있을 때만 알린다
    pub fn report_agent(&self, id: SessionId, mut report: AgentReport) -> Result<SessionInfo, ErrorBody> {
        let hook = report.event.clone();
        let h = self.handle(id)?;
        let launch_ended = hook == "LaunchEnd";
        if !self.claims_report(id, &report) || launch_ended || hook == "Launch" {
            if launch_ended {
                self.clear_launch_prompt(id);
            } else if hook != "Launch" {
                info!(event = "agent_report_ignored", session = id.0, hook, pid = ?report.pid);
            }
            return self.info(id);
        }
        // claude 가 새로 떴으면 기록에 남은 앞 프로세스의 백그라운드 작업은 이미 없다
        let fresh = hook == "SessionStart" && report.source.as_deref() != Some("compact");
        let transcript = report.transcript.clone().or_else(|| h.info.lock().unwrap().agent.as_ref().and_then(|a| a.transcript.clone()));
        if let Some(t) = &transcript {
            if fresh {
                self.images.forget_background(id, t);
            } else if let Some(tasks) = &report.background {
                self.images.set_background(id, t, tasks.clone());
                // 답을 끝내는 사이에 끝난 작업까지 뺀 것
                report.background = Some(self.images.background(id));
            }
        }
        // 껐다 켠 대화는 지난 턴이 어떻게 끝났는지 훅이 알려 주지 않는다. 기록에서 읽는다
        let turn = transcript.as_deref().filter(|_| fresh).and_then(|t| match report.kind.as_str() {
            AGY => report.agent_session_id.as_ref().and_then(|_| crate::agy::last_turn(Path::new(t))),
            _ => (report.source.as_deref() == Some("resume")).then(|| crate::last_turn::read(Path::new(t))).flatten(),
        });
        let restored = fresh && self.resuming.lock().unwrap().remove(&id);
        let (info, changed) = {
            let mut i = h.info.lock().unwrap();
            // 새 대화를 시작하거나 에이전트를 끝내면 상태가 비므로 일한 때를 따로 남긴다
            i.worked_at = i.last_worked();
            let new_talk = matches!(report.source.as_deref(), Some("startup" | "clear"));
            let mut next = next_agent(i.agent.clone(), report, now_ms());
            if let (Some(a), Some(turn)) = (next.as_mut(), &turn) {
                resume_turn(a, turn);
                // 사용자가 옛 대화를 연 것이면 그 답은 새로 온 것이 아니다. 데몬이 되살린 세션이면 안 읽은 답은 안 읽은 채로 둔다
                if !restored && i.agent.as_ref().and_then(|a| a.turn_ended_at) != Some(turn.at) {
                    i.seen_at = i.seen_at.max(turn.at);
                }
            }
            if let Some(p) = next.as_ref().and_then(|a| a.prompt.clone()) {
                i.last_prompt = Some(p);
            } else if hook == "SessionStart" && new_talk {
                i.last_prompt = None;
            }
            let changed = next != i.agent;
            i.agent = next;
            (i.clone(), changed)
        };
        let mut marks = self.compact_marks.lock().unwrap();
        match info.agent.as_ref().filter(|a| a.compacting_since.is_some()).and_then(|a| a.transcript.as_deref()) {
            Some(t) if hook == "PreCompact" => {
                marks.insert(id, std::fs::metadata(t).map_or(0, |m| m.len()));
            }
            Some(_) => {}
            None => {
                marks.remove(&id);
            }
        }
        drop(marks);
        info!(event = "agent_report", session = id.0, hook, agent = ?info.agent.as_ref().map(|a| a.state), changed);
        if changed {
            let _ = self.events.send(Event::SessionUpdated { session: info.clone() });
        }
        Ok(info)
    }

    /// 돌고 있던 claude 가 끝났는지 본다 (1초마다 부른다). 강제로 끝나면 SessionEnd 훅이 오지 않아 상태가 그대로 남는다.
    /// 아직 SessionStart 를 보내지 않은 claude 는 화면을 읽어, 폴더를 믿는지 등을 묻는 창이 떠 있으면 부름으로 보인다
    /// (훅은 그 창을 넘긴 뒤에야 온다). 블로킹 스레드에서 부른다
    pub fn check_claudes(&self) {
        /// 이만큼 지나도 훅이 오지 않으면 훅을 쓰지 않는 claude 로 보고 화면을 그만 읽는다
        const LAUNCH_WATCH_MS: u64 = 10 * 60_000;
        let claudes: Vec<(SessionId, ClaudeProc)> = self.claudes.lock().unwrap().iter().map(|(id, c)| (*id, *c)).collect();
        for (id, c) in claudes {
            let Ok(h) = self.handle(id) else {
                self.claudes.lock().unwrap().remove(&id);
                continue;
            };
            let (structured, agent) = {
                let i = h.info.lock().unwrap();
                (i.structured, i.agent.clone())
            };
            if !crate::sys::alive(c.pid) {
                {
                    let mut all = self.claudes.lock().unwrap();
                    if all.get(&id).is_none_or(|now| now.pid != c.pid) {
                        continue;
                    }
                    all.remove(&id);
                }
                // 구조화 세션은 프로세스가 끝나면 세션이 끝난다
                if !structured && agent.is_some_and(|a| a.kind == "claude") {
                    info!(event = "agent_gone", session = id.0, pid = c.pid);
                    self.set_agent(id, |_| None);
                }
                continue;
            }
            if c.started || structured {
                continue;
            }
            let shown = agent.as_ref().is_some_and(is_launch_prompt);
            if (agent.is_some() && !shown) || (!shown && now_ms().saturating_sub(c.since) > LAUNCH_WATCH_MS) {
                continue;
            }
            let Ok(screen) = self.read_screen_blocking(id) else { continue };
            let asks = crate::interrupt::asks_to_confirm(&screen);
            if asks && !shown {
                self.set_agent(id, |a| a.or_else(|| Some(AgentInfo { state: AgentState::NeedsAttention, ..new_agent("claude", None, now_ms()) })));
            } else if !asks && shown {
                self.clear_launch_prompt(id);
            }
        }
    }

    /// 시작하기 전에 묻던 창이 사라졌다 (답했거나 claude 가 끝났다)
    fn clear_launch_prompt(&self, id: SessionId) {
        self.set_agent(id, |a| a.filter(|a| !is_launch_prompt(a)));
    }

    /// 훅 없이 데몬이 알아낸 것으로 에이전트를 바꾸고, 바뀌었으면 알린다
    fn set_agent(&self, id: SessionId, f: impl FnOnce(Option<AgentInfo>) -> Option<AgentInfo>) {
        let Ok(h) = self.handle(id) else { return };
        let info = {
            let mut i = h.info.lock().unwrap();
            let next = f(i.agent.clone());
            if next == i.agent {
                return;
            }
            i.worked_at = i.last_worked();
            i.agent = next;
            i.clone()
        };
        let _ = self.events.send(Event::SessionUpdated { session: info });
    }

    /// 화면이 이 세션들을 봤다. 다른 화면(폰 · 데스크톱)도 읽은 것으로 보게 알린다
    pub fn mark_seen(&self, ids: impl IntoIterator<Item = SessionId>) {
        let now = now_ms();
        for id in ids {
            let Ok(h) = self.handle(id) else { continue };
            let info = {
                let mut i = h.info.lock().unwrap();
                i.seen_at = now;
                i.clone()
            };
            let _ = self.events.send(Event::SessionUpdated { session: info });
        }
    }

    /// 셸에서 명령을 쳤다. 에이전트가 든 세션은 훅이 알리는 때를 쓴다. 이벤트가 잦지 않게 1분에 한 번만 바꾼다
    fn note_shell_work(&self, id: SessionId) {
        let Ok(h) = self.handle(id) else { return };
        let now = now_ms();
        let info = {
            let mut i = h.info.lock().unwrap();
            if i.agent.is_some() || now.saturating_sub(i.worked_at) < 60_000 {
                return;
            }
            i.worked_at = now;
            i.clone()
        };
        let _ = self.events.send(Event::SessionUpdated { session: info });
    }

    /// 되살린 세션이 앞 데몬에서 일한 때 · 본 때 · 시킨 말을 잇는다 (안 하면 다시 시작할 때마다 최근 차례와 하던 일이 사라진다)
    fn carry_work(&self, id: SessionId, old: &SessionInfo) {
        if let Ok(h) = self.handle(id) {
            let mut i = h.info.lock().unwrap();
            i.worked_at = i.worked_at.max(old.last_worked());
            i.seen_at = i.seen_at.max(old.seen_at);
            if !knew_turn(old) {
                i.seen_at = i.seen_at.max(i.agent.as_ref().and_then(|a| a.turn_ended_at).unwrap_or(0));
            }
            i.last_prompt = i.last_prompt.take().or_else(|| old.agent.as_ref().and_then(|a| a.prompt.clone())).or_else(|| old.last_prompt.clone());
        }
    }

    /// claude 상태 줄 명령이 알린 모델 · 컨텍스트 · 사용량을 남긴다. 바뀐 것이 있을 때만 알린다
    pub fn report_usage(&self, id: SessionId, usage: thuminal_protocol::AgentUsage) -> Result<(), ErrorBody> {
        let h = self.handle(id)?;
        let info = {
            let mut i = h.info.lock().unwrap();
            let Some(a) = i.agent.as_mut() else { return Ok(()) };
            // 상태 줄은 새 요청을 보내는 동안 컨텍스트를 비워 보내기도 한다. 같은 모델이면 옛 컨텍스트 값을 남긴다
            let mut next = usage;
            if let Some(old) = a.usage.as_ref()
                && (next.model_id.is_none() || old.model_id.is_none() || next.model_id == old.model_id)
            {
                if next.context_tokens.is_none() {
                    next.context_tokens = old.context_tokens;
                }
                if next.context_size.is_none() {
                    next.context_size = old.context_size;
                }
                if next.context_pct.is_none() {
                    next.context_pct = old.context_pct;
                }
            }
            // 토큰과 창을 알면 비율을 다시 센다 (옛 비율 · 상태 줄의 auto-compact 기준 비율이 남지 않게)
            if let (Some(t), Some(s)) = (next.context_tokens, next.context_size)
                && s > 0
            {
                next.context_pct = Some(((t as f64 / s as f64) * 100.0).round().clamp(0.0, 100.0) as u32);
            }
            if a.usage.as_ref() == Some(&next) {
                return Ok(());
            }
            a.usage = Some(next);
            i.clone()
        };
        let _ = self.events.send(Event::SessionUpdated { session: info });
        Ok(())
    }

    /// 일하는 중인 에이전트가 Esc 로 멈췄는지 대화 기록에서 본다. 멈췄으면 기다림으로 바꾼다 (멈추면 Stop 훅이 오지 않는다)
    pub fn check_interrupted(&self) {
        let working: Vec<(SessionId, String, u64, bool)> = self
            .list()
            .into_iter()
            .filter_map(|i| {
                if i.structured {
                    return None;
                }
                let a = i.agent.filter(|a| a.kind == "claude" || a.kind == AGY)?;
                let busy = matches!(a.state, AgentState::Working | AgentState::NeedsAttention);
                busy.then_some((i.id, a.transcript?, a.updated_at, a.kind == AGY))
            })
            .collect();
        for (id, transcript, since, agy) in working {
            // 멈춤 표시는 기록마다 다르다 (claude: 멈춤 글, agy: 멈춘 단계)
            let at = if agy { crate::agy::interrupted_at(Path::new(&transcript)) } else { crate::interrupt::interrupted_at(Path::new(&transcript)) };
            // 훅이 알린 뒤에 남은 멈춤 표시만 본다 (새 프롬프트를 보낸 직후 아직 기록에 앞 멈춤이 끝줄로 남아 있을 수 있다)
            let Some(at) = at.filter(|&at| at >= since) else { continue };
            let Ok(h) = self.handle(id) else { continue };
            let info = {
                let mut i = h.info.lock().unwrap();
                let Some(a) = i.agent.as_mut() else { continue };
                if a.updated_at > at {
                    continue;
                }
                a.state = AgentState::Idle;
                a.tool_name = None;
                a.asking_agent = None;
                a.turn_ended_at = Some(at);
                a.updated_at = now_ms();
                a.interrupted = true;
                i.clone()
            };
            info!(event = "agent_interrupted", session = id.0);
            let _ = self.events.send(Event::SessionUpdated { session: info });
        }
    }

    /// 에이전트 대화 기록이 자랐으면 늘어난 부분에서 붙인 그림과 끝나지 않은 백그라운드 작업을 세고, 수가 바뀐 세션을 알린다 (1초마다 부른다).
    /// 붙여 넣은 그림을 지켜보는 세션은 화면도 읽어 입력창의 보내기 전 그림을 센다. 블로킹 스레드에서 부른다
    pub fn check_images(&self) {
        let watched: BTreeMap<SessionId, (String, u32, u32, Vec<thuminal_protocol::BackgroundTask>)> = self
            .list()
            .into_iter()
            .filter_map(|i| {
                // 그림 · 백그라운드 작업은 claude 기록 모양으로만 센다
                let a = i.agent.filter(|a| a.kind != AGY)?;
                Some((i.id, (a.transcript?, a.image_count, a.draft_images, a.background)))
            })
            .collect();
        self.images.retain(|id| watched.contains_key(&id));
        for (id, (transcript, count, drafts, background)) in watched {
            let sent = self.images.refresh(id, &transcript) as u32;
            let draft = if !self.images.has_drafts(id) {
                0
            } else {
                match self.read_screen_blocking(id) {
                    Ok(screen) => self.images.update_drafts(id, &screen) as u32,
                    Err(_) => drafts,
                }
            };
            if sent + draft == count && draft == drafts && self.images.background(id) == background {
                continue;
            }
            let Ok(h) = self.handle(id) else { continue };
            let info = {
                let mut i = h.info.lock().unwrap();
                // 세는 사이에 기록이 바뀌었으면 다음 번에 센다
                let Some(a) = i.agent.as_mut().filter(|a| a.transcript.as_deref() == Some(transcript.as_str())) else { continue };
                a.image_count = sent + draft;
                a.draft_images = draft;
                // 세는 사이에 턴이 끝나 목록을 새로 받았을 수 있어 지금 것을 다시 읽는다
                a.background = self.images.background(id);
                a.background_tasks = a.background.len() as u32;
                i.clone()
            };
            let _ = self.events.send(Event::SessionUpdated { session: info });
        }
    }

    /// 화면 글 (블로킹 스레드에서 부른다)
    fn read_screen_blocking(&self, id: SessionId) -> Result<String, ErrorBody> {
        let (reply, rx) = oneshot::channel();
        self.send(id, Cmd::ReadScreen { format: ScreenFormat::Plain, scrollback: false, reply })?;
        rx.blocking_recv().map_err(internal)?.map_err(internal)
    }

    fn transcript_of(&self, id: SessionId) -> Result<Option<String>, ErrorBody> {
        Ok(self.info(id)?.agent.and_then(|a| a.transcript))
    }

    /// 에이전트 대화 기록이 자랐거나 다른 기록으로 바뀐 세션을 알린다 (0.25초마다 부른다. 파일 크기만 본다).
    /// 대화 보기는 이 알림을 받고 `agent_chat` 으로 늘어난 부분을 읽는다
    pub fn check_chats(&self) {
        let now: BTreeMap<SessionId, (String, u64)> = self
            .list()
            .into_iter()
            .filter_map(|i| {
                if i.structured {
                    return None;
                }
                let t = i.agent?.transcript?;
                let len = std::fs::metadata(&t).map_or(0, |m| m.len());
                Some((i.id, (t, len)))
            })
            .collect();
        let mut seen = self.chat_sizes.lock().unwrap();
        for (id, cur) in &now {
            if seen.get(id) != Some(cur) {
                self.check_compact_end(*id, &cur.0, cur.1);
                let _ = self.events.send(Event::AgentChatChanged { session: *id });
            }
        }
        // 에이전트가 끝난 세션도 알린다 (대화 보기가 비운다)
        for id in seen.keys().filter(|id| !now.contains_key(id)) {
            let _ = self.events.send(Event::AgentChatChanged { session: *id });
        }
        *seen = now;
    }

    /// 요약 중인 세션의 기록에 요약을 시작한 뒤로 대화 줄이 생겼으면 요약이 끝난 것이다. 요약할 것이 모자라거나 실패하면
    /// PostCompact 훅이 오지 않지만 claude 는 `/compact` 명령 줄과 결과를 기록에 쓴다 (claude 2.1.332 에서 확인)
    fn check_compact_end(&self, id: SessionId, transcript: &str, len: u64) {
        use std::io::{Read, Seek, SeekFrom};
        let Some(from) = self.compact_marks.lock().unwrap().get(&id).copied() else { return };
        if len <= from {
            return;
        }
        let mut added = String::new();
        let Ok(mut f) = std::fs::File::open(transcript) else { return };
        if f.seek(SeekFrom::Start(from)).is_err() || f.take(len - from).read_to_string(&mut added).is_err() {
            return;
        }
        // 요약하는 동안 사용자가 줄 세운 글(queue-operation)이나 훅 결과(attachment)는 끝난 표시가 아니다
        let ended = added.lines().filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok()).any(|v| {
            matches!(v.get("type").and_then(|t| t.as_str()), Some("user" | "assistant" | "system"))
        });
        if !ended {
            return;
        }
        self.compact_marks.lock().unwrap().remove(&id);
        let Ok(h) = self.handle(id) else { return };
        let info = {
            let mut i = h.info.lock().unwrap();
            let Some(a) = i.agent.as_mut().filter(|a| a.compacting_since.is_some()) else { return };
            a.compacting_since = None;
            i.clone()
        };
        info!(event = "agent_compact_ended", session = id.0);
        let _ = self.events.send(Event::SessionUpdated { session: info });
    }

    /// 세션 에이전트의 대화 기록을 대화 보기용 조각으로 읽는다 (블로킹 스레드에서 부른다)
    pub fn agent_chat(
        &self,
        id: SessionId,
        transcript: Option<&str>,
        offset: u64,
        stamp: Option<&str>,
        tail: u32,
        subagent: Option<&str>,
    ) -> Result<thuminal_protocol::AgentChat, ErrorBody> {
        let empty = || Ok(thuminal_protocol::AgentChat { reset: true, ..Default::default() });
        let handle = self.handle(id)?;
        if let Some(chat) = handle.chat.clone() {
            let agent = handle.info.lock().unwrap().agent.clone();
            let path = agent.as_ref().and_then(|a| a.transcript.clone());
            let known = transcript.map(|t| (t, offset, stamp.unwrap_or("")));
            if let Some(tool) = subagent {
                // 서브에이전트 기록은 claude 가 정한 jsonl 에 있다 (기존 기록 읽기 경로)
                let Some(path) = path else { return Ok(thuminal_protocol::AgentChat { reset: true, structured: true, seq: chat.lock().unwrap().seq, ..Default::default() }) };
                return match crate::chat::subagent_path(&path, tool) {
                    Some(sub) => crate::chat::read_subagent(&sub, known, tail).map_err(internal),
                    None => Ok(thuminal_protocol::AgentChat { reset: true, structured: true, seq: chat.lock().unwrap().seq, ..Default::default() }),
                };
            }
            let mut st = chat.lock().unwrap();
            if !st.seeded
                && let Some(path) = path.as_deref().filter(|p| Path::new(p).is_file())
            {
                if st.items.is_empty() {
                    st.seed_from_transcript(path);
                } else {
                    // 실시간으로 받은 조각이 이미 있다. 뒤늦게 기록을 다시 읽어 덮어쓰지 않는다
                    st.seeded = true;
                }
            }
            return Ok(st.snapshot(id, known, tail));
        }
        let agent = self.info(id)?.agent;
        let Some(path) = agent.as_ref().and_then(|a| a.transcript.clone()) else { return empty() };
        let known = transcript.map(|t| (t, offset, stamp.unwrap_or("")));
        if agent.is_some_and(|a| a.kind == AGY) {
            // agy 는 서브에이전트 기록을 따로 두지 않는다
            return if subagent.is_some() { empty() } else { crate::agy::read(&path, known, tail).map_err(internal) };
        }
        match subagent {
            None => crate::chat::read(&path, known, tail).map_err(internal),
            // 서브에이전트가 아직 기록을 쓰지 않았으면 빈 응답이다
            Some(tool) => match crate::chat::subagent_path(&path, tool) {
                Some(sub) => crate::chat::read_subagent(&sub, known, tail).map_err(internal),
                None => empty(),
            },
        }
    }

    /// 세션 에이전트의 폴더에서 claude 가 `/` 목록에 올리는 스킬 · 사용자 명령 (블로킹 스레드에서 부른다. 처음에는 몇 초 걸린다)
    pub fn claude_commands(&self, id: SessionId) -> Result<Vec<thuminal_protocol::ClaudeCommand>, ErrorBody> {
        let info = self.info(id)?;
        if let Ok(h) = self.handle(id)
            && let Some(chat) = h.chat.clone()
        {
            let list = chat.lock().unwrap().commands.clone();
            if !list.is_empty() {
                return Ok(list);
            }
        }
        if info.agent.as_ref().is_some_and(|a| a.kind == AGY) {
            return Ok(Vec::new());
        }
        let cwd = info.agent.and_then(|a| a.cwd).unwrap_or(info.cwd);
        Ok(crate::claude_models::commands(&cwd, self.shell.plugin_dir().as_deref()))
    }

    /// 세션 에이전트와 같은 프로젝트의 지난 대화 목록 (블로킹 스레드에서 부른다)
    pub fn agent_sessions(&self, id: SessionId) -> Result<Vec<thuminal_protocol::AgentSession>, ErrorBody> {
        // agy 지난 대화는 claude 기록처럼 한 폴더에 모여 있지 않다. 목록을 주지 않는다 (원본에서 `/resume`)
        let agent = self.info(id)?.agent.filter(|a| a.kind != AGY);
        Ok(agent.and_then(|a| a.transcript).map(|t| crate::chat::sessions(&t, crate::chat::SESSIONS_MAX)).unwrap_or_default())
    }

    /// 세션 에이전트 대화 기록에서 사용자가 붙여 보낸 그림 목록 (보낸 차례대로)
    pub fn agent_images(&self, id: SessionId) -> Result<Vec<thuminal_protocol::AgentImage>, ErrorBody> {
        Ok(self.transcript_of(id)?.map(|t| self.images.list(id, &t)).unwrap_or_default())
    }

    /// 그림 하나 (형식, 바이트). `thumb` 이면 줄인 그림
    pub fn agent_image(&self, id: SessionId, image: &str, thumb: bool) -> Result<(String, Vec<u8>), ErrorBody> {
        // `paste:<경로>`: 대화 보기에 쓰다 만 글의 붙인 그림 (다른 기기에서 붙인 것도 보이게). 붙여넣기 임시 폴더 안이거나
        // 어느 세션의 쓰다 만 글이 가리키는 파일만 준다 (원격 화면이 아무 파일이나 읽지 못하게)
        if let Some(path) = image.strip_prefix("paste:") {
            let in_paste_dir = Path::new(path).canonicalize().ok().zip(crate::images::paste_dir().canonicalize().ok()).is_some_and(|(p, d)| p.parent() == Some(d.as_path()));
            let in_draft = self.drafts.lock().unwrap().values().any(|d| d.images.iter().any(|i| i.path == path));
            if !in_paste_dir && !in_draft {
                return Err(ErrorBody { code: ErrorCode::NotFound, message: "그림을 찾지 못했어요".into() });
            }
            return self.images.file_image(path, thumb).map_err(|message| ErrorBody { code: ErrorCode::NotFound, message });
        }
        let Some(t) = self.transcript_of(id)? else { return Err(ErrorBody { code: ErrorCode::NotFound, message: "에이전트 대화 기록이 없어요".into() }) };
        self.images.image(id, &t, image, thumb).map_err(|message| ErrorBody { code: ErrorCode::NotFound, message })
    }

    pub fn kill(&self, id: SessionId) -> Result<(), ErrorBody> {
        info!(event = "session_kill", session = id.0);
        self.send(id, Cmd::Kill)
    }

    pub fn remove(&self, id: SessionId) -> Result<(), ErrorBody> {
        let h = self.sessions.lock().unwrap().remove(&id).ok_or_else(|| not_found(id))?;
        self.line_inputs.lock().unwrap().remove(&id);
        self.typing.lock().unwrap().remove(&id);
        {
            let mut drafts = self.drafts.lock().unwrap();
            if drafts.remove(&id).is_some() {
                self.save_drafts(&drafts);
            }
        }
        let _ = h.cmd.send(Cmd::Kill);
        let _ = h.cmd.send(Cmd::Stop);
        info!(event = "session_removed", session = id.0);
        let _ = self.events.send(Event::SessionRemoved { session: id });
        Ok(())
    }

    pub async fn snapshot(&self, id: SessionId, format: SnapshotFormat) -> Result<Vec<u8>, ErrorBody> {
        let (reply, rx) = oneshot::channel();
        self.send(id, Cmd::Snapshot { format, reply })?;
        rx.await.map_err(internal)?.map_err(internal)
    }

    /// 지난번 데몬이 남긴 세션을 되살린다. 로그인 셸을 같은 폴더에서 띄우고,
    /// 이전 화면을 먼저 그리고, claude 세션이 있었으면 `claude --resume` 을 입력한다.
    pub fn restore(&self, previous: Vec<(SessionInfo, Option<Vec<u8>>)>) {
        // 쓰다 만 글은 지난번 세션 번호로 들고 있다. 되살린 세션의 새 번호로 옮긴다
        let old_drafts = std::mem::take(&mut *self.drafts.lock().unwrap());
        let profiles = self.shell.settings().profiles;
        let mut moved = BTreeMap::new();
        for (old, replay) in previous {
            // 에이전트 팀원은 리더 claude 가 띄운 것이라 되살리지 않는다
            if old.labels.contains_key(TEAM_LEADER_LABEL) {
                continue;
            }
            if old.structured {
                // 구조화 claude 세션은 셸 없이 `claude --resume <id>` 로 바로 되살린다
                let agent = old.agent.clone();
                let profile = agent.as_ref().and_then(|a| a.profile.clone()).filter(|n| valid_profile_name(n));
                let resume = agent.as_ref().and_then(|a| a.session_id.clone()).filter(|s| !s.is_empty());
                let seed = agent.as_ref().and_then(|a| a.transcript.clone()).filter(|t| Path::new(t).is_file());
                let cwd = agent
                    .as_ref()
                    .and_then(|a| a.cwd.clone())
                    .filter(|c| Path::new(c).is_dir())
                    .unwrap_or_else(|| old.cwd.clone());
                let command = if self.shell.claude_command(&old.command).is_some() { old.command.clone() } else { vec!["claude".to_string()] };
                let req = CreateSession {
                    command,
                    cwd: Some(cwd),
                    env: BTreeMap::new(),
                    cols: old.cols,
                    rows: old.rows,
                    labels: old.labels.clone(),
                    structured: Some(true),
                };
                let resumes = resume.is_some();
                let restore = Restore {
                    replay,
                    input: None,
                    structured: Some(StructuredRestore { profile, resume, resume_at: None, fork: false, seed_transcript: seed }),
                };
                match self.create_with(req, restore, Some(old.id)) {
                    Ok(new) => {
                        info!(event = "session_restored", from = old.id.0, session = new.id.0, resumes_agent = resumes, structured = true);
                        if knew_turn(&old) {
                            self.resuming.lock().unwrap().insert(new.id);
                        }
                        self.carry_work(new.id, &old);
                        if let Some(d) = old_drafts.get(&old.id) {
                            moved.insert(new.id, d.clone());
                        }
                    }
                    Err(e) => tracing::warn!(event = "session_restore_failed", from = old.id.0, error = %e.message),
                }
                continue;
            }
            let input = old.agent.as_ref().and_then(|a| resume_input(a, &profiles));
            // claude 는 자기 폴더에서 이어 붙여야 기록을 찾는다. 셸이 알린 폴더는 `cd x && claude` 로 띄우면 옛 폴더다
            let cwd = old
                .agent
                .as_ref()
                .filter(|_| input.is_some())
                .and_then(|a| a.cwd.clone())
                .filter(|c| Path::new(c).is_dir())
                .unwrap_or_else(|| old.cwd.clone());
            let req = CreateSession {
                command: Vec::new(),
                cwd: Some(cwd),
                env: BTreeMap::new(),
                cols: old.cols,
                rows: old.rows,
                labels: old.labels.clone(),
                structured: None,
            };
            let resumes = input.is_some();
            match self.create_with(req, Restore { replay, input, structured: None }, Some(old.id)) {
                Ok(new) => {
                    info!(event = "session_restored", from = old.id.0, session = new.id.0, resumes_agent = resumes);
                    if resumes && knew_turn(&old) {
                        self.resuming.lock().unwrap().insert(new.id);
                    }
                    self.carry_work(new.id, &old);
                    if let Some(d) = old_drafts.get(&old.id) {
                        moved.insert(new.id, d.clone());
                    }
                }
                Err(e) => tracing::warn!(event = "session_restore_failed", from = old.id.0, error = %e.message),
            }
        }
        let mut drafts = self.drafts.lock().unwrap();
        *drafts = moved;
        self.save_drafts(&drafts);
    }

    pub fn colors(&self) -> Option<TerminalColors> {
        self.colors.lock().unwrap().clone()
    }

    /// 기본색을 바꾼다: 저장하고, 모든 세션 엔진에 넣고, 알린다
    pub fn set_colors(&self, colors: TerminalColors) -> Result<(), ErrorBody> {
        if colors.palette.len() > 256 {
            return Err(ErrorBody { code: ErrorCode::InvalidRequest, message: "palette 는 256개까지 넣을 수 있어요".into() });
        }
        *self.colors.lock().unwrap() = Some(colors.clone());
        let tmp = self.colors_file.with_extension("json.tmp");
        let r = std::fs::write(&tmp, serde_json::to_vec_pretty(&colors).unwrap()).and_then(|_| std::fs::rename(&tmp, &self.colors_file));
        if let Err(e) = r {
            warn!(event = "terminal_colors_save_failed", error = %e);
        }
        for h in self.sessions.lock().unwrap().values() {
            let _ = h.cmd.send(Cmd::SetColors(colors.clone()));
        }
        info!(event = "terminal_colors_set", scheme = ?colors.scheme, palette = colors.palette.len());
        let _ = self.events.send(Event::TerminalColorsChanged { colors });
        Ok(())
    }

    pub fn agent_settings(&self) -> AgentSettings {
        self.shell.settings()
    }

    /// 프로파일 하나가 claude 에 물려주는 환경 변수 (에이전트 팀원 세션에 넘긴다)
    pub fn profile_env(&self, name: &str) -> BTreeMap<String, String> {
        self.shell.profile_env(name)
    }

    pub fn set_agent_settings(&self, settings: AgentSettings) {
        self.shell.set_settings(settings);
    }

    pub fn plugin_skills(&self) -> Vec<thuminal_protocol::PluginSkill> {
        self.shell.skills()
    }

    /// 구조화 claude 를 모두 끝내고 끝난 것을 확인한다 (`limit` 까지)
    pub async fn stop_structured(&self, limit: std::time::Duration) {
        let running = |i: &Arc<Mutex<SessionInfo>>| i.lock().unwrap().state == SessionState::Running;
        let infos: Vec<_> = {
            let sessions = self.sessions.lock().unwrap();
            let live = sessions.values().filter(|h| h.chat.is_some() && running(&h.info));
            live.map(|h| {
                let _ = h.cmd.send(Cmd::Kill);
                h.info.clone()
            })
            .collect()
        };
        let deadline = tokio::time::Instant::now() + limit;
        while infos.iter().any(running) {
            if tokio::time::Instant::now() >= deadline {
                warn!(event = "structured_stop_timeout", count = infos.iter().filter(|i| running(i)).count());
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }

    pub fn kill_all(&self) {
        for h in self.sessions.lock().unwrap().values() {
            let _ = h.cmd.send(Cmd::Kill);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminals_do_not_see_the_appimage() {
        let vars = |list: &[(&str, &str)]| list.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<BTreeMap<_, _>>();
        let mount = [
            ("APPDIR", "/tmp/.mount_thuAb1"),
            ("ARGV0", "./thuminal.AppImage"),
            ("GTK_THEME", "Adwaita:light"),
            ("LD_LIBRARY_PATH", "/tmp/.mount_thuAb1/usr/lib/:/tmp/.mount_thuAb1/lib64/:"),
            ("PATH", "/tmp/.mount_thuAb1/usr/bin/:/tmp/.mount_thuAb1/usr/sbin/:/home/u/bin:/usr/bin"),
            ("PYTHONHOME", "/tmp/.mount_thuAb1/usr/"),
            ("XDG_DATA_DIRS", "/tmp/.mount_thuAb1/usr/share:/usr/share:"),
        ];
        let mut all = vars(&mount);
        all.extend(vars(&[("HOME", "/home/u"), ("NEAR", "/tmp/.mount_thuAb12/usr"), ("EMPTY", "a::b")]));
        let (env, remove) = without_appimage(&all);
        assert_eq!(env, vars(&[("PATH", "/home/u/bin:/usr/bin"), ("XDG_DATA_DIRS", "/usr/share")]));
        assert_eq!(remove, ["APPDIR", "ARGV0", "GTK_THEME", "LD_LIBRARY_PATH", "PYTHONHOME"]);
        // AppImage 가 아니면 사용자 것이라 두고 본다
        all.remove("APPDIR");
        assert_eq!(without_appimage(&all), Default::default());
    }

    #[test]
    fn restored_command_drops_conversation_args() {
        let cut = |s: &str| without_conversation_args(&s.split(' ').map(str::to_string).collect::<Vec<_>>()).join(" ");
        assert_eq!(cut("claude -c --model opus"), "claude --model opus");
        assert_eq!(cut("claude --resume abc --resume-session-at u1 --fork-session --effort high"), "claude --effort high");
        assert_eq!(cut("claude --resume=abc --session-id=x -r"), "claude");
        // 값 없는 --resume 뒤의 다른 인자는 남긴다
        assert_eq!(cut("claude --resume --model opus"), "claude --model opus");
    }

    fn report(event: &str) -> AgentReport {
        AgentReport { kind: "claude".into(), event: event.into(), ..Default::default() }
    }

    fn step(prev: Option<AgentInfo>, r: AgentReport, now: u64) -> AgentInfo {
        next_agent(prev, r, now).expect("에이전트가 있어야 한다")
    }

    #[test]
    fn agy_turn_and_resume() {
        let agy = |event: &str| AgentReport { kind: AGY.into(), event: event.into(), ..Default::default() };
        let t = "/x/brain/c1/.system_generated/logs/transcript_full.jsonl";
        let a = step(None, AgentReport { agent_session_id: Some("c1".into()), transcript: Some(t.into()), ..agy("SessionStart") }, 1);
        assert_eq!((a.kind.as_str(), a.state), (AGY, AgentState::Idle));
        let a = step(Some(a), AgentReport { prompt: Some("고쳐 줘".into()), ..agy("UserPromptSubmit") }, 2);
        assert_eq!((a.state, a.prompt.as_deref()), (AgentState::Working, Some("고쳐 줘")));
        // PreToolUse 가 없어 도구 수는 PostToolUse 로 센다
        let a = step(Some(a), AgentReport { tool_name: Some("run_command".into()), ..agy("PostToolUse") }, 3);
        let a = step(Some(a), AgentReport { tool_name: Some("run_command".into()), ..agy("PostToolUseFailure") }, 4);
        assert_eq!((a.tool_count, a.tool_failed_at), (2, Some(4)));
        let a = step(Some(a), AgentReport { last_assistant_message: Some("다 했어요".into()), ..agy("Stop") }, 5);
        assert_eq!((a.state, a.turn_ended_at, a.last_assistant_message.as_deref()), (AgentState::Idle, Some(5), Some("다 했어요")));
        // claude 는 PreToolUse 로만 센다
        let c = step(None, report("PostToolUse"), 1);
        assert_eq!(c.tool_count, 0);

        // 기록 파일이 있어야 이어 붙인다 (없으면 메시지를 보내기 전이다)
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("t.jsonl");
        std::fs::write(&file, "").unwrap();
        let with = |kind: &str, sid: &str, transcript: &str| AgentInfo { kind: kind.into(), session_id: Some(sid.into()), transcript: Some(transcript.into()), ..a.clone() };
        let f = file.to_string_lossy();
        assert_eq!(resume_input(&with(AGY, "c1", &f), &[]).as_deref(), Some(&b"agy --conversation c1\r"[..]));
        assert_eq!(resume_input(&with("claude", "s-2", &f), &[]).as_deref(), Some(&b"claude --resume s-2\r"[..]));
        // 쓰던 모델 · 강도를 이어 준다
        let mut used = with("claude", "s-2", &f);
        used.usage = Some(thuminal_protocol::AgentUsage { model_id: Some("claude-opus-5-5[1m]".into()), effort: Some("low".into()), ..Default::default() });
        assert_eq!(resume_input(&used, &[]).as_deref(), Some(&b"claude --resume s-2 --model 'claude-opus-5-5[1m]' --effort low\r"[..]));
        // 프로파일로 띄운 claude 는 그 프로파일의 별칭 명령으로 이어 붙인다
        let profiles = vec![ClaudeProfile { name: "go".into(), alias: "qgo".into(), ..Default::default() }];
        let mut go = with("claude", "s-3", &f);
        go.profile = Some("go".into());
        assert_eq!(resume_input(&go, &profiles).as_deref(), Some(&b"qgo --resume s-3\r"[..]));
        // 별칭이 없는 프로파일이나 목록에서 지운 프로파일이면 기본 claude 로 떨어진다
        let no_alias = vec![ClaudeProfile { name: "go".into(), ..Default::default() }];
        assert_eq!(resume_input(&go, &no_alias).as_deref(), Some(&b"claude --resume s-3\r"[..]));
        go.profile = Some("gone".into());
        assert_eq!(resume_input(&go, &profiles).as_deref(), Some(&b"claude --resume s-3\r"[..]));
        assert_eq!(resume_input(&with(AGY, "c1", "/no/such/file"), &[]), None);
        assert_eq!(resume_input(&with(AGY, "c1; rm", &f), &[]), None);
        assert_eq!(resume_input(&with("codex", "c1", &f), &[]), None);
    }

    #[test]
    fn parses_claude_shell_lines_and_structured_args() {
        let words = claude_shell_words("claude --resume s-1 --effort 'low' \"/tmp/a b\"").unwrap();
        assert_eq!(words, vec!["claude", "--resume", "s-1", "--effort", "low", "/tmp/a b"]);
        // 셸 문법이 있으면 셸에 맡긴다
        assert!(claude_shell_words("echo hi; claude").is_none());
        assert!(claude_shell_words("claude | cat").is_none());
        let extra = parse_claude_args(&words[1..]);
        assert_eq!(extra.resume.as_deref(), Some("s-1"));
        assert_eq!(extra.effort.as_deref(), Some("low"));
        assert_eq!(extra.rest, vec!["--effort".to_string(), "low".to_string(), "/tmp/a b".to_string()]);
        let fork = parse_claude_args(&["--fork-session".into(), "--session-id".into(), "sid".into(), "x".into()]);
        assert!(fork.fork);
        assert_eq!(fork.session_id.as_deref(), Some("sid"));
        assert_eq!(fork.rest, vec!["x".to_string()]);
    }

    #[test]
    fn only_conversations_are_structured_and_prompt_is_split() {
        let f = |line: &str| {
            let w = claude_shell_words(line).unwrap();
            structured_args(&w[1..]).map(|(a, p)| (a.join(" "), p))
        };
        let chat = |args: &str, prompt: Option<&str>| Some((args.to_string(), prompt.map(str::to_string)));
        assert_eq!(f("claude"), chat("", None));
        assert_eq!(f("claude 'fix the bug'"), chat("", Some("fix the bug")));
        assert_eq!(f("claude --model sonnet"), chat("--model sonnet", None));
        assert_eq!(f("claude --model sonnet 'do it'"), chat("--model sonnet", Some("do it")));
        assert_eq!(f("claude -c go"), chat("-c", Some("go")));
        assert_eq!(f("claude --resume s-1"), chat("--resume s-1", None));
        assert_eq!(f("claude --add-dir a b"), chat("--add-dir a b", None));
        for line in ["claude mcp list", "claude doctor", "claude -r", "claude --resume", "claude -p hi", "claude --version", "claude --output-format=json x"] {
            assert_eq!(f(line), None, "{line}");
        }
    }

    #[test]
    fn picks_stay_in_session_command() {
        let mut c: Vec<String> = ["claude", "--model=opus", "--resume", "s", "--effort", "low"].map(Into::into).to_vec();
        set_arg(&mut c, "--model", Some("claude-sonnet-5-6"));
        set_arg(&mut c, "--effort", None);
        assert_eq!(c.join(" "), "claude --resume s --model claude-sonnet-5-6");
        assert_eq!(session_args(&c).join(" "), "--model claude-sonnet-5-6");
    }

    #[test]
    fn late_tool_hooks_after_interrupt_are_ignored() {
        let mut a = step(None, report("UserPromptSubmit"), 1);
        // 데몬이 Esc 로 멈춘 것을 알아챘다
        a.state = AgentState::Idle;
        a.turn_ended_at = Some(100);
        a.interrupted = true;
        let late = step(Some(a.clone()), AgentReport { tool_name: Some("Bash".into()), ..report("PostToolUse") }, 5_000);
        assert_eq!((late.state, late.interrupted), (AgentState::Idle, true));
        let later = step(Some(a.clone()), report("PreToolUse"), 20_000);
        assert_eq!(later.state, AgentState::Working);
        let next = step(Some(a), report("UserPromptSubmit"), 6_000);
        assert_eq!((next.state, next.interrupted), (AgentState::Working, false));
    }

    #[test]
    fn permission_granted_goes_back_to_working() {
        let a = step(None, AgentReport { agent_session_id: Some("s1".into()), model: Some("opus".into()), source: Some("startup".into()), ..report("SessionStart") }, 1);
        assert_eq!((a.state, a.turn_ended_at, a.model.as_deref()), (AgentState::Idle, None, Some("opus")));
        let a = step(Some(a), AgentReport { prompt: Some("  고쳐 줘 ".into()), ..report("UserPromptSubmit") }, 2);
        assert_eq!((a.state, a.prompt.as_deref(), a.updated_at), (AgentState::Working, Some("고쳐 줘"), 2));
        let a = step(Some(a), AgentReport { tool_name: Some("Bash".into()), ..report("PreToolUse") }, 3);
        assert_eq!((a.state, a.tool_name.as_deref(), a.updated_at), (AgentState::Working, Some("Bash"), 2), "상태가 그대로면 updated_at 도 그대로");
        let a = step(Some(a), AgentReport { tool_name: Some("Bash".into()), ..report("PermissionRequest") }, 4);
        assert_eq!(a.state, AgentState::NeedsAttention);
        let a = step(Some(a), AgentReport { notification_type: Some("permission_prompt".into()), ..report("Notification") }, 5);
        assert_eq!((a.state, a.updated_at), (AgentState::NeedsAttention, 4));
        // 승인하면 PostToolUse 가 온다 → 다시 일하는 중
        let a = step(Some(a), AgentReport { tool_name: Some("Bash".into()), ..report("PostToolUse") }, 6);
        assert_eq!(a.state, AgentState::Working);
        let a = step(Some(a), AgentReport { last_assistant_message: Some("다 했다".into()), ..report("Stop") }, 7);
        assert_eq!((a.state, a.turn_ended_at, a.tool_name.as_deref()), (AgentState::Idle, Some(7), None));
        assert_eq!((a.last_assistant_message.as_deref(), a.prompt.as_deref(), a.session_id.as_deref()), (Some("다 했다"), Some("고쳐 줘"), Some("s1")));
        // 쉬고 있다는 알림은 부름이 아니다
        let b = step(Some(a.clone()), AgentReport { notification_type: Some("idle_prompt".into()), ..report("Notification") }, 8);
        assert_eq!((b.state, b.turn_ended_at, b.updated_at), (AgentState::Idle, Some(7), 7));
        // 새 프롬프트면 지난 답과 끝난 때를 비운다
        let c = step(Some(a.clone()), report("UserPromptSubmit"), 9);
        assert_eq!((c.last_assistant_message, c.turn_ended_at, c.prompt.as_deref()), (None, None, Some("고쳐 줘")));
        assert!(next_agent(Some(a.clone()), report("SessionEnd"), 10).is_none());
        // 오류로 끝난 턴은 실패로 남고, 쉬고 있다는 알림에도 그대로다
        let f = step(Some(a), report("StopFailure"), 11);
        assert_eq!((f.state, f.turn_ended_at), (AgentState::Failed, Some(11)));
        let f = step(Some(f), AgentReport { notification_type: Some("idle_prompt".into()), ..report("Notification") }, 12);
        assert_eq!(f.state, AgentState::Failed);
        assert_eq!(step(Some(f), report("UserPromptSubmit"), 13).state, AgentState::Working);
    }

    fn sub(event: &str, id: &str) -> AgentReport {
        AgentReport { agent_id: Some(id.into()), tool_name: Some("Bash".into()), ..report(event) }
    }

    fn task(id: &str, kind: thuminal_protocol::BackgroundKind) -> thuminal_protocol::BackgroundTask {
        thuminal_protocol::BackgroundTask { id: id.into(), kind, label: None }
    }

    /// 백그라운드 서브에이전트는 본체가 답을 끝낸 뒤에도 도구를 쓴다. 그 훅이 "일하는 중" 으로 되돌리지 않는다
    #[test]
    fn background_agents_do_not_restart_the_turn() {
        use thuminal_protocol::BackgroundKind::{Agent, Shell};
        let a = step(None, AgentReport { cwd: Some("/w".into()), prompt: Some("조사해 줘".into()), ..report("UserPromptSubmit") }, 1);
        // 본체가 기다리는 동안에는 서브에이전트가 쓰는 도구를 보인다
        let a = step(Some(a), AgentReport { cwd: Some("/w/격리".into()), ..sub("PreToolUse", "a1") }, 2);
        assert_eq!((a.state, a.tool_name.as_deref(), a.tool_count, a.cwd.as_deref()), (AgentState::Working, Some("Bash"), 1, Some("/w")));
        let a = step(Some(a), AgentReport { background: Some(vec![task("b1", Shell), task("a1", Agent)]), ..report("Stop") }, 3);
        assert_eq!((a.state, a.turn_ended_at, a.background_tasks, a.waits_for_agents()), (AgentState::Idle, Some(3), 2, true));
        let a = step(Some(a), sub("PreToolUse", "a1"), 4);
        let a = step(Some(a), sub("PostToolUse", "a1"), 5);
        let a = step(Some(a), sub("SubagentStop", "a1"), 6);
        assert_eq!((a.state, a.turn_ended_at, a.updated_at), (AgentState::Idle, Some(3), 3));
        // 끝나면 claude 가 저절로 이어서 일한다. 시킨 말은 그대로 둔다
        let a = step(Some(a), AgentReport { prompt: Some("<task-notification>\n<task-id>a1</task-id>".into()), ..report("UserPromptSubmit") }, 7);
        assert_eq!((a.state, a.turn_ended_at, a.prompt.as_deref()), (AgentState::Working, None, Some("조사해 줘")));
        let a = step(Some(a), AgentReport { background: Some(vec![task("b1", Shell)]), ..report("Stop") }, 8);
        assert_eq!((a.state, a.waits_for_agents(), a.background_tasks), (AgentState::Idle, false, 1));
        // 새 대화면 비운다
        let a = step(Some(a), report("SessionStart"), 9);
        assert!(a.background.is_empty() && a.background_tasks == 0);
    }

    /// 서브에이전트가 허락을 물으면 부름이고, 그 서브에이전트가 다시 일할 때만 풀린다
    #[test]
    fn asking_agent_keeps_the_call_until_answered() {
        let working = step(None, report("UserPromptSubmit"), 1);
        let asked = step(Some(working.clone()), sub("PermissionRequest", "a1"), 2);
        assert_eq!((asked.state, asked.asking_agent.as_deref()), (AgentState::NeedsAttention, Some("a1")));
        // 본체나 다른 서브에이전트가 도구를 써도 창은 떠 있다
        let a = step(Some(asked.clone()), AgentReport { tool_name: Some("Read".into()), ..report("PostToolUse") }, 3);
        let a = step(Some(a), sub("PreToolUse", "a2"), 4);
        assert_eq!((a.state, a.tool_name.as_deref()), (AgentState::NeedsAttention, Some("Bash")));
        // 본체의 턴이 끝나지 않았으면 다시 일하는 중
        assert_eq!(step(Some(a.clone()), sub("PostToolUse", "a1"), 5).state, AgentState::Working);
        // 그사이 본체가 답을 끝내도, 다른 작업이 끝나 저절로 이어서 일해도 부름은 남는다
        let a = step(Some(a), AgentReport { last_assistant_message: Some("맡겼어요".into()), ..report("Stop") }, 6);
        assert_eq!((a.state, a.turn_ended_at, a.last_assistant_message.as_deref()), (AgentState::NeedsAttention, Some(6), Some("맡겼어요")));
        let again = step(Some(a.clone()), AgentReport { prompt: Some("<task-notification>x".into()), ..report("UserPromptSubmit") }, 7);
        assert_eq!((again.state, again.turn_ended_at), (AgentState::NeedsAttention, None));
        // 허락하면 도구를 쓰고, 거절하면 끝난다. 본체는 쉬는 중이다
        for event in ["PostToolUse", "SubagentStop"] {
            let a = step(Some(a.clone()), sub(event, "a1"), 8);
            assert_eq!((a.state, a.asking_agent.as_deref(), a.tool_name.as_deref()), (AgentState::Idle, None, None), "{event}");
        }
        // 사용자가 새로 시켰으면 창은 없다
        assert_eq!(step(Some(a), AgentReport { prompt: Some("그만".into()), ..report("UserPromptSubmit") }, 9).state, AgentState::Working);
        // 본체가 묻는 것은 서브에이전트가 도구를 써도 풀리지 않는다
        let main = step(Some(working), AgentReport { tool_name: Some("Bash".into()), ..report("PermissionRequest") }, 2);
        assert_eq!(step(Some(main), sub("PostToolUse", "a1"), 3).state, AgentState::NeedsAttention);
    }

    #[test]
    fn resumed_turn_keeps_its_own_time() {
        use crate::last_turn::{End, LastTurn};
        let start = step(None, AgentReport { source: Some("resume".into()), ..report("SessionStart") }, 900);
        for (end, state, interrupted) in [(End::Done, AgentState::Idle, false), (End::Failed, AgentState::Failed, false), (End::Interrupted, AgentState::Idle, true)] {
            let mut a = start.clone();
            resume_turn(&mut a, &LastTurn { end, at: 100, said: Some("다 했어요".into()), prompt: Some("고쳐 줘".into()) });
            assert_eq!((a.state, a.interrupted, a.turn_ended_at, a.updated_at), (state, interrupted, Some(100), 100));
            assert_eq!((a.prompt.as_deref(), a.last_assistant_message.as_deref()), (Some("고쳐 줘"), Some("다 했어요")));
        }
    }

    #[test]
    fn counts_tools_and_failures() {
        let a = step(None, report("UserPromptSubmit"), 1);
        let a = step(Some(a), AgentReport { tool_name: Some("Bash".into()), ..report("PreToolUse") }, 2);
        let a = step(Some(a), AgentReport { tool_name: Some("Bash".into()), ..report("PostToolUseFailure") }, 3);
        let a = step(Some(a), AgentReport { tool_name: Some("Read".into()), ..report("PreToolUse") }, 4);
        assert_eq!((a.tool_count, a.tool_failed_at), (2, Some(3)));
        // compact 는 같은 세션이라 그대로, 새 세션이면 0 부터
        let a = step(Some(a), AgentReport { source: Some("compact".into()), ..report("SessionStart") }, 5);
        assert_eq!((a.tool_count, a.tool_failed_at), (2, Some(3)));
        let a = step(Some(a), report("SessionStart"), 6);
        assert_eq!((a.tool_count, a.tool_failed_at), (0, None));
    }

    #[test]
    fn new_transcript_resets_image_count() {
        let t = |p: &str| AgentReport { transcript: Some(p.into()), ..report("SessionStart") };
        let mut a = step(None, t("/a.jsonl"), 1);
        a.image_count = 3;
        // 같은 기록(resume, compact)이면 그대로, /clear 로 새 기록이면 0 부터
        assert_eq!(step(Some(a.clone()), t("/a.jsonl"), 2).image_count, 3);
        assert_eq!(step(Some(a.clone()), report("UserPromptSubmit"), 2).image_count, 3);
        assert_eq!(step(Some(a), t("/b.jsonl"), 3).image_count, 0);
    }

    #[test]
    fn notification_kinds_and_unknown_hooks() {
        let working = step(None, report("UserPromptSubmit"), 1);
        for (kind, want) in [
            (Some("permission_prompt"), AgentState::NeedsAttention),
            (Some("elicitation_dialog"), AgentState::NeedsAttention),
            (Some("idle_prompt"), AgentState::Idle),
            (Some("auth_success"), AgentState::Working),
            (None, AgentState::Working),
        ] {
            let a = step(Some(working.clone()), AgentReport { notification_type: kind.map(Into::into), ..report("Notification") }, 2);
            assert_eq!(a.state, want, "{kind:?}");
        }
        // 묻는 도구의 PreToolUse 는 부름
        let a = step(Some(working.clone()), AgentReport { tool_name: Some("AskUserQuestion".into()), ..report("PreToolUse") }, 2);
        assert_eq!(a.state, AgentState::NeedsAttention);
        // 모르는 훅, 턴 중간의 compact SessionStart 는 상태를 바꾸지 않는다
        assert_eq!(step(Some(working.clone()), report("SubagentStop"), 3).state, AgentState::Working);
        let a = step(Some(working.clone()), AgentReport { source: Some("compact".into()), ..report("SessionStart") }, 3);
        assert_eq!((a.state, a.prompt), (AgentState::Working, working.prompt.clone()));
        // 요약 중 표시는 PreCompact 부터, 상태는 그대로 두고 PostCompact 나 다른 훅에서 지운다
        let idle = step(None, report("SessionStart"), 1);
        let c = step(Some(idle.clone()), report("PreCompact"), 4);
        assert_eq!((c.state, c.compacting_since), (AgentState::Idle, Some(4)));
        assert_eq!(step(Some(c.clone()), AgentReport { notification_type: Some("idle_prompt".into()), ..report("Notification") }, 5).compacting_since, Some(4));
        assert_eq!(step(Some(c.clone()), report("PostCompact"), 6).compacting_since, None);
        assert_eq!(step(Some(c), report("UserPromptSubmit"), 6).compacting_since, None);
        // 긴 글은 자른다
        let long = "가".repeat(500);
        let a = step(None, AgentReport { prompt: Some(long), ..report("UserPromptSubmit") }, 1);
        assert_eq!(a.prompt.unwrap().chars().count(), thuminal_protocol::AGENT_TEXT_MAX + 1);
    }
}
