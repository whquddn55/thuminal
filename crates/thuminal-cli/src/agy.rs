//! Antigravity CLI(`agy`) 훅 → 데몬 알림.
//!
//! agy 는 훅(`hooks.json`)을 플러그인 폴더에서 읽는다. 한 실행에만 플러그인을 얹는 인자가 없어, 셸의 agy 실행기가
//! `thuminal agent agy-start` 로 전역 플러그인 폴더(`~/.gemini/config/plugins/thuminal`)에 훅 플러그인을 둔다.
//! 훅은 thuminal 실행기가 띄운 agy(`THUMINAL_AGY_SESSION` 이 있다)에서만 `thuminal agent report --kind agy` 를 부르고,
//! 그 밖에서는 입력만 읽고 `{}` 를 낸다. agy 1.5.21 에서 확인한 것:
//! - 훅 입력은 camelCase JSON: `hookEventName`, `conversationId`, `transcriptPath`, `modelName`, `cwd`, `lastUserInput`,
//!   PreInvocation 의 `invocationNum`(턴의 첫 모델 호출이 0), PostToolUse 의 `toolCall.name` · `error`, Stop 의 `terminationReason`
//! - 훅은 agy 환경을 물려받고 플러그인 폴더에서 `sh -c` 로 돈다. 출력은 JSON 이어야 한다 (`{}` 는 아무것도 바꾸지 않는다)
//! - 권한 묻기를 알리는 훅이 없다. PreToolUse 는 답(`decision`)이 권한을 정하므로 걸지 않는다
//!
//! 데몬은 claude 훅 이름으로 상태를 정하므로(`manager.rs` `next_agent`) 여기서 이름을 바꿔 보낸다:
//! SessionStart → SessionStart, 턴 첫 PreInvocation → UserPromptSubmit, PostToolUse(`error` 있음) → PostToolUse(Failure),
//! Stop(`ERROR`) → Stop(Failure), 실행기가 agy 가 끝난 뒤 보내는 SessionEnd → SessionEnd.

use std::path::{Path, PathBuf};

use serde_json::Value;
use thuminal_protocol::{AGENT_TEXT_MAX, Request, SessionId, clip_text};

pub const KIND: &str = "agy";

/// 훅 플러그인 이름 (agy 전역 플러그인 폴더 아래 폴더 이름)
const PLUGIN: &str = "thuminal";

const PLUGIN_JSON: &str = r#"{
  "name": "thuminal",
  "version": "1.0.0",
  "description": "thuminal 칸에 agy 상태(작업 중 · 응답 대기)와 대화를 보인다. thuminal 이 띄운 agy 에서만 알린다"
}
"#;

const HOOKS_JSON: &str = r#"{
  "thuminal": {
    "SessionStart": [{ "type": "command", "command": "./report.sh SessionStart", "timeout": 5 }],
    "PreInvocation": [{ "type": "command", "command": "./report.sh PreInvocation", "timeout": 5 }],
    "PostToolUse": [{ "matcher": "*", "hooks": [{ "type": "command", "command": "./report.sh PostToolUse", "timeout": 5 }] }],
    "Stop": [{ "type": "command", "command": "./report.sh Stop", "timeout": 5 }]
  }
}
"#;

const REPORT_SH: &str = r#"#!/bin/sh
# thuminal: agy 훅 알림을 thuminal 데몬에 전한다 (thuminal 이 만든 파일이다. 고치지 않는다)
# thuminal 의 agy 실행기가 띄운 agy 가 아니면(THUMINAL_AGY_SESSION 이 없으면) 아무것도 알리지 않는다.
# 출력은 agy 가 읽는 JSON 이다. 빈 객체는 아무것도 바꾸지 않는다
if [ -n "${THUMINAL_AGY_SESSION-}" ] && [ -n "${THUMINAL_CLI-}" ] && [ -x "$THUMINAL_CLI" ]; then
  "$THUMINAL_CLI" agent report --kind agy --event "$1" >/dev/null 2>&1
else
  cat >/dev/null 2>&1
fi
echo '{}'
"#;

/// agy 데이터 폴더 (`~/.gemini/antigravity-cli`)
fn data_dir() -> Option<PathBuf> {
    thuminal_protocol::paths::user_home().map(|h| h.join(".gemini").join("antigravity-cli"))
}

/// 대화 id 의 기록 파일 (훅이 주는 `transcriptPath` 와 같은 곳)
fn transcript_of(data: &Path, conversation: &str) -> PathBuf {
    data.join("brain").join(conversation).join(".system_generated").join("logs").join("transcript_full.jsonl")
}

/// 훅 플러그인을 `plugins` 폴더 아래에 둔다. 내용이 같으면 쓰지 않는다. 하나라도 새로 썼으면 true
pub fn install_plugin(plugins: &Path) -> std::io::Result<bool> {
    let dir = plugins.join(PLUGIN);
    std::fs::create_dir_all(&dir)?;
    let mut wrote = false;
    for (name, body) in [("plugin.json", PLUGIN_JSON), ("hooks.json", HOOKS_JSON), ("report.sh", REPORT_SH)] {
        let p = dir.join(name);
        if std::fs::read(&p).ok().as_deref() != Some(body.as_bytes()) {
            let tmp = dir.join(format!(".{name}.tmp"));
            std::fs::write(&tmp, body)?;
            std::fs::rename(&tmp, &p)?;
            wrote = true;
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join("report.sh");
        if std::fs::metadata(&p)?.permissions().mode() & 0o111 == 0 {
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755))?;
        }
    }
    Ok(wrote)
}

/// 대화를 열지 않는 실행인지 (`agy models`, `agy -p …` 같은 하위 명령 · 한 번 묻기)
fn one_shot(args: &[String]) -> bool {
    const SUBCOMMANDS: &[&str] = &[
        "acp", "agent", "agents", "changelog", "conversations", "help", "install", "mcp", "mic-serve", "models", "plugin", "plugins", "remote-control", "update",
    ];
    args.first().is_some_and(|a| SUBCOMMANDS.contains(&a.as_str()))
        || args.iter().any(|a| matches!(a.as_str(), "-p" | "--print" | "--prompt" | "-h" | "--help" | "-v" | "--version") || a.starts_with("--print=") || a.starts_with("--prompt="))
}

/// 이어 갈 대화 id: `--conversation <id>`(`-r`, `--resume`), `-c`(`--continue`) 면 이 폴더의 마지막 대화
/// (`cache/last_conversations.json`, 폴더 → 대화 id)
fn resumed_conversation(args: &[String], data: &Path, cwd: &Path) -> Option<String> {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if matches!(a.as_str(), "-r" | "--conversation" | "--resume") {
            return it.next().cloned();
        }
        if let Some(v) = a.strip_prefix("--conversation=").or_else(|| a.strip_prefix("--resume=")) {
            return Some(v.to_string());
        }
        if matches!(a.as_str(), "-c" | "--continue") {
            let last: Value = std::fs::read(data.join("cache").join("last_conversations.json")).ok().and_then(|b| serde_json::from_slice(&b).ok())?;
            return last.get(cwd.to_str()?)?.as_str().map(str::to_string);
        }
    }
    None
}

/// 실행기가 agy 를 띄우기 직전: 훅 플러그인을 두고, 대화를 여는 실행이면 시작을 알릴 요청을 만든다
/// (agy 는 첫 글을 보낼 때에야 SessionStart 훅을 부른다. 그 전에도 칸에 agy 가 보이게 한다)
pub fn start(session: SessionId, args: &[String]) -> Option<Request> {
    let home = thuminal_protocol::paths::user_home()?;
    if let Err(e) = install_plugin(&home.join(".gemini").join("config").join("plugins")) {
        eprintln!("agy 훅 플러그인을 두지 못했다: {e}");
    }
    if one_shot(args) {
        return None;
    }
    let cwd = std::env::current_dir().ok()?;
    let data = data_dir()?;
    let conversation = resumed_conversation(args, &data, &cwd).filter(|c| !c.is_empty() && c.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    let transcript = conversation.as_deref().map(|c| transcript_of(&data, c).to_string_lossy().into_owned());
    Some(Request::ReportAgent {
        session,
        kind: KIND.into(),
        profile: None,
        event: "SessionStart".into(),
        agent_session_id: conversation,
        transcript,
        prompt: None,
        last_assistant_message: None,
        tool_name: None,
        notification_type: None,
        source: Some("startup".into()),
        model: None,
        cwd: Some(cwd.to_string_lossy().into_owned()),
        agent_id: None,
        pid: None,
        background: None,
    })
}

/// 기록 끝에서 마지막 답 (`PLANNER_RESPONSE` 의 `content`)
fn last_answer(path: &str) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    const TAIL: u64 = 256 * 1024;
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(TAIL))).ok()?;
    let mut buf = Vec::new();
    f.take(TAIL).read_to_end(&mut buf).ok()?;
    String::from_utf8_lossy(&buf).lines().rev().find_map(|line| {
        let v: Value = serde_json::from_str(line.trim()).ok()?;
        if v.get("type")?.as_str()? != "PLANNER_RESPONSE" {
            return None;
        }
        v.get("content")?.as_str().filter(|s| !s.trim().is_empty()).map(str::to_string)
    })
}

/// agy 훅 JSON 을 데몬 요청으로. 알릴 것이 없는 훅이면 None
pub fn request(session: SessionId, event: Option<String>, payload: &Value) -> Option<Request> {
    let field = |k: &str| payload.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
    let hook = field("hookEventName").or(event)?;
    let transcript = field("transcriptPath");
    let mut prompt = None;
    let mut tool_name = None;
    let mut last_assistant_message = None;
    let mut source = None;
    let event = match hook.as_str() {
        "SessionStart" => {
            source = Some("startup".to_string());
            "SessionStart"
        }
        // 턴마다 모델을 여러 번 부른다. 턴의 첫 호출만 새 프롬프트다
        "PreInvocation" if payload.get("invocationNum").and_then(Value::as_u64).unwrap_or(0) == 0 => {
            prompt = field("lastUserInput").and_then(|p| clip_text(&p, AGENT_TEXT_MAX));
            "UserPromptSubmit"
        }
        "PostToolUse" => {
            tool_name = payload.pointer("/toolCall/name").and_then(Value::as_str).map(str::to_string);
            if field("error").is_some() { "PostToolUseFailure" } else { "PostToolUse" }
        }
        "Stop" => {
            last_assistant_message = transcript.as_deref().and_then(last_answer).and_then(|m| clip_text(&m, AGENT_TEXT_MAX));
            if field("terminationReason").as_deref() == Some("ERROR") { "StopFailure" } else { "Stop" }
        }
        "SessionEnd" => "SessionEnd",
        _ => return None,
    };
    Some(Request::ReportAgent {
        session,
        kind: KIND.into(),
        profile: None,
        event: event.into(),
        agent_session_id: field("conversationId"),
        transcript,
        prompt,
        last_assistant_message,
        tool_name,
        notification_type: None,
        source,
        model: field("modelName"),
        cwd: field("cwd"),
        agent_id: None,
        pid: None,
        background: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event_of(r: &Option<Request>) -> Option<&str> {
        match r {
            Some(Request::ReportAgent { event, .. }) => Some(event.as_str()),
            _ => None,
        }
    }

    /// agy 1.5.21 훅 입력 모양 (실제로 받은 것을 줄였다)
    fn hook(event: &str, extra: Value) -> Value {
        let mut v = json!({
            "conversationId": "8cb115a2-ce0d-41ef-afe3-5f2beab76c47",
            "cwd": "/w",
            "hookEventName": event,
            "lastUserInput": "목록 보여 줘",
            "modelName": "gemini-4-hydrogen-high",
            "transcriptPath": "/nonexistent/transcript_full.jsonl",
            "workspacePaths": ["/w"],
        });
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        v
    }

    #[test]
    fn maps_hooks_to_claude_names() {
        let s = SessionId(3);
        let r = request(s, None, &hook("SessionStart", json!({})));
        let Some(Request::ReportAgent { kind, event, agent_session_id, transcript, model, cwd, source, .. }) = r else { panic!() };
        assert_eq!((kind.as_str(), event.as_str(), source.as_deref()), ("agy", "SessionStart", Some("startup")));
        assert_eq!(agent_session_id.as_deref(), Some("8cb115a2-ce0d-41ef-afe3-5f2beab76c47"));
        assert_eq!((transcript.as_deref(), model.as_deref(), cwd.as_deref()), (Some("/nonexistent/transcript_full.jsonl"), Some("gemini-4-hydrogen-high"), Some("/w")));

        let r = request(s, None, &hook("PreInvocation", json!({"invocationNum": 0, "initialNumSteps": 1})));
        assert!(matches!(&r, Some(Request::ReportAgent { event, prompt: Some(p), .. }) if event == "UserPromptSubmit" && p == "목록 보여 줘"));
        assert!(request(s, None, &hook("PreInvocation", json!({"invocationNum": 1}))).is_none(), "턴 안의 다음 호출은 알리지 않는다");
        assert!(request(s, None, &hook("PostInvocation", json!({"invocationNum": 0}))).is_none());

        let call = json!({"toolCall": {"id": "call_1", "name": "run_command", "args": {"CommandLine": "ls"}}, "error": ""});
        let r = request(s, None, &hook("PostToolUse", call.clone()));
        assert!(matches!(&r, Some(Request::ReportAgent { event, tool_name: Some(t), .. }) if event == "PostToolUse" && t == "run_command"));
        let mut failed = call;
        failed["error"] = "exit status 1".into();
        assert_eq!(event_of(&request(s, None, &hook("PostToolUse", failed))), Some("PostToolUseFailure"));

        assert_eq!(event_of(&request(s, None, &hook("Stop", json!({"terminationReason": "NO_TOOL_CALL", "fullyIdle": true})))), Some("Stop"));
        assert_eq!(event_of(&request(s, None, &hook("Stop", json!({"terminationReason": "USER_CANCELED"})))), Some("Stop"));
        assert_eq!(event_of(&request(s, None, &hook("Stop", json!({"terminationReason": "ERROR", "error": "x"})))), Some("StopFailure"));
        // 실행기가 끝에 보내는 SessionEnd 는 입력이 없다
        assert_eq!(event_of(&request(s, Some("SessionEnd".into()), &Value::Null)), Some("SessionEnd"));
        assert!(request(s, None, &Value::Null).is_none());
    }

    #[test]
    fn stop_reads_last_answer() {
        let dir = tempfile::tempdir().unwrap();
        let t = dir.path().join("transcript_full.jsonl");
        let lines = [
            json!({"step_index":0,"type":"USER_INPUT","content":"<USER_REQUEST>\nhi\n</USER_REQUEST>"}),
            json!({"step_index":1,"type":"PLANNER_RESPONSE","content":"첫 답"}),
            json!({"step_index":2,"type":"PLANNER_RESPONSE","tool_calls":[{"name":"run_command","args":{}}]}),
            json!({"step_index":3,"type":"GENERIC","content":"Created At: x\nok"}),
        ];
        std::fs::write(&t, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
        let r = request(SessionId(1), None, &hook("Stop", json!({"transcriptPath": t.to_string_lossy()})));
        assert!(matches!(r, Some(Request::ReportAgent { last_assistant_message: Some(m), .. }) if m == "첫 답"));
    }

    #[test]
    fn plugin_is_written_once() {
        let dir = tempfile::tempdir().unwrap();
        assert!(install_plugin(dir.path()).unwrap());
        assert!(!install_plugin(dir.path()).unwrap(), "같으면 다시 쓰지 않는다");
        let hooks: Value = serde_json::from_slice(&std::fs::read(dir.path().join("thuminal/hooks.json")).unwrap()).unwrap();
        let events: Vec<&String> = hooks["thuminal"].as_object().unwrap().keys().collect();
        assert_eq!(events, ["PostToolUse", "PreInvocation", "SessionStart", "Stop"]);
        serde_json::from_str::<Value>(PLUGIN_JSON).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_ne!(std::fs::metadata(dir.path().join("thuminal/report.sh")).unwrap().permissions().mode() & 0o111, 0);
        }
    }

    /// 훅 스크립트: thuminal 실행기 밖이면 CLI 를 부르지 않고, 늘 `{}` 를 낸다
    #[cfg(unix)]
    #[test]
    fn report_script_is_quiet_outside_thuminal() {
        let dir = tempfile::tempdir().unwrap();
        install_plugin(dir.path()).unwrap();
        let log = dir.path().join("log");
        let cli = dir.path().join("cli");
        std::fs::write(&cli, format!("#!/bin/sh\ncat > /dev/null\necho \"$*\" >> {}\n", log.display())).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
        let run = |agy_session: Option<&str>| {
            let mut c = std::process::Command::new("sh");
            c.args(["-c", "./report.sh Stop"]).current_dir(dir.path().join("thuminal")).env("THUMINAL_CLI", &cli).env_remove("THUMINAL_AGY_SESSION");
            if let Some(s) = agy_session {
                c.env("THUMINAL_AGY_SESSION", s);
            }
            c.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped());
            let mut child = c.spawn().unwrap();
            use std::io::Write;
            child.stdin.take().unwrap().write_all(b"{\"hookEventName\":\"Stop\"}").unwrap();
            String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
        };
        assert_eq!(run(None), "{}\n");
        assert!(!log.exists());
        assert_eq!(run(Some("4")), "{}\n");
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "agent report --kind agy --event Stop\n");
    }

    #[test]
    fn finds_resumed_conversation() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("cache")).unwrap();
        std::fs::write(dir.path().join("cache/last_conversations.json"), r#"{"/w": "c-9"}"#).unwrap();
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let cwd = Path::new("/w");
        assert_eq!(resumed_conversation(&args(&["--conversation", "c-1"]), dir.path(), cwd).as_deref(), Some("c-1"));
        assert_eq!(resumed_conversation(&args(&["--model", "x", "-r", "c-2"]), dir.path(), cwd).as_deref(), Some("c-2"));
        assert_eq!(resumed_conversation(&args(&["--resume=c-3"]), dir.path(), cwd).as_deref(), Some("c-3"));
        assert_eq!(resumed_conversation(&args(&["-c"]), dir.path(), cwd).as_deref(), Some("c-9"));
        assert_eq!(resumed_conversation(&args(&["-c"]), dir.path(), Path::new("/other")), None);
        assert_eq!(resumed_conversation(&args(&[]), dir.path(), cwd), None);
        assert!(one_shot(&args(&["models"])) && one_shot(&args(&["-p", "hi"])) && !one_shot(&args(&["-c"])) && !one_shot(&args(&[])));
    }
}
