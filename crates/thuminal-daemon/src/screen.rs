//! 원격 제어: 화면 도우미(`thuminal-screen host`)를 띄우고, 보려는 컴퓨터에 들어갈 표를 건넨다.
//!
//! 화면 잡기 · 인코딩은 데몬 밖 프로세스가 한다. 그쪽이 죽어도 터미널은 산다. 도우미는 데몬 소켓에 클라이언트로 붙어
//! `screen_host` 로 자기를 알리고, 데몬은 그 연결에만 이벤트(`screen_admit` · `screen_kick`)를 보낸다.
//!
//! 한 번 여는 차례:
//! 1. 보는 쪽이 원격 접속(`/ws`)으로 `open_screen` 을 보낸다. 여기까지 온 연결은 이미 계정 확인을 지났다.
//! 2. 데몬이 도우미가 없으면 띄우고, 한 번 쓰는 표와 상대 주소를 `screen_admit` 으로 준다.
//! 3. 도우미가 상대가 붙어 온 그 주소에 QUIC 문을 열고 `screen_listening` 으로 포트와 인증서 지문을 알린다.
//! 4. 데몬이 표 · 포트 · 지문을 보는 쪽에 돌려준다. 보는 쪽은 도우미에 직접 붙는다.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;

use thuminal_protocol::frame::Frame;
use thuminal_protocol::{Event, ScreenAccess, ScreenGrant, ScreenWatcher, ServerMessage};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tracing::{info, warn};

/// 도우미가 떠서 붙을 때까지
const START: Duration = Duration::from_secs(10);
/// 도우미가 문을 열 때까지
const LISTEN: Duration = Duration::from_secs(5);

/// 권한을 묻는 도우미가 답할 때까지
const ACCESS: Duration = Duration::from_secs(10);

/// 도우미를 띄우는 명령.
///
/// macOS 의 화면 기록 · 손쉬운 사용 권한은 "책임 프로세스" 에 붙는다. 데몬이 바로 실행하면 그것이 데몬을 띄운 앱이나 셸이 되므로,
/// 도우미 앱(`.app`)은 LaunchServices(`open`)로 띄워 도우미 자신이 권한의 주인이 되게 한다
fn launch(helper: &Path) -> tokio::process::Command {
    #[cfg_attr(not(windows), expect(unused_mut, reason = "Windows 만 옵션을 더한다"))]
    let mut c = if is_app(helper) {
        let mut c = tokio::process::Command::new("/usr/bin/open");
        // -W 끝날 때까지 기다린다 (도우미가 꺼진 것을 안다), -n 보는 창이 같은 앱으로 떠 있어도 새로 띄운다, -g 앞으로 내지 않는다
        c.args(["-W", "-n", "-g"]).arg(helper).arg("--args");
        c
    } else {
        tokio::process::Command::new(helper)
    };
    #[cfg(windows)]
    // 콘솔 창 없이 (CREATE_NO_WINDOW)
    c.creation_flags(0x0800_0000);
    c
}

fn is_app(helper: &Path) -> bool {
    helper.extension().is_some_and(|e| e == "app")
}

/// LaunchServices 로 띄운 앱의 작업 폴더는 `/` 라 온 경로로 준다
fn whole(p: &Path) -> PathBuf {
    std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf())
}

/// 화면을 내는 도우미. `open` 으로 띄우면 표준 출력이 이어지지 않아 로그 파일을 알려 준다
fn command(helper: &Path, home: &Path, log: &Path) -> tokio::process::Command {
    let mut c = launch(helper);
    c.arg("host").arg("--home").arg(whole(home));
    if is_app(helper) {
        c.arg("--log").arg(whole(log));
    }
    c
}

/// 원격 연결의 상대. 이 컴퓨터 안의 연결에는 없다
#[derive(Debug, Clone)]
pub struct RemotePeer {
    /// 연결을 묶는 기기 id
    pub device: String,
    /// 상대 주소와, 상대가 붙어 온 이 컴퓨터의 주소
    pub from: Option<IpAddr>,
    pub to: Option<IpAddr>,
}

/// 보는 쪽에 돌려줄 것
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub port: u16,
    pub fingerprint: String,
    pub ticket: String,
}

type Listening = Result<(u16, String), String>;

#[derive(Default)]
struct Inner {
    /// 붙어 있는 도우미의 연결 번호와 보내는 길
    host: Option<(u64, mpsc::UnboundedSender<Frame>)>,
    waiting: HashMap<String, oneshot::Sender<Listening>>,
    watchers: Vec<ScreenWatcher>,
}

pub struct Screens {
    home: PathBuf,
    /// `thuminal-screen` 실행 파일. 없으면 이 컴퓨터는 화면을 내지 못한다
    helper: Option<PathBuf>,
    inner: Mutex<Inner>,
    ready: watch::Sender<bool>,
    /// 도우미를 한 번에 하나만 띄운다
    starting: tokio::sync::Mutex<()>,
    events: broadcast::Sender<Event>,
}

impl Screens {
    pub fn new(home: PathBuf, helper: Option<PathBuf>, events: broadcast::Sender<Event>) -> Self {
        Self { home, helper, inner: Default::default(), ready: watch::channel(false).0, starting: Default::default(), events }
    }

    pub fn available(&self) -> bool {
        self.helper.is_some()
    }

    pub fn watchers(&self) -> Vec<ScreenWatcher> {
        self.inner.lock().unwrap().watchers.clone()
    }

    /// 화면을 보려는 상대에게 줄 표를 만든다. 오류 글은 상대 화면에 그대로 뜬다
    pub async fn open(&self, peer: Option<&RemotePeer>, name: String) -> Result<Offer, String> {
        self.ensure().await?;
        let here = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let from = peer.map_or(Some(here), |p| p.from).ok_or("상대 주소를 알 수 없어요")?.to_canonical();
        let listen = peer.map_or(Some(here), |p| p.to).ok_or("받은 주소를 알 수 없어요")?.to_canonical();
        let ticket = crate::remote::random_hex(24);
        let (tx, rx) = oneshot::channel();
        {
            let mut inner = self.inner.lock().unwrap();
            let Some((_, host)) = &inner.host else { return Err("화면 도우미가 꺼졌어요. 다시 시도해 주세요".into()) };
            let _ = host.send(Frame::json(&ServerMessage::Event { event: Event::ScreenAdmit { ticket: ticket.clone(), from, listen, name } }));
            inner.waiting.insert(ticket.clone(), tx);
        }
        let listening = tokio::time::timeout(LISTEN, rx).await;
        self.inner.lock().unwrap().waiting.remove(&ticket);
        let (port, fingerprint) = match listening {
            Ok(Ok(r)) => r?,
            _ => return Err("그 컴퓨터가 화면을 내보내지 못했어요. 다시 시도해 주세요".into()),
        };
        info!(event = "screen_offered", %from, port);
        Ok(Offer { port, fingerprint, ticket })
    }

    /// 도우미가 붙어 있게 한다
    async fn ensure(&self) -> Result<(), String> {
        let _one = self.starting.lock().await;
        let mut ready = self.ready.subscribe();
        if *ready.borrow_and_update() {
            return Ok(());
        }
        let helper = self.helper.as_ref().ok_or("그 컴퓨터의 thuminal에는 원격 제어가 들어 있지 않아요")?;
        let log = self.home.join("logs/screen.log");
        let file = std::fs::create_dir_all(self.home.join("logs")).and_then(|_| std::fs::File::create(&log));
        let (out, err) = match file.and_then(|f| Ok((f.try_clone()?, f))) {
            Ok((a, b)) => (Stdio::from(a), Stdio::from(b)),
            Err(_) => (Stdio::null(), Stdio::null()),
        };
        let mut cmd = command(helper, &self.home, &log);
        cmd.stdin(Stdio::null()).stdout(out).stderr(err);
        let mut child = cmd.spawn().map_err(|e| format!("화면 도우미를 실행하지 못했어요: {e}"))?;
        info!(event = "screen_helper_started", pid = child.id());
        let (gone, exited) = oneshot::channel();
        tokio::spawn(async move {
            let status = child.wait().await;
            info!(event = "screen_helper_exited", ?status);
            let _ = gone.send(());
        });
        tokio::select! {
            r = tokio::time::timeout(START, ready.wait_for(|r| *r)) => match r {
                Ok(Ok(_)) => Ok(()),
                _ => Err("화면 도우미가 응답하지 않아요".into()),
            },
            _ = exited => {
                warn!(event = "screen_helper_failed");
                Err("화면 도우미가 바로 꺼졌어요. 그 컴퓨터의 logs/screen.log 를 확인해 주세요".into())
            }
        }
    }

    /// 화면을 내보내는 데 필요한 OS 권한을 도우미에게 묻는다. 권한은 도우미에 붙고, 도는 프로세스는 새로 허락받은 것을 모르므로
    /// 물을 때마다 새로 띄운다. `ask` 를 주면 그 권한의 OS 창을 띄운다. 도우미가 없는 설치본이면 모두 비운다
    pub async fn access(&self, ask: Option<ScreenGrant>) -> Result<ScreenAccess, String> {
        let Some(helper) = &self.helper else { return Ok(ScreenAccess::default()) };
        // `open` 으로 띄우면 출력을 받을 수 없어 파일로 받는다
        let out = whole(&self.home).join(format!("screen-access-{}.json", crate::remote::random_hex(8)));
        let mut cmd = launch(helper);
        cmd.args(["permissions", "--out"]).arg(&out);
        match ask {
            Some(ScreenGrant::Screen) => cmd.args(["--ask", "screen"]),
            Some(ScreenGrant::Input) => cmd.args(["--ask", "input"]),
            None => &mut cmd,
        };
        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
        let ended = tokio::time::timeout(ACCESS, cmd.status()).await;
        let text = std::fs::read(&out);
        let _ = std::fs::remove_file(&out);
        let access = text.ok().and_then(|t| serde_json::from_slice::<ScreenAccess>(&t).ok());
        access.ok_or_else(|| {
            warn!(event = "screen_access_failed", ?ended);
            "원격 제어 권한을 확인하지 못했어요".into()
        })
    }

    /// 이 연결이 도우미다
    pub fn join(&self, conn: u64, tx: mpsc::UnboundedSender<Frame>) {
        self.inner.lock().unwrap().host = Some((conn, tx));
        self.ready.send_replace(true);
    }

    /// 연결이 끝났다. 도우미였으면 자리를 비운다
    pub fn leave(&self, conn: u64) {
        let mut inner = self.inner.lock().unwrap();
        if inner.host.as_ref().is_none_or(|(c, _)| *c != conn) {
            return;
        }
        inner.host = None;
        inner.waiting.clear();
        self.ready.send_replace(false);
        drop(inner);
        self.set_watchers(conn, Vec::new());
    }

    fn is_host(&self, conn: u64) -> bool {
        self.inner.lock().unwrap().host.as_ref().is_some_and(|(c, _)| *c == conn)
    }

    pub fn listening(&self, conn: u64, ticket: &str, result: Listening) {
        if self.is_host(conn)
            && let Some(tx) = self.inner.lock().unwrap().waiting.remove(ticket)
        {
            let _ = tx.send(result);
        }
    }

    /// 지금 보고 있는 상대들이 바뀌었다. 앱이 띠로 알린다
    pub fn set_watchers(&self, conn: u64, watchers: Vec<ScreenWatcher>) {
        {
            let mut inner = self.inner.lock().unwrap();
            if inner.host.as_ref().is_some_and(|(c, _)| *c != conn) || inner.watchers == watchers {
                return;
            }
            inner.watchers = watchers.clone();
        }
        let _ = self.events.send(Event::ScreenWatchersChanged { watchers });
    }

    /// 보고 있는 상대를 끊는다. `None` 이면 모두
    pub fn kick(&self, id: Option<u64>) {
        if let Some((_, host)) = &self.inner.lock().unwrap().host {
            let _ = host.send(Frame::json(&ServerMessage::Event { event: Event::ScreenKick { id } }));
        }
    }
}
