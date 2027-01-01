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
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use thuminal_protocol::frame::Frame;
use thuminal_protocol::{Event, ScreenAccess, ScreenGrant, ScreenLock, ScreenWatcher, ServerMessage, VirtualScreen};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tracing::{info, warn};

use crate::screen_helper::ScreenHelper;

/// 도우미가 떠서 붙을 때까지
const START: Duration = Duration::from_secs(10);
/// 도우미가 문을 열 때까지
const LISTEN: Duration = Duration::from_secs(5);
/// 대신 쓸 것이 있는 도우미가 떠서 이만큼도 못 살았으면, 한동안([`AVOID`]) 대신 쓸 것으로 바로 간다
const STEADY: Duration = Duration::from_secs(20);
const AVOID: Duration = Duration::from_secs(300);

/// 원격 연결의 상대. 이 컴퓨터 안의 연결에는 없다
#[derive(Debug, Clone)]
pub struct RemotePeer {
    /// 연결을 묶는 기기 id
    pub device: String,
    /// 같은 Tailscale 계정으로 확인했다 (토큰으로 붙은 것이 아니다)
    pub account: bool,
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
    /// 도우미가 더해 둔 가상 모니터 수
    monitors: u32,
}

pub struct Screens {
    home: PathBuf,
    /// 화면 도우미를 띄우는 길. 없으면 이 컴퓨터는 화면을 내지 못한다
    helper: Option<Arc<dyn ScreenHelper>>,
    /// 대신 쓸 것이 있는 도우미가 금방 죽은 때
    unsteady: Arc<Mutex<Option<Instant>>>,
    inner: Mutex<Inner>,
    ready: watch::Sender<bool>,
    /// 도우미를 한 번에 하나만 띄운다
    starting: tokio::sync::Mutex<()>,
    events: broadcast::Sender<Event>,
}

impl Screens {
    pub fn new(home: PathBuf, helper: Option<Arc<dyn ScreenHelper>>, events: broadcast::Sender<Event>) -> Self {
        Self { home, helper, unsteady: Default::default(), inner: Default::default(), ready: watch::channel(false).0, starting: Default::default(), events }
    }

    pub fn available(&self) -> bool {
        self.helper.is_some()
    }

    pub fn watchers(&self) -> Vec<ScreenWatcher> {
        self.inner.lock().unwrap().watchers.clone()
    }

    pub fn monitors(&self) -> u32 {
        self.inner.lock().unwrap().monitors
    }

    pub fn set_monitors(&self, conn: u64, count: u32) {
        if self.is_host(conn) {
            self.inner.lock().unwrap().monitors = count;
        }
    }

    /// 더한 가상 모니터를 모두 지우게 한다
    pub fn ask_remove_monitors(&self) {
        if let Some((_, host)) = &self.inner.lock().unwrap().host {
            let _ = host.send(Frame::json(&ServerMessage::Event { event: Event::ScreenRemoveMonitors }));
        }
    }

    /// 지우게 하고 지워질 때까지 잠깐 기다린다
    pub async fn remove_monitors(&self) {
        self.ask_remove_monitors();
        let until = Instant::now() + LISTEN;
        while self.monitors() > 0 && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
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
        if *self.ready.borrow() {
            return Ok(());
        }
        let mut next = Some(self.helper.clone().ok_or("그 컴퓨터의 thuminal에는 원격 제어가 들어 있지 않아요")?);
        let mut last = Ok(());
        while let Some(helper) = next {
            next = helper.fallback();
            if next.is_some() && self.unsteady.lock().unwrap().is_some_and(|at| at.elapsed() < AVOID) {
                continue;
            }
            last = self.start(helper.as_ref(), next.is_some()).await;
            match &last {
                Ok(()) => break,
                Err(why) => info!(event = "screen_helper_unavailable", why, fallback = next.is_some()),
            }
        }
        last
    }

    /// 이 길로 띄우고 데몬에 붙을 때까지 기다린다
    async fn start(&self, helper: &dyn ScreenHelper, has_fallback: bool) -> Result<(), String> {
        let mut ready = self.ready.subscribe();
        let running = helper.launch(&self.home).await?;
        let (gone, exited) = oneshot::channel();
        let (unsteady, born) = (self.unsteady.clone(), Instant::now());
        let task = tokio::spawn(async move {
            let status = running.await;
            info!(event = "screen_helper_exited", status);
            if has_fallback && born.elapsed() < STEADY {
                *unsteady.lock().unwrap() = Some(Instant::now());
            }
            let _ = gone.send(());
        });
        tokio::select! {
            r = tokio::time::timeout(START, ready.wait_for(|r| *r)) => match r {
                Ok(Ok(_)) => Ok(()),
                _ => {
                    // 서비스가 띄운 것은 이것을 버리면 내려간다. 늦게 붙어 새것과 다투지 않게 한다
                    task.abort();
                    Err("화면 도우미가 응답하지 않아요".into())
                }
            },
            _ = exited => {
                warn!(event = "screen_helper_failed");
                Err("화면 도우미가 바로 꺼졌어요. 그 컴퓨터의 logs/screen.log 를 확인해 주세요".into())
            }
        }
    }

    /// 화면을 내보내는 데 필요한 OS 권한. `ask` 를 주면 그 권한의 OS 창을 띄운다. 도우미가 없는 설치본이면 모두 비운다
    pub async fn access(&self, ask: Option<ScreenGrant>) -> Result<ScreenAccess, String> {
        match &self.helper {
            Some(h) => h.access(&self.home, ask).await,
            None => Ok(ScreenAccess::default()),
        }
    }

    /// 잠금 화면까지 제어하는 도우미가 깔렸는지
    pub async fn lock(&self) -> Result<ScreenLock, String> {
        match &self.helper {
            Some(h) => h.lock().await,
            None => Ok(ScreenLock::default()),
        }
    }

    /// 그것을 깔거나 지운다. 떠 있던 도우미는 내려, 다음 것이 알맞은 권한으로 뜨게 한다. 보던 상대는 저절로 다시 붙는다
    pub async fn set_lock(&self, on: bool) -> Result<ScreenLock, String> {
        let helper = self.helper.as_ref().ok_or("이 컴퓨터에서는 잠금 화면을 제어할 수 없어요")?;
        let lock = helper.set_lock(on).await?;
        let _one = self.starting.lock().await;
        *self.unsteady.lock().unwrap() = None;
        let mut ready = self.ready.subscribe();
        if let Some((_, host)) = &self.inner.lock().unwrap().host {
            let _ = host.send(Frame::json(&ServerMessage::Event { event: Event::ScreenQuit }));
        }
        let _ = tokio::time::timeout(LISTEN, ready.wait_for(|r| !*r)).await;
        Ok(lock)
    }

    /// 모니터가 없을 때 쓸 가상 화면. `on` 을 주면 켜거나 끈다
    pub async fn virtual_screen(&self, on: Option<bool>) -> Result<VirtualScreen, String> {
        match &self.helper {
            Some(h) => h.virtual_screen(&self.home, on).await,
            None => Ok(VirtualScreen::default()),
        }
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
        inner.monitors = 0;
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
