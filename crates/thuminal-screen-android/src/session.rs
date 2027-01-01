//! 컴퓨터 한 대를 보는 일. 표를 받아 붙고, 끊기면 다시 붙고, 모니터 하나를 연다.

use std::sync::{Arc, Mutex, mpsc as sync};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use thuminal_screen_core::keys::{by_code, KEYS};
use thuminal_screen_core::viewer::{Ended, Event, Viewer};
use thuminal_screen_core::wire::Can;
use thuminal_screen_core::{Codecs, Cursor, Monitor, MouseButton, typing};
use thuminal_screen_link::{Failed, later};
use tokio::sync::{mpsc, oneshot};

/// 자바 → 여기
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Say {
    /// 그릴 곳이 생겼거나 사라졌다. 없는 동안은 영상을 받지 않는다
    Visible { on: bool },
    /// 이 모니터를 본다
    Monitor { id: u32 },
    Move { x: f32, y: f32 },
    Button { x: f32, y: f32, button: MouseButton, down: bool },
    Wheel { dx: f32, dy: f32 },
    /// 자판의 키 이름 (`Escape`, `ControlLeft` …)
    Key { code: String, down: bool },
    /// 폰에 붙인 자판의 키 (Linux 입력 번호)
    Scan { evdev: u16, down: bool },
    /// 폰 자판이 만든 글자. `with` 는 함께 누르는 보조 키다
    Type {
        text: String,
        #[serde(default)]
        with: Vec<String>,
    },
    ReleaseAll,
    Quality { max_bitrate: u32 },
    SecureAttention,
    /// 기다리지 않고 바로 다시 붙는다
    Retry,
    /// 끝낸다
    Stop,
}

/// 여기 → 자바
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Tell {
    Connecting,
    Connected { os: String, monitors: Vec<Monitor>, can: Can, monitor: Option<u32> },
    Monitors { monitors: Vec<Monitor>, monitor: Option<u32> },
    /// 끊겼다. 저절로 다시 붙는다
    Retrying { message: String },
    /// 다시 붙어도 소용없다. [`Say::Retry`] 를 기다린다
    Stopped { message: String },
    /// 그림의 크기가 정해졌거나 바뀌었다
    Size { width: u32, height: u32 },
    /// 화면을 잡은 때부터 푼 때까지 (1초에 한 번)
    Delay { ms: u32, frames: u32 },
    /// 포인터 그림이 바뀌었다. [`Session::cursor`] 로 가져간다
    Cursor,
    Notice { message: String },
}

type Tells = Arc<Mutex<sync::Sender<Tell>>>;

pub struct Session {
    say: mpsc::UnboundedSender<Say>,
    tells: Mutex<sync::Receiver<Tell>>,
    cursor: Arc<Mutex<Cursor>>,
}

impl Session {
    pub fn start(base: String, token: String, codecs: Arc<dyn Codecs>) -> std::io::Result<Self> {
        let (say, said) = mpsc::unbounded_channel();
        let (tell, tells) = sync::channel();
        let cursor = Arc::<Mutex<Cursor>>::default();
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
        let mut me = Keep { base, token, codecs, tell: Arc::new(Mutex::new(tell)), cursor: cursor.clone(), visible: false, wanted: None };
        std::thread::Builder::new().name("screen".into()).spawn(move || rt.block_on(me.run(said)))?;
        Ok(Self { say, tells: Mutex::new(tells), cursor })
    }

    pub fn say(&self, s: Say) {
        let _ = self.say.send(s);
    }

    /// 연결을 끊는다. 기다리던 [`Session::next`] 는 `None` 을 받는다
    pub fn stop(&self) {
        self.say(Say::Stop);
    }

    /// 다음 소식을 기다린다. 끝났으면 `None`
    pub fn next(&self) -> Option<Tell> {
        self.tells.lock().unwrap().recv().ok()
    }

    pub fn cursor(&self) -> Cursor {
        self.cursor.lock().unwrap().clone()
    }
}

struct Keep {
    base: String,
    token: String,
    codecs: Arc<dyn Codecs>,
    tell: Tells,
    cursor: Arc<Mutex<Cursor>>,
    visible: bool,
    /// 사용자가 고른 모니터. 끊겼다 붙어도 그대로 연다
    wanted: Option<u32>,
}

/// 붙어 있는 동안의 것
#[derive(Default)]
struct Shown {
    monitors: Vec<Monitor>,
    can: Can,
    open: Option<u32>,
}

impl Keep {
    fn tell(&self, t: Tell) {
        let _ = self.tell.lock().unwrap().send(t);
    }

    /// 자바가 [`Session`] 을 버릴 때까지
    async fn run(&mut self, mut said: mpsc::UnboundedReceiver<Say>) {
        const FIRST: Duration = Duration::from_millis(500);
        let mut wait = FIRST;
        loop {
            self.tell(Tell::Connecting);
            let failed = match self.connect().await {
                Ok((viewer, mut events, ended)) => {
                    wait = FIRST;
                    match self.watch(&viewer, &mut events, ended, &mut said).await {
                        None => {
                            let closed = viewer.closed();
                            drop(viewer);
                            let _ = tokio::time::timeout(Duration::from_secs(1), closed).await;
                            return;
                        }
                        Some(f) => f,
                    }
                }
                Err(f) => f,
            };
            let until = match failed {
                Failed::Later(message) => {
                    self.tell(Tell::Retrying { message });
                    let at = Instant::now() + wait;
                    wait = (wait * 2).min(Duration::from_secs(10));
                    Some(at)
                }
                Failed::Never(message) => {
                    self.tell(Tell::Stopped { message });
                    None
                }
            };
            loop {
                let sleep = async {
                    match until {
                        Some(at) => tokio::time::sleep_until(at.into()).await,
                        None => std::future::pending().await,
                    }
                };
                tokio::select! {
                    () = sleep => break,
                    s = said.recv() => match s {
                        None | Some(Say::Stop) => return,
                        Some(Say::Retry) => break,
                        Some(Say::Visible { on }) => self.visible = on,
                        Some(Say::Monitor { id }) => self.wanted = Some(id),
                        // 끊긴 동안 누른 것은 버린다
                        Some(_) => {}
                    }
                }
            }
        }
    }

    async fn connect(&self) -> Result<(Viewer, mpsc::UnboundedReceiver<Event>, oneshot::Receiver<Option<Ended>>), Failed> {
        let offer = thuminal_screen_link::offer(&self.base, &self.token, "android").await?;
        let (tx, rx) = mpsc::unbounded_channel();
        let (over, ended) = oneshot::channel();
        let over = Mutex::new(Some(over));
        let on = Arc::new(move |e| match e {
            Event::Disconnected(why) => {
                if let Some(over) = over.lock().unwrap().take() {
                    let _ = over.send(why);
                }
            }
            e => drop(tx.send(e)),
        });
        let viewer = Viewer::connect(offer.addr, &offer.fingerprint, offer.ticket, self.codecs.clone(), on)
            .await
            .map_err(|e| later("screen_quic_failed", &e, "화면 연결을 열지 못했어요. 그 컴퓨터의 방화벽이 막고 있을 수 있어요"))?;
        Ok((viewer, rx, ended))
    }

    /// 연결이 끊길 때까지. 자바가 끝냈으면 `None`
    async fn watch(&mut self, viewer: &Viewer, events: &mut mpsc::UnboundedReceiver<Event>, mut ended: oneshot::Receiver<Option<Ended>>, said: &mut mpsc::UnboundedReceiver<Say>) -> Option<Failed> {
        let mut shown = Shown::default();
        let mut size = (0, 0);
        let (mut since, mut frames) = (Instant::now(), 0u32);
        loop {
            tokio::select! {
                why = &mut ended => {
                    return Some(match why.ok().flatten() {
                        Some(Ended::Kicked) => Failed::Never("그 컴퓨터에서 원격 제어를 끊었어요".into()),
                        Some(Ended::Refused) => Failed::Later("연결 허가가 만료됐어요".into()),
                        Some(Ended::Lost(why)) => {
                            tracing::warn!(event = "screen_lost", why);
                            Failed::Later("연결이 끊겼어요".into())
                        }
                        None => Failed::Later("연결이 끊겼어요".into()),
                    });
                }
                s = said.recv() => match s? {
                    Say::Stop => return None,
                    Say::Retry => return Some(Failed::Later("다시 연결하고 있어요".into())),
                    Say::Visible { on } => {
                        self.visible = on;
                        self.show(viewer, &mut shown);
                    }
                    Say::Monitor { id } => {
                        self.wanted = Some(id);
                        self.show(viewer, &mut shown);
                    }
                    s => act(viewer, &shown, s),
                },
                e = events.recv() => match e {
                    None => {}
                    Some(Event::Welcome { os, monitors, can }) => {
                        (shown.monitors, shown.can) = (monitors.clone(), can);
                        self.show(viewer, &mut shown);
                        self.tell(Tell::Connected { os, monitors, can, monitor: self.pick(&shown.monitors) });
                    }
                    Some(Event::Monitors(monitors)) => {
                        shown.monitors = monitors.clone();
                        self.show(viewer, &mut shown);
                        self.tell(Tell::Monitors { monitors, monitor: self.pick(&shown.monitors) });
                    }
                    Some(Event::Frame(f)) => {
                        // 모니터를 바꾼 직후에는 앞 모니터의 그림이 조금 더 온다
                        if Some(f.monitor) != shown.open {
                            continue;
                        }
                        let now = (f.picture.width, f.picture.height);
                        if now != size && now.0 > 0 && now.1 > 0 {
                            size = now;
                            self.tell(Tell::Size { width: now.0, height: now.1 });
                        }
                        frames += 1;
                        if since.elapsed() >= Duration::from_secs(1) {
                            if let Some(d) = f.latency {
                                self.tell(Tell::Delay { ms: d.as_millis() as u32, frames });
                            }
                            (since, frames) = (Instant::now(), 0);
                        }
                    }
                    Some(Event::Cursor(c)) => {
                        *self.cursor.lock().unwrap() = c;
                        self.tell(Tell::Cursor);
                    }
                    Some(Event::Closed { monitor, message }) if Some(monitor) == shown.open => {
                        shown.open = None;
                        self.tell(Tell::Notice { message });
                    }
                    Some(Event::NoMonitors { message, .. } | Event::Notice(message) | Event::MonitorsFailed(message) | Event::FitFailed { message, .. }) => self.tell(Tell::Notice { message }),
                    Some(_) => {}
                },
            }
        }
    }

    /// 고른 모니터가 있으면 그것, 없으면 주 모니터
    fn pick(&self, monitors: &[Monitor]) -> Option<u32> {
        let found = |id| monitors.iter().any(|m| m.id == id);
        self.wanted.filter(|id| found(*id)).or_else(|| monitors.iter().find(|m| m.primary).or(monitors.first()).map(|m| m.id))
    }

    /// 볼 모니터 하나만 열어 둔다
    fn show(&self, viewer: &Viewer, shown: &mut Shown) {
        let want = self.pick(&shown.monitors).filter(|_| self.visible);
        if want == shown.open {
            return;
        }
        if let Some(old) = shown.open {
            viewer.close(old);
        }
        if let Some(new) = want {
            viewer.open(new, 60);
        }
        shown.open = want;
    }
}

fn act(viewer: &Viewer, shown: &Shown, s: Say) {
    let hid = |code: &str| by_code(code).map(|k| k.hid);
    match s {
        Say::Move { x, y } => {
            if let Some(m) = shown.open {
                viewer.move_to(m, x, y);
            }
        }
        Say::Button { x, y, button, down } => {
            if let Some(m) = shown.open {
                viewer.button(m, x, y, button, down);
            }
        }
        Say::Wheel { dx, dy } => viewer.wheel(dx, dy),
        Say::Key { code, down } => {
            if let Some(h) = hid(&code) {
                viewer.key(h, down);
            }
        }
        Say::Scan { evdev, down } => {
            if let Some(k) = KEYS.iter().find(|k| k.evdev == evdev) {
                viewer.key(k.hid, down);
            }
        }
        Say::Type { text, with } => {
            for k in strokes(shown.can.text, &text, &with.iter().filter_map(|c| hid(c)).collect::<Vec<_>>()) {
                match k {
                    Put::Text(t) => viewer.text(t),
                    Put::Key(h, down) => viewer.key(h, down),
                }
            }
        }
        Say::ReleaseAll => viewer.release_all(),
        Say::Quality { max_bitrate } => viewer.quality(max_bitrate),
        Say::SecureAttention => viewer.secure_attention(),
        Say::Visible { .. } | Say::Monitor { .. } | Say::Retry | Say::Stop => {}
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Put {
    Text(String),
    Key(u16, bool),
}

/// 폰 자판이 만든 글자를 넣는 차례. 단축키(Ctrl+C 등)와, 글자를 그대로 받지 못하는 상대에는 키로 푼다
fn strokes(direct: bool, text: &str, with: &[u16]) -> Vec<Put> {
    const SHIFT: u16 = 0xe1;
    if direct && with.is_empty() {
        return vec![Put::Text(text.into())];
    }
    let mut out: Vec<Put> = with.iter().map(|m| Put::Key(*m, true)).collect();
    for (hid, shift) in typing::strokes(text).0 {
        let shift = shift && !with.contains(&SHIFT);
        out.extend(shift.then_some(Put::Key(SHIFT, true)));
        out.extend([Put::Key(hid, true), Put::Key(hid, false)]);
        out.extend(shift.then_some(Put::Key(SHIFT, false)));
    }
    out.extend(with.iter().rev().map(|m| Put::Key(*m, false)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_go_as_they_are_but_shortcuts_go_as_keys() {
        assert_eq!(strokes(true, "한글", &[]), [Put::Text("한글".into())]);
        assert_eq!(strokes(true, "c", &[0xe0]), [Put::Key(0xe0, true), Put::Key(0x06, true), Put::Key(0x06, false), Put::Key(0xe0, false)]);
        assert_eq!(strokes(false, "A", &[]), [Put::Key(0xe1, true), Put::Key(0x04, true), Put::Key(0x04, false), Put::Key(0xe1, false)]);
        assert_eq!(strokes(false, "가", &[]), [Put::Key(0x15, true), Put::Key(0x15, false), Put::Key(0x0e, true), Put::Key(0x0e, false)]);
    }

    #[test]
    fn talks_to_java_in_plain_json() {
        let say: Say = serde_json::from_str(r#"{"type":"button","x":0.5,"y":0.25,"button":"left","down":true}"#).unwrap();
        assert_eq!(say, Say::Button { x: 0.5, y: 0.25, button: MouseButton::Left, down: true });
        assert_eq!(serde_json::from_str::<Say>(r#"{"type":"type","text":"가"}"#).unwrap(), Say::Type { text: "가".into(), with: vec![] });
        assert_eq!(serde_json::to_string(&Tell::Size { width: 1, height: 2 }).unwrap(), r#"{"type":"size","width":1,"height":2}"#);
    }
}
