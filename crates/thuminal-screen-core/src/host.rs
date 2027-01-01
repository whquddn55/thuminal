//! 화면을 내는 쪽.
//!
//! 연결 하나가 [`Session`] 하나다. 보는 쪽이 연 모니터마다 잡기 · 인코딩 스레드가 하나씩 돌고, 입력은 스레드 하나가 차례대로 넣는다.
//!
//! 인코딩한 프레임은 버리지 못한다 (다음 프레임이 그것을 바탕으로 풀린다). 그래서 길이 막히면 보내는 중인 프레임이
//! 왕복 시간에 드는 만큼([`Shared::room`]) 아래로 줄 때까지 **인코딩을 하지 않고**, 자리가 나면 그때의 가장 새 화면을 인코딩한다.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use quinn::{Connection, Endpoint, VarInt};
use tokio::sync::{Notify, mpsc, watch};
use tracing::{info, warn};

use crate::files::{self, AsUser, Folders};
use crate::nap::nap;
use crate::rate::Rate;
use crate::sound::{self, AudioCodec, Cutter};
use crate::wire::{Can, Header, Move, ToHost, ToViewer, VERSION, read_message, write_message};
use crate::{typing, AudioSource, Codec, Codecs, Cursor, EncoderConfig, InputSink, Monitor, MouseButton, Packet, Result, ScreenError, ScreenSource, Spot};

/// 다시 만들어진 가상 모니터를 이만큼까지 다시 잡는다
const CAPTURE_TRIES: u32 = 10;
/// 아직 닿지 않은 프레임이 이만큼이면 새로 인코딩하지 않는다. 먼 길이면 왕복하는 동안 보낼 장수만큼 늘린다
const IN_FLIGHT: usize = 3;
const MOST_IN_FLIGHT: usize = 40;
/// 왕복 말고 프레임 하나를 보내고 푸는 데 드는 시간을 이만큼으로 본다
const HANDLING: Duration = Duration::from_millis(35);
/// 보통은 60장까지. 양쪽 모니터가 더 빠르고 그래픽 카드로 인코딩하면 120장까지 보낸다
const USUAL_FPS: f32 = 60.0;
const MOST_FPS: f32 = 120.0;
/// 표를 쓸 수 있는 동안
const TICKET_LIFE: Duration = Duration::from_secs(30);
/// 화면이 멈추면 이 간격으로 몇 번 더 보내 또렷하게 만든다 (움직이는 동안은 비트가 모자라 흐리다)
const REFINE_EVERY: Duration = Duration::from_millis(120);
const REFINE: u32 = 4;
/// 인코더가 잇달아 이만큼 실패하면 화면을 닫는다. 그 전에는 새로 만들어 이어 간다 (GPU 가 다시 시작되면 하드웨어 인코더는 못 쓰게 된다)
const ENCODER_TRIES: u32 = 3;
/// 모니터를 꽂고 빼는 것을 보는 간격
const MONITORS_EVERY: Duration = Duration::from_secs(2);
/// 보는 동안 상대를 다시 확인하는 간격 ([`Guard`])
const VET_EVERY: Duration = Duration::from_secs(5);

/// 보는 쪽은 0.5초마다 핑을 보낸다. 이만큼 소식이 없으면 길이 멈춘 것이라 눌린 키를 뗀다.
/// 그대로 두면 이 컴퓨터가 누른 키를 끊길 때까지 되풀이한다 (지우기 키를 누르던 중이면 글이 다 지워진다)
const QUIET: Duration = Duration::from_millis(1500);

/// 끊을 때 보는 쪽에 주는 까닭
pub const CLOSE_DONE: u32 = 0;
pub const CLOSE_REFUSED: u32 = 1;
/// 제어받는 쪽에서 [끊기]를 눌렀다
pub const CLOSE_KICKED: u32 = 2;

pub type InputFactory = Arc<dyn Fn() -> Result<Box<dyn InputSink>> + Send + Sync>;

/// 이 컴퓨터의 어댑터들
#[derive(Clone)]
pub struct Parts {
    pub screen: Arc<dyn ScreenSource>,
    pub input: InputFactory,
    pub codecs: Arc<dyn Codecs>,
    /// 소리를 잡을 수 없는 컴퓨터면 `None`
    pub audio: Option<(Arc<dyn AudioSource>, Arc<dyn AudioCodec>)>,
    /// Ctrl+Alt+Del 을 보낼 수 있다
    pub secure_attention: bool,
    /// 끌어 놓은 파일을 받을 폴더
    pub folders: Folders,
}

pub type Vetting = Pin<Box<dyn Future<Output = std::result::Result<(), String>> + Send>>;

/// 권한 높은 도우미(잠금 화면까지 보는 것)가 더 지키는 것. 표를 주는 데몬은 사용자 권한이라 그 말만 믿지 않는다
pub struct Guard {
    /// 이 주소의 상대를 들여도 되나. 표를 받은 뒤와 보는 동안에 묻는다. 확인하지 못했으면 오류여야 한다
    pub vet: Arc<dyn Fn(IpAddr) -> Vetting + Send + Sync>,
    /// 받은 파일은 이 권한으로 쓴다
    pub as_user: AsUser,
}

/// 지금 보고 있는 상대
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watcher {
    pub id: u64,
    pub name: String,
}

struct Ticket {
    from: IpAddr,
    name: String,
    until: Instant,
}

pub struct Host {
    parts: Parts,
    guard: Option<Guard>,
    tickets: Mutex<HashMap<String, Ticket>>,
    next: AtomicU64,
    watchers: watch::Sender<Vec<Watcher>>,
    live: Mutex<HashMap<u64, Connection>>,
    /// 누가 모니터를 더하거나 옮겼다. 수는 그때마다 는다
    rigged: Notify,
    rigs: Arc<AtomicU64>,
    started: Instant,
}

impl Host {
    pub fn new(parts: Parts) -> Arc<Self> {
        Self::build(parts, None)
    }

    pub fn guarded(parts: Parts, guard: Guard) -> Arc<Self> {
        Self::build(parts, Some(guard))
    }

    fn build(parts: Parts, guard: Option<Guard>) -> Arc<Self> {
        Arc::new(Self {
            parts,
            guard,
            tickets: Default::default(),
            next: AtomicU64::new(1),
            watchers: watch::channel(Vec::new()).0,
            live: Default::default(),
            rigged: Notify::new(),
            rigs: Default::default(),
            started: Instant::now(),
        })
    }

    /// 더해 둔 가상 모니터 수
    pub fn extra_monitors(&self) -> usize {
        self.parts.screen.extra().map_or(0, |e| e.count())
    }

    /// 더한 가상 모니터를 모두 지운다. 기다리지 않는다
    pub fn remove_extra_monitors(self: &Arc<Self>) {
        let me = self.clone();
        std::thread::spawn(move || {
            if let Some(Err(e)) = me.parts.screen.extra().map(|e| e.remove(None)) {
                warn!(event = "screen_rig_failed", error = %e);
            }
            me.rigs.fetch_add(1, Ordering::Relaxed);
            me.rigged.notify_waiters();
        });
    }

    /// 한 번 쓰는 표를 넣는다. `from` 에서 온 연결만 쓸 수 있다
    pub fn admit(&self, ticket: String, from: IpAddr, name: String) {
        let mut tickets = self.tickets.lock().unwrap();
        let now = Instant::now();
        tickets.retain(|_, t| t.until > now);
        tickets.insert(ticket, Ticket { from: from.to_canonical(), name, until: now + TICKET_LIFE });
    }

    fn redeem(&self, ticket: &str, from: IpAddr) -> Option<String> {
        let mut tickets = self.tickets.lock().unwrap();
        let t = tickets.get(ticket)?;
        if t.until <= Instant::now() || t.from != from.to_canonical() {
            return None;
        }
        tickets.remove(ticket).map(|t| t.name)
    }

    /// 이 주소로 준 표가 남아 있나
    fn expects(&self, from: IpAddr) -> bool {
        let now = Instant::now();
        self.tickets.lock().unwrap().values().any(|t| t.from == from.to_canonical() && t.until > now)
    }

    pub fn watchers(&self) -> watch::Receiver<Vec<Watcher>> {
        self.watchers.subscribe()
    }

    /// 보고 있는 상대를 끊는다. `None` 이면 모두
    pub fn kick(&self, id: Option<u64>) {
        for (i, conn) in self.live.lock().unwrap().iter() {
            if id.is_none_or(|id| id == *i) {
                conn.close(VarInt::from_u32(CLOSE_KICKED), "kicked".as_bytes());
            }
        }
    }

    /// 도우미가 꺼지기 전에 모두 닫는다. 말없이 꺼지면 보는 쪽은 시간이 다 돼서야 안다. 보는 쪽은 다시 붙으려 한다
    pub async fn shut(&self) {
        for conn in self.live.lock().unwrap().values() {
            conn.close(VarInt::from_u32(CLOSE_DONE), b"");
        }
        // 닫는다는 소식이 나갈 틈. 맞춘 해상도를 되돌리고 눌린 키를 떼는 것도 기다린다
        for n in 0..150 {
            tokio::time::sleep(Duration::from_millis(20)).await;
            if n >= 5 && self.live.lock().unwrap().is_empty() {
                break;
            }
        }
    }

    /// 이 문으로 들어오는 연결을 받는다. 문이 닫히면 끝난다
    pub async fn serve(self: Arc<Self>, endpoint: Endpoint) {
        while let Some(incoming) = endpoint.accept().await {
            // 권한 높은 도우미는 부르지 않은 상대와 말을 섞지 않는다
            if self.guard.is_some() && !self.expects(incoming.remote_address().ip()) {
                warn!(event = "screen_uninvited", from = %incoming.remote_address());
                incoming.refuse();
                continue;
            }
            let me = self.clone();
            tokio::spawn(async move {
                let Ok(conn) = incoming.await else { return };
                let from = conn.remote_address();
                if let Err(e) = me.session(&conn).await {
                    info!(event = "screen_session_error", %from, error = %e);
                }
                conn.close(VarInt::from_u32(CLOSE_DONE), b"");
            });
        }
    }

    async fn session(self: &Arc<Self>, conn: &Connection) -> std::io::Result<()> {
        let hello = async {
            let (tx, mut rx) = conn.accept_bi().await?;
            let hello = read_message::<_, ToHost>(&mut rx).await?;
            std::io::Result::Ok((tx, rx, hello))
        };
        // 표 없이 붙어만 있는 연결을 오래 두지 않는다
        let (mut tx, mut rx, hello) = tokio::time::timeout(Duration::from_secs(5), hello).await.map_err(std::io::Error::other)??;
        let Some(ToHost::Hello { ticket, codecs, version }) = hello else {
            conn.close(VarInt::from_u32(CLOSE_REFUSED), b"hello");
            return Ok(());
        };
        let Some(name) = self.redeem(&ticket, conn.remote_address().ip()) else {
            warn!(event = "screen_refused", from = %conn.remote_address());
            conn.close(VarInt::from_u32(CLOSE_REFUSED), b"ticket");
            return Ok(());
        };

        // 표를 준 뒤에 사정이 바뀌었을 수 있다
        if let Some(g) = &self.guard
            && let Err(why) = (g.vet)(conn.remote_address().ip()).await
        {
            warn!(event = "screen_refused", from = %conn.remote_address(), why);
            conn.close(VarInt::from_u32(CLOSE_REFUSED), b"guard");
            return Ok(());
        }

        let id = self.next.fetch_add(1, Ordering::Relaxed);
        info!(event = "screen_connected", id, from = %conn.remote_address(), viewer = %name, version);
        // 꺼진 화면은 검게 잡힌다. 모니터를 읽기 전에 켜고, 이 상대가 나갈 때까지 붙든다
        let screen = self.parts.screen.clone();
        let (_awake, can_fit, text) = tokio::task::spawn_blocking(move || (screen.keep_awake(), screen.can_fit(), screen.takes_text())).await.map_err(std::io::Error::other)?;
        let monitors = self.monitors().await;
        let notice = monitors.as_ref().err().cloned();
        let mut told = notice.clone();
        let monitors = monitors.unwrap_or_default();
        let can = Can { fit: can_fit, audio: self.parts.audio.is_some(), secure_attention: self.parts.secure_attention, files: true, text, monitors: self.parts.screen.extra().is_some() };
        write_message(
            &mut tx,
            &ToViewer::Welcome { version: VERSION, os: std::env::consts::OS.into(), monitors: monitors.clone(), can },
        )
        .await?;

        self.live.lock().unwrap().insert(id, conn.clone());
        self.watchers.send_modify(|w| w.push(Watcher { id, name }));
        let _guard = Leave { host: self.clone(), id };

        let (say, mut said) = mpsc::unbounded_channel::<ToViewer>();
        if let Some(why) = notice {
            let _ = say.send(no_monitors(&why));
        }
        let writer = tokio::spawn(async move {
            while let Some(m) = said.recv().await {
                if write_message(&mut tx, &m).await.is_err() {
                    break;
                }
            }
        });

        let (input, typist) = spawn_input(self.parts.input.clone(), say.clone());
        let moves = tokio::spawn({
            let (conn, input) = (conn.clone(), input.clone());
            async move {
                while let Ok(d) = conn.read_datagram().await {
                    if let Some(m) = Move::decode(&d) {
                        let _ = input.send(Input::Move(m));
                    }
                }
            }
        });
        let receiving = tokio::spawn(files::serve(conn.clone(), self.parts.folders.clone(), self.guard.as_ref().map(|g| g.as_user.clone())));
        let vetting = self.guard.as_ref().map(|g| tokio::spawn(keep_vetting(conn.clone(), g.vet.clone())));
        let heard = Arc::new(Mutex::new(Instant::now()));
        let guard = tokio::spawn({
            let (heard, input) = (heard.clone(), input.clone());
            async move {
                loop {
                    tokio::time::sleep(QUIET / 3).await;
                    if heard.lock().unwrap().elapsed() > QUIET && input.send(Input::ReleaseAll).is_err() {
                        break;
                    }
                }
            }
        });
        let watch_monitors = tokio::spawn({
            let (me, say) = (self.clone(), say.clone());
            async move {
                let mut last = monitors;
                loop {
                    // 모니터를 더하거나 옮긴 것은 기다리지 않고 모두에게 알린다
                    tokio::select! {
                        _ = tokio::time::sleep(MONITORS_EVERY) => {}
                        _ = me.rigged.notified() => {}
                    }
                    let news = match me.monitors().await {
                        Ok(now) if now != last || told.is_some() => {
                            (last, told) = (now.clone(), None);
                            ToViewer::Monitors { monitors: now }
                        }
                        // 허용을 기다리다 거절된 것처럼 까닭이 바뀌면 다시 알린다
                        Err(why) if told.as_ref() != Some(&why) => {
                            told = Some(why.clone());
                            // 보이던 모니터가 모두 없어졌다
                            if !std::mem::take(&mut last).is_empty() && say.send(ToViewer::Monitors { monitors: Vec::new() }).is_err() {
                                break;
                            }
                            no_monitors(&why)
                        }
                        _ => continue,
                    };
                    if say.send(news).is_err() {
                        break;
                    }
                }
            }
        });

        let mut streams: HashMap<u32, Arc<Shared>> = HashMap::new();
        // 닫았다 다시 열어도 번호를 이어 세어, 보는 쪽이 옛 프레임을 새것으로 보지 않게 한다
        let mut counters: HashMap<u32, Arc<AtomicU64>> = HashMap::new();
        let mut limit = 0;
        let (fits, fitter) = spawn_fit(self.parts.screen.clone(), say.clone());
        let rig = spawn_rig(self.clone(), say.clone());
        let mut speaking: Option<Arc<AtomicBool>> = None;
        let result = loop {
            let message = match read_message::<_, ToHost>(&mut rx).await {
                Ok(Some(m)) => m,
                Ok(None) => break Ok(()),
                Err(e) => break Err(e),
            };
            *heard.lock().unwrap() = Instant::now();
            match message {
                ToHost::Open { monitor, max_fps } => {
                    if let Some(old) = streams.remove(&monitor) {
                        old.halt();
                    }
                    let shared = Arc::new(Shared::new(max_fps, limit, counters.entry(monitor).or_default().clone(), self.rigs.clone()));
                    streams.insert(monitor, shared.clone());
                    self.spawn_stream(conn.clone(), monitor, codecs.clone(), shared, say.clone());
                }
                ToHost::Got { monitor, seq } => {
                    if let Some(s) = streams.get(&monitor) {
                        s.landed(seq, conn.min_rtt());
                    }
                }
                ToHost::Close { monitor } => {
                    if let Some(s) = streams.remove(&monitor) {
                        s.halt();
                    }
                }
                ToHost::KeyFrame { monitor } => {
                    if let Some(s) = streams.get(&monitor) {
                        s.key.store(true, Ordering::Relaxed);
                        s.wake();
                    }
                }
                ToHost::Quality { max_bitrate } => {
                    limit = max_bitrate;
                    for s in streams.values() {
                        s.limit.store(limit, Ordering::Relaxed);
                    }
                }
                ToHost::Key { hid, down } => {
                    let _ = input.send(Input::Key(hid, down));
                }
                ToHost::Text { text } => {
                    let _ = input.send(Input::Text(text.chars().take(typing::MOST).collect()));
                }
                ToHost::Button { seq, monitor, x, y, button, down } => {
                    let _ = input.send(Input::Button(Move { seq, monitor, x, y }, button, down));
                }
                ToHost::Wheel { dx, dy } => {
                    let _ = input.send(Input::Wheel(dx, dy));
                }
                ToHost::ReleaseAll => {
                    let _ = input.send(Input::ReleaseAll);
                }
                ToHost::Ping { t } => {
                    let _ = say.send(ToViewer::Pong { t, now_us: self.started.elapsed().as_micros() as u64 });
                }
                ToHost::Fit { monitor, width, height } => {
                    let _ = fits.send((monitor, Some((width, height))));
                }
                ToHost::Unfit { monitor } => {
                    let _ = fits.send((monitor, None));
                }
                ToHost::Audio { on } => {
                    if let Some(stop) = speaking.take() {
                        stop.store(true, Ordering::Relaxed);
                    }
                    if on && let Some((source, codec)) = self.parts.audio.clone() {
                        let stop = Arc::new(AtomicBool::new(false));
                        speaking = Some(stop.clone());
                        spawn_speak(source, codec, conn.clone(), stop, say.clone());
                    }
                }
                ToHost::SecureAttention => {
                    let _ = input.send(Input::SecureAttention);
                }
                ToHost::AddMonitor { width, height, scale } => drop(rig.send(Rig::Add(width, height, scale))),
                ToHost::ResizeMonitor { monitor, width, height, scale } => drop(rig.send(Rig::Resize(monitor, width, height, scale))),
                ToHost::RemoveMonitor { monitor } => drop(rig.send(Rig::Remove(monitor))),
                ToHost::ArrangeMonitors { spots } => drop(rig.send(Rig::Arrange(spots))),
                ToHost::Hello { .. } | ToHost::Unknown => {}
            }
        };
        if let Some(stop) = speaking {
            stop.store(true, Ordering::Relaxed);
        }
        for s in streams.values() {
            s.halt();
        }
        moves.abort();
        receiving.abort();
        if let Some(v) = vetting {
            v.abort();
        }
        guard.abort();
        watch_monitors.abort();
        writer.abort();
        drop((fits, input));
        let _ = tokio::task::spawn_blocking(move || (fitter.join(), typist.join())).await;
        result
    }

    async fn monitors(&self) -> Result<Vec<Monitor>> {
        let screen = self.parts.screen.clone();
        match tokio::task::spawn_blocking(move || screen.monitors()).await {
            Ok(r) => r,
            Err(e) => Err(ScreenError::other(e)),
        }
    }

    fn spawn_stream(self: &Arc<Self>, conn: Connection, monitor: u32, accepts: Vec<Codec>, shared: Arc<Shared>, say: mpsc::UnboundedSender<ToViewer>) {
        let (out, mut queue) = mpsc::unbounded_channel::<(Header, Vec<u8>)>();
        tokio::spawn(async move {
            while let Some((header, body)) = queue.recv().await {
                let Ok(mut s) = conn.open_uni().await else { break };
                // 앞 프레임을 다 쓰기를 기다리지 않는다
                tokio::spawn(async move {
                    s.write_all(&header.encode()).await.ok()?;
                    s.write_all(&body).await.ok()?;
                    s.finish().ok()
                });
            }
        });
        let (parts, started) = (self.parts.clone(), self.started);
        std::thread::Builder::new()
            .name(format!("screen-{monitor}"))
            .spawn(move || {
                let message = match stream(&parts, monitor, &accepts, &shared, &say, started, &out) {
                    Ok(()) => return,
                    Err(e) => e.to_string(),
                };
                warn!(event = "screen_stream_failed", monitor, error = %message);
                let _ = say.send(ToViewer::Closed { monitor, message });
            })
            .expect("스레드를 만들지 못했다");
    }
}

/// 보는 동안에도 들여도 되는 상대인지 본다. 묻는 데 한 번 실패하는 것은 봐주고, 잇달아 두 번이면 끊는다
async fn keep_vetting(conn: Connection, vet: Arc<dyn Fn(IpAddr) -> Vetting + Send + Sync>) {
    let mut failed = false;
    loop {
        tokio::time::sleep(VET_EVERY).await;
        match vet(conn.remote_address().ip()).await {
            Ok(()) => failed = false,
            Err(_) if !failed => failed = true,
            Err(why) => {
                warn!(event = "screen_no_longer_allowed", from = %conn.remote_address(), why);
                conn.close(VarInt::from_u32(CLOSE_REFUSED), b"guard");
                return;
            }
        }
    }
}

/// 연결이 끝나면 목록에서 뺀다
struct Leave {
    host: Arc<Host>,
    id: u64,
}

impl Drop for Leave {
    fn drop(&mut self) {
        self.host.live.lock().unwrap().remove(&self.id);
        self.host.watchers.send_modify(|w| w.retain(|w| w.id != self.id));
        info!(event = "screen_disconnected", id = self.id);
    }
}

/// 잡기 스레드와 보내는 쪽이 함께 보는 것
struct Shared {
    stop: AtomicBool,
    key: AtomicBool,
    limit: AtomicU32,
    seq: Arc<AtomicU64>,
    /// [`Host::rigs`]
    rigs: Arc<AtomicU64>,
    /// 보냈지만 받았다는 답이 오지 않은 프레임과 보낸 때
    in_flight: Mutex<BTreeMap<u64, Instant>>,
    room: Condvar,
    /// 답 없이 보내 둘 수 있는 장수
    most: AtomicUsize,
    /// 보는 쪽 모니터의 주사율 (0 이면 모른다) 과, 지금 보내는 빠르기
    max_fps: u32,
    fps: AtomicU32,
    rate: Mutex<Option<Rate>>,
    bitrate: AtomicU32,
}

impl Shared {
    fn new(max_fps: u32, limit: u32, seq: Arc<AtomicU64>, rigs: Arc<AtomicU64>) -> Self {
        Self {
            stop: AtomicBool::new(false),
            key: AtomicBool::new(false),
            limit: AtomicU32::new(limit),
            seq,
            rigs,
            in_flight: Default::default(),
            room: Condvar::new(),
            most: AtomicUsize::new(IN_FLIGHT),
            max_fps,
            fps: AtomicU32::new(USUAL_FPS as u32),
            rate: Mutex::new(None),
            bitrate: AtomicU32::new(0),
        }
    }

    fn halt(&self) {
        self.stop.store(true, Ordering::Relaxed);
        self.wake();
    }

    fn wake(&self) {
        self.room.notify_all();
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// 보낼 자리가 날 때까지 기다린다. 멈추라는 신호면 `false`
    fn wait_room(&self) -> bool {
        let mut n = self.in_flight.lock().unwrap();
        while n.len() >= self.most.load(Ordering::Relaxed) && !self.stopped() {
            n = self.room.wait_timeout(n, Duration::from_millis(200)).unwrap().0;
        }
        !self.stopped()
    }

    /// 다음 프레임의 번호를 받고 보낸 것으로 적는다
    fn launch(&self) -> u64 {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        self.in_flight.lock().unwrap().insert(seq, Instant::now());
        seq
    }

    /// 상대가 `seq` 까지 받아 풀었다
    fn landed(&self, seq: u64, min_rtt: Duration) {
        let sent = {
            let mut n = self.in_flight.lock().unwrap();
            let sent = n.get(&seq).copied();
            n.retain(|s, _| *s > seq);
            sent
        };
        let trip = (min_rtt + HANDLING).as_secs_f32() * self.fps.load(Ordering::Relaxed) as f32;
        self.most.store((trip.ceil() as usize).clamp(IN_FLIGHT, MOST_IN_FLIGHT), Ordering::Relaxed);
        self.room.notify_all();
        if let Some(sent) = sent
            && let Some(r) = self.rate.lock().unwrap().as_mut()
            && let Some(to) = r.delivered(sent.elapsed(), min_rtt, Instant::now())
        {
            self.bitrate.store(to, Ordering::Relaxed);
        }
    }
}

/// 1초에 몇 장을 보내나. 내는 모니터와 보는 모니터 가운데 느린 쪽을 따르고, 어느 쪽이든 모르면 60장까지만 보낸다
fn pace(refresh: f32, max_fps: u32) -> f32 {
    let theirs = if max_fps == 0 { USUAL_FPS } else { (max_fps as f32).clamp(24.0, MOST_FPS) };
    if refresh > 1.0 { refresh.min(theirs) } else { theirs.min(USUAL_FPS) }
}

/// 다시 만들어진 가상 모니터를 잡는다. 목록은 다 만들어진 뒤에 오므로, 지운 것이면 거기에 없다.
/// 목록을 본 바로 뒤에 또 다시 만들기도 해 몇 번 해 본다
fn reopen(screen: &dyn ScreenSource, monitor: u32) -> Result<Box<dyn crate::Capture>> {
    let mut tries = 0;
    loop {
        let here = screen.monitors()?.iter().any(|m| m.id == monitor);
        match screen.open(monitor) {
            Err(_) if here && tries < CAPTURE_TRIES => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(200));
            }
            done => return done,
        }
    }
}

/// 모니터 하나를 잡아 인코딩한다. 멈추라고 할 때까지 돈다
fn stream(
    parts: &Parts,
    monitor: u32,
    accepts: &[Codec],
    shared: &Shared,
    say: &mpsc::UnboundedSender<ToViewer>,
    started: Instant,
    out: &mpsc::UnboundedSender<(Header, Vec<u8>)>,
) -> Result<()> {
    let mut rigs = shared.rigs.load(Ordering::Relaxed);
    let (refresh, extra) = parts.screen.monitors()?.into_iter().find(|m| m.id == monitor).map_or((0.0, false), |m| (m.refresh, m.extra));
    let mut fps = pace(refresh, shared.max_fps);
    // 간격을 조금 짧게 잡아, 주사율과 맞물릴 때 한 장 걸러 놓치지 않게 한다
    let mut gap = Duration::from_secs_f32(0.9 / fps);
    let mut capture = parts.screen.open(monitor)?;
    let mut encoder: Option<(Codec, Box<dyn crate::VideoEncoder>)> = None;
    let mut size = (0, 0);
    let (mut cursor_seq, mut bitrate, mut limit) = (0u64, 0u32, 0u32);
    let mut last = Instant::now() - gap;
    // 다음 장을 보낼 때. 늦으면 한 장까지만 바로 따라잡는다 (보낸 때부터 다시 세면 늦은 만큼 그대로 느려진다)
    let mut due = last;
    let mut refined = REFINE;
    let (mut broken, mut lost) = (0, 0);

    while shared.wait_room() {
        if let Some(c) = capture.cursor() {
            cursor_seq += 1;
            let _ = out.send((Header::cursor(cursor_seq, &c), c.rgba));
        }
        nap(due.saturating_duration_since(Instant::now()));
        let want_key = shared.key.load(Ordering::Relaxed);
        let wait = if want_key { Duration::ZERO } else { Duration::from_millis(16) };
        // 가상 모니터는 다른 것을 더하거나 크기를 바꿀 때 다시 만들어지기도 한다. 그러면 잡던 것은 죽은 모니터다
        let now = shared.rigs.load(Ordering::Relaxed);
        if extra && now != rigs {
            rigs = now;
            capture = reopen(parts.screen.as_ref(), monitor)?;
        }
        let next = match capture.next(wait) {
            Err(e) if extra => {
                lost += 1;
                if lost > CAPTURE_TRIES {
                    return Err(e);
                }
                capture = reopen(parts.screen.as_ref(), monitor)?;
                continue;
            }
            next => next?,
        };
        let picture = match next {
            Some(p) => {
                refined = 0;
                p
            }
            None if want_key || (refined < REFINE && last.elapsed() >= REFINE_EVERY) => {
                refined += 1;
                match capture.last() {
                    Some(p) => p,
                    None => continue,
                }
            }
            None => continue,
        };
        let at_us = started.elapsed().as_micros() as u64;

        if encoder.is_none() || size != (picture.width, picture.height) {
            if size != (picture.width, picture.height) {
                size = (picture.width, picture.height);
                limit = shared.limit.load(Ordering::Relaxed);
                let mut rate = Rate::for_size(size.0, size.1, fps);
                bitrate = rate.set_limit(limit);
                shared.bitrate.store(bitrate, Ordering::Relaxed);
                *shared.rate.lock().unwrap() = Some(rate);
            }
            let mut made = parts.codecs.encoder_for(&picture, accepts, EncoderConfig { width: size.0, height: size.1, fps, bitrate })?;
            if fps > USUAL_FPS && !made.1.fast() {
                fps = USUAL_FPS;
                made = parts.codecs.encoder_for(&picture, accepts, EncoderConfig { width: size.0, height: size.1, fps, bitrate })?;
            }
            shared.fps.store(fps as u32, Ordering::Relaxed);
            info!(event = "screen_stream", monitor, codec = ?made.0, width = size.0, height = size.1, fps, bitrate);
            let _ = say.send(ToViewer::Opened { monitor, codec: made.0, width: size.0, height: size.1 });
            encoder = Some(made);
            shared.key.store(true, Ordering::Relaxed);
        }
        let (codec, enc) = encoder.as_mut().expect("바로 위에서 만들었다");
        let asked = shared.limit.load(Ordering::Relaxed);
        if asked != limit {
            limit = asked;
            if let Some(r) = shared.rate.lock().unwrap().as_mut() {
                shared.bitrate.store(r.set_limit(limit), Ordering::Relaxed);
            }
        }
        let to = shared.bitrate.load(Ordering::Relaxed);
        let changed = if to != bitrate {
            bitrate = to;
            enc.set_bitrate(bitrate)
        } else {
            Ok(())
        };

        let key = shared.key.swap(false, Ordering::Relaxed);
        last = Instant::now();
        due = (due + gap).max(last);
        let packet = match changed.and_then(|()| enc.encode(&picture, key)) {
            Ok(packet) => packet,
            Err(e) => {
                broken += 1;
                warn!(event = "screen_encoder_failed", monitor, encoder = enc.name(), broken, error = %e);
                if broken >= ENCODER_TRIES {
                    return Err(e);
                }
                encoder = None;
                shared.key.store(true, Ordering::Relaxed);
                continue;
            }
        };
        broken = 0;
        if let Some(Packet { key, data }) = packet {
            let seq = shared.launch();
            let header = Header::Frame { key, codec: *codec, monitor, seq, at_us, width: size.0 as u16, height: size.1 as u16 };
            if out.send((header, data)).is_err() {
                break;
            }
            // 도중에 그래픽 카드를 쓰지 못하게 됐다
            if fps > USUAL_FPS && !enc.fast() {
                fps = USUAL_FPS;
            }
            gap = Duration::from_secs_f32(0.9 / fps);
        } else {
            // 비트가 모자라 인코더가 건너뛰었다. 화면이 멈춰도 이 장을 다시 보내고, 달라고 한 키 프레임도 다시 청한다
            refined = 0;
            if key {
                shared.key.store(true, Ordering::Relaxed);
            }
        }
    }
    Ok(())
}

#[derive(Debug)]
enum Input {
    Move(Move),
    Button(Move, MouseButton, bool),
    Wheel(f32, f32),
    Key(u16, bool),
    Text(String),
    SecureAttention,
    ReleaseAll,
}

/// 해상도를 맞추는 스레드. 바꾸는 데 1초쯤 걸려 입력과 따로 돈다. 연결이 끝나면 모두 되돌린다
fn spawn_fit(screen: Arc<dyn ScreenSource>, say: mpsc::UnboundedSender<ToViewer>) -> (std::sync::mpsc::Sender<(u32, Option<(u32, u32)>)>, JoinHandle<()>) {
    let (tx, rx) = std::sync::mpsc::channel::<(u32, Option<(u32, u32)>)>();
    let thread = std::thread::Builder::new()
        .name("screen-fit".into())
        .spawn(move || {
            let mut held: HashMap<u32, Box<dyn Send>> = HashMap::new();
            while let Ok((monitor, size)) = rx.recv() {
                // 앞서 맞춘 것을 되돌린 뒤에 맞춰야 원래 해상도를 잃지 않는다
                held.remove(&monitor);
                let Some((width, height)) = size else { continue };
                match screen.fit(monitor, width.clamp(320, 16_384), height.clamp(200, 16_384)) {
                    Ok(guard) => drop(held.insert(monitor, guard)),
                    Err(e) => drop(say.send(ToViewer::FitFailed { monitor, message: e.to_string() })),
                }
            }
        })
        .expect("스레드를 만들지 못했다");
    (tx, thread)
}

#[derive(Debug)]
enum Rig {
    Add(u32, u32, f32),
    Resize(u32, u32, u32, f32),
    Remove(u32),
    Arrange(Vec<Spot>),
}

/// 모니터를 더하고 옮기는 스레드. 몇 초 걸리기도 해 입력과 따로 돈다. 연결이 끝나도 하던 것은 마친다
fn spawn_rig(host: Arc<Host>, say: mpsc::UnboundedSender<ToViewer>) -> std::sync::mpsc::Sender<Rig> {
    let (tx, rx) = std::sync::mpsc::channel::<Rig>();
    let work = move || {
        let screen = &host.parts.screen;
        while let Ok(what) = rx.recv() {
            let Some(extra) = screen.extra() else { continue };
            info!(event = "screen_rig", ?what);
            let size = |w: u32, h: u32| (w.clamp(640, 7680), h.clamp(480, 7680));
            let done = match what {
                Rig::Add(w, h, s) => extra.add(size(w, h).0, size(w, h).1, s.clamp(1.0, 4.0)).map(Some),
                Rig::Resize(m, w, h, s) => extra.resize(m, size(w, h).0, size(w, h).1, s.clamp(1.0, 4.0)).map(|()| None),
                Rig::Remove(m) => extra.remove(Some(m)).map(|()| None),
                Rig::Arrange(spots) => extra.arrange(&spots).map(|()| None),
            };
            host.rigs.fetch_add(1, Ordering::Relaxed);
            // 더한 모니터를 바로 열 수 있게 목록이 먼저 가야 한다
            if let Ok(monitors) = screen.monitors() {
                let _ = say.send(ToViewer::Monitors { monitors });
            }
            host.rigged.notify_waiters();
            let _ = say.send(match done {
                Ok(added) => ToViewer::MonitorsDone { added },
                Err(e) => {
                    warn!(event = "screen_rig_failed", error = %e);
                    ToViewer::MonitorsFailed { message: e.to_string() }
                }
            });
        }
    };
    std::thread::Builder::new().name("screen-rig".into()).spawn(work).expect("스레드를 만들지 못했다");
    tx
}

/// 소리를 잡아 보내는 스레드
fn spawn_speak(source: Arc<dyn AudioSource>, codec: Arc<dyn AudioCodec>, conn: Connection, stop: Arc<AtomicBool>, say: mpsc::UnboundedSender<ToViewer>) {
    let work = move || -> Result<()> {
        let mut capture = source.open()?;
        let mut encoder = codec.encoder()?;
        let mut cutter = Cutter::default();
        let mut seq = 0u32;
        info!(event = "screen_audio_on");
        while !stop.load(Ordering::Relaxed) && conn.close_reason().is_none() {
            let Some(pcm) = capture.next(Duration::from_millis(200))? else { continue };
            let mut failed = None;
            cutter.push(pcm, |piece| match encoder.encode(piece) {
                Ok(data) => {
                    // 길이 막혀 버려지면 보는 쪽이 메운다
                    let _ = conn.send_datagram(sound::Packet { seq, data }.encode().into());
                    seq = seq.wrapping_add(1);
                }
                Err(e) => failed = Some(e),
            });
            if let Some(e) = failed {
                return Err(e);
            }
        }
        info!(event = "screen_audio_off", sent = seq);
        Ok(())
    };
    let run = move || {
        if let Err(e) = work() {
            warn!(event = "screen_audio_failed", error = %e);
            let _ = say.send(ToViewer::Notice { message: format!("소리를 보내지 못해요: {e}") });
        }
    };
    if let Err(e) = std::thread::Builder::new().name("screen-audio".into()).spawn(run) {
        warn!(event = "screen_audio_failed", error = %e);
    }
}

fn no_monitors(why: &ScreenError) -> ToViewer {
    ToViewer::NoMonitors { message: why.to_string(), waiting: matches!(why, ScreenError::Waiting(_)) }
}

/// 입력을 차례대로 넣는 스레드. 보내는 쪽이 모두 사라지면(연결이 끊기면) 눌린 것을 떼고 끝난다
fn spawn_input(make: InputFactory, say: mpsc::UnboundedSender<ToViewer>) -> (std::sync::mpsc::Sender<Input>, JoinHandle<()>) {
    let (tx, rx) = std::sync::mpsc::channel::<Input>();
    let thread = std::thread::Builder::new()
        .name("screen-input".into())
        .spawn(move || {
            let mut sink = match make() {
                Ok(s) => s,
                Err(e) => {
                    let _ = say.send(ToViewer::Notice { message: format!("입력을 넣을 수 없어요: {e}") });
                    return;
                }
            };
            let mut held = Held::default();
            let mut told = false;
            while let Ok(first) = rx.recv() {
                // 밀린 이동은 마지막 것만 넣는다
                let mut next = Some(first);
                while let Some(input) = next.take() {
                    if matches!(input, Input::Move(_)) {
                        match rx.try_recv() {
                            Ok(newer @ Input::Move(_)) => {
                                next = Some(newer);
                                continue;
                            }
                            Ok(other) => next = Some(other),
                            Err(_) => {}
                        }
                    }
                    if let Err(e) = held.apply(sink.as_mut(), input)
                        && !told
                    {
                        told = true;
                        let _ = say.send(ToViewer::Notice { message: format!("입력을 넣지 못했어요: {e}") });
                    }
                }
            }
            let _ = held.apply(sink.as_mut(), Input::ReleaseAll);
        })
        .expect("스레드를 만들지 못했다");
    (tx, thread)
}

/// 눌려 있는 것. 연결이 끊겨도 눌린 채 남지 않게 모두 뗀다
#[derive(Default)]
struct Held {
    keys: HashSet<u16>,
    buttons: HashSet<MouseButton>,
    seq: u64,
}

impl Held {
    fn apply(&mut self, sink: &mut dyn InputSink, input: Input) -> Result<()> {
        match input {
            Input::Move(m) => self.move_to(sink, m),
            Input::Button(m, button, down) => {
                self.move_to(sink, m)?;
                if down { self.buttons.insert(button) } else { self.buttons.remove(&button) };
                sink.button(button, down)
            }
            Input::Wheel(dx, dy) => sink.wheel(dx.clamp(-50.0, 50.0), dy.clamp(-50.0, 50.0)),
            Input::Key(hid, down) => {
                if down { self.keys.insert(hid) } else { self.keys.remove(&hid) };
                sink.key(hid, down)
            }
            Input::Text(text) => sink.text(&text),
            Input::SecureAttention => sink.secure_attention(),
            Input::ReleaseAll => {
                for hid in std::mem::take(&mut self.keys) {
                    sink.key(hid, false)?;
                }
                for b in std::mem::take(&mut self.buttons) {
                    sink.button(b, false)?;
                }
                Ok(())
            }
        }
    }

    /// 늦게 온 이동은 버린다
    fn move_to(&mut self, sink: &mut dyn InputSink, m: Move) -> Result<()> {
        if m.seq <= self.seq {
            return Ok(());
        }
        self.seq = m.seq;
        sink.move_to(m.monitor, m.x.clamp(0.0, 1.0), m.y.clamp(0.0, 1.0))
    }
}

/// 화면이 포인터 그림을 바꿨는지 볼 때 쓰는 비교 (어댑터가 같은 그림을 다시 주지 않게)
pub fn cursor_changed(last: &mut Option<Cursor>, now: Cursor) -> Option<Cursor> {
    if last.as_ref() == Some(&now) {
        return None;
    }
    *last = Some(now.clone());
    Some(now)
}
