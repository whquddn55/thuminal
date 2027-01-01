//! 화면을 보는 쪽. 창은 모르고, 푼 프레임과 소식을 [`Event`] 로 넘긴다.

use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use quinn::{ConnectionError, VarInt};
use tokio::runtime::Handle;
use tokio::sync::mpsc;
use tracing::{debug, warn};

use crate::wire::{Can, HEADER, Header, MAX_STREAM, Move, ToHost, ToViewer, VERSION, read_message, write_message};
use crate::files::{self, Place, Progress, Sending};
use crate::{Codec, Codecs, Cursor, Decoded, Monitor, MouseButton, Result, Spot, ScreenError, VideoDecoder, host, net, sound};

/// 앞 프레임이 이만큼 오지 않으면 새 키 프레임을 청한다
const MISSING: Duration = Duration::from_millis(400);

#[derive(Debug)]
pub enum Event {
    Welcome { os: String, monitors: Vec<Monitor>, can: Can },
    Monitors(Vec<Monitor>),
    Opened { monitor: u32, codec: Codec, width: u32, height: u32 },
    Frame(Frame),
    Cursor(Cursor),
    /// 이 모니터가 멈췄다
    Closed { monitor: u32, message: String },
    /// 볼 모니터가 없는 까닭. `waiting` 이면 기다리면 온다
    NoMonitors { message: String, waiting: bool },
    Notice(String),
    /// 해상도를 맞추지 못했다
    FitFailed { monitor: u32, message: String },
    MonitorsDone { added: Option<u32> },
    MonitorsFailed(String),
    Sound(sound::Packet),
    /// [`Viewer::send_files`] 가 어디까지 됐나
    Files { id: u64, progress: Progress },
    /// 연결이 끝났다. `None` 이면 이쪽이 닫은 것이다
    Disconnected(Option<Ended>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    /// 표가 맞지 않거나 오래됐다
    Refused,
    /// 그 컴퓨터에서 끊었다
    Kicked,
    Lost(String),
}

#[derive(Debug)]
pub struct Frame {
    pub monitor: u32,
    pub picture: Decoded,
    /// 화면을 잡은 때부터 다 풀 때까지. 상대 시계를 아직 모르면 `None`
    pub latency: Option<Duration>,
    pub bytes: usize,
}

pub type OnEvent = Arc<dyn Fn(Event) + Send + Sync>;

/// 연결 하나. 버리면 끊긴다
pub struct Viewer {
    conn: quinn::Connection,
    clock: Arc<Clock>,
    say: mpsc::UnboundedSender<ToHost>,
    seq: AtomicU64,
    on: OnEvent,
    runtime: Handle,
    endpoint: quinn::Endpoint,
}

impl Drop for Viewer {
    fn drop(&mut self) {
        self.conn.close(VarInt::from_u32(host::CLOSE_DONE), b"");
    }
}

impl Viewer {
    /// `fingerprint` 와 `ticket` 은 데몬의 `open_screen` 응답이다. 소식은 여러 스레드에서 온다
    pub async fn connect(addr: SocketAddr, fingerprint: &str, ticket: String, codecs: Arc<dyn Codecs>, on: OnEvent) -> Result<Self> {
        let (endpoint, conn) = net::connect(addr, fingerprint).await?;
        let (mut tx, mut rx) = conn.open_bi().await.map_err(ScreenError::other)?;
        write_message(&mut tx, &ToHost::Hello { version: VERSION, ticket, codecs: codecs.decodes() }).await.map_err(ScreenError::other)?;

        let (say, mut said) = mpsc::unbounded_channel::<ToHost>();
        tokio::spawn(async move {
            while let Some(m) = said.recv().await {
                if write_message(&mut tx, &m).await.is_err() {
                    break;
                }
            }
        });

        let clock = Arc::new(Clock::default());
        let ping = tokio::spawn({
            let (say, clock) = (say.clone(), clock.clone());
            async move {
                // 처음 몇 번은 자주 물어 시계를 빨리 맞춘다. 뒤로도 이어 보내야 내는 쪽이 눌린 키를 떼지 않는다 (host.rs QUIET)
                for n in 0u32.. {
                    if say.send(ToHost::Ping { t: clock.now_us() }).is_err() {
                        break;
                    }
                    tokio::time::sleep(if n < 5 { Duration::from_millis(100) } else { Duration::from_millis(500) }).await;
                }
            }
        });

        let control = tokio::spawn({
            let (on, clock) = (on.clone(), clock.clone());
            async move {
                while let Ok(Some(m)) = read_message::<_, ToViewer>(&mut rx).await {
                    on(match m {
                        ToViewer::Welcome { os, monitors, can, .. } => Event::Welcome { os, monitors, can },
                        ToViewer::Monitors { monitors } => Event::Monitors(monitors),
                        ToViewer::Opened { monitor, codec, width, height } => Event::Opened { monitor, codec, width, height },
                        ToViewer::Closed { monitor, message } => Event::Closed { monitor, message },
                        ToViewer::NoMonitors { message, waiting } => Event::NoMonitors { message, waiting },
                        ToViewer::Notice { message } => Event::Notice(message),
                        ToViewer::FitFailed { monitor, message } => Event::FitFailed { monitor, message },
                        ToViewer::MonitorsDone { added } => Event::MonitorsDone { added },
                        ToViewer::MonitorsFailed { message } => Event::MonitorsFailed(message),
                        ToViewer::Pong { t, now_us } => {
                            clock.pong(t, now_us);
                            continue;
                        }
                        ToViewer::Unknown => continue,
                    });
                }
            }
        });

        let (arrived, arrivals) = mpsc::unbounded_channel::<(Header, Vec<u8>)>();
        tokio::spawn(dispatch(arrivals, codecs, say.clone(), clock.clone(), on.clone()));
        tokio::spawn({
            let (conn, on) = (conn.clone(), on.clone());
            async move {
                while let Ok(d) = conn.read_datagram().await {
                    if let Some(p) = sound::Packet::decode(&d) {
                        on(Event::Sound(p));
                    }
                }
            }
        });
        tokio::spawn({
            let (conn, on) = (conn.clone(), on.clone());
            async move {
                let why = loop {
                    let mut s = match conn.accept_uni().await {
                        Ok(s) => s,
                        Err(e) => break e,
                    };
                    let arrived = arrived.clone();
                    tokio::spawn(async move {
                        let mut head = [0u8; HEADER];
                        s.read_exact(&mut head).await.ok()?;
                        let body = s.read_to_end(MAX_STREAM).await.ok()?;
                        arrived.send((Header::decode(&head)?, body)).ok()
                    });
                };
                // 끊기 전에 온 제어 메시지까지 넘긴 뒤에 알린다
                let _ = tokio::time::timeout(Duration::from_millis(500), control).await;
                ping.abort();
                on(Event::Disconnected(ended(why)));
            }
        });
        Ok(Self { conn, say, clock, seq: AtomicU64::new(1), on, runtime: Handle::current(), endpoint })
    }

    fn send(&self, m: ToHost) {
        let _ = self.say.send(m);
    }

    /// `max_fps` 는 이쪽 모니터의 주사율. 모르면 0
    pub fn open(&self, monitor: u32, max_fps: u32) {
        self.send(ToHost::Open { monitor, max_fps });
    }

    pub fn close(&self, monitor: u32) {
        self.send(ToHost::Close { monitor });
    }

    pub fn quality(&self, max_bitrate: u32) {
        self.send(ToHost::Quality { max_bitrate });
    }

    pub fn move_to(&self, monitor: u32, x: f32, y: f32) {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let _ = self.conn.send_datagram(Move { seq, monitor, x, y }.encode().to_vec().into());
    }

    pub fn button(&self, monitor: u32, x: f32, y: f32, button: MouseButton, down: bool) {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        self.send(ToHost::Button { seq, monitor, x, y, button, down });
    }

    pub fn wheel(&self, dx: f32, dy: f32) {
        self.send(ToHost::Wheel { dx, dy });
    }

    pub fn key(&self, hid: u16, down: bool) {
        self.send(ToHost::Key { hid, down });
    }

    /// 글자를 그대로 넣는다. 상대가 할 수 있을 때만 ([`Can::text`]) 부른다
    pub fn text(&self, text: String) {
        self.send(ToHost::Text { text });
    }

    pub fn release_all(&self) {
        self.send(ToHost::ReleaseAll);
    }

    /// 모니터 해상도를 이 크기에 맞춘다. 결과는 새 모니터 목록과 프레임 크기로 온다
    pub fn fit(&self, monitor: u32, width: u32, height: u32) {
        self.send(ToHost::Fit { monitor, width, height });
    }

    pub fn unfit(&self, monitor: u32) {
        self.send(ToHost::Unfit { monitor });
    }

    /// 가상 모니터를 더한다. 이것과 아래 셋은 상대가 할 수 있을 때만 ([`Can::monitors`]) 부르고, 끝나면 [`Event::MonitorsDone`] 이 온다
    pub fn add_monitor(&self, width: u32, height: u32, scale: f32) {
        self.send(ToHost::AddMonitor { width, height, scale });
    }

    pub fn resize_monitor(&self, monitor: u32, width: u32, height: u32, scale: f32) {
        self.send(ToHost::ResizeMonitor { monitor, width, height, scale });
    }

    pub fn remove_monitor(&self, monitor: u32) {
        self.send(ToHost::RemoveMonitor { monitor });
    }

    pub fn arrange_monitors(&self, spots: Vec<Spot>) {
        self.send(ToHost::ArrangeMonitors { spots });
    }

    pub fn audio(&self, on: bool) {
        self.send(ToHost::Audio { on });
    }

    pub fn secure_attention(&self) {
        self.send(ToHost::SecureAttention);
    }

    /// 파일과 폴더를 상대 컴퓨터의 폴더에 넣는다. 소식은 [`Event::Files`] 로 오고, 돌려준 것을 버리면 멈춘다.
    /// 상대가 받을 수 있을 때만 ([`Can::files`]) 부른다
    pub fn send_files(&self, id: u64, paths: Vec<PathBuf>, place: Place) -> Sending {
        let on = self.on.clone();
        files::send(&self.runtime, self.conn.clone(), paths, place, move |progress| on(Event::Files { id, progress }))
    }

    pub fn rtt(&self) -> Duration {
        self.conn.rtt()
    }

    /// 연결을 닫은 뒤 상대가 그것을 알 때까지. 파일을 보내느라 길이 차 있으면 닫는다는 소식이 사라지기도 해서, 상대가 더 보내오면 다시 알린다.
    /// 끝나기 전에 런타임을 버리면 상대는 시간이 다 돼서야 안다
    pub fn closed(&self) -> impl Future<Output = ()> + Send + 'static {
        let endpoint = self.endpoint.clone();
        async move { endpoint.wait_idle().await }
    }

    /// 지금까지 받은 바이트와, 보낸 것 가운데 잃어버린 조각 수
    pub fn traffic(&self) -> (u64, u64) {
        let s = self.conn.stats();
        (s.udp_rx.bytes, s.path.lost_packets)
    }

    /// 상대가 답한 지 얼마나 됐나. 0.5초마다 묻는다
    pub fn quiet(&self) -> Duration {
        self.clock.heard.lock().unwrap().elapsed()
    }
}

fn ended(e: ConnectionError) -> Option<Ended> {
    match e {
        ConnectionError::LocallyClosed => None,
        ConnectionError::ApplicationClosed(c) => Some(match c.error_code.into_inner() as u32 {
            host::CLOSE_REFUSED => Ended::Refused,
            host::CLOSE_KICKED => Ended::Kicked,
            _ => Ended::Lost("그 컴퓨터가 연결을 닫았어요".into()),
        }),
        ConnectionError::TimedOut => Some(Ended::Lost("그 컴퓨터가 응답하지 않아요".into())),
        e => Some(Ended::Lost(e.to_string())),
    }
}

/// 상대 시계와의 차이. 가장 빨리 돌아온 핑의 가운데를 상대가 답한 때로 본다
struct Clock {
    start: Instant,
    /// (왕복 µs, 상대 시계 − 내 시계 µs)
    best: Mutex<Option<(u64, i64)>>,
    /// 마지막으로 답을 들은 때
    heard: Mutex<Instant>,
}

impl Default for Clock {
    fn default() -> Self {
        Self { start: Instant::now(), best: Mutex::new(None), heard: Mutex::new(Instant::now()) }
    }
}

impl Clock {
    fn now_us(&self) -> u64 {
        self.start.elapsed().as_micros() as u64
    }

    fn pong(&self, t: u64, theirs: u64) {
        *self.heard.lock().unwrap() = Instant::now();
        let now = self.now_us();
        let rtt = now.saturating_sub(t);
        let mut best = self.best.lock().unwrap();
        if best.is_none_or(|(b, _)| rtt <= b) {
            *best = Some((rtt, theirs as i64 - (t + rtt / 2) as i64));
        }
    }

    fn since(&self, theirs: u64) -> Option<Duration> {
        let (_, off) = (*self.best.lock().unwrap())?;
        Some(Duration::from_micros((self.now_us() as i64 + off - theirs as i64).max(0) as u64))
    }
}

struct Arrived {
    seq: u64,
    key: bool,
    at_us: u64,
    data: Vec<u8>,
}

/// 받은 스트림을 모니터마다 있는 풀기 스레드에 나눠 준다
async fn dispatch(mut arrivals: mpsc::UnboundedReceiver<(Header, Vec<u8>)>, codecs: Arc<dyn Codecs>, say: mpsc::UnboundedSender<ToHost>, clock: Arc<Clock>, on: OnEvent) {
    let mut decoders: HashMap<u32, (Codec, std::sync::mpsc::Sender<Arrived>)> = HashMap::new();
    let mut cursor = 0;
    while let Some((header, data)) = arrivals.recv().await {
        match header {
            Header::Cursor { seq, width, height, hot_x, hot_y } => {
                if seq > cursor && data.len() == width as usize * height as usize * 4 {
                    cursor = seq;
                    on(Event::Cursor(Cursor { width, height, hot_x, hot_y, rgba: data }));
                }
            }
            Header::Frame { key, codec, monitor, seq, at_us, .. } => {
                if decoders.get(&monitor).is_none_or(|(c, _)| *c != codec) {
                    let decoder = match codecs.decoder(codec) {
                        Ok(d) => d,
                        Err(e) => {
                            on(Event::Closed { monitor, message: e.to_string() });
                            continue;
                        }
                    };
                    let (tx, rx) = std::sync::mpsc::channel();
                    let (say, clock, on) = (say.clone(), clock.clone(), on.clone());
                    std::thread::Builder::new()
                        .name(format!("decode-{monitor}"))
                        .spawn(move || decode(monitor, decoder, rx, say, clock, on))
                        .expect("스레드를 만들지 못했다");
                    decoders.insert(monitor, (codec, tx));
                }
                let _ = decoders[&monitor].1.send(Arrived { seq, key, at_us, data });
            }
        }
    }
}

fn decode(monitor: u32, mut decoder: Box<dyn VideoDecoder>, rx: std::sync::mpsc::Receiver<Arrived>, say: mpsc::UnboundedSender<ToHost>, clock: Arc<Clock>, on: OnEvent) {
    let mut order = Order::default();
    let mut asked: Option<Instant> = None;
    loop {
        let wait = if order.waiting.is_empty() { Duration::from_secs(3600) } else { Duration::from_millis(50) };
        match rx.recv_timeout(wait) {
            Ok(a) => order.push(a),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
        }
        while let Some(a) = order.next() {
            let (seq, bytes, at_us) = (a.seq, a.data.len(), a.at_us);
            let picture = decoder.decode(&a.data);
            let _ = say.send(ToHost::Got { monitor, seq });
            match picture {
                Ok(Some(picture)) => on(Event::Frame(Frame { monitor, picture, latency: clock.since(at_us), bytes })),
                Ok(None) => {}
                Err(e) => {
                    warn!(event = "screen_decode_failed", monitor, seq, error = %e);
                    order.lost();
                }
            }
        }
        if order.stuck(Instant::now()) && asked.is_none_or(|t| t.elapsed() > MISSING) {
            debug!(event = "screen_key_frame_asked", monitor);
            asked = Some(Instant::now());
            let _ = say.send(ToHost::KeyFrame { monitor });
        }
    }
}

/// 스트림마다 따로 오는 프레임을 번호 차례로 맞춘다. 더 새 키 프레임이 오면 그리로 건너뛴다
#[derive(Default)]
struct Order {
    waiting: BTreeMap<u64, Arrived>,
    done: u64,
    need_key: bool,
    since: Option<Instant>,
}

impl Order {
    fn push(&mut self, a: Arrived) {
        if a.seq > self.done {
            self.waiting.insert(a.seq, a);
        }
    }

    fn next(&mut self) -> Option<Arrived> {
        if let Some(key) = self.waiting.values().rev().find(|a| a.key).map(|a| a.seq)
            && (self.need_key || self.done == 0 || !self.waiting.contains_key(&(self.done + 1)))
        {
            self.waiting = self.waiting.split_off(&key);
            self.need_key = false;
            self.done = key - 1;
        }
        let ready = !self.need_key && self.done + 1 == *self.waiting.keys().next()?;
        if !ready {
            self.since.get_or_insert_with(Instant::now);
            return None;
        }
        self.since = None;
        self.done += 1;
        self.waiting.remove(&self.done)
    }

    /// 풀지 못했다. 다음 키 프레임부터 다시 푼다
    fn lost(&mut self) {
        self.need_key = true;
        self.since = Some(Instant::now() - MISSING);
    }

    /// 다음 프레임을 너무 오래 기다렸는가
    fn stuck(&self, now: Instant) -> bool {
        self.since.is_some_and(|t| now.saturating_duration_since(t) >= MISSING)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(seq: u64, key: bool) -> Arrived {
        Arrived { seq, key, at_us: 0, data: vec![] }
    }

    fn drain(o: &mut Order) -> Vec<u64> {
        std::iter::from_fn(|| o.next()).map(|a| a.seq).collect()
    }

    #[test]
    fn frames_come_out_in_order_and_jump_to_newer_key() {
        let mut o = Order::default();
        o.push(a(2, false));
        assert_eq!(drain(&mut o), [0u64; 0]);
        o.push(a(1, true));
        assert_eq!(drain(&mut o), [1, 2]);
        // 4 가 먼저 와도 3 을 기다린다
        o.push(a(4, false));
        assert_eq!(drain(&mut o), [0u64; 0]);
        o.push(a(3, false));
        assert_eq!(drain(&mut o), [3, 4]);
        // 5 를 잃어버린 채 키 프레임 7 이 오면 거기서 잇는다. 늦게 온 5 는 버린다
        o.push(a(6, false));
        o.push(a(8, false));
        o.push(a(7, true));
        assert_eq!(drain(&mut o), [7, 8]);
        o.push(a(5, false));
        assert_eq!(drain(&mut o), [0u64; 0]);
    }

    #[test]
    fn waits_for_key_after_decode_failure() {
        let mut o = Order::default();
        o.push(a(1, true));
        drain(&mut o);
        o.lost();
        assert!(o.stuck(Instant::now()));
        o.push(a(2, false));
        assert_eq!(drain(&mut o), [0u64; 0]);
        o.push(a(3, true));
        assert_eq!(drain(&mut o), [3]);
        assert!(!o.stuck(Instant::now()));
    }
}
