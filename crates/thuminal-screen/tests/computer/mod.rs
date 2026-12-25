//! 클립보드를 나누는 컴퓨터 하나 = 데몬 하나 + 그 도우미. OS 마다 다른 것은 도우미가 볼 클립보드([`Desk`])뿐이다.
//! tailnet 은 가짜를 끼운다: 127.0.0.1 로 온 상대를 같은 계정의 기기로 본다.
#![allow(dead_code, reason = "시험 파일마다 쓰는 것이 다르다")]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use thuminal_client::Client;
use thuminal_daemon::screen_helper::{ScreenHelper, UserHelper};
use thuminal_daemon::tailnet::{self, Node, ReadFuture, Snapshot, Tailnet};
use thuminal_daemon::{Daemon, DaemonConfig};
use thuminal_engine_ghostty::GhosttyFactory;
use thuminal_protocol::paths::Paths;
use thuminal_protocol::*;
use thuminal_pty_portable::PortablePty;
use thuminal_vcs_git::GitCli;

/// 도우미가 볼 클립보드
pub trait Desk {
    /// 이 클립보드를 보게 띄울 도우미. `dir`(데몬의 데이터 폴더) 안에 만들어도 된다
    fn helper(&self, dir: &Path) -> PathBuf;
}

struct FakeNet(Mutex<Snapshot>);

impl Tailnet for FakeNet {
    fn read(&self) -> ReadFuture<'_> {
        let s = self.0.lock().unwrap().clone();
        Box::pin(async move { Ok(s) })
    }
}

fn node(id: &str, port: u16, user: i64) -> Node {
    Node { id: id.into(), name: id.into(), dns: String::new(), os: "linux".into(), ips: vec!["127.0.0.1".parse().unwrap()], user, tagged: false, online: true, path: tailnet::Path::Unknown, port }
}

pub fn free_port() -> u16 {
    use std::sync::atomic::{AtomicU16, Ordering::Relaxed};
    // OS 가 고르게 하면 데몬이 열기 전에 다른 시험이 같은 번호를 받을 수 있다. OS 가 나눠 주는 범위 밖에서 차례로 쓴다
    static NEXT: AtomicU16 = AtomicU16::new(0);
    loop {
        let port = 20000 + (std::process::id() as u16 % 100) * 100 + NEXT.fetch_add(1, Relaxed) % 100;
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

pub struct Computer<D> {
    dir: Option<tempfile::TempDir>,
    pub port: u16,
    pub desk: Option<D>,
    pub c: Client,
    /// 데몬마다 따로 둔다. 버리면 프로세스가 죽은 것처럼 연결이 모두 끊긴다
    rt: Option<tokio::runtime::Runtime>,
}

impl<D> Drop for Computer<D> {
    fn drop(&mut self) {
        if let Some(rt) = self.rt.take() {
            rt.shutdown_background();
        }
    }
}

/// 이 컴퓨터들이 서로 아는 이름과 포트. 모두 같은 계정이다
pub type Net = Vec<(&'static str, u16)>;

impl<D: Desk> Computer<D> {
    /// `desk` 가 없으면 도우미도 없는 컴퓨터다 (기록만 맞춘다)
    pub async fn start(name: &str, net: &Net, desk: Option<D>) -> Self {
        // 유닉스 소켓 경로는 짧아야 한다
        let short = if cfg!(unix) { "/tmp".into() } else { std::env::temp_dir() };
        let dir = tempfile::Builder::new().prefix("thmc").tempdir_in(short).unwrap();
        Self::start_in(dir, name, net, desk).await
    }

    pub async fn start_in(dir: tempfile::TempDir, name: &str, net: &Net, desk: Option<D>) -> Self {
        // THUMINAL_LOG=info 로 돌리면 데몬 기록이 보인다
        let filter = tracing_subscriber::EnvFilter::try_from_env("THUMINAL_LOG").unwrap_or_else(|_| "off".into());
        let _ = tracing_subscriber::fmt().with_env_filter(filter).with_test_writer().try_init();
        let port = net.iter().find(|n| n.0 == name).unwrap().1;
        let nodes = |me: bool| net.iter().filter(|n| (n.0 == name) == me).map(|n| node(n.0, n.1, 7)).collect::<Vec<_>>();
        let tailnet = Arc::new(FakeNet(Mutex::new(Snapshot { me: nodes(true).remove(0), peers: nodes(false) })));
        let helper = desk.as_ref().map(|d| Arc::new(UserHelper(d.helper(dir.path()))) as Arc<dyn ScreenHelper>);
        let config = || DaemonConfig {
            paths: Paths::new(dir.path()),
            engine: Arc::new(GhosttyFactory),
            pty: Arc::new(PortablePty),
            vcs: Arc::new(GitCli),
            claude_plugin: None,
            web_root: None,
            tailnet: Some(tailnet.clone()),
            screen_helper: helper.clone(),
        };
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        // 앞서 죽인 데몬이 잠금을 놓을 때까지 다시 해 본다
        let start = Instant::now();
        let daemon = loop {
            let bound = {
                let _in = rt.enter();
                Daemon::bind(config())
            };
            match bound {
                Ok(d) => break d,
                Err(e) => assert!(start.elapsed() < Duration::from_secs(5), "{e}"),
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        rt.spawn(daemon.run());
        let c = Client::connect(&Paths::new(dir.path()), "test").await.unwrap();
        c.request(Request::SetRemote { enabled: Some(true), port: Some(port), lan: None }).await.unwrap();
        Self { dir: Some(dir), port, desk, c, rt: Some(rt) }
    }

    /// 다른 컴퓨터들을 지금 찾는다 (평소에는 15초마다)
    pub async fn look(&self) {
        self.c.request(Request::TailnetHosts { refresh: true }).await.unwrap();
    }

    pub async fn on(&self) {
        self.set(Request::SetClipboard { on: Some(true), paused: None, pause_minutes: None, limit: None }).await;
    }

    pub async fn set(&self, r: Request) -> ClipboardStatus {
        match self.c.request(r).await.unwrap() {
            Response::Clipboard { clipboard } => clipboard,
            r => panic!("{r:?}"),
        }
    }

    pub async fn status(&self) -> ClipboardStatus {
        self.set(Request::GetClipboard).await
    }

    pub async fn clips(&self) -> Vec<Clip> {
        match self.c.request(Request::ListClips { query: String::new(), pinned: false, skip: 0, limit: 0 }).await.unwrap() {
            Response::Clips { clips, .. } => clips,
            r => panic!("{r:?}"),
        }
    }

    pub async fn texts(&self) -> Vec<String> {
        self.clips().await.into_iter().map(|c| c.text).collect()
    }

    /// 도우미가 붙을 때까지 기다린다
    pub async fn ready(&self) {
        let log = self.home().join("logs/clipboard.log");
        wait("도우미가 붙는다", async || std::fs::read_to_string(&log).is_ok_and(|t| t.contains("clipboard_ready"))).await;
    }

    /// 이만큼의 다른 컴퓨터와 맞추고 있을 때까지 기다린다
    pub async fn linked(&self, n: usize) {
        wait("서로 붙는다", async || {
            let s = self.status().await;
            s.devices.iter().filter(|d| !d.me && d.link == ClipLink::Connected).count() >= n
        })
        .await;
    }

    pub fn home(&self) -> &Path {
        self.dir.as_ref().unwrap().path()
    }

    /// 갑자기 죽인다. 데이터 폴더와 클립보드는 남는다
    pub fn kill(mut self) -> (tempfile::TempDir, Option<D>) {
        (self.dir.take().unwrap(), self.desk.take())
    }
}

pub async fn wait(what: &str, mut ok: impl AsyncFnMut() -> bool) -> Duration {
    let start = Instant::now();
    while !ok().await {
        assert!(start.elapsed() < Duration::from_secs(20), "{what}: 되지 않는다");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    start.elapsed()
}
