//! 구조화 claude 세션: 모델 · 생각 강도가 claude 의 실제 값과 맞는지, 다시 띄워도 이어지는지, 인자로 준 시킨 말이 가는지 본다.
//! 실제 claude(2.1.358)의 stream-json 응답 모양을 흉내 낸 가짜 claude 를 쓴다. PATH 를 바꾸므로 이 파일에는 시험을 하나만 둔다.
#![cfg(unix)]

use std::sync::Arc;
use std::time::Duration;

use thuminal_client::Client;
use thuminal_daemon::{Daemon, DaemonConfig};
use thuminal_engine_ghostty::GhosttyFactory;
use thuminal_protocol::paths::Paths;
use thuminal_protocol::{ChatControlOp, CreateSession, Request, SessionId, SessionInfo, SessionState};
use thuminal_pty_portable::PortablePty;

/// `/slow` 를 받으면 옛 모델 프레임을 내는 턴을 열어 두고 `/end` 에 닫는다. 모르는 강도에도 성공이라고 답한다
const FAKE: &str = r#"#!/usr/bin/env python3
import sys, json
a = sys.argv[1:]
arg = lambda k, d: a[len(a) - 1 - a[::-1].index(k) + 1] if k in a else d
ids = {"haiku": "claude-haiku-5-5", "sonnet": "claude-sonnet-5-6", "default": "claude-opus-5-6"}
model, effort, turn = arg("--model", "claude-opus-5-6"), arg("--effort", "medium"), None
def out(v): print(json.dumps(v), flush=True)
def frames(m):
    out({"type": "stream_event", "parent_tool_use_id": None, "event": {"type": "message_start", "message": {"id": "m", "model": m, "usage": {}}}})
def end(): out({"type": "result", "subtype": "success", "uuid": "r", "duration_ms": 1, "is_error": False, "result": "", "session_id": "s-1"})
for line in sys.stdin:
    v = json.loads(line)
    if v["type"] == "control_request":
        r, body = v["request"], {}
        k = r["subtype"]
        if k == "set_model":
            model = ids.get(r["model"], r["model"]); body = {"model": model}
        elif k == "apply_flag_settings":
            e = r["settings"]["effortLevel"]
            if e in ("low", "medium", "high"): effort = e
            body = None
        elif k == "get_settings": body = {"applied": {"model": model, "effort": effort}}
        out({"type": "control_response", "response": {"subtype": "success", "request_id": v["request_id"], "response": body}})
        if turn: frames(turn)
    elif v["type"] == "user":
        c = v["message"]["content"]
        text = c if isinstance(c, str) else c[0].get("text", "")
        out({"type": "system", "subtype": "init", "session_id": "s-1", "model": model, "permissionMode": "default"})
        if text == "bye": sys.exit(0)
        if text == "slow": turn = model; frames(turn)
        else: turn = None; end()
"#;

async fn info(c: &Client, id: SessionId) -> SessionInfo {
    c.list().await.unwrap().into_iter().find(|s| s.id == id).unwrap()
}

fn shown(i: &SessionInfo) -> (Option<String>, Option<String>) {
    let u = i.agent.as_ref().and_then(|a| a.usage.clone()).unwrap_or_default();
    (u.model_id, u.effort)
}

async fn until(c: &Client, id: SessionId, what: &str, ok: impl Fn(&SessionInfo) -> bool) -> SessionInfo {
    let mut last = None;
    for _ in 0..200 {
        let i = info(c, id).await;
        if ok(&i) {
            return i;
        }
        last = Some(i);
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    panic!("{what}: {last:?}");
}

async fn send(c: &Client, session: SessionId, text: &str) {
    c.request(Request::ChatSend { session, text: text.into(), images: vec![], uuid: None, priority: None }).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn model_and_effort_follow_claude() {
    let root = tempfile::Builder::new().prefix("thm").tempdir_in("/tmp").unwrap();
    let bin = root.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("claude"), FAKE).unwrap();
    std::process::Command::new("chmod").arg("+x").arg(bin.join("claude")).status().unwrap();
    unsafe {
        std::env::set_var("HOME", root.path());
        std::env::set_var("CLAUDE_CONFIG_DIR", root.path().join("claude"));
        std::env::set_var("PATH", format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default()));
    }
    let data = root.path().join("data");
    let d = Daemon::bind(DaemonConfig {
        paths: Paths::new(&data),
        engine: Arc::new(GhosttyFactory),
        pty: Arc::new(PortablePty),
        vcs: Arc::new(thuminal_vcs_git::GitCli),
        claude_plugin: None,
        web_root: None,
        tailnet: None,
        screen_helper: None,
    })
    .unwrap();
    tokio::spawn(d.run());
    let c = Client::connect(&Paths::new(&data), "test").await.unwrap();
    let create = |args: &[&str]| CreateSession { command: args.iter().map(|a| a.to_string()).collect(), cwd: Some("/tmp".into()), cols: 80, rows: 24, ..Default::default() };
    let pair = |m: &str, e: &str| (Some(m.to_string()), Some(e.to_string()));
    let control = |session, control| c.request(Request::ChatControl { session, control });

    // 글을 보내기 전에도 지금 모델 · 강도를 안다
    let s = c.create(create(&["claude"])).await.unwrap().id;
    until(&c, s, "처음 값", |i| shown(i) == pair("claude-opus-5-6", "medium")).await;

    // 답하는 중에 바꾼다: 그 턴의 남은 프레임은 옛 모델로 오지만 표시는 새 값에 머문다
    send(&c, s, "slow").await;
    until(&c, s, "일하는 중", |i| i.agent.as_ref().is_some_and(|a| a.session_id.is_some())).await;
    control(s, ChatControlOp::SetModel { model: "sonnet".into() }).await.unwrap();
    control(s, ChatControlOp::SetEffort { effort: "high".into() }).await.unwrap();
    assert_eq!(shown(&info(&c, s).await), pair("claude-sonnet-5-6", "high"), "응답이 왔을 때 이미 새 값이다");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(shown(&info(&c, s).await), pair("claude-sonnet-5-6", "high"));
    send(&c, s, "end").await;
    until(&c, s, "턴 끝", |i| i.agent.as_ref().is_some_and(|a| a.turn_ended_at.is_some())).await;

    // claude 가 성공이라고 해도 적용되지 않았으면 오류다
    assert!(control(s, ChatControlOp::SetEffort { effort: "bogus".into() }).await.is_err());
    let i = info(&c, s).await;
    assert_eq!(shown(&i), pair("claude-sonnet-5-6", "high"));

    // 고른 것은 세션 명령에 남아, claude 를 다시 띄워도(전체 되감기) 이어진다
    assert_eq!(i.command.join(" "), "claude --model claude-sonnet-5-6 --effort high");
    control(s, ChatControlOp::Rewind { user_message_id: None }).await.unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(shown(&info(&c, s).await), pair("claude-sonnet-5-6", "high"));
    // 기본 모델로 돌리면 명령에서도 빠진다
    control(s, ChatControlOp::SetModel { model: "default".into() }).await.unwrap();
    let i = until(&c, s, "기본 모델", |i| shown(i).0.as_deref() == Some("claude-opus-5-6")).await;
    assert_eq!(i.command.join(" "), "claude --effort high");

    // 인자로 준 시킨 말은 첫 메시지로 간다. 대화가 아닌 명령은 터미널에서 돈다
    let s = c.create(create(&["claude", "--model", "haiku", "고쳐 줘"])).await.unwrap();
    assert!(s.structured);
    assert_eq!(s.command.join(" "), "claude --model haiku");
    until(&c, s.id, "시킨 말", |i| i.agent.as_ref().is_some_and(|a| a.prompt.as_deref() == Some("고쳐 줘") && a.turn_ended_at.is_some())).await;
    assert!(!c.create(create(&["claude", "mcp", "list"])).await.unwrap().structured);

    // 끝난 세션은 기록 파일이 있을 때만 이어 갈 번호를 준다
    let bye = async || {
        let s = c.create(create(&["claude"])).await.unwrap().id;
        send(&c, s, "안녕").await;
        until(&c, s, "첫 답", |i| i.agent.as_ref().is_some_and(|a| a.turn_ended_at.is_some())).await;
        send(&c, s, "bye").await;
        until(&c, s, "끝남", |i| matches!(i.state, SessionState::Exited { .. })).await.resume_id
    };
    assert_eq!(bye().await, None);
    let project = root.path().join("claude/projects/p");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("s-1.jsonl"), "").unwrap();
    assert_eq!(bye().await.as_deref(), Some("s-1"));
}
