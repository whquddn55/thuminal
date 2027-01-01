//! Wayland 어댑터. 다른 OS 에서는 빈 크레이트다.
//!
//! Wayland 는 앱이 마음대로 화면을 읽거나 키를 넣지 못한다. 데스크톱의 포털에 원격 데스크톱 세션을 청하면 그 컴퓨터 화면에 창이 뜨고,
//! 사용자가 모니터를 골라 허용하면 PipeWire 로 화면이 온다.
//!
//! - 누가 보러 왔을 때([`ScreenSource::keep_awake`]) 청한다. 기다리는 동안 모니터 목록은 비고, 까닭이 보는 쪽 화면에 뜬다.
//! - 포털 판 2(GNOME 43 · Plasma 5.27 쯤) 부터는 한 번 허용하면 표를 적어 두고 다음부터 묻지 않는다. 모두 나가면 세션을 닫는다.
//! - 그 전 판(Ubuntu 22.04 의 GNOME 42)은 기억하지 못한다. 한 번 허용한 세션을 도우미가 도는 동안 열어 둔다.
//!   데스크톱 위 막대에 공유 중 표시가 남고, 거기서 멈추면 닫힌다.
#![cfg(target_os = "linux")]

mod pipewire;
mod pod;
mod portal;

use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use pipewire::{On, PipeWire};
use portal::{Refusal, Session};
use thuminal_screen_core::{Capture, InputSink, Monitor, MouseButton, Result, ScreenError, ScreenSource, keys};
use tracing::{info, warn};

/// 모니터 번호의 앞부분 ("WAY"). 뒤 한 바이트가 왼쪽부터 센 차례다
const ID: u32 = 0x5741_5900;

const ASKING: &str = "그 컴퓨터 화면에 뜬 창에서 모니터를 고르고, 원격 조종 허용을 켠 뒤 공유를 눌러 주세요";
const DENIED: &str = "그 컴퓨터에서 화면 공유를 허용하지 않았어요. 다시 연결하면 한 번 더 물어봐요";
const LOOK_ONLY: &str = "그 컴퓨터에서 원격 조종을 허용하지 않아 보기만 할 수 있어요. 바꾸려면 그 컴퓨터에서 화면 공유를 멈추고 다시 연결해 주세요";
const STOPPED: &str = "그 컴퓨터에서 화면 공유를 멈췄어요. 다시 연결하면 한 번 더 물어봐요";
const UNSUPPORTED: &str = "이 컴퓨터의 Wayland 데스크톱은 원격 제어를 지원하지 않아요. GNOME이나 KDE Plasma에서 되고, X11로 로그인하면 어디서나 돼요";

enum State {
    /// 아직 청하지 않았다
    Idle,
    /// 허용을 기다린다. 버리면 청한 것을 거둔다. 앞은 몇 번째 청인지
    Asking(u64, #[expect(dead_code, reason = "버리는 것이 신호다")] async_channel::Sender<()>),
    Open(Arc<Grant>),
    /// 거절됐다. 누가 새로 보러 오면 다시 청한다
    Refused(String),
}

/// 허용받은 세션과 모니터들
struct Grant {
    session: Session,
    monitors: Mutex<Vec<Monitor>>,
    /// 버리면 닫힘을 지켜보던 스레드가 끝난다
    _watch: async_channel::Sender<()>,
}

struct Inner {
    state: Mutex<State>,
    /// 청한 수
    turns: AtomicU64,
    /// 보고 있는 상대 수
    viewers: Mutex<usize>,
    /// 다음에 묻지 않고 여는 표를 적어 두는 파일
    file: PathBuf,
}

/// 이 컴퓨터의 Wayland 화면. 복제해도 같은 세션을 쓴다
#[derive(Clone)]
pub struct Wayland(Arc<Inner>);

/// 이 사용자의 Wayland 화면이 떠 있는지
pub fn present() -> bool {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).or_else(|| {
        let me = std::fs::metadata("/proc/self").ok()?.uid();
        Some(PathBuf::from(format!("/run/user/{me}")))
    });
    let Some(files) = runtime.and_then(|r| std::fs::read_dir(r).ok()) else { return false };
    files.flatten().any(|f| f.file_name().to_str().and_then(|n| n.strip_prefix("wayland-")).is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit())))
}

/// 이 크레이트가 준 모니터 번호인지
pub fn owns(monitor: u32) -> bool {
    monitor & 0xffff_ff00 == ID
}

impl Wayland {
    /// `file` 은 다시 여는 표를 적어 둘 파일
    pub fn new(file: PathBuf) -> Self {
        Self(Arc::new(Inner { state: Mutex::new(State::Idle), turns: AtomicU64::new(0), viewers: Mutex::new(0), file }))
    }

    pub fn input(&self) -> WaylandInput {
        WaylandInput { inner: self.0.clone(), monitor: ID, wheel: (0.0, 0.0) }
    }
}

impl Inner {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn grant(&self) -> Option<Arc<Grant>> {
        match &*self.state() {
            State::Open(g) => Some(g.clone()),
            _ => None,
        }
    }

    /// 허용을 청한다. 답은 뒤에서 기다린다
    fn ask(self: &Arc<Self>) {
        let mut state = self.state();
        if matches!(*state, State::Asking(..) | State::Open(_)) {
            return;
        }
        let turn = self.turns.fetch_add(1, Ordering::Relaxed);
        let (hold, gone) = async_channel::bounded(1);
        *state = State::Asking(turn, hold);
        let me = self.clone();
        let restore = std::fs::read_to_string(&self.file).ok().filter(|t| !t.is_empty());
        std::thread::Builder::new()
            .name("screen-portal".into())
            .spawn(move || {
                let next = match async_io::block_on(portal::open(restore, gone)) {
                    Ok(session) if session.streams.is_empty() => State::Refused(DENIED.into()),
                    Ok(session) => State::Open(me.keep(session)),
                    // 모두 나가서 거뒀다. 상태는 거둔 쪽이 바꿨다
                    Err(Refusal::Gone) => return,
                    Err(e) => {
                        warn!(event = "portal_refused", error = ?e);
                        State::Refused(match e {
                            Refusal::Unsupported => UNSUPPORTED.into(),
                            Refusal::Failed(e) => format!("그 컴퓨터의 데스크톱에 화면 공유를 청하지 못했어요: {e}"),
                            _ => DENIED.into(),
                        })
                    }
                };
                // 허용하는 사이에 모두 나갔으면 방금 연 세션도 닫는다. 새로 청한 것이 있으면 그쪽이 연다
                let mut state = me.state();
                let unused = if matches!(*state, State::Asking(t, _) if t == turn) { std::mem::replace(&mut *state, next) } else { next };
                drop(state);
                drop(unused);
            })
            .expect("스레드를 만들지 못했다");
    }

    fn keep(self: &Arc<Self>, session: Session) -> Arc<Grant> {
        if let Some(token) = &session.token
            && let Err(e) = save(&self.file, token)
        {
            warn!(event = "portal_token_not_saved", error = %e);
        }
        let monitors = session.streams.iter().enumerate().map(|(i, s)| Monitor {
            id: ID | i as u32,
            name: format!("모니터 {}", i + 1),
            x: s.x,
            y: s.y,
            width: s.width.max(0) as u32,
            height: s.height.max(0) as u32,
            scale: 1.0,
            refresh: 0.0,
            primary: i == 0,
            extra: false,
        });
        let (watch, gone) = async_channel::bounded(1);
        let closed = session.closed(gone);
        let grant = Arc::new(Grant { monitors: Mutex::new(monitors.collect()), session, _watch: watch });
        let (me, mine) = (Arc::downgrade(self), Arc::downgrade(&grant));
        std::thread::Builder::new()
            .name("screen-portal-watch".into())
            .spawn(move || {
                if !async_io::block_on(closed) {
                    return;
                }
                if let Some(me) = me.upgrade() {
                    me.lose(&mine);
                }
            })
            .expect("스레드를 만들지 못했다");
        grant
    }

    /// 그 컴퓨터에서 공유를 멈췄다. 누가 새로 보러 올 때까지 다시 묻지 않는다.
    /// GNOME 42 의 포털은 위 막대에서 공유를 끄면 죽어 세션이 닫혔다고 알리지 못한다. 그래서 화면 스트림이 끊겨도 여기로 온다
    fn lose(&self, grant: &Weak<Grant>) {
        let mut state = self.state();
        if matches!(&*state, State::Open(g) if Arc::downgrade(g).ptr_eq(grant)) {
            info!(event = "portal_closed");
            let old = std::mem::replace(&mut *state, State::Refused(STOPPED.into()));
            drop(state);
            drop(old);
        }
    }

    fn enter(self: &Arc<Self>) {
        *self.viewers.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        self.ask();
    }

    fn leave(&self) {
        let mut viewers = self.viewers.lock().unwrap_or_else(|e| e.into_inner());
        *viewers -= 1;
        if *viewers > 0 {
            return;
        }
        let mut state = self.state();
        let close = match &*state {
            State::Asking(..) => true,
            // 표가 있으면 다음에 묻지 않고 다시 연다. 없으면 열어 두어야 또 묻지 않는다
            State::Open(g) => g.session.token.is_some(),
            _ => false,
        };
        if close {
            let old = std::mem::replace(&mut *state, State::Idle);
            drop(state);
            drop(old);
        }
    }
}

fn save(file: &std::path::Path, token: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(file)?;
    f.write_all(token.as_bytes())
}

/// 보는 동안 들고 있는 것
struct Watching {
    inner: Arc<Inner>,
    _awake: Option<portal::Awake>,
}

impl Drop for Watching {
    fn drop(&mut self) {
        self.inner.leave();
    }
}

impl ScreenSource for Wayland {
    fn monitors(&self) -> Result<Vec<Monitor>> {
        let why = match &*self.0.state() {
            State::Open(g) => return Ok(g.monitors.lock().unwrap_or_else(|e| e.into_inner()).clone()),
            State::Idle => "Wayland 화면은 보러 올 때 그 컴퓨터에서 허용해야 보여요".to_string(),
            State::Asking(..) => return Err(ScreenError::Waiting(ASKING.into())),
            State::Refused(why) => why.clone(),
        };
        Err(ScreenError::Unavailable(why))
    }

    fn open(&self, monitor: u32) -> Result<Box<dyn Capture>> {
        let gone = || ScreenError::Unavailable("모니터가 없어졌어요".into());
        let grant = self.0.grant().ok_or_else(gone)?;
        let at = monitor.wrapping_sub(ID) as usize;
        let stream = *grant.session.streams.get(at).ok_or_else(gone)?;
        let fd = grant.session.pipewire().map_err(|e| ScreenError::Unavailable(format!("화면 스트림을 열지 못했어요: {e:?}")))?;
        // 실제 화소 수는 그림이 와야 안다. 포털이 준 크기는 배율을 나눈 값이다
        let weak = Arc::downgrade(&grant);
        let on_size = move |width: u32, height: u32| {
            let Some(grant) = weak.upgrade() else { return };
            let mut all = grant.monitors.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(m) = all.get_mut(at) {
                (m.width, m.height) = (width, height);
                m.scale = if stream.width > 0 { width as f32 / stream.width as f32 } else { 1.0 };
            }
        };
        let (inner, weak) = (Arc::downgrade(&self.0), Arc::downgrade(&grant));
        let on_lost = move || {
            if let Some(inner) = inner.upgrade() {
                inner.lose(&weak);
            }
        };
        Ok(Box::new(PipeWire::open(fd, stream.node, On { size: Box::new(on_size), lost: Box::new(on_lost) })?))
    }

    fn keep_awake(&self) -> Box<dyn Send> {
        self.0.enter();
        Box::new(Watching { inner: self.0.clone(), _awake: portal::keep_awake() })
    }
}

/// 입력. 세션이 열려 있지 않으면 아무 일도 하지 않는다
pub struct WaylandInput {
    inner: Arc<Inner>,
    monitor: u32,
    /// 한 칸이 되지 못하고 남은 휠
    wheel: (f32, f32),
}

fn allowed(yes: bool) -> Result<()> {
    if yes { Ok(()) } else { Err(ScreenError::Unavailable(LOOK_ONLY.into())) }
}

impl InputSink for WaylandInput {
    fn move_to(&mut self, monitor: u32, x: f32, y: f32) -> Result<()> {
        self.monitor = monitor;
        if let Some(g) = self.inner.grant().filter(|g| g.session.pointer)
            && let Some(s) = g.session.streams.get(monitor.wrapping_sub(ID) as usize)
        {
            // 오른쪽 · 아래 끝은 옆 모니터의 첫 점이다
            let at = |v: f32, len: i32| (f64::from(v.clamp(0.0, 1.0)) * f64::from(len)).min(f64::from(len) - 1.0).max(0.0);
            g.session.point(s.node, at(x, s.width), at(y, s.height));
        }
        Ok(())
    }

    fn button(&mut self, button: MouseButton, down: bool) -> Result<()> {
        let code = match button {
            MouseButton::Left => 0x110,
            MouseButton::Right => 0x111,
            MouseButton::Middle => 0x112,
            MouseButton::Back => 0x113,
            MouseButton::Forward => 0x114,
        };
        if let Some(g) = self.inner.grant() {
            allowed(g.session.pointer)?;
            g.session.button(code, down);
        }
        Ok(())
    }

    fn wheel(&mut self, dx: f32, dy: f32) -> Result<()> {
        self.wheel = (self.wheel.0 + dx, self.wheel.1 + dy);
        let steps = (self.wheel.0.trunc(), self.wheel.1.trunc());
        self.wheel = (self.wheel.0 - steps.0, self.wheel.1 - steps.1);
        if let Some(g) = self.inner.grant().filter(|g| g.session.pointer) {
            for (horizontal, n) in [(true, steps.0), (false, steps.1)] {
                if n != 0.0 {
                    g.session.scroll(horizontal, n.clamp(-50.0, 50.0) as i32);
                }
            }
        }
        Ok(())
    }

    fn key(&mut self, hid: u16, down: bool) -> Result<()> {
        if let Some(k) = keys::by_hid(hid)
            && let Some(g) = self.inner.grant()
        {
            allowed(g.session.keyboard)?;
            g.session.key(i32::from(k.evdev), down);
        }
        Ok(())
    }

    fn secure_attention(&mut self) -> Result<()> {
        let keys = ["ControlLeft", "AltLeft", "Delete"].map(|k| keys::by_code(k).map_or(0, |k| k.hid));
        keys.iter().try_for_each(|k| self.key(*k, true))?;
        keys.iter().rev().try_for_each(|k| self.key(*k, false))
    }
}
