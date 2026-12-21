//! claude CLI 의 stream-json/제어 요청 프로토콜을 직접 다루는 모듈.
//!
//! 구조화 채팅 세션(`structured.rs`)은 claude 를 TUI 대신
//! `claude --print --input-format stream-json --output-format stream-json --include-partial-messages --verbose` 로 띄운다.
//! 이 모듈은 그 자식 프로세스를 찾아 띄우고(경로 해석 · 환경 정리 · 프로세스 묶음 종료),
//! stdin/stdout 의 JSON 줄을 읽고 쓰며, `control_request`/`control_response` 와 요청 id 를 관리한다.
//! 프레임은 느슨하게(`serde_json::Value`) 받는다. 모르는 프레임 · 필드도 [`StreamFrame::Other`] 로 버리지 않는다.
//!
//! 공식 claude CLI(2.1.351) 에서 확인한 것:
//! - 제어 요청: `initialize` · `list_models` · `set_model` · `set_permission_mode` · `apply_flag_settings` · `get_context_usage`
//!   · `interrupt`(응답 `still_queued`) · `cancel_async_message` · `rewind_files` · `stop_task` · `background_tasks` · `get_usage`
//! - claude 가 우리에게 묻는 제어 요청: `can_use_tool`(권한 승인, AskUserQuestion/ExitPlanMode 는 `updatedInput` 의 `answers` 등으로 답)
//!   · `request_user_dialog`
//! - 사용자 메시지: `{"type":"user","message":{"role":"user","content":…},"parent_tool_use_id":null,"uuid":…,"priority":"now"|"next"|"later"}`.
//!   `priority:"now"` 는 진행 중인 턴에 끼어드는 steer 다. `--replay-user-messages` 는 보낸 메시지를 같은 uuid 로 되돌려 준다.

use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use thuminal_protocol::ChatItem;

/// claude stdout 한 줄을 종류별로 나눈 것. 모든 갈래가 원래 JSON 값을 그대로 들고 있다
#[derive(Debug, Clone, PartialEq)]
pub enum StreamFrame {
    /// `type:"system"` (`init` · `status` · `compact_boundary` · `thinking_tokens` · `background_tasks_changed` …)
    System(Value),
    /// `type:"stream_event"` (`message_start` · `content_block_start` · `content_block_delta` · `message_delta` …). 값은 바깥 줄 전체
    StreamEvent(Value),
    /// `type:"assistant"`
    Assistant(Value),
    /// `type:"user"` (도구 결과 · 되돌려 받은 사용자 메시지)
    User(Value),
    /// `type:"result"`
    Result(Value),
    /// `type:"rate_limit_event"`
    RateLimit(Value),
    /// claude -> 우리 `type:"control_request"`
    ControlRequest(Value),
    /// 우리 -> claude `type:"control_response"`
    ControlResponse(Value),
    /// claude 가 걸어 둔 제어 요청을 취소함 (`control_cancel_request`)
    ControlCancelRequest(Value),
    /// `/clear` 로 대화가 새로 시작됨 (`conversation_reset`)
    ConversationReset(Value),
    /// 사용자 메시지가 줄 서는 상태 (`command_lifecycle`)
    CommandLifecycle(Value),
    /// 아직 모르는 프레임. 원래 값을 그대로 들고 있는다
    Other(Value),
}

impl StreamFrame {
    /// 이 프레임의 원래 JSON 값
    pub fn value(&self) -> &Value {
        match self {
            StreamFrame::System(v)
            | StreamFrame::StreamEvent(v)
            | StreamFrame::Assistant(v)
            | StreamFrame::User(v)
            | StreamFrame::Result(v)
            | StreamFrame::RateLimit(v)
            | StreamFrame::ControlRequest(v)
            | StreamFrame::ControlResponse(v)
            | StreamFrame::ControlCancelRequest(v)
            | StreamFrame::ConversationReset(v)
            | StreamFrame::CommandLifecycle(v)
            | StreamFrame::Other(v) => v,
        }
    }
}

/// stdout 한 줄을 프레임으로. 줄 앞뒤 공백은 무시한다. JSON 이 아니면 None (디버그 로그만 남긴다)
pub fn parse_frame(line: &str) -> Option<StreamFrame> {
    let line = line.trim();
    if !line.starts_with('{') {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    let kind = v.get("type").and_then(Value::as_str).unwrap_or("");
    Some(match kind {
        "system" => StreamFrame::System(v),
        "stream_event" => StreamFrame::StreamEvent(v),
        "assistant" => StreamFrame::Assistant(v),
        "user" => StreamFrame::User(v),
        "result" => StreamFrame::Result(v),
        "rate_limit_event" => StreamFrame::RateLimit(v),
        "control_request" => StreamFrame::ControlRequest(v),
        "control_response" => StreamFrame::ControlResponse(v),
        "control_cancel_request" => StreamFrame::ControlCancelRequest(v),
        "conversation_reset" => StreamFrame::ConversationReset(v),
        "command_lifecycle" => StreamFrame::CommandLifecycle(v),
        _ => StreamFrame::Other(v),
    })
}

/// 제어 요청 id 를 관리한다 (`control_request.request_id`)
#[derive(Debug, Default)]
pub struct ControlIds {
    next: u64,
}

impl ControlIds {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn next_id(&mut self) -> String {
        self.next += 1;
        format!("thuminal-{}-{}", std::process::id(), self.next)
    }
}

/// 우리가 claude 에 보내는 `control_request` 한 줄
pub fn control_request(id: &str, subtype: &str, params: Value) -> Value {
    let mut req = serde_json::Map::new();
    req.insert("subtype".into(), Value::String(subtype.to_string()));
    if let Value::Object(map) = params {
        for (k, v) in map {
            req.insert(k, v);
        }
    }
    json!({ "type": "control_request", "request_id": id, "request": Value::Object(req) })
}

/// 우리 제어 요청에 대한 성공 응답 (`response` 가 없으면 빈 객체)
pub fn control_response_success(id: &str, response: Option<Value>) -> Value {
    let mut inner = serde_json::Map::new();
    inner.insert("subtype".into(), Value::String("success".into()));
    inner.insert("request_id".into(), Value::String(id.into()));
    let body = response.unwrap_or_else(|| json!({}));
    if !body.is_null() {
        inner.insert("response".into(), body);
    }
    json!({ "type": "control_response", "response": Value::Object(inner) })
}

/// 우리 제어 요청에 대한 오류 응답
pub fn control_response_error(id: &str, error: &str) -> Value {
    json!({ "type": "control_response", "response": { "subtype": "error", "request_id": id, "error": error } })
}

/// claude 가 묻는 도구 사용 허용 (`can_use_tool`). `updated_input` 은 그대로 돌려줄 입력이다
pub fn control_allow(id: &str, updated_input: Value) -> Value {
    json!({
        "type": "control_response",
        "response": { "subtype": "success", "request_id": id, "response": { "behavior": "allow", "updatedInput": updated_input } }
    })
}

/// claude 가 묻는 도구 사용 거절
pub fn control_deny(id: &str, message: &str) -> Value {
    json!({
        "type": "control_response",
        "response": { "subtype": "success", "request_id": id, "response": { "behavior": "deny", "message": message } }
    })
}

/// claude stdin 으로 보내는 사용자 메시지. `images` 는 (media_type, base64) 다. `priority` 는 `now` · `next` · `later`
pub fn user_message(text: &str, images: &[(String, String)], uuid: &str, priority: &str) -> Value {
    let content = if images.is_empty() {
        Value::String(text.to_string())
    } else {
        let mut parts = Vec::new();
        if !text.is_empty() {
            parts.push(json!({ "type": "text", "text": text }));
        }
        for (media_type, data) in images {
            parts.push(json!({ "type": "image", "source": { "type": "base64", "media_type": media_type, "data": data } }));
        }
        Value::Array(parts)
    };
    json!({
        "type": "user",
        "message": { "role": "user", "content": content },
        "parent_tool_use_id": null,
        "uuid": uuid,
        "priority": priority,
    })
}

/// UUID v4 꼴 글을 OS 난수로 만든다 (claude · 화면과 메시지를 짝짓는 데 쓴다)
pub fn new_uuid() -> String {
    let mut b = [0u8; 16];
    let _ = getrandom::fill(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = |bytes: &[u8]| bytes.iter().map(|x| format!("{x:02x}")).collect::<String>();
    format!("{}-{}-{}-{}-{}", h(&b[0..4]), h(&b[4..6]), h(&b[6..8]), h(&b[8..10]), h(&b[10..16]))
}

/// claude `initialize` 응답이나 `system/init` 에서 읽은 기능 목록
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Capabilities {
    /// 능력 이름들 (예: `ui_surface_v1`, `rewind_replaces_restart_v2`)
    pub names: Vec<String>,
    pub claude_code_version: Option<String>,
    /// claude 가 아는 명령 목록의 이름 (내장 포함)
    pub commands: Vec<String>,
    pub models: Vec<String>,
    /// 지금 권한 모드 (`default`, `acceptPermissions`, `bypassPermissions` …)
    pub permission_mode: Option<String>,
}

impl Capabilities {
    /// `initialize` 응답의 `response` (또는 바깥 `control_response`) 에서 읽는다
    pub fn from_initialize(v: &Value) -> Self {
        let r = v.get("response").and_then(|x| x.get("response")).unwrap_or(v);
        let mut c = Self::default();
        c.names = strings(r.get("capabilities"));
        c.claude_code_version = r.get("claude_code_version").and_then(Value::as_str).map(str::to_string);
        c.commands = command_names(r.get("commands"));
        c.models = model_values(r.get("models"));
        c.permission_mode = r
            .get("current_permission_mode")
            .or_else(|| r.get("permissionMode"))
            .and_then(Value::as_str)
            .map(str::to_string);
        c
    }

    /// `system/init` 줄에서 읽는다
    pub fn from_init(v: &Value) -> Self {
        let mut c = Self::default();
        c.names = strings(v.get("capabilities"));
        c.claude_code_version = v.get("claude_code_version").and_then(Value::as_str).map(str::to_string);
        c.commands = strings(v.get("slash_commands"));
        c.permission_mode = v.get("permissionMode").and_then(Value::as_str).map(str::to_string);
        c
    }

    pub fn supports(&self, name: &str) -> bool {
        self.names.iter().any(|c| c == name)
    }
}

fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default()
}

fn command_names(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|c| c.get("name").and_then(Value::as_str)).map(str::to_string).collect())
        .unwrap_or_default()
}

fn model_values(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|m| m.get("value").and_then(Value::as_str)).map(str::to_string).collect())
        .unwrap_or_default()
}

/// `message.usage` · `result.usage` 처럼 사용량 객체에서 뽑은 수
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TokenUsage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_creation: u64,
}

impl TokenUsage {
    pub fn from_usage(v: Option<&Value>) -> Self {
        let n = |k: &str| v.and_then(|u| u.get(k)).and_then(Value::as_u64).unwrap_or(0);
        Self { input: n("input_tokens"), output: n("output_tokens"), cache_read: n("cache_read_input_tokens"), cache_creation: n("cache_creation_input_tokens") }
    }

    /// 마지막 요청이 쓴 컨텍스트 토큰 수 (입력 + 캐시)
    pub fn context_tokens(&self) -> u64 {
        self.input.saturating_add(self.cache_read).saturating_add(self.cache_creation)
    }
}

/// `stream_event` 의 바깥 줄에서 안쪽 이벤트를 꺼낸다
pub fn stream_event(v: &Value) -> Option<&Value> {
    v.get("event")
}

/// 결과 · assistant 줄에서 실행 중 순번에 붙은 출력 토큰 수 (`message.usage.output_tokens`). 0 이면 None
pub fn output_tokens(v: &Value) -> Option<u64> {
    v.get("message")
        .and_then(|m| m.get("usage"))
        .and_then(|u| u.get("output_tokens"))
        .and_then(Value::as_u64)
        .filter(|n| *n > 0)
}

/// 도구 결과에 든 그림(base64)을 데몬 임시 폴더에 써 두고 `paste:<경로>` id 를 돌려준다.
/// UI 의 `agentImage` 는 `paste:` 경로를 `paste_dir()` 안이면 그대로 읽어 준다 (기록 위치가 필요한 `tr:` 대신)
fn save_tool_result_image(media_type: &str, data: &str, seq: usize) -> Option<String> {
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD.decode(data).ok()?;
    let ext = match media_type {
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => "png",
    };
    let dir = crate::images::paste_dir();
    std::fs::create_dir_all(&dir).ok()?;
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_millis();
    let path = dir.join(format!("tool-{stamp}-{}-{n}-{seq}.{ext}", std::process::id()));
    std::fs::write(&path, bytes).ok()?;
    Some(format!("paste:{}", path.display()))
}

/// 도구 결과 글을 도구 호출 id `id` 조각으로. 결과의 그림은 `paste:<경로>` id 로 실어 보내고, text 가 비었으면 `[그림]` 으로 가린다
pub fn tool_result_item(id: &str, at: u64, block: &Value) -> ChatItem {
    let content = block.get("content");
    let (text, images) = match content {
        Some(Value::String(s)) => (s.clone(), Vec::new()),
        Some(Value::Array(parts)) => {
            let mut out = Vec::new();
            let mut images = Vec::new();
            for p in parts {
                match p.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        if let Some(t) = p.get("text").and_then(Value::as_str) {
                            out.push(t.to_string());
                        }
                    }
                    Some("image") => {
                        let media = p.pointer("/source/media_type").and_then(Value::as_str).unwrap_or("image/png");
                        let data = p.pointer("/source/data").and_then(Value::as_str).unwrap_or("");
                        if let Some(saved) = save_tool_result_image(media, data, images.len()) {
                            images.push(saved);
                        }
                    }
                    _ => {}
                }
            }
            if out.is_empty() && !images.is_empty() {
                out.push("[그림]".into());
            }
            (out.join("\n"), images)
        }
        _ => (String::new(), Vec::new()),
    };
    let (text, truncated) = crate::chat::clip(&text, crate::chat::RESULT_MAX);
    let is_error = block.get("is_error").and_then(Value::as_bool).unwrap_or(false);
    ChatItem::ToolResult { id: id.to_string(), at, text, is_error, truncated, images }
}

/// 타임스탬프 글(`2026-12-21T04:11:54.691Z`)을 유닉스 ms 로. 없거나 모르면 0
pub fn timestamp_ms(v: &Value) -> u64 {
    v.get("timestamp").and_then(Value::as_str).and_then(crate::images::parse_time_ms).unwrap_or(0)
}

// ---- 자식 프로세스 ----

/// 구조화 세션의 claude 자식 프로세스. stdin/stdout 은 JSON 줄로 오간다
pub struct ClaudeProcess {
    pub child: Child,
    pub stdin: Option<ChildStdin>,
    pub stdout: Option<ChildStdout>,
    pub stderr: Option<ChildStderr>,
}

impl ClaudeProcess {
    pub fn pid(&self) -> Option<u32> {
        Some(self.child.id())
    }

    /// stdin 으로 JSON 한 줄을 쓰고 flush 한다. stdin 이 닫혔으면 오류
    pub fn write_json(&mut self, value: &Value) -> std::io::Result<()> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "claude 표준 입력이 닫혔어요"));
        };
        let mut line = serde_json::to_vec(value).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        line.push(b'\n');
        stdin.write_all(&line)?;
        stdin.flush()
    }

    pub fn close_stdin(&mut self) {
        self.stdin.take();
    }

    /// 프로세스 묶음째 끝낸다. 유닉스는 SIGTERM 뒤 잠깐 기다리고 SIGKILL, Windows 는 `taskkill /T /F`
    pub fn kill_tree(&mut self) {
        kill_tree(&mut self.child);
    }
}

impl Drop for ClaudeProcess {
    fn drop(&mut self) {
        // 남겨 두면 stdin 이 닫혀도 끝나지 않는 claude 가 떠돈다
        if self.child.try_wait().ok().flatten().is_none() {
            kill_tree(&mut self.child);
        }
    }
}

/// claude 를 띄운다. `args` 는 `--print …` 같은 공통 인자와 프로파일 · 사용자 인자를 모두 포함한다
pub fn spawn_claude(args: &[String], env: &BTreeMap<String, String>, env_remove: &[String], cwd: Option<&Path>) -> std::io::Result<ClaudeProcess> {
    let mut cmd = command_for(args, env, env_remove)?;
    if let Some(dir) = cwd.filter(|d| d.is_dir()) {
        cmd.current_dir(dir);
    }
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    for k in env_remove {
        cmd.env_remove(k);
    }
    cmd.envs(env);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // 자식 · 손자(claude 가 띄운 도구)까지 한 번에 멈추게 새 프로세스 묶음으로 띄운다
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // 콘솔 창 없이 (CREATE_NO_WINDOW)
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn()?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    Ok(ClaudeProcess { child, stdin, stdout, stderr })
}

/// 경로에 있는 실행 파일 이름. Windows 는 PATHEXT(.EXE · .CMD · .BAT)를 붙여 본다
fn find_in_dirs(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    #[cfg(windows)]
    let names: Vec<String> = {
        let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        let mut v: Vec<String> = pathext.split(';').filter(|e| !e.is_empty()).map(|e| format!("{name}{}", e.to_lowercase())).collect();
        v.push(name.to_string());
        v
    };
    #[cfg(not(windows))]
    let names: Vec<String> = vec![name.to_string()];
    dirs.iter().find_map(|d| names.iter().map(|n| d.join(n)).find(|p| p.is_file()))
}

fn path_dirs(env: &BTreeMap<String, String>) -> Vec<PathBuf> {
    let raw = env.get("PATH").cloned().or_else(|| std::env::var("PATH").ok()).unwrap_or_default();
    std::env::split_paths(&raw).collect()
}

/// Windows: PATH 에서 `claude.exe` → `claude.cmd`/`.bat` 순으로 찾는다. .cmd shim 이면 cmd 를 거쳐 띄운다
#[cfg(windows)]
fn windows_program(dirs: &[PathBuf], args: &[String]) -> Command {
    for d in dirs {
        let exe = d.join("claude.exe");
        if exe.is_file() {
            let mut c = Command::new(exe);
            c.args(args);
            return c;
        }
        for shim in ["claude.cmd", "claude.bat"] {
            let p = d.join(shim);
            if p.is_file() {
                let mut c = Command::new("cmd");
                c.args(["/C"]).arg(&p).args(args);
                return c;
            }
        }
    }
    // PATH 를 .ps1/.zshrc 가 아니라 시스템 설정으로 정했어도 cmd 가 찾게 한 번 더 넘긴다
    let mut c = Command::new("cmd");
    c.args(["/C", "claude"]).args(args);
    c
}

/// 유닉스: PATH 에서 찾고, 없으면 사용자 로그인 셸의 PATH 로 묻는다 (`command` 로 셸 함수 · 별칭은 건너뛴다).
/// 끝내 못 찾으면 로그인 셸로 `exec command claude` 해 그 셸에 물려받은 PATH 를 쓴다
#[cfg(unix)]
fn unix_program(dirs: &[PathBuf], env: &BTreeMap<String, String>, env_remove: &[String], args: &[String]) -> Command {
    if let Some(p) = find_in_dirs("claude", dirs) {
        let mut c = Command::new(p);
        c.args(args);
        return c;
    }
    let shell = env
        .get("SHELL")
        .cloned()
        .or_else(|| std::env::var("SHELL").ok())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/bin/zsh".into());
    if let Some(p) = login_shell_claude(&shell, dirs, env_remove)
        && p.is_file()
    {
        let mut c = Command::new(p);
        c.args(args);
        return c;
    }
    let mut c = Command::new(&shell);
    c.args(["-ilc", r#"exec command claude "$@""#, "thuminal-claude"]).args(args);
    c
}

/// 로그인 셸(`-ilc`)로 `claude` 실행 파일 경로를 묻는다. 3초 안에 답이 없으면 None
#[cfg(unix)]
fn login_shell_claude(shell: &str, dirs: &[PathBuf], env_remove: &[String]) -> Option<PathBuf> {
    let mut cmd = Command::new(shell);
    cmd.args(["-ilc", r#"command -v -- claude 2>/dev/null"#, "thuminal-path"]);
    for k in env_remove {
        cmd.env_remove(k);
    }
    // PATH 는 이미 아는 것을 넘겨 로그인 셸이 덧붙이게 둔다
    if !dirs.is_empty() {
        let joined = std::env::join_paths(dirs.iter().cloned()).unwrap_or_default();
        cmd.env("PATH", joined);
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = cmd.spawn().ok()?;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut out = String::new();
    if let Some(mut so) = child.stdout.take() {
        use std::io::Read;
        let _ = so.read_to_string(&mut out);
    }
    // 별칭 · 함수 정의가 섞여 나올 수 있어 마지막 줄의 절대 경로만 본다
    out.lines()
        .rev()
        .map(str::trim)
        .filter(|l| l.starts_with('/') && !l.chars().any(char::is_whitespace))
        .map(PathBuf::from)
        .find(|p| p.is_file())
}

fn command_for(args: &[String], env: &BTreeMap<String, String>, env_remove: &[String]) -> std::io::Result<Command> {
    let dirs = path_dirs(env);
    #[cfg(windows)]
    {
        Ok(windows_program(&dirs, args))
    }
    #[cfg(unix)]
    {
        Ok(unix_program(&dirs, env, env_remove, args))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let mut c = Command::new("claude");
        c.args(args);
        Ok(c)
    }
}

/// 자식 프로세스와 그 자손을 멈춘다
pub fn kill_tree(child: &mut Child) {
    let pid = child.id();
    #[cfg(unix)]
    {
        // SAFETY: 우리가 띄운 프로세스 묶음(pgid = pid)에 신호만 보낸다
        unsafe {
            libc::kill(-(pid as i32), libc::SIGTERM);
        }
        let deadline = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < deadline {
            if child.try_wait().ok().flatten().is_some() {
                return;
            }
            thread::sleep(Duration::from_millis(30));
        }
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000)
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// stdout 을 한 줄씩 읽어 채널로 보낸다. 길이 상한을 넘는 줄은 버리고 경고만 남긴다
pub fn spawn_stdout_reader(stdout: ChildStdout, tx: mpsc::Sender<String>) -> thread::JoinHandle<()> {
    thread::Builder::new()
        .name("claude-stream-read".into())
        .spawn(move || {
            let mut rd = std::io::BufReader::with_capacity(64 * 1024, stdout);
            let mut line = String::new();
            loop {
                line.clear();
                match rd.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if tx.send(line.clone()).is_err() {
                            break;
                        }
                    }
                }
            }
        })
        .expect("claude stdout 읽기 스레드")
}

/// stderr 을 한 줄씩 읽어 채널로 보낸다 (터미널 원본 로그에 남긴다)
pub fn spawn_stderr_reader(stderr: ChildStderr, tx: mpsc::Sender<String>) -> thread::JoinHandle<()> {
    thread::Builder::new()
        .name("claude-stream-stderr".into())
        .spawn(move || {
            let rd = std::io::BufReader::new(stderr);
            for line in rd.lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        })
        .expect("claude stderr 읽기 스레드")
}

/// claude 에 읽히는 그림 파일을 (media_type, base64) 로. 확장자로 형식을 가른다
pub fn image_payload(path: &str) -> Result<(String, String), String> {
    use base64::Engine as _;
    let bytes = std::fs::read(path).map_err(|e| format!("그림을 읽지 못했어요 ({path}): {e}"))?;
    // 내용 앞머리로 형식을 가르고, 모르면 확장자로 본다
    let media = if bytes.starts_with(b"\x89PNG") {
        "image/png"
    } else if bytes.starts_with(&[0xff, 0xd8]) {
        "image/jpeg"
    } else if bytes.starts_with(b"GIF8") {
        "image/gif"
    } else if bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else {
        match Path::new(path).extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
            Some("png") => "image/png",
            Some("jpg" | "jpeg") => "image/jpeg",
            Some("gif") => "image/gif",
            Some("webp") => "image/webp",
            Some("bmp") => "image/bmp",
            Some("tiff" | "tif") => "image/tiff",
            Some("heic") => "image/heic",
            other => return Err(format!("그림 형식이 아니에요: {}", other.unwrap_or("알 수 없음"))),
        }
    };
    Ok((media.to_string(), base64::engine::general_purpose::STANDARD.encode(bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_frames_and_keeps_unknown() {
        let init = parse_frame(r#"{"type":"system","subtype":"init","session_id":"s1","capabilities":["ui_surface_v1"]}"#).unwrap();
        assert!(matches!(init, StreamFrame::System(_)));
        let caps = Capabilities::from_init(init.value());
        assert!(caps.supports("ui_surface_v1") && !caps.supports("nope"));
        assert!(matches!(parse_frame(r#"{"type":"stream_event","event":{"type":"content_block_delta"}}"#).unwrap(), StreamFrame::StreamEvent(_)));
        assert!(matches!(parse_frame(r#"{"type":"mystery","field":{"x":1}}"#).unwrap(), StreamFrame::Other(_)));
        // 모르는 필드는 원래 값에 그대로 남는다
        let unknown = parse_frame(r#"{"type":"assistant","futureField":42}"#).unwrap();
        assert_eq!(unknown.value().get("futureField"), Some(&json!(42)));
        assert!(parse_frame("not json").is_none());
        assert!(parse_frame("").is_none());
    }

    #[test]
    fn builds_control_and_user_frames() {
        let req = control_request("id-1", "set_model", json!({"model":"opus"}));
        assert_eq!(req.pointer("/request/subtype").and_then(Value::as_str), Some("set_model"));
        assert_eq!(req.pointer("/request/model").and_then(Value::as_str), Some("opus"));
        let allow = control_allow("r", json!({"answers":{"q":"A"}}));
        assert_eq!(allow.pointer("/response/response/behavior").and_then(Value::as_str), Some("allow"));
        assert_eq!(allow.pointer("/response/response/updatedInput/answers/q").and_then(Value::as_str), Some("A"));
        assert_eq!(control_deny("r", "no").pointer("/response/response/behavior").and_then(Value::as_str), Some("deny"));
        let msg = user_message("안녕", &[], "u-1", "now");
        assert_eq!(msg.get("uuid").and_then(Value::as_str), Some("u-1"));
        assert_eq!(msg.get("priority").and_then(Value::as_str), Some("now"));
        assert_eq!(msg.pointer("/message/content").and_then(Value::as_str), Some("안녕"));
        // 그림은 text 와 image 조각으로 나뉜다
        let pic = user_message("봐", &[("image/png".into(), "AAAA".into())], "u-2", "later");
        let parts = pic.pointer("/message/content").and_then(Value::as_array).unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[1].pointer("/source/media_type").and_then(Value::as_str), Some("image/png"));
    }

    #[test]
    fn reads_initialize_capabilities() {
        let v = json!({"type":"control_response","response":{"subtype":"success","request_id":"r","response":{
            "capabilities":["a","b"],"claude_code_version":"2.1.351","current_permission_mode":"bypassPermissions",
            "commands":[{"name":"compact","builtin":true},{"name":"docx"}],
            "models":[{"value":"default"},{"value":"opus"}]
        }}});
        let c = Capabilities::from_initialize(&v);
        assert_eq!((c.names, c.claude_code_version.as_deref(), c.permission_mode.as_deref()), (vec!["a".into(), "b".into()], Some("2.1.351"), Some("bypassPermissions")));
        assert_eq!(c.commands, vec!["compact".to_string(), "docx".to_string()]);
        assert_eq!(c.models, vec!["default".to_string(), "opus".to_string()]);
    }

    #[test]
    fn keeps_tool_result_images_as_paste_ids() {
        use base64::Engine as _;
        let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
        let block = json!({"content":[{"type":"image","source":{"type":"base64","media_type":"image/png","data":png}}]});
        let ChatItem::ToolResult { images, text, .. } = tool_result_item("toolu_img", 0, &block) else { panic!() };
        assert_eq!(text, "[그림]");
        assert_eq!(images.len(), 1);
        let path = images[0].strip_prefix("paste:").expect("paste:<경로>");
        let bytes = std::fs::read(path).expect("그림 파일");
        assert_eq!(base64::engine::general_purpose::STANDARD.encode(&bytes), png);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn reads_usage_and_uuid() {
        let u = TokenUsage::from_usage(Some(&json!({"input_tokens":2,"cache_read_input_tokens":100,"cache_creation_input_tokens":30,"output_tokens":7})));
        assert_eq!((u.context_tokens(), u.output, u.input), (132, 7, 2));
        let id = new_uuid();
        assert_eq!(id.len(), 36);
        assert_eq!(id.as_bytes()[14], b'4');
    }
}
