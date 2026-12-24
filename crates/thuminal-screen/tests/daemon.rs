//! 데몬 → 도우미 → 보는 쪽을 실제 실행 파일로 이어 본다. Linux 의 화면은 Xvfb, Windows 는 이 컴퓨터의 진짜 데스크톱이다.
#![cfg(any(target_os = "linux", windows))]

use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use thuminal_client::{Client, ClientError};
use thuminal_codec_openh264::OpenH264;
use thuminal_daemon::screen_helper::UserHelper;
use thuminal_daemon::{Daemon, DaemonConfig};
use thuminal_engine_ghostty::GhosttyFactory;
use thuminal_protocol::paths::Paths;
use thuminal_protocol::{Event as DaemonEvent, Request, Response, ScreenStatus};
use thuminal_pty_portable::PortablePty;
use thuminal_screen_core::viewer::{Ended, Event, Viewer};
use thuminal_vcs_git::GitCli;

#[cfg(target_os = "linux")]
struct Xvfb(std::process::Child);

#[cfg(target_os = "linux")]
impl Drop for Xvfb {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(target_os = "linux")]
fn xvfb() -> Option<(Xvfb, String)> {
    use std::io::Read;
    use std::process::{Command, Stdio};

    let spawned = Command::new("Xvfb").args(["-displayfd", "1", "-screen", "0", "640x480x24", "-nolisten", "tcp"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn();
    let mut child = match spawned {
        Ok(c) => c,
        Err(_) if std::env::var_os("CI").is_none() => return None,
        Err(e) => panic!("CI 에는 Xvfb 가 있어야 한다: {e}"),
    };
    let mut out = child.stdout.take().unwrap();
    let (mut number, mut b) = (String::new(), [0u8; 1]);
    while out.read(&mut b).unwrap() == 1 && b[0] != b'\n' {
        number.push(b[0] as char);
    }
    Some((Xvfb(child), number))
}

async fn screen(c: &Client, r: Request) -> ScreenStatus {
    match c.request(r).await.unwrap() {
        Response::ScreenStatus { screen } => screen,
        r => panic!("{r:?}"),
    }
}

#[test]
fn daemon_hands_out_tickets_and_reports_watchers() {
    #[cfg(target_os = "linux")]
    let _x = {
        let Some((x, number)) = xvfb() else { return };
        // SAFETY: 이 파일의 시험은 하나뿐이고 아직 다른 스레드가 환경을 읽지 않는다
        unsafe { std::env::set_var("THUMINAL_X11_DISPLAYS", number) };
        x
    };
    tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap().block_on(run());
}

async fn run() {
    // 유닉스 소켓 경로는 짧아야 한다
    let short = if cfg!(unix) { "/tmp".into() } else { std::env::temp_dir() };
    let dir = tempfile::Builder::new().prefix("tm").tempdir_in(short).unwrap();
    let paths = Paths::new(dir.path());
    let config = DaemonConfig {
        paths: paths.clone(),
        engine: Arc::new(GhosttyFactory),
        pty: Arc::new(PortablePty),
        vcs: Arc::new(GitCli),
        claude_plugin: None,
        web_root: None,
        tailnet: None,
        screen_helper: Some(Arc::new(UserHelper(env!("CARGO_BIN_EXE_thuminal-screen").into()))),
    };
    let daemon = Daemon::bind(config).unwrap();
    tokio::spawn(daemon.run());
    let c = Client::connect(&paths, "시험 앱").await.unwrap();
    let mut events = c.events();
    let mut watching = async |n: usize| loop {
        let e = tokio::time::timeout(Duration::from_secs(10), events.recv()).await.expect("소식이 온다").unwrap();
        if let DaemonEvent::ScreenWatchersChanged { watchers } = e
            && watchers.len() == n
        {
            return watchers;
        }
    };
    let status = screen(&c, Request::GetScreen).await;
    assert!(status.available && status.allowed && status.watchers.is_empty());

    let connect = async || {
        let (port, fingerprint, ticket) = match c.request(Request::OpenScreen).await.unwrap() {
            Response::ScreenOffer { port, fingerprint, ticket } => (port, fingerprint, ticket),
            r => panic!("{r:?}"),
        };
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let on = Arc::new(move |e| drop(tx.lock().unwrap().send(e)));
        let v = Viewer::connect(([127, 0, 0, 1], port).into(), &fingerprint, ticket, Arc::new(OpenH264), on).await.unwrap();
        (v, rx)
    };
    let next = |rx: &mpsc::Receiver<Event>| rx.recv_timeout(Duration::from_secs(10)).expect("소식이 온다");

    // 화면이 온다
    let (v, rx) = connect().await;
    let Event::Welcome { monitors, .. } = next(&rx) else { panic!() };
    #[cfg(target_os = "linux")]
    assert_eq!((monitors[0].width, monitors[0].height), (640, 480));
    // 홀수 크기는 한 줄을 버린다
    let width = monitors[0].width & !1;
    assert_eq!(watching(1).await[0].name, "시험 앱");
    v.open(monitors[0].id, 0);
    while !matches!(next(&rx), Event::Frame(f) if f.picture.width == width) {}

    // 둘째 창은 떠 있는 도우미를 그대로 쓴다
    let (second, _rx2) = connect().await;
    watching(2).await;
    drop(second);
    watching(1).await;

    // 끄면 보던 창이 끊기고, 새로 열 수 없다
    assert!(!screen(&c, Request::SetScreen { allowed: false }).await.allowed);
    loop {
        if let Event::Disconnected(why) = next(&rx) {
            assert_eq!(why, Some(Ended::Kicked));
            break;
        }
    }
    watching(0).await;
    match c.request(Request::OpenScreen).await {
        Err(ClientError::Daemon(_, message)) => assert!(message.contains("허용하지 않아요"), "{message}"),
        r => panic!("{r:?}"),
    }
    assert!(screen(&c, Request::SetScreen { allowed: true }).await.allowed);

    // 도우미가 갑자기 죽어도(그래픽 드라이버가 끌고 가기도 한다) 보던 창이 알고, 다시 열면 새 도우미가 화면을 준다
    let (_v, rx) = connect().await;
    watching(1).await;
    kill_helper();
    while !matches!(next(&rx), Event::Disconnected(Some(Ended::Lost(_)))) {}
    watching(0).await;
    let (v, rx) = connect().await;
    v.open(monitors[0].id, 0);
    while !matches!(next(&rx), Event::Frame(_)) {}
}

/// 이 시험이 띄운 도우미만 죽인다. 이 컴퓨터에 도는 다른 도우미는 건드리지 않는다
fn kill_helper() {
    let me = std::process::id();
    let mut kill = if cfg!(windows) {
        let mut c = std::process::Command::new("powershell");
        c.args(["-NoProfile", "-Command", &format!("Get-CimInstance Win32_Process -Filter \"ParentProcessId={me} AND Name='thuminal-screen.exe'\" | ForEach-Object {{ Stop-Process -Id $_.ProcessId -Force }}")]);
        c
    } else {
        let mut c = std::process::Command::new("pkill");
        c.args(["-KILL", "-P", &me.to_string(), "thuminal-screen"]);
        c
    };
    assert!(kill.status().unwrap().success());
}
