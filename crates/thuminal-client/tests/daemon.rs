//! 데몬을 임시 폴더에 띄우고 클라이언트로 핵심 약속을 확인한다.
#![cfg(unix)] // /tmp · /bin/sh · 유닉스 셸을 쓰는 시험이다. Windows 는 windows.rs

use std::sync::Arc;
use std::time::Duration;

use thuminal_client::Client;
use thuminal_daemon::{Daemon, DaemonConfig, DaemonError};
use thuminal_engine_ghostty::GhosttyFactory;
use thuminal_protocol::paths::Paths;
use thuminal_protocol::{CreateSession, Event, KeyStep, Request, Response, ScreenFormat, SessionId, SnapshotFormat};
use thuminal_pty_portable::PortablePty;

fn config(home: &std::path::Path) -> DaemonConfig {
    DaemonConfig {
        paths: Paths::new(home),
        engine: Arc::new(GhosttyFactory),
        pty: Arc::new(PortablePty),
        vcs: Arc::new(thuminal_vcs_git::GitCli),
        claude_plugin: None,
        web_root: None,
        tailnet: None, screen_helper: None,
    }
}

/// 유닉스 소켓 경로 길이 제한(104바이트) 때문에 짧은 임시 폴더를 쓴다
fn short_tempdir() -> tempfile::TempDir {
    tempfile::Builder::new().prefix("thm").tempdir_in("/tmp").unwrap()
}

async fn start() -> (tempfile::TempDir, Paths) {
    let dir = short_tempdir();
    let daemon = Daemon::bind(config(dir.path())).unwrap();
    tokio::spawn(daemon.run());
    let paths = Paths::new(dir.path());
    (dir, paths)
}

fn cmd(args: &[&str]) -> CreateSession {
    CreateSession { command: args.iter().map(|s| s.to_string()).collect(), cols: 60, rows: 10, ..Default::default() }
}

async fn wait_screen(c: &Client, s: SessionId, needle: &str) -> String {
    for _ in 0..100 {
        let text = c.read_screen(s, ScreenFormat::Plain, true).await.unwrap();
        if text.contains(needle) {
            return text;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    panic!("화면에 {needle:?} 이 나오지 않았다");
}

/// 앱은 이 값이 자기 것과 다를 때만 데몬을 다시 시작한다
#[tokio::test]
async fn hello_carries_daemon_build() {
    let (_dir, paths) = start().await;
    let c = Client::connect(&paths, "test").await.unwrap();
    assert_eq!(c.daemon_build(), thuminal_protocol::DAEMON_BUILD);
    assert_eq!(thuminal_protocol::DAEMON_BUILD.len(), 16);
}

#[tokio::test]
async fn creates_session_and_reads_screen() {
    let (_dir, paths) = start().await;
    let c = Client::connect(&paths, "test").await.unwrap();
    let s = c.create(cmd(&["/bin/sh", "-c", "printf 'hello from pty'; sleep 30"])).await.unwrap();
    wait_screen(&c, s.id, "hello from pty").await;
    assert_eq!(c.list().await.unwrap().len(), 1);
}

#[tokio::test]
async fn reattach_after_client_disconnect_keeps_screen_and_io() {
    let (_dir, paths) = start().await;
    let id = {
        let a = Client::connect(&paths, "a").await.unwrap();
        let s = a.create(cmd(&["/bin/cat"])).await.unwrap();
        a.send_text(s.id, "before\n").await.unwrap();
        wait_screen(&a, s.id, "before").await;
        s.id
        // a 가 여기서 끊긴다
    };

    let b = Client::connect(&paths, "b").await.unwrap();
    let mut at = b.attach(id, SnapshotFormat::Vt).await.unwrap();
    assert!(String::from_utf8_lossy(&at.snapshot).contains("before"), "저장본에 이전 화면이 없다");
    assert_eq!(at.session.attached, 1);

    b.input(id, b"after\n".to_vec()).await.unwrap();
    let mut got = String::new();
    while !got.contains("after") {
        let chunk = tokio::time::timeout(Duration::from_secs(3), at.output.recv()).await.unwrap().unwrap();
        got.push_str(&String::from_utf8_lossy(&chunk));
    }

    let native = b.attach(id, SnapshotFormat::Native).await.unwrap();
    assert!(!native.snapshot.is_empty());
}

fn steps(keys: &[&str]) -> Vec<KeyStep> {
    keys.iter().map(|k| KeyStep { text: k.to_string(), wait_ms: 100 }).collect()
}

/// 폰에서 답하고 바로 앱 첫 화면으로 나가면 연결이 끊긴다. 그래도 남은 키를 끝까지 넣는다
#[tokio::test]
async fn keys_finish_after_the_screen_leaves() {
    let (_dir, paths) = start().await;
    let c = Client::connect(&paths, "test").await.unwrap();
    let s = c.create(cmd(&["/bin/cat"])).await.unwrap();
    let phone = Client::connect(&paths, "phone").await.unwrap();
    let keys = Request::SendKeys { session: s.id, keys: steps(&["one", " two", " three\n"]), asked_at: None };
    // 답을 기다리지 않고 나간다
    assert!(tokio::time::timeout(Duration::from_millis(50), phone.request(keys)).await.is_err());
    drop(phone);
    // 다른 화면이 바로 보낸 것은 그 뒤에 선다
    c.request(Request::SendKeys { session: s.id, keys: steps(&["four\n"]), asked_at: None }).await.unwrap();
    let text = wait_screen(&c, s.id, "four").await;
    assert!(text.contains("one two three"), "{text}");
}

/// 이미 답한 질문에 다시 답한 키는 새 메시지로 들어가지 않는다
#[tokio::test]
async fn answers_go_only_to_the_question_on_screen() {
    let (_dir, paths) = start().await;
    let c = Client::connect(&paths, "test").await.unwrap();
    let s = c.create(cmd(&["/bin/cat"])).await.unwrap();
    let report = |event: &str| Request::ReportAgent {
        session: s.id,
        kind: "claude".into(),
        profile: None,
        event: event.into(),
        agent_session_id: None,
        transcript: None,
        prompt: None,
        last_assistant_message: None,
        tool_name: Some("AskUserQuestion".into()),
        notification_type: None,
        source: None,
        model: None,
        cwd: None,
        agent_id: None,
        pid: None,
        background: None,
    };
    c.request(report("PreToolUse")).await.unwrap();
    let asked = c.list().await.unwrap()[0].agent.as_ref().unwrap().updated_at;
    let answer = |text: &str, at: u64| Request::SendKeys { session: s.id, keys: steps(&[text]), asked_at: Some(at) };
    // 앞서 다른 것을 물었을 때 고른 답
    c.request(answer("stale", asked - 1)).await.unwrap();
    let hook = async {
        tokio::time::sleep(Duration::from_millis(250)).await;
        c.request(report("PostToolUse")).await.unwrap();
    };
    // 두 번 눌러도 처음 것만 들어간다 (답했다는 훅은 키보다 늦게 온다)
    let (a, b, ()) = tokio::join!(c.request(answer("first", asked)), c.request(answer("second", asked)), hook);
    assert!(matches!((a.unwrap(), b.unwrap()), (Response::Ok, Response::Ok)));
    let text = wait_screen(&c, s.id, "first").await;
    assert!(!text.contains("stale") && !text.contains("second"), "{text}");
}

#[tokio::test]
async fn bell_and_desktop_notification_become_events() {
    let (_dir, paths) = start().await;
    let c = Client::connect(&paths, "test").await.unwrap();
    let mut events = c.events();
    // 벨 두 번(1초 안이라 한 번만 알린다), OSC 9 알림, OSC 777 알림(1초 안이라 버린다)
    let s = c
        .create(cmd(&["/bin/sh", "-c", r"printf 'a\007b\007'; printf '\033]9;done here\007'; printf '\033]777;notify;T;B\007'; sleep 30"]))
        .await
        .unwrap();
    let (mut bells, mut notes) = (0, Vec::new());
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while let Ok(Ok(e)) = tokio::time::timeout_at(deadline, events.recv()).await {
        match e {
            Event::SessionUpdated { session } if session.id == s.id && session.bell_at > 0 => bells += 1,
            Event::SessionNotification { session, title, body } if session == s.id => notes.push((title, body)),
            _ => {}
        }
    }
    let bell_at = c.list().await.unwrap().into_iter().find(|x| x.id == s.id).unwrap().bell_at;
    assert!(bell_at > 0);
    assert!(bells >= 1, "벨 이벤트가 없다");
    assert_eq!(notes, vec![(String::new(), "done here".to_string())]);
}

#[tokio::test]
async fn reports_exit_code_as_event() {
    let (_dir, paths) = start().await;
    let c = Client::connect(&paths, "test").await.unwrap();
    let mut events = c.events();
    let s = c.create(cmd(&["/bin/sh", "-c", "exit 7"])).await.unwrap();
    loop {
        let e = tokio::time::timeout(Duration::from_secs(3), events.recv()).await.unwrap().unwrap();
        if let Event::SessionExited { session, code } = e {
            assert_eq!(session, s.id);
            assert_eq!(code, Some(7));
            break;
        }
    }
}

#[tokio::test]
async fn rejects_other_protocol_major() {
    use thuminal_protocol::{ClientMessage, Frame, Request, ResponseResult, ServerMessage};
    use tokio::io::AsyncWriteExt;
    let (_dir, paths) = start().await;
    let (mut rd, mut wr) = thuminal_ipc::connect(&paths.socket()).await.unwrap();
    let hello = ClientMessage::Request { id: 1, request: Request::Hello { protocol_major: 99, protocol_minor: 0, client: "old".into() } };
    wr.write_all(&Frame::json(&hello).encode()).await.unwrap();
    let frame = thuminal_daemon::read_frame(&mut rd).await.unwrap().unwrap();
    let Frame::Json(bytes) = frame else { panic!("JSON 응답이 아니다") };
    let msg: ServerMessage = serde_json::from_slice(&bytes).unwrap();
    assert!(matches!(msg, ServerMessage::Response { result: ResponseResult::Err(_), .. }), "{msg:?}");
}

#[tokio::test]
async fn second_daemon_does_not_start() {
    let (dir, _paths) = start().await;
    assert!(matches!(Daemon::bind(config(dir.path())), Err(DaemonError::AlreadyRunning(Some(_)))));
}
