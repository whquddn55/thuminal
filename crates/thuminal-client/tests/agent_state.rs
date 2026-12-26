//! 에이전트 상태가 훅만으로는 알 수 없는 때(강제로 끝난 claude, 시작 전에 묻는 창, 껐다 켠 대화)에도 맞는지 확인한다.
//! claude 대신 `sleep` 을 띄우고 훅 알림을 직접 보낸다.
#![cfg(unix)] // /tmp · /bin/sh 를 쓰는 시험이다

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use thuminal_client::Client;
use thuminal_daemon::{Daemon, DaemonConfig};
use thuminal_engine_ghostty::GhosttyFactory;
use thuminal_protocol::paths::Paths;
use thuminal_protocol::{AgentInfo, AgentState, BackgroundKind, CreateSession, Request, SessionId, SessionInfo};
use thuminal_pty_portable::PortablePty;

async fn start() -> (tempfile::TempDir, Client) {
    let dir = tempfile::Builder::new().prefix("thm").tempdir_in("/tmp").unwrap();
    let daemon = Daemon::bind(DaemonConfig {
        paths: Paths::new(dir.path()),
        engine: Arc::new(GhosttyFactory),
        pty: Arc::new(PortablePty),
        vcs: Arc::new(thuminal_vcs_git::GitCli),
        claude_plugin: None,
        web_root: None,
        tailnet: None,
        screen_helper: None,
    })
    .unwrap();
    tokio::spawn(daemon.run());
    let c = Client::connect(&Paths::new(dir.path()), "test").await.unwrap();
    (dir, c)
}

async fn terminal(c: &Client, script: &str) -> SessionId {
    let req = CreateSession { command: vec!["/bin/sh".into(), "-c".into(), script.into()], cols: 60, rows: 10, ..Default::default() };
    c.create(req).await.unwrap().id
}

/// 가짜 claude 프로세스. 끝나면 정리한다
struct Fake(Child);

impl Fake {
    fn new() -> Self {
        Self(Command::new("sleep").arg("60").spawn().unwrap())
    }
    fn pid(&self) -> u32 {
        self.0.id()
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

async fn hook(c: &Client, s: SessionId, event: &str, fields: Value) {
    let mut v = json!({ "type": "report_agent", "session": s, "kind": "claude", "event": event });
    v.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
    c.request(serde_json::from_value::<Request>(v).unwrap()).await.unwrap();
}

async fn session(c: &Client, s: SessionId) -> SessionInfo {
    c.list().await.unwrap().into_iter().find(|i| i.id == s).unwrap()
}

async fn agent(c: &Client, s: SessionId) -> Option<AgentInfo> {
    session(c, s).await.agent
}

/// 데몬이 1초마다 보는 것이 반영될 때까지 기다린다
async fn wait_agent(c: &Client, s: SessionId, what: &str, ok: impl Fn(&Option<AgentInfo>) -> bool) {
    let mut last = None;
    for _ in 0..100 {
        last = agent(c, s).await;
        if ok(&last) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{what}: {last:?}");
}

#[tokio::test]
async fn killed_claude_leaves_no_state() {
    let (_dir, c) = start().await;
    let s = terminal(&c, "cat").await;
    let claude = Fake::new();
    let pid = json!({ "pid": claude.pid() });
    hook(&c, s, "SessionStart", pid.clone()).await;
    hook(&c, s, "UserPromptSubmit", pid).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(agent(&c, s).await.unwrap().state, AgentState::Working, "살아 있는 동안은 그대로다");
    drop(claude);
    wait_agent(&c, s, "강제로 끝난 claude 가 남았다", Option::is_none).await;
}

#[tokio::test]
async fn hooks_of_another_claude_are_ignored() {
    let (_dir, c) = start().await;
    let s = terminal(&c, "cat").await;
    let (old, new) = (Fake::new(), Fake::new());
    let from = |pid: u32, id: &str| json!({ "pid": pid, "agent_session_id": id, "source": "startup" });
    // 새 claude 가 이 터미널을 넘겨받으면, 앞 claude 가 뒤늦게 보낸 것은 버린다
    hook(&c, s, "SessionStart", from(old.pid(), "old")).await;
    hook(&c, s, "SessionStart", from(new.pid(), "new")).await;
    hook(&c, s, "Stop", from(old.pid(), "old")).await;
    hook(&c, s, "SessionEnd", from(old.pid(), "old")).await;
    let a = agent(&c, s).await.expect("살아 있는 claude 가 지워졌다");
    assert_eq!((a.session_id.as_deref(), a.turn_ended_at), (Some("new"), None));
    // claude 가 도구로 띄운 claude 는 바깥 claude 의 상태를 바꾸지 않는다
    let mut outer = Command::new("/bin/sh").args(["-c", "sleep 60 & echo $!; wait"]).stdout(Stdio::piped()).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(outer.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let inner: u32 = line.trim().parse().unwrap();
    hook(&c, s, "SessionStart", from(outer.id(), "outer")).await;
    hook(&c, s, "SessionStart", from(inner, "inner")).await;
    hook(&c, s, "SessionEnd", from(inner, "inner")).await;
    let id = agent(&c, s).await.expect("바깥 claude 가 지워졌다").session_id;
    let _ = Command::new("kill").arg(inner.to_string()).status();
    let _ = outer.wait();
    assert_eq!(id.as_deref(), Some("outer"));
    // 번호를 모르는 알림(옛 CLI)은 그대로 받는다
    hook(&c, s, "SessionEnd", json!({})).await;
    assert!(agent(&c, s).await.is_none());
}

#[tokio::test]
async fn trust_dialog_calls_the_user_before_any_hook() {
    let (_dir, c) = start().await;
    let s = terminal(&c, r"printf 'Is this a project you trust?\n1. Yes\n\nEnter to confirm\n'; read x; printf '\033[2J\033[H'; cat").await;
    let claude = Fake::new();
    hook(&c, s, "Launch", json!({ "pid": claude.pid() })).await;
    wait_agent(&c, s, "묻는 창이 부름으로 보이지 않는다", |a| a.as_ref().is_some_and(|a| a.state == AgentState::NeedsAttention)).await;
    c.send_text(s, "\n").await.unwrap();
    wait_agent(&c, s, "답한 창이 부름으로 남았다", Option::is_none).await;
    hook(&c, s, "SessionStart", json!({ "pid": claude.pid(), "agent_session_id": "x", "source": "startup" })).await;
    let a = agent(&c, s).await.unwrap();
    assert_eq!((a.state, a.turn_ended_at), (AgentState::Idle, None));
}

#[tokio::test]
async fn resumed_talk_shows_how_it_ended() {
    let (dir, c) = start().await;
    let s = terminal(&c, "cat").await;
    let path = dir.path().join("t.jsonl");
    let user = r#"{"type":"user","timestamp":"2026-01-02T03:04:05.000Z","message":{"role":"user","content":"고쳐 줘"}}"#;
    let said = r#"{"type":"assistant","timestamp":"2026-01-02T03:05:00.000Z","message":{"model":"m","content":[{"type":"text","text":"다 했어요"}]}}"#;
    let fields = json!({ "agent_session_id": "x", "transcript": path, "source": "resume" });
    std::fs::write(&path, format!("{user}\n{said}\n")).unwrap();
    hook(&c, s, "SessionStart", fields.clone()).await;
    let i = session(&c, s).await;
    let a = i.agent.clone().unwrap();
    assert_eq!((a.state, a.interrupted, a.last_assistant_message.as_deref(), a.prompt.as_deref()), (AgentState::Idle, false, Some("다 했어요"), Some("고쳐 줘")));
    assert_eq!(i.last_worked(), a.turn_ended_at.unwrap(), "이어 붙이기만 한 것은 방금 일한 것이 아니다");
    assert!(i.seen_at >= a.turn_ended_at.unwrap(), "옛 대화를 연 것은 새 답이 아니다");
    // 일하다 끊긴 대화
    std::fs::write(&path, format!("{user}\n")).unwrap();
    hook(&c, s, "SessionStart", fields.clone()).await;
    assert!(agent(&c, s).await.unwrap().interrupted);
    // 새 대화는 비어 있다
    hook(&c, s, "SessionStart", json!({ "agent_session_id": "y", "transcript": path, "source": "clear" })).await;
    let a = agent(&c, s).await.unwrap();
    assert_eq!((a.turn_ended_at, a.interrupted, a.prompt), (None, false, None));
}

#[tokio::test]
async fn background_list_follows_the_hook_then_the_transcript() {
    let (dir, c) = start().await;
    let s = terminal(&c, "cat").await;
    let path = dir.path().join("t.jsonl");
    std::fs::write(&path, "").unwrap();
    hook(&c, s, "UserPromptSubmit", json!({ "transcript": path })).await;
    let tasks = json!([{ "id": "b1", "kind": "shell", "label": "개발 서버" }, { "id": "a1", "kind": "agent" }]);
    hook(&c, s, "Stop", json!({ "transcript": path, "background": tasks })).await;
    let a = agent(&c, s).await.unwrap();
    assert!(a.waits_for_agents() && a.background_tasks == 2, "{a:?}");
    // 서브에이전트가 끝났다고 기록에 남으면 명령만 남는다
    std::fs::write(&path, "{\"type\":\"queue-operation\",\"operation\":\"enqueue\",\"content\":\"<task-notification><task-id>a1</task-id><status>completed</status></task-notification>\"}\n").unwrap();
    wait_agent(&c, s, "끝난 서브에이전트가 남았다", |a| a.as_ref().is_some_and(|a| a.background_tasks == 1)).await;
    let left = agent(&c, s).await.unwrap().background;
    assert_eq!((left[0].id.as_str(), left[0].kind, left[0].label.as_deref()), ("b1", BackgroundKind::Shell, Some("개발 서버")));
}
