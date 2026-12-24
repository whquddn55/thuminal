//! 데몬 노릇(서비스에 부탁하고 도우미에게 표를 준다)과, 다른 기기에서 보는 노릇.

use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use thuminal_codec_openh264::OpenH264;
use thuminal_ipc::{Listener, Reader, Writer};
use thuminal_protocol::frame::Frame;
use thuminal_protocol::paths::{Paths, standard_home};
use thuminal_protocol::screen_service::{Answer, Ask, PIPE, VERSION};
use thuminal_protocol::{ClientMessage, Event as DaemonEvent, PROTOCOL_MAJOR, PROTOCOL_MINOR, Request, Response, ResponseResult, ServerMessage};
use thuminal_screen_core::convert::rgb_at;
use thuminal_screen_core::files::{Place, Progress};
use thuminal_screen_core::keys::by_code;
use thuminal_screen_core::viewer::{Event, Viewer};
use thuminal_screen_core::wire::Can;
use thuminal_screen_core::{Decoded, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UdpSocket;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::windows_side::ticket;
use crate::{ME, PEER};

/// 서비스와의 연결. 쥐고 있는 동안 도우미가 산다
pub struct Held {
    rd: Reader,
    _wr: Writer,
}

impl Held {
    pub async fn answer(&mut self, within: Duration) -> Answer {
        let mut line = Vec::new();
        tokio::time::timeout(within, async {
            loop {
                match self.rd.read_u8().await.expect("답이 온다") {
                    b'\n' => break,
                    b => line.push(b),
                }
            }
        })
        .await
        .expect("서비스가 답한다");
        serde_json::from_slice(&line).unwrap()
    }
}

pub async fn ask(what: &Ask) -> (Answer, Held) {
    let (rd, mut wr) = thuminal_ipc::connect_system(PIPE).await.unwrap();
    let mut line = serde_json::to_vec(what).unwrap();
    line.push(b'\n');
    wr.write_all(&line).await.unwrap();
    let mut held = Held { rd, _wr: wr };
    (held.answer(Duration::from_secs(15)).await, held)
}

/// 도우미가 찾아올 데몬의 파이프 이름 (`\\.\pipe\` 뒤)
pub fn daemon_pipe() -> String {
    thuminal_ipc::display(&Paths::new(standard_home()).socket()).trim_start_matches(r"\\.\pipe\").into()
}

pub struct Daemon {
    listener: Arc<tokio::sync::Mutex<Listener>>,
    to: UnboundedSender<Frame>,
    heard: UnboundedReceiver<Request>,
    _held: Held,
}

impl Daemon {
    /// 데몬 자리에 앉아 서비스에 도우미를 띄워 달라고 하고, 도우미가 붙을 때까지 기다린다
    pub async fn start() -> Self {
        let listener = Listener::bind(&Paths::new(standard_home()).socket()).expect("이 자리에 다른 데몬이 없다");
        Self::ask(Arc::new(tokio::sync::Mutex::new(listener))).await
    }

    /// 앞의 것을 둔 채 또 부탁한다
    pub async fn start_again(first: &Self) -> Self {
        Self::ask(first.listener.clone()).await
    }

    async fn ask(listener: Arc<tokio::sync::Mutex<Listener>>) -> Self {
        let from = Instant::now();
        let (answer, held) = ask(&Ask::Launch { version: VERSION }).await;
        assert_eq!(answer, Answer::Started);
        let (rd, wr) = tokio::time::timeout(Duration::from_secs(20), async { listener.lock().await.accept().await.unwrap() }).await.expect("도우미가 붙는다");
        let (to, frames) = unbounded_channel();
        let (tell, heard) = unbounded_channel();
        tokio::spawn(write(wr, frames));
        tokio::spawn(read(rd, to.clone(), tell));
        let mut me = Self { listener, to, heard, _held: held };
        me.wait(|r| matches!(r, Request::ScreenHost)).await;
        println!("도우미가 붙을 때까지 {:?}", from.elapsed());
        me
    }

    async fn wait(&mut self, want: impl Fn(&Request) -> bool) -> Request {
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let r = self.heard.recv().await.expect("도우미가 붙어 있다");
                if want(&r) {
                    return r;
                }
            }
        })
        .await
        .expect("도우미가 답한다")
    }

    /// 도우미가 떠날 때까지
    pub async fn left(&mut self) {
        tokio::time::timeout(Duration::from_secs(10), async { while self.heard.recv().await.is_some() {} }).await.expect("도우미가 떠난다");
    }

    /// 이 상대를 들이라고 한다. 도우미가 연 포트와 인증서 지문, 또는 거절한 까닭을 준다
    pub async fn admit(&mut self, from: &str, listen: &str, ticket: &str) -> std::result::Result<(u16, String), String> {
        let event = DaemonEvent::ScreenAdmit { ticket: ticket.into(), from: from.parse().unwrap(), listen: listen.parse().unwrap(), name: "시험".into() };
        self.to.send(Frame::json(&ServerMessage::Event { event })).unwrap();
        let answer = self.wait(|r| matches!(r, Request::ScreenListening { ticket: t, .. } if t == ticket)).await;
        let Request::ScreenListening { port, fingerprint, error, .. } = answer else { unreachable!() };
        error.map_or(Ok((port, fingerprint)), Err)
    }

    /// 다른 기기에서 본다
    pub async fn watch(&mut self) -> Watching {
        let ticket = ticket();
        let (port, fingerprint) = self.admit(PEER, ME, &ticket).await.unwrap();
        let orders = UdpSocket::bind((ME, 0)).await.unwrap();
        let mut ok = [0; 8];
        for _ in 0..20 {
            orders.send_to(format!("{ME}:{port}").as_bytes(), (PEER, 7001)).await.unwrap();
            if let Ok(Ok(_)) = tokio::time::timeout(Duration::from_millis(500), orders.recv_from(&mut ok)).await {
                return Watching::connect((PEER.parse::<IpAddr>().unwrap(), 7000).into(), &fingerprint, &ticket).await.unwrap();
            }
        }
        panic!("다른 기기(컨테이너)가 답하지 않는다");
    }
}

async fn write(mut wr: Writer, mut frames: UnboundedReceiver<Frame>) {
    while let Some(f) = frames.recv().await {
        if wr.write_all(&f.encode()).await.is_err() {
            break;
        }
    }
}

async fn read(mut rd: Reader, to: UnboundedSender<Frame>, tell: UnboundedSender<Request>) {
    loop {
        let mut head = [0u8; 4];
        if rd.read_exact(&mut head).await.is_err() {
            return;
        }
        let mut body = vec![0u8; Frame::body_len(head).unwrap()];
        if rd.read_exact(&mut body).await.is_err() {
            return;
        }
        let Ok(Frame::Json(json)) = Frame::decode(&body) else { continue };
        let ClientMessage::Request { id, request } = serde_json::from_slice(&json).unwrap();
        let answer = match &request {
            Request::Hello { .. } => {
                Response::Hello { daemon_version: "시험".into(), protocol_major: PROTOCOL_MAJOR, protocol_minor: PROTOCOL_MINOR, pid: std::process::id(), engine: String::new(), daemon_build: String::new() }
            }
            _ => Response::Ok,
        };
        let _ = to.send(Frame::json(&ServerMessage::Response { id, result: ResponseResult::Ok(answer) }));
        let _ = tell.send(request);
    }
}

/// 다른 기기의 보는 창
pub struct Watching {
    pub viewer: Viewer,
    pub can: Can,
    heard: mpsc::Receiver<Event>,
    last: Option<Decoded>,
}

impl Watching {
    /// 붙어서 첫 모니터를 연다
    pub async fn connect(at: SocketAddr, fingerprint: &str, ticket: &str) -> Result<Self> {
        let (tx, heard) = mpsc::channel();
        let tx = Mutex::new(tx);
        let viewer = Viewer::connect(at, fingerprint, ticket.into(), Arc::new(OpenH264), Arc::new(move |e| drop(tx.lock().unwrap().send(e)))).await?;
        let mut me = Self { viewer, can: Can::default(), heard, last: None };
        let Event::Welcome { monitors, can, .. } = me.next(Duration::from_secs(10), |e| matches!(e, Event::Welcome { .. })) else { unreachable!() };
        println!("{can:?} {monitors:?}");
        me.can = can;
        me.viewer.open(monitors[0].id, 0);
        Ok(me)
    }

    pub fn next(&self, within: Duration, want: impl Fn(&Event) -> bool) -> Event {
        let until = Instant::now() + within;
        loop {
            let e = self.heard.recv_timeout(until.saturating_duration_since(Instant::now())).expect("소식이 온다");
            note(&e);
            if want(&e) {
                return e;
            }
        }
    }

    /// 이만큼 기다리며 온 것을 받아 둔다
    fn receive(&mut self, within: Duration) {
        let until = Instant::now() + within;
        while let Ok(e) = self.heard.recv_timeout(until.saturating_duration_since(Instant::now())) {
            note(&e);
            if let Event::Frame(f) = e {
                self.last = Some(f.picture);
            }
        }
    }

    /// 지금 보이는 그림. `name` 으로 남긴다
    pub async fn picture(&mut self, name: &str) -> Decoded {
        let from = Instant::now();
        while self.last.is_none() {
            assert!(from.elapsed() < Duration::from_secs(15), "{name}: 그림이 오지 않는다");
            self.receive(Duration::from_millis(100));
        }
        // 또렷해질 때까지
        self.receive(Duration::from_millis(1500));
        let p = self.last.clone().unwrap();
        save(name, &p);
        p
    }

    /// 그림이 달라질 때까지 기다린다. `least` 는 달라져야 하는 넓이
    pub async fn changed_from(&mut self, before: &Decoded, least: f32, name: &str) -> Decoded {
        let from = Instant::now();
        while self.last.as_ref().is_none_or(|now| difference(before, now) < least) {
            if from.elapsed() > Duration::from_secs(15) {
                save(&format!("{name}-실패"), self.last.as_ref().unwrap_or(before));
                panic!("{name}: 그림이 바뀌지 않는다");
            }
            self.receive(Duration::from_millis(100));
        }
        println!("{name}: {:?} 뒤 {:.3} 만큼 달라졌다", from.elapsed(), difference(before, self.last.as_ref().unwrap()));
        self.picture(name).await
    }

    /// 차례로 누르고 거꾸로 뗀다
    pub async fn press(&self, keys: &[&str]) {
        let hids: Vec<u16> = keys.iter().map(|k| by_code(k).unwrap().hid).collect();
        for (hid, down) in hids.iter().map(|h| (*h, true)).chain(hids.iter().rev().map(|h| (*h, false))) {
            self.viewer.key(hid, down);
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    }

    /// 영문자와 숫자
    pub async fn type_text(&self, text: &str) {
        for c in text.chars() {
            let key = if c.is_ascii_digit() { format!("Digit{c}") } else { format!("Key{}", c.to_ascii_uppercase()) };
            if c.is_ascii_uppercase() { self.press(&["ShiftLeft", &key]).await } else { self.press(&[&key]).await }
        }
    }

    /// 다운로드 폴더에 넣는다. 안 되면 상대가 알려 준 까닭을 준다
    pub async fn try_send(&self, path: &Path) -> std::result::Result<(), String> {
        let _sending = self.viewer.send_files(1, vec![path.into()], Place::Downloads);
        match self.next(Duration::from_secs(20), |e| matches!(e, Event::Files { progress: Progress::Done { .. } | Progress::Failed(_), .. })) {
            Event::Files { progress: Progress::Failed(why), .. } => Err(why),
            _ => Ok(()),
        }
    }
}

fn note(e: &Event) {
    if !matches!(e, Event::Frame(_) | Event::Cursor(_) | Event::Sound(_) | Event::Files { progress: Progress::Moving { .. }, .. }) {
        println!("  받음: {e:?}");
    }
}

/// 밝기가 눈에 띄게 다른 점의 비율. 크기가 다르면 모두 다르다
fn difference(a: &Decoded, b: &Decoded) -> f32 {
    if (a.width, a.height) != (b.width, b.height) {
        return 1.0;
    }
    a.y.iter().zip(&b.y).filter(|(a, b)| a.abs_diff(**b) > 24).count() as f32 / a.y.len() as f32
}

fn save(name: &str, p: &Decoded) {
    let Some(dir) = std::env::var_os("THUMINAL_PROBE_DIR") else { return };
    let rgb: Vec<u8> = (0..p.height as usize).flat_map(|y| (0..p.width as usize).flat_map(move |x| rgb_at(p, x, y))).collect();
    let file = std::fs::File::create(Path::new(&dir).join(format!("{name}.png"))).unwrap();
    let mut png = png::Encoder::new(std::io::BufWriter::new(file), p.width, p.height);
    png.set_color(png::ColorType::Rgb);
    png.set_depth(png::BitDepth::Eight);
    png.write_header().unwrap().write_image_data(&rgb).unwrap();
}
