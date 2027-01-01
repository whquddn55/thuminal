//! 데몬 → 도우미 → 보는 쪽을 실제 실행 파일로 이어 본다. Linux 의 화면은 Xvfb, Windows 는 이 컴퓨터의 진짜 데스크톱이고,
//! macOS 는 도우미 앱을 LaunchServices 로 띄운다.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use thuminal_client::Client;
#[cfg(not(target_os = "macos"))]
use thuminal_client::ClientError;
use thuminal_codec_openh264::OpenH264;
use thuminal_daemon::screen_helper::UserHelper;
use thuminal_daemon::{Daemon, DaemonConfig};
use thuminal_engine_ghostty::GhosttyFactory;
use thuminal_protocol::paths::Paths;
#[cfg(not(target_os = "macos"))]
use thuminal_protocol::Event as DaemonEvent;
use thuminal_protocol::{Request, Response, ScreenStatus};
use thuminal_pty_portable::PortablePty;
#[cfg(not(target_os = "macos"))]
use thuminal_screen_core::viewer::Ended;
use thuminal_screen_core::viewer::{Event, Viewer};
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

/// 도우미를 `helper` 로 띄우는 데몬과 그 연결
async fn daemon(paths: &Paths, helper: PathBuf) -> Client {
    let config = DaemonConfig {
        paths: paths.clone(),
        engine: Arc::new(GhosttyFactory),
        pty: Arc::new(PortablePty),
        vcs: Arc::new(GitCli),
        claude_plugin: None,
        web_root: None,
        tailnet: None,
        screen_helper: Some(Arc::new(UserHelper(helper))),
    };
    let daemon = Daemon::bind(config).unwrap();
    tokio::spawn(daemon.run());
    Client::connect(paths, "시험 앱").await.unwrap()
}

async fn open(c: &Client) -> (Viewer, mpsc::Receiver<Event>) {
    let (port, fingerprint, ticket) = match c.request(Request::OpenScreen).await.unwrap() {
        Response::ScreenOffer { port, fingerprint, ticket } => (port, fingerprint, ticket),
        r => panic!("{r:?}"),
    };
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let on = Arc::new(move |e| drop(tx.lock().unwrap().send(e)));
    let v = Viewer::connect(([127, 0, 0, 1], port).into(), &fingerprint, ticket, Arc::new(OpenH264), on).await.unwrap();
    (v, rx)
}

fn next(rx: &mpsc::Receiver<Event>) -> Event {
    rx.recv_timeout(Duration::from_secs(10)).expect("소식이 온다")
}

async fn screen(c: &Client, r: Request) -> ScreenStatus {
    match c.request(r).await.unwrap() {
        Response::ScreenStatus { screen } => screen,
        r => panic!("{r:?}"),
    }
}

#[cfg(not(target_os = "macos"))]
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

#[cfg(not(target_os = "macos"))]
async fn run() {
    // 유닉스 소켓 경로는 짧아야 한다
    let short = if cfg!(unix) { "/tmp".into() } else { std::env::temp_dir() };
    let dir = tempfile::Builder::new().prefix("tm").tempdir_in(short).unwrap();
    let paths = Paths::new(dir.path());
    let c = daemon(&paths, env!("CARGO_BIN_EXE_thuminal-screen").into()).await;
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

    // 더한 가상 모니터가 없으면 기다리지 않고 답한다
    let asked = std::time::Instant::now();
    assert_eq!(screen(&c, Request::RemoveScreenMonitors).await.monitors, 0);
    assert!(asked.elapsed() < Duration::from_secs(2));

    // 권한: 이 OS 에 있는 것만 답하고, 답을 받은 파일을 남기지 않는다
    let Response::ScreenAccess { access } = c.request(Request::ScreenAccess { ask: None }).await.unwrap() else { panic!() };
    println!("{access:?}");
    assert_eq!((access.screen, access.input), (None, None));
    assert!(!std::fs::read_dir(dir.path()).unwrap().any(|f| f.unwrap().file_name().to_string_lossy().starts_with("screen-access")));

    let connect = async || open(&c).await;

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
#[cfg(not(target_os = "macos"))]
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

/// 도우미 앱이 LaunchServices 로 떠서 데몬에 붙고, 권한이 있으면 화면을, 없으면 무엇을 켜야 하는지를 보낸다.
/// 권한 창이 뜨므로 쓰고 있는 맥에서는 돌리지 않는다 (`THUMINAL_LIVE=1` 이나 CI 에서만)
#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread")]
async fn daemon_launches_the_helper_app() {
    if std::env::var_os("CI").is_none() && std::env::var_os("THUMINAL_LIVE").is_none() {
        return;
    }
    let dir = tempfile::Builder::new().prefix("tm").tempdir_in("/tmp").unwrap();
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts/bundle-screen-app.sh");
    let made = std::process::Command::new(script).arg(env!("CARGO_BIN_EXE_thuminal-screen")).arg(dir.path()).arg("debug").status().unwrap();
    assert!(made.success());
    let paths = Paths::new(dir.path().join("home"));
    std::fs::create_dir_all(dir.path().join("home")).unwrap();
    let c = daemon(&paths, dir.path().join("thuminal-screen.app")).await;
    let status = screen(&c, Request::GetScreen).await;
    assert!(status.available && status.allowed);

    let (v, rx) = open(&c).await;
    let Event::Welcome { monitors, .. } = next(&rx) else { panic!() };
    eprintln!("모니터: {monitors:?}");
    if let Some(m) = monitors.first() {
        v.open(m.id, 0);
        while !matches!(next(&rx), Event::Frame(f) if (f.picture.width, f.picture.height) == (m.width & !1, m.height & !1)) {}
    } else {
        let Event::NoMonitors { message, waiting } = next(&rx) else { panic!() };
        eprintln!("{message}");
        assert!(waiting && message.contains("화면 기록을 허용해"));
    }
    // 도우미의 기록은 LaunchServices 를 거쳐도 데이터 폴더에 남는다
    let log = std::fs::read_to_string(dir.path().join("home/logs/screen.log")).unwrap();
    assert!(log.contains("screen_host_ready"), "{log}");
    // 끄면 도우미가 끝난다
    assert!(!screen(&c, Request::SetScreen { allowed: false }).await.allowed);
}
