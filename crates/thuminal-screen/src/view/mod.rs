//! 보는 창. 모니터 하나에 창 하나이고, 창들은 연결 하나를 함께 쓴다.
//!
//! 창 쪽(이 스레드)은 그리기와 입력만 한다. 연결 · 디코딩은 다른 스레드가 하고 [`Wake`] 로 깨운다.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use thuminal_protocol::paths::Paths;
use thuminal_screen_core::keys::HANGUL;
use thuminal_screen_core::viewer::{Event, Viewer};
use thuminal_screen_core::wire::Can;
use thuminal_screen_core::{Codec, Cursor, Monitor, MouseButton};
use thuminal_tailnet::Path;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, KeyEvent, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::monitor::MonitorHandle;
use winit::window::{CursorIcon, CustomCursor, Fullscreen, Icon, Window, WindowAttributes, WindowId};

mod bar;
mod files;
mod font;
mod gpu;
mod grab;
mod hangul;
mod keys;
mod layout;
mod link;
mod pointer;
mod prefs;
mod sound;

use bar::{Action, Scene, Status};
use files::Files;
use gpu::{Area, Canvas, Gpu, Overlay};
use grab::Grabber;
use hangul::Hangul;
pub use link::Target;
use layout::Size;
use link::{Link, Wake};
use prefs::{Prefs, Quality, Store};
use sound::Speaker;

use crate::adapters;

/// 전체 화면에서 맨 위에 이만큼 머물면 막대가 내려온다. 바로 내리면 위쪽 탭을 누를 때마다 가린다
const REVEAL: Duration = Duration::from_millis(300);
/// 포인터가 막대를 떠난 뒤 올라갈 때까지
const HIDE: Duration = Duration::from_millis(700);
/// 전체 화면에 들어간 직후에는 막대가 있다는 것을 보인다
const GREET: Duration = Duration::from_secs(3);
/// 키보드를 다른 프로그램이 잡고 있으면 이만큼 뒤에 다시 잡는다
const REGRAB: Duration = Duration::from_millis(200);
/// 상대가 이만큼 답이 없으면 막대에 알린다
const QUIET: Duration = Duration::from_secs(2);
/// 이만큼 새 그림이 없으면 멈춘 화면이다
const STILL: Duration = Duration::from_secs(2);
/// 모니터를 바꿔 달라고 한 뒤 답을 기다리는 시간. 여러 개를 다시 만들면 10초를 넘기도 한다
const RIGGING: Duration = Duration::from_secs(40);
/// 알림이 떠 있는 시간
const TOAST: Duration = Duration::from_secs(4);

pub fn run(target: Target, paths: Paths) -> Result<(), String> {
    let text = |e: &dyn std::fmt::Display| format!("창을 열지 못했어요: {e}");
    if cfg!(target_os = "linux") && ["DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET"].iter().all(|k| std::env::var_os(k).is_none_or(|v| v.is_empty())) {
        return Err("화면이 있는 곳에서 실행해 주세요. 이 셸에는 연결된 화면이 없어요 (DISPLAY가 비어 있어요)".into());
    }
    let mut builder = EventLoop::<Wake>::with_user_event();
    // 도우미 앱은 Dock 에 보이지 않게 되어 있다. 보는 창은 보통 앱으로 보인다
    #[cfg(target_os = "macos")]
    winit::platform::macos::EventLoopBuilderExtMacOS::with_activation_policy(&mut builder, winit::platform::macos::ActivationPolicy::Regular);
    let event_loop = builder.build().map_err(|e| text(&e))?;
    // 창 라이브러리는 장치 이벤트를 주려고 raw input 을 등록하는데, 그러면 Windows 가 이 프로세스의 키보드 훅(`grab`)을 부르지 않는다
    #[cfg(windows)]
    event_loop.listen_device_events(winit::event_loop::DeviceEvents::Never);
    let speaker = Arc::new(Speaker::new(adapters::speakers()));
    let link = Link::start(target.clone(), event_loop.create_proxy(), speaker.clone()).map_err(|e| text(&e))?;
    let store = Store::new(paths.home.join("screen-view.json"));
    // 앱이 이미 뜬 창을 앞으로 부를 때 표준 입력에 `raise` 한 줄을 쓴다
    let wake = event_loop.create_proxy();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines().map_while(Result::ok) {
            if line.trim() == "raise" && wake.send_event(Wake::Raise).is_err() {
                return;
            }
        }
    });
    let mut app = App {
        name: target.name,
        link,
        gpu: None,
        fonts: font::fonts(),
        panes: Vec::new(),
        grabber: Grabber::new(),
        viewer: None,
        status: Status::Connecting,
        monitors: Vec::new(),
        mixed: false,
        asked: HashSet::new(),
        pointer: Pointer::Unknown,
        prefs: store.load(),
        store,
        speaker,
        can: Can::default(),
        fitted: HashMap::new(),
        path: Path::Unknown,
        host_os: String::new(),
        toast: None,
        files: Files::default(),
        leaving: None,
        no_monitors: None,
        down: HashSet::new(),
        held: HashSet::new(),
        hangul: Hangul::default(),
        rigging: None,
        quiet: false,
        failed: None,
    };
    event_loop.run_app(&mut app).map_err(|e| text(&e))?;
    app.failed.map_or(Ok(()), Err)
}

/// 상대 컴퓨터의 포인터 모양
enum Pointer {
    Unknown,
    Hidden,
    Shape(CustomCursor),
}

struct App {
    name: String,
    link: Link,
    gpu: Option<Gpu>,
    fonts: egui::FontDefinitions,
    panes: Vec<Pane>,
    grabber: Grabber,
    viewer: Option<Arc<Viewer>>,
    status: Status,
    monitors: Vec<Monitor>,
    mixed: bool,
    /// 이 연결에 보내 달라고 한 모니터
    asked: HashSet<u32>,
    pointer: Pointer,
    prefs: Prefs,
    store: Store,
    speaker: Arc<Speaker>,
    can: Can,
    hangul: Hangul,
    /// 해상도를 맞춰 둔 모니터와 그 크기. 끊겼다 다시 붙으면 다시 맞춘다
    fitted: HashMap<u32, (u32, u32)>,
    path: Path,
    host_os: String,
    /// 잠깐 보이는 알림과 걷을 때
    toast: Option<(String, Instant)>,
    files: Files,
    /// 파일을 보내는 중에 닫으려 했다. 이때까지 한 번 더 누르면 닫는다
    leaving: Option<Instant>,
    /// 볼 모니터가 없는 까닭과, 기다리면 오는지
    no_monitors: Option<(String, bool)>,
    /// 상대에게 눌렀다고 보낸 키와, 이 컴퓨터에서 눌린 키 (맞바꾸기 전 번호 → 보낸 번호)
    down: HashSet<u16>,
    held: HashSet<u16>,
    /// 모니터를 바꿔 달라고 했다. 답이 오지 않으면 이때까지만 기다린다
    rigging: Option<Instant>,
    quiet: bool,
    failed: Option<String>,
}

/// 창 하나
struct Pane {
    window: Arc<Window>,
    canvas: Canvas,
    egui: egui::Context,
    input: egui_winit::State,
    painter: egui_wgpu::Renderer,
    monitor: Option<u32>,
    /// 이 모니터만 안 나오는 까닭
    message: Option<String>,
    pointer: Option<PhysicalPosition<f64>>,
    /// 그림 위에서 눌러 상대에게 보낸 단추. 밖에서 떼도 상대에게 뗐다고 알린다
    buttons: HashSet<MouseButton>,
    /// 지금 누르고 있는 단추를 막대에서 눌렀다
    pressed_ui: bool,
    focused: bool,
    grabbed: bool,
    /// 막대가 차지한 자리 (논리 픽셀)
    bar: Option<egui::Rect>,
    /// 파일을 보내는 상황이 차지한 자리
    cards: Option<egui::Rect>,
    /// 전체 화면에서 막대를 언제까지 내려 두나, 언제 내리나
    bar_until: Option<Instant>,
    bar_from: Option<Instant>,
    repaint_at: Option<Instant>,
    latency: Latency,
    still: bool,
    /// 해상도를 바꿔 달라고 했다. 다음 그림의 모양에 창을 맞춘다
    follow_size: bool,
    codec: Option<Codec>,
    flow: Flow,
}

/// 1초마다 세는 프레임 수와 전송량
#[derive(Default)]
struct Flow {
    count: u32,
    bytes: usize,
    since: Option<Instant>,
    /// (프레임 수, Mbps) 와 잰 때
    shown: Option<(u32, f32, Instant)>,
}

impl Flow {
    fn add(&mut self, count: u32, bytes: usize) {
        let since = *self.since.get_or_insert_with(Instant::now);
        let took = since.elapsed().as_secs_f32();
        self.count += count;
        self.bytes += bytes;
        if took >= 1.0 {
            // 멈춰 있던 화면이 다시 움직이면 쉰 시간까지 나눠져 작게 나온다. 그것은 버리고 다음 1초를 본다
            let shown = (took < 2.0).then(|| ((self.count as f32 / took).round() as u32, self.bytes as f32 * 8.0 / took / 1e6, Instant::now()));
            *self = Self { shown, since: Some(Instant::now()), ..Default::default() };
        }
    }

    /// 멈춘 화면이면 `None`. 바뀌는 것이 없으면 프레임도 오지 않는다
    fn now(&self) -> Option<(u32, f32)> {
        self.shown.filter(|(.., at)| at.elapsed() < STILL).map(|(fps, mbps, _)| (fps, mbps))
    }
}

/// 지연을 0.5초마다 한 번만 바꿔 보인다 (프레임마다 바꾸면 숫자가 떨린다)
#[derive(Default)]
struct Latency {
    sum: Duration,
    count: u32,
    shown: Option<(u32, Instant)>,
    since: Option<Instant>,
    /// 첫 그림은 인코더를 켜는 시간이 들어 늘 늦다. 세지 않는다
    begun: bool,
}

impl Latency {
    fn add(&mut self, l: Duration) {
        if !std::mem::replace(&mut self.begun, true) {
            return;
        }
        self.sum += l;
        self.count += 1;
        let since = *self.since.get_or_insert_with(Instant::now);
        if self.shown.is_none() || since.elapsed() > Duration::from_millis(500) {
            let now = Instant::now();
            *self = Self { shown: Some(((self.sum / self.count).as_millis() as u32, now)), since: Some(now), begun: true, ..Default::default() };
        }
    }
}

impl Latency {
    /// 멈춘 화면이면 `None`
    fn now(&self) -> Option<u32> {
        self.shown.filter(|(_, at)| at.elapsed() < STILL).map(|(ms, _)| ms)
    }
}

impl Pane {
    fn new(gpu: &Gpu, surface: wgpu::Surface<'static>, window: Arc<Window>, fonts: &egui::FontDefinitions, monitor: Option<u32>) -> Result<Self, String> {
        let canvas = Canvas::new(gpu, surface, window.clone())?;
        let egui = egui::Context::default();
        egui.set_fonts(fonts.clone());
        bar::style(&egui);
        let max_texture = gpu.device.limits().max_texture_dimension_2d as usize;
        let input = egui_winit::State::new(egui.clone(), egui::ViewportId::ROOT, &window, Some(window.scale_factor() as f32), None, Some(max_texture));
        let painter = egui_wgpu::Renderer::new(&gpu.device, canvas.format(), Default::default());
        Ok(Self {
            window,
            canvas,
            egui,
            input,
            painter,
            monitor,
            message: None,
            pointer: None,
            buttons: HashSet::new(),
            pressed_ui: false,
            focused: false,
            grabbed: false,
            bar: None,
            cards: None,
            bar_until: None,
            bar_from: None,
            repaint_at: None,
            latency: Latency::default(),
            still: true,
            follow_size: false,
            codec: None,
            flow: Flow::default(),
        })
    }

    fn fullscreen(&self) -> bool {
        self.window.fullscreen().is_some()
    }

    /// 이 창이 있는 모니터의 크기 (화소). 전체 화면이면 노치를 뺀 창 크기다
    fn mine(&self) -> (u32, u32) {
        let window = self.canvas.size();
        if self.fullscreen() {
            return window;
        }
        self.window.current_monitor().map_or(window, |m| (m.size().width, m.size().height))
    }

    /// 이 창이 있는 모니터에 꼭 맞는 가상 모니터
    fn mine_as_size(&self) -> Size {
        let (width, height) = self.mine();
        Size { width, height, retina: self.window.scale_factor() >= 1.5 }
    }

    /// 지금 받는 화면을 한 줄로
    fn stats(&self) -> String {
        let mut out = Vec::new();
        if let Some((w, h)) = self.canvas.picture_size() {
            out.push(format!("{w}×{h}"));
        }
        match self.flow.now() {
            Some((fps, mbps)) => out.extend([format!("{fps}fps"), format!("{mbps:.1}Mbps")]),
            None => out.push("멈춘 화면".into()),
        }
        if let Some(c) = self.codec {
            out.push(match c {
                Codec::H264 => "H.264".into(),
                Codec::Hevc => "HEVC".into(),
            });
        }
        out.join(" · ")
    }

    fn bar_shown(&self) -> bool {
        self.bar_until.is_some_and(|t| t > Instant::now()) || egui::Popup::is_any_open(&self.egui)
    }

    /// 그림이 놓이는 자리 (물리 픽셀)
    fn area(&self) -> Area {
        let (width, height) = self.canvas.size();
        let top = if self.fullscreen() { 0.0 } else { (bar::HEIGHT * self.window.scale_factor() as f32).round() };
        let room = Area { x: 0.0, y: top, width: width as f32, height: (height as f32 - top).max(0.0) };
        self.canvas.picture_size().map_or(room, |size| room.fit(size))
    }

    /// 포인터가 막대나 열린 메뉴 위에 있다
    fn over_ui(&self) -> bool {
        let Some(p) = self.pointer else { return false };
        // 보는 모니터가 없으면 가운데 안내의 단추만 있다
        if self.monitor.is_none() {
            return true;
        }
        let scale = self.window.scale_factor() as f32;
        let p = egui::pos2(p.x as f32 / scale, p.y as f32 / scale);
        [self.bar, self.cards].into_iter().flatten().any(|r| r.contains(p)) || egui::Popup::is_any_open(&self.egui)
    }

    /// 포인터가 가리키는 상대 화면의 자리 (0~1)
    fn target(&self) -> Option<(f32, f32)> {
        let p = self.pointer?;
        if self.over_ui() || self.canvas.picture_size().is_none() {
            return None;
        }
        self.area().inside(p.x as f32, p.y as f32)
    }

    /// 전체 화면에서 포인터 자리에 따라 막대를 내리고 올린다
    fn follow_bar(&mut self) {
        if !self.fullscreen() {
            return;
        }
        let now = Instant::now();
        let shown = self.bar_shown();
        if shown && self.over_ui() {
            self.bar_until = Some(now + HIDE);
            return;
        }
        // 가운데 3분의 1만 본다. 구석은 상대 화면의 닫기 단추 · 메뉴가 쓰는 자리다
        let width = f64::from(self.canvas.size().0);
        let edge = self.buttons.is_empty() && self.pointer.is_some_and(|p| p.y < 2.0 && p.x > width / 3.0 && p.x < width * 2.0 / 3.0);
        self.bar_from = if edge && !shown { self.bar_from.or(Some(now + REVEAL)) } else { None };
    }

    fn show_cursor(&self, pointer: &Pointer) {
        let shape = if self.target().is_some() { pointer } else { &Pointer::Unknown };
        self.window.set_cursor_visible(!matches!(shape, Pointer::Hidden));
        match shape {
            Pointer::Shape(c) => self.window.set_cursor(c.clone()),
            Pointer::Unknown => self.window.set_cursor(CursorIcon::Default),
            Pointer::Hidden => {}
        }
    }
}

impl App {
    fn pane(&mut self, id: WindowId) -> Option<usize> {
        self.panes.iter().position(|p| p.window.id() == id)
    }

    /// 창이 없는 내 모니터. 더한 모니터를 여기에 연다
    fn spare(&self, events: &ActiveEventLoop) -> Option<MonitorHandle> {
        let used: Vec<_> = self.panes.iter().filter_map(|p| p.window.current_monitor()).collect();
        events.available_monitors().find(|m| !used.contains(m))
    }

    /// 모니터를 바꿔 달라고 한다. 답이 올 때까지 단추를 막는다
    fn rig(&mut self, ask: impl FnOnce(&Viewer)) {
        if let Some(v) = &self.viewer {
            ask(v);
            self.rigging = Some(Instant::now() + RIGGING);
        }
    }

    fn title(&self, monitor: Option<u32>) -> String {
        let index = self.monitors.iter().position(|m| Some(m.id) == monitor);
        match index {
            Some(i) if self.monitors.len() > 1 => format!("{} · 모니터 {}", self.name, i + 1),
            _ => format!("{} 원격 제어", self.name),
        }
    }

    /// 이 컴퓨터 화면의 85% 안에서 상대 모니터를 되도록 1:1 로 담는 창 크기
    fn good_size(&self, events: &ActiveEventLoop, monitor: Option<u32>) -> PhysicalSize<u32> {
        let wanted = self.monitors.iter().find(|m| Some(m.id) == monitor).map_or((1920, 1080), |m| (m.width, m.height));
        Self::size_for(events, wanted)
    }

    fn size_for(events: &ActiveEventLoop, wanted: (u32, u32)) -> PhysicalSize<u32> {
        let Some(mine) = events.primary_monitor().or_else(|| events.available_monitors().next()) else { return PhysicalSize::new(1280, 720) };
        let (screen, bar) = (mine.size(), (f64::from(bar::HEIGHT) * mine.scale_factor()).round() as u32);
        let room = Area { x: 0.0, y: 0.0, width: screen.width as f32 * 0.85, height: screen.height as f32 * 0.85 - bar as f32 };
        let fit = if wanted.0 as f32 <= room.width && wanted.1 as f32 <= room.height { (wanted.0, wanted.1) } else { (room.fit(wanted).width as u32, room.fit(wanted).height as u32) };
        PhysicalSize::new(fit.0, fit.1 + bar)
    }

    /// 창 하나를 연다. 모니터를 알면 그 모양에 맞춘다
    fn open_window(&mut self, events: &ActiveEventLoop, monitor: Option<u32>) -> Result<(), String> {
        let attributes = WindowAttributes::default()
            .with_title(self.title(monitor))
            .with_inner_size(self.good_size(events, monitor))
            .with_min_inner_size(LogicalSize::new(480.0, 320.0))
            .with_window_icon(icon());
        let window = Arc::new(events.create_window(named(attributes)).map_err(|e| format!("창을 열지 못했어요: {e}"))?);
        let surface = match &self.gpu {
            Some(gpu) => gpu.surface(&window)?,
            None => {
                let (gpu, surface) = Gpu::new(&window)?;
                self.gpu = Some(gpu);
                surface
            }
        };
        let Some(gpu) = &self.gpu else { return Ok(()) };
        self.panes.push(Pane::new(gpu, surface, window, &self.fonts, monitor)?);
        Ok(())
    }

    /// 창마다 볼 모니터를 정하고, 보내 달라고 할 것을 맞춘다. 모니터를 꽂고 빼도 여기로 온다
    fn arrange(&mut self) {
        if self.monitors.is_empty() {
            return;
        }
        let known = |id: Option<u32>, monitors: &[Monitor]| monitors.iter().any(|m| Some(m.id) == id);
        for i in 0..self.panes.len() {
            if known(self.panes[i].monitor, &self.monitors) {
                continue;
            }
            let taken: Vec<_> = self.panes.iter().filter_map(|p| p.monitor).collect();
            let mut free: Vec<_> = self.monitors.iter().filter(|m| !taken.contains(&m.id)).collect();
            free.sort_by_key(|m| !m.primary);
            let next = free.first().map(|m| m.id);
            self.panes[i].monitor = next;
            self.panes[i].canvas.clear();
            self.panes[i].message = None;
        }
        // 뺀 모니터의 창은 볼 것이 없으면 닫는다 (마지막 하나는 남긴다)
        while self.panes.len() > 1
            && let Some(i) = self.panes.iter().position(|p| p.monitor.is_none())
        {
            self.panes.remove(i);
        }
        let wanted: HashSet<u32> = self.panes.iter().filter_map(|p| p.monitor).collect();
        if let Some(v) = &self.viewer {
            // 창을 옮길 때마다 다시 열지 않게, 이 컴퓨터에서 가장 빠른 모니터에 맞춘다
            let rate = self.panes.first().and_then(|p| p.window.available_monitors().filter_map(|m| m.refresh_rate_millihertz()).max());
            for m in wanted.difference(&self.asked) {
                v.open(*m, rate.map_or(0, |r| r.div_ceil(1000)));
            }
            for m in self.asked.difference(&wanted) {
                v.close(*m);
            }
            self.asked = wanted;
        }
        for p in &self.panes {
            p.window.set_title(&self.title(p.monitor));
            p.window.request_redraw();
        }
    }

    fn redraw_all(&self) {
        for p in &self.panes {
            p.window.request_redraw();
        }
    }

    /// 눌러 둔 것을 모두 뗀다
    fn release_all(&mut self) {
        if let Some(v) = &self.viewer {
            v.release_all();
        }
        self.down.clear();
        for p in &mut self.panes {
            p.buttons.clear();
        }
    }

    fn set_status(&mut self, status: Status) {
        if status != Status::Live {
            self.speaker.stop();
            self.path = Path::Unknown;
            self.viewer = None;
            self.rigging = None;
            self.asked.clear();
            self.down.clear();
        }
        self.status = status;
        self.redraw_all();
    }

    /// 상대의 한/영을 바꾼다. 전환 단축키의 보조 키(⌃Space 의 ⌃)가 이미 갔으므로 먼저 뗀다
    fn toggle_hangul(&mut self) {
        self.hangul.sent();
        let Some(v) = &self.viewer else { return };
        let modifiers: Vec<u16> = self.down.iter().copied().filter(|h| keys::is_modifier(*h)).collect();
        if modifiers.iter().any(|m| keys::opens_menu(*m)) && !self.down.contains(&keys::CTRL) {
            // 사이에 다른 키가 끼면 홀로 누른 것이 아니다
            v.key(keys::CTRL, true);
            v.key(keys::CTRL, false);
        }
        for m in modifiers {
            self.down.remove(&m);
            v.key(m, false);
        }
        v.key(HANGUL, true);
        v.key(HANGUL, false);
    }

    fn key(&mut self, events: &ActiveEventLoop, i: usize, event: &KeyEvent) {
        let Some(hid) = keys::hid(event.physical_key, &event.logical_key) else { return };
        let pressed = event.state == ElementState::Pressed;
        // Windows 의 한국어 자판은 한/영 · 한자 키를 떼는 소식을 주지 않아, 다시 누르면 되풀이로 온다. 누를 때마다 눌렀다 뗀 것으로 한다
        if cfg!(windows) && matches!(event.physical_key, PhysicalKey::Code(KeyCode::Lang1 | KeyCode::Lang2)) {
            if let (true, Some(v)) = (pressed, &self.viewer) {
                v.key(hid, true);
                v.key(hid, false);
            }
            return;
        }
        // 되풀이는 상대 컴퓨터가 한다
        if event.repeat {
            return;
        }
        if pressed {
            self.held.insert(hid);
        } else {
            self.held.remove(&hid);
        }
        const F: u16 = 0x09;
        if pressed && hid == F && keys::own_modifiers(|m| self.held.contains(&m)) {
            self.release_all();
            self.act(events, i, Action::Fullscreen);
            return;
        }
        if pressed && self.hangul.is_shortcut(hid, &self.held) {
            self.toggle_hangul();
            return;
        }
        // 이 글자부터 새 모드로 들어가야 한다
        if pressed && self.hangul.changed() {
            self.toggle_hangul();
        }
        if pressed && hid == HANGUL {
            self.hangul.sent();
        }
        let hid = if self.prefs.swap { keys::swapped(hid) } else { hid };
        let changed = if pressed { self.down.insert(hid) } else { self.down.remove(&hid) };
        if let (true, Some(v)) = (changed, &self.viewer) {
            v.key(hid, pressed);
        }
    }

    fn act(&mut self, events: &ActiveEventLoop, i: usize, action: Action) {
        match action {
            Action::Show(id) => {
                if let Some(other) = self.panes.iter().find(|p| p.monitor == Some(id)) {
                    other.window.focus_window();
                    return;
                }
                let p = &mut self.panes[i];
                p.monitor = Some(id);
                p.message = None;
                p.latency = Latency::default();
                p.canvas.clear();
                self.arrange();
            }
            Action::OpenAll => {
                let shown: Vec<_> = self.panes.iter().filter_map(|p| p.monitor).collect();
                let more: Vec<_> = self.monitors.iter().map(|m| m.id).filter(|id| !shown.contains(id)).collect();
                for id in more {
                    if let Err(e) = self.open_window(events, Some(id)) {
                        tracing::warn!(event = "window_failed", error = e);
                    }
                }
                self.arrange();
                if self.panes[i].fullscreen() {
                    self.spread(events, i);
                }
            }
            Action::Fullscreen if self.panes[i].fullscreen() => {
                for p in &mut self.panes {
                    p.window.set_fullscreen(None);
                    p.bar_until = None;
                }
            }
            Action::Fullscreen => self.spread(events, i),
            Action::Fit(on) => {
                let p = &mut self.panes[i];
                let (Some(v), Some(id)) = (&self.viewer, p.monitor) else { return };
                p.follow_size = true;
                if on {
                    let (w, h) = p.mine();
                    v.fit(id, w, h);
                    self.fitted.insert(id, (w, h));
                } else {
                    v.unfit(id);
                    self.fitted.remove(&id);
                }
            }
            Action::AddMonitor(s) => self.rig(|v| v.add_monitor(s.width, s.height, s.scale())),
            Action::ResizeMonitor(id, s) => {
                for p in self.panes.iter_mut().filter(|p| p.monitor == Some(id)) {
                    p.follow_size = true;
                }
                self.rig(|v| v.resize_monitor(id, s.width, s.height, s.scale()));
            }
            Action::RemoveMonitor(id) => self.rig(|v| v.remove_monitor(id)),
            Action::Arrange(spots) => {
                // 답이 올 때까지 놓은 자리에 둔다
                for m in &mut self.monitors {
                    if let Some(s) = spots.iter().find(|s| s.monitor == m.id) {
                        (m.x, m.y) = (s.x, s.y);
                    }
                }
                self.rig(|v| v.arrange_monitors(spots));
            }
            Action::SecureAttention => {
                if let Some(v) = &self.viewer {
                    v.secure_attention();
                }
            }
            Action::CopyDiagnostics => {
                let text = self.diagnostics();
                self.panes[i].input.set_clipboard_text(text);
                self.say("진단 정보를 복사했어요");
            }
            Action::AskKeys => {
                adapters::may_grab_keys(true);
            }
            Action::Prefs(prefs) => {
                if prefs.quality != self.prefs.quality
                    && let Some(v) = &self.viewer
                {
                    v.quality(prefs.quality.max_bitrate());
                }
                if prefs.swap != self.prefs.swap {
                    self.release_all();
                }
                if prefs.sound != self.prefs.sound {
                    self.listen(prefs.sound);
                }
                self.prefs = prefs;
                self.store.save(&prefs);
                self.follow_grab();
            }
            Action::Retry => {
                self.set_status(Status::Connecting);
                self.link.retry();
            }
            Action::Quit if self.may_leave() => events.exit(),
            Action::Quit => {}
        }
        self.redraw_all();
    }

    /// 상대의 소리를 받아 틀거나 멈춘다
    fn listen(&self, on: bool) {
        let Some(v) = self.viewer.as_ref().filter(|_| self.can.audio) else { return };
        if on {
            self.speaker.start();
        } else {
            self.speaker.stop();
        }
        v.audio(on);
    }

    /// 창을 닫아도 되나. 파일을 보내는 중이면 한 번은 알리고 그대로 둔다
    fn may_leave(&mut self) -> bool {
        if !self.files.busy() || self.leaving.is_some_and(|until| until > Instant::now()) {
            return true;
        }
        self.leaving = Some(Instant::now() + TOAST);
        self.say("파일을 보내고 있어요. 한 번 더 누르면 멈추고 닫아요");
        false
    }

    fn say(&mut self, text: impl Into<String>) {
        self.toast = Some((text.into(), Instant::now() + TOAST));
        self.redraw_all();
    }

    /// 문제를 알릴 때 붙여 넣을 글. 컴퓨터 이름과 주소는 넣지 않는다
    fn diagnostics(&self) -> String {
        let mut out = vec![
            format!("thuminal {} 원격 제어", env!("CARGO_PKG_VERSION")),
            format!("보는 쪽: {} {}", std::env::consts::OS, std::env::consts::ARCH),
            format!("받는 쪽: {}", self.host_os),
            format!("상태: {}", if self.quiet { "응답 없음" } else { "연결됨" }),
            format!("연결: {}", bar::path_name(&self.path)),
        ];
        if let Some(v) = &self.viewer {
            let (received, lost) = v.traffic();
            out.push(format!("왕복 {}ms · 받은 양 {:.1}MB · 잃어버린 조각 {lost}개", v.rtt().as_millis(), received as f64 / 1e6));
        }
        for (i, m) in self.monitors.iter().enumerate() {
            let fitted = self.fitted.get(&m.id).map_or(String::new(), |(w, h)| format!(" · {w}×{h}에 맞춤"));
            // 가상 화면은 주사율이 없다
            let hz = if m.refresh > 0.0 { format!(" {:.0}Hz", m.refresh) } else { String::new() };
            out.push(format!("모니터 {}: {}×{}{hz} 배율 {}{fitted}", i + 1, m.width, m.height, m.scale));
            for p in self.panes.iter().filter(|p| p.monitor == Some(m.id)) {
                let late = p.latency.now().map_or(String::new(), |ms| format!(" · 지연 {ms}ms"));
                out.push(format!("  받는 화면: {}{late}", p.stats()));
                out.extend(p.message.as_ref().map(|m| format!("  오류: {m}")));
            }
        }
        out.push(format!("화질: {} · 소리: {}", self.prefs.quality.label(), if !self.can.audio { "없음" } else if self.prefs.sound { "켬" } else { "끔" }));
        out.join("\n")
    }

    /// 창마다 이 컴퓨터 모니터를 하나씩 차지해 전체 화면으로 만든다. 상대 모니터가 놓인 차례대로 왼쪽부터 채운다
    fn spread(&mut self, events: &ActiveEventLoop, i: usize) {
        let mut mine: Vec<MonitorHandle> = events.available_monitors().collect();
        mine.sort_by_key(|m| (m.position().x, m.position().y));
        let mut order: Vec<usize> = (0..self.panes.len()).collect();
        let place = |p: &Pane| self.monitors.iter().position(|m| Some(m.id) == p.monitor);
        order.sort_by_key(|&n| place(&self.panes[n]));
        // 창이 하나거나 이 컴퓨터 모니터가 모자라면 단추를 누른 창은 지금 있는 모니터에 둔다
        let assigned: HashMap<usize, Option<MonitorHandle>> = if self.panes.len() > 1 && mine.len() >= self.panes.len() {
            order.into_iter().zip(mine.into_iter().map(Some)).collect()
        } else {
            let here = self.panes[i].window.current_monitor();
            let others = mine.into_iter().filter(|m| Some(m) != here.as_ref()).map(Some);
            std::iter::once((i, here.clone())).chain(order.into_iter().filter(|n| *n != i).zip(others)).collect()
        };
        for (n, monitor) in assigned {
            let p = &mut self.panes[n];
            p.window.set_fullscreen(Some(Fullscreen::Borderless(monitor)));
            p.bar_until = Some(Instant::now() + GREET);
        }
    }

    /// 포커스가 있는 창이 키보드를 잡게 하고, 나머지는 놓는다
    fn follow_grab(&mut self) {
        for p in &mut self.panes {
            let want = p.focused && self.prefs.system_keys && self.viewer.is_some();
            if want && !p.grabbed {
                p.grabbed = self.grabber.grab(&p.window);
            } else if !want && p.grabbed {
                self.grabber.release(&p.window);
                p.grabbed = false;
            }
        }
    }

    fn screen(&mut self, events: &ActiveEventLoop, event: Event) {
        match event {
            Event::Welcome { os, monitors, can } => {
                // 끊겼다 다시 붙은 것이면 창 크기와 고른 설정을 그대로 둔다
                let first = self.monitors.is_empty();
                self.mixed = keys::swap_by_default(&os);
                if first {
                    self.prefs.swap = self.mixed;
                }
                self.host_os = os;
                self.can = can;
                self.status = Status::Live;
                self.monitors = monitors;
                self.no_monitors = None;
                self.arrange();
                if self.prefs.sound {
                    self.listen(true);
                }
                if let Some(v) = &self.viewer {
                    for (id, (w, h)) in &self.fitted {
                        v.fit(*id, *w, *h);
                    }
                }
                if let (true, Some(p)) = (first, self.panes.first())
                    && !p.fullscreen()
                {
                    let _ = p.window.request_inner_size(self.good_size(events, p.monitor));
                }
            }
            Event::Monitors(monitors) => {
                let first = self.monitors.is_empty();
                // 지운 가상 모니터의 창은 닫는다. 다른 모니터로 바꿔 보이면 창이 저절로 늘어난 것처럼 보인다
                let gone: Vec<u32> = self.monitors.iter().filter(|m| m.extra && !monitors.iter().any(|n| n.id == m.id)).map(|m| m.id).collect();
                while self.panes.len() > 1
                    && let Some(i) = self.panes.iter().position(|p| p.monitor.is_some_and(|m| gone.contains(&m)))
                {
                    self.panes.remove(i);
                }
                self.monitors = monitors;
                self.no_monitors = None;
                if self.monitors.is_empty() {
                    // 까닭은 바로 뒤에 온다. 모니터가 돌아오면 처음처럼 다시 연다
                    self.panes.truncate(1);
                    for p in &mut self.panes {
                        p.monitor = None;
                        p.message = None;
                        p.canvas.clear();
                    }
                    self.asked.clear();
                }
                self.arrange();
                if let (true, Some(p)) = (first, self.panes.first())
                    && !p.fullscreen()
                {
                    let _ = p.window.request_inner_size(self.good_size(events, p.monitor));
                }
            }
            Event::Opened { monitor, codec, width, height } => {
                for p in self.panes.iter_mut().filter(|p| p.monitor == Some(monitor)) {
                    p.codec = Some(codec);
                    if std::mem::take(&mut p.follow_size) && !p.fullscreen() {
                        let _ = p.window.request_inner_size(Self::size_for(events, (width, height)));
                    }
                    p.message = None;
                }
            }
            Event::Cursor(c) => {
                // 맥의 창은 포인터 크기를 점으로 센다. 배율이 큰 상대의 포인터가 그만큼 커지지 않게 줄인다
                let scale = self.monitors.iter().map(|m| m.scale).fold(1.0, f32::max);
                self.pointer = shape(events, if cfg!(target_os = "macos") { shrink(c, scale) } else { c });
                for p in &self.panes {
                    p.show_cursor(&self.pointer);
                }
            }
            Event::Closed { monitor, message } => {
                for p in self.panes.iter_mut().filter(|p| p.monitor == Some(monitor)) {
                    p.message = Some(message.clone());
                    p.window.request_redraw();
                }
            }
            Event::NoMonitors { message, waiting } => {
                tracing::info!(event = "screen_no_monitors", waiting, message);
                self.no_monitors = Some((message, waiting));
                self.redraw_all();
            }
            Event::Notice(message) => {
                tracing::warn!(event = "screen_notice", message);
                self.say(message);
            }
            Event::FitFailed { monitor, message } => {
                self.fitted.remove(&monitor);
                self.say(message);
            }
            Event::MonitorsDone { added } => {
                self.rigging = None;
                if let Some(id) = added {
                    self.show_added(events, id);
                }
                self.redraw_all();
            }
            Event::MonitorsFailed(message) => {
                self.rigging = None;
                for p in &mut self.panes {
                    p.follow_size = false;
                }
                self.say(message);
            }
            Event::Files { id, progress } => {
                self.files.progress(id, progress);
                self.redraw_all();
            }
            Event::Sound(_) | Event::Frame(_) | Event::Disconnected(_) => {}
        }
    }

    /// 더한 모니터를 새 창으로 연다. 비어 있는 내 모니터가 있으면 거기에, 전체 화면으로 보던 중이면 전체 화면으로
    fn show_added(&mut self, events: &ActiveEventLoop, id: u32) {
        if self.panes.iter().any(|p| p.monitor == Some(id)) || !self.monitors.iter().any(|m| m.id == id) {
            return;
        }
        let (spare, full) = (self.spare(events), self.panes.iter().position(Pane::fullscreen));
        // 전체 화면 하나뿐이면 새 창이 그 위를 덮는다. 번호를 눌러 바꿔 보게 둔다
        if full.is_some() && spare.is_none() {
            self.say("모니터를 더했어요. 위 막대의 번호를 누르면 볼 수 있어요");
            return;
        }
        if let Err(e) = self.open_window(events, Some(id)) {
            self.say(e);
            return;
        }
        if let (Some(m), Some(p)) = (spare, self.panes.last()) {
            let (at, room, size) = (m.position(), m.size(), p.window.outer_size());
            let middle = |from: i32, room: u32, size: u32| from + (room.saturating_sub(size) / 2) as i32;
            p.window.set_outer_position(PhysicalPosition::new(middle(at.x, room.width, size.width), middle(at.y, room.height, size.height)));
        }
        self.arrange();
        if let Some(i) = full {
            self.spread(events, i);
        }
    }

    fn draw(&mut self, events: &ActiveEventLoop, i: usize) -> Vec<Action> {
        let here = self.panes[i].mine_as_size();
        let spare = self.spare(events).map_or(here, |m| Size { width: m.size().width, height: m.size().height, retina: m.scale_factor() >= 1.5 });
        let watched = |id: u32| self.panes.iter().find(|p| p.monitor == Some(id)).map_or(here, Pane::mine_as_size);
        let sizes: Vec<(u32, Size)> = self.monitors.iter().filter(|m| m.extra).map(|m| (m.id, watched(m.id))).collect();
        let Some(gpu) = &self.gpu else { return Vec::new() };
        let elsewhere: Vec<u32> = self.panes.iter().enumerate().filter(|(n, _)| *n != i).filter_map(|(_, p)| p.monitor).collect();
        let p = &mut self.panes[i];
        if let Some(id) = p.monitor
            && let Some(slot) = self.link.frames.lock().unwrap().remove(&id)
        {
            p.canvas.upload(gpu, &slot.frame.picture);
            p.flow.add(slot.count, slot.bytes);
            if let Some(l) = slot.frame.latency {
                p.latency.add(l);
            }
        }
        let stats = p.stats();
        let scene = Scene {
            name: &self.name,
            status: &self.status,
            monitors: &self.monitors,
            monitor: p.monitor,
            elsewhere: &elsewhere,
            prefs: self.prefs,
            fullscreen: p.fullscreen(),
            height: p.canvas.size().1 as f32 / p.window.scale_factor() as f32,
            bar: p.bar_shown(),
            mixed: self.mixed,
            can: self.can,
            fitted: p.monitor.and_then(|m| self.fitted.get(&m)).copied(),
            mine: p.mine(),
            spare,
            sizes: &sizes,
            rigging: self.rigging.is_some(),
            path: &self.path,
            stats: &stats,
            toast: self.toast.as_ref().map(|(t, _)| t.as_str()),
            no_monitors: self.no_monitors.as_ref().map(|(why, waiting)| (why.as_str(), *waiting)),
            latency: p.latency.now().map(|ms| (ms, true)).or_else(|| self.viewer.as_ref().map(|v| ((v.rtt().as_millis() as u32).max(1), false))),
            quiet: self.quiet,
            message: p.message.as_deref(),
            has_picture: p.canvas.picture_size().is_some(),
        };
        let mut drawn = bar::Drawn { bar: None, actions: Vec::new() };
        let can_send = match self.status {
            Status::Live if self.can.files => Ok(()),
            Status::Live => Err("그 컴퓨터의 thuminal을 업데이트하면 파일을 보낼 수 있어요"),
            _ => Err("연결된 뒤에 보낼 수 있어요"),
        };
        let top = if p.fullscreen() { 0.0 } else { bar::HEIGHT };
        let (mut cards, mut dismissed) = (None, None);
        let input = p.input.take_egui_input(&p.window);
        let out = p.egui.run_ui(input, |ui| {
            let d = bar::draw(ui, &scene);
            drawn.bar = d.bar;
            // 크기를 다시 재느라 한 번에 두 번 그리기도 한다
            drawn.actions.extend(d.actions);
            let (rect, id) = self.files.draw(ui, p.window.id(), &self.name, can_send, top);
            (cards, dismissed) = (rect, dismissed.or(id));
        });
        p.bar = drawn.bar;
        p.cards = cards;
        let shapes = p.egui.tessellate(out.shapes, out.pixels_per_point);
        let delay = out.viewport_output.get(&egui::ViewportId::ROOT).map_or(Duration::MAX, |v| v.repaint_delay);
        let area = p.area();
        let over = Overlay { renderer: &mut p.painter, shapes: &shapes, textures: out.textures_delta, scale: out.pixels_per_point };
        p.window.pre_present_notify();
        let done = p.canvas.draw(gpu, area, wgpu::Color { r: 0.05, g: 0.055, b: 0.06, a: 1.0 }, over);
        p.repaint_at = if done { Instant::now().checked_add(delay) } else { Some(Instant::now()) };
        if let Some(id) = dismissed {
            self.files.dismiss(id);
            self.redraw_all();
        }
        drawn.actions
    }
}

impl ApplicationHandler<Wake> for App {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.panes.is_empty()
            && let Err(e) = self.open_window(events, None)
        {
            self.failed = Some(e);
            events.exit();
        }
    }

    fn user_event(&mut self, events: &ActiveEventLoop, wake: Wake) {
        match wake {
            // 저절로 다시 붙어 보는 동안에는 까닭을 그대로 둔다. 바꾸면 안내가 깜박인다
            Wake::Connecting if matches!(self.status, Status::Retrying(_)) => {}
            Wake::Connecting => self.set_status(Status::Connecting),
            Wake::Retrying(why) => self.set_status(Status::Retrying(why)),
            Wake::Stopped(why) => self.set_status(Status::Stopped(why)),
            Wake::Connected(viewer) => {
                if self.prefs.quality != Quality::Auto {
                    viewer.quality(self.prefs.quality.max_bitrate());
                }
                self.viewer = Some(viewer);
                self.asked.clear();
                self.arrange();
            }
            Wake::Frame(monitor) => {
                for p in self.panes.iter().filter(|p| p.monitor == Some(monitor)) {
                    p.window.request_redraw();
                }
            }
            Wake::Screen(event) => self.screen(events, event),
            Wake::Path(path) => {
                self.path = path;
                self.redraw_all();
            }
            Wake::Raise => {
                if let Some(p) = self.panes.first() {
                    p.window.set_minimized(false);
                    p.window.focus_window();
                }
            }
        }
        self.follow_grab();
    }

    fn window_event(&mut self, events: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(i) = self.pane(id) else { return };
        // 키는 모두 상대 것이다. 막대에는 글을 쓰는 칸이 없다
        if !matches!(event, WindowEvent::KeyboardInput { .. } | WindowEvent::RedrawRequested) {
            let p = &mut self.panes[i];
            let mut ui = self.status != Status::Live || p.over_ui();
            if let WindowEvent::CursorMoved { position, .. } = &event {
                p.pointer = Some(*position);
                ui |= p.over_ui();
            }
            // 상대 화면에서 누른 것은 막대에 넘기지 않는다. 넘기면 다음에 그릴 때 포인터가 가 있는 단추가 눌린 것이 된다
            let pass = match &event {
                WindowEvent::MouseInput { state: ElementState::Pressed, .. } => {
                    p.pressed_ui = ui;
                    ui
                }
                WindowEvent::MouseInput { .. } => std::mem::take(&mut p.pressed_ui),
                WindowEvent::CursorMoved { .. } | WindowEvent::MouseWheel { .. } => ui,
                _ => true,
            };
            if pass && p.input.on_window_event(&p.window, &event).repaint && ui {
                p.window.request_redraw();
            }
        }
        match event {
            WindowEvent::HoveredFile(path) => self.files.enter(&self.panes[i].window, path),
            WindowEvent::HoveredFileCancelled => {
                self.files.leave();
                self.panes[i].window.request_redraw();
            }
            WindowEvent::DroppedFile(path) => self.files.dropped(&self.panes[i].window, path),
            WindowEvent::CloseRequested if self.panes.len() == 1 && !self.may_leave() => {}
            WindowEvent::CloseRequested => {
                self.release_all();
                self.panes.remove(i);
                if self.panes.is_empty() {
                    events.exit();
                } else {
                    self.arrange();
                }
            }
            WindowEvent::Resized(size) => {
                if let Some(gpu) = &self.gpu {
                    self.panes[i].canvas.resize(gpu, size.width, size.height);
                }
                self.panes[i].window.request_redraw();
            }
            WindowEvent::Focused(on) => {
                self.panes[i].focused = on;
                self.hangul.focus(on);
                if !on {
                    // 포커스를 잃으면 키를 떼는 소식이 오지 않는다. 잡은 것도 X 서버가 이미 풀었을 수 있다
                    self.release_all();
                    self.held.clear();
                }
                self.follow_grab();
            }
            WindowEvent::KeyboardInput { event, is_synthetic: false, .. } => self.key(events, i, &event),
            WindowEvent::CursorMoved { position, .. } => {
                let p = &mut self.panes[i];
                p.follow_bar();
                if let (Some(v), Some(m)) = (&self.viewer, p.monitor) {
                    // 누른 채 끌면 그림 밖에서도 끝에 붙어 따라간다
                    let at = if p.buttons.is_empty() { p.target() } else { Some(p.area().clamped(position.x as f32, position.y as f32)) };
                    if let Some((x, y)) = at {
                        v.move_to(m, x, y);
                    }
                }
                p.show_cursor(&self.pointer);
            }
            WindowEvent::CursorLeft { .. } => {
                let p = &mut self.panes[i];
                p.pointer = None;
                p.follow_bar();
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let (Some(button), Some(v)) = (remote_button(button), &self.viewer) else { return };
                let p = &mut self.panes[i];
                let (Some(m), Some(at)) = (p.monitor, p.pointer) else { return };
                let down = state == ElementState::Pressed;
                let place = if down { p.target() } else { p.buttons.contains(&button).then(|| p.area().clamped(at.x as f32, at.y as f32)) };
                let Some((x, y)) = place else { return };
                if down {
                    p.buttons.insert(button);
                } else {
                    p.buttons.remove(&button);
                }
                v.button(m, x, y, button, down);
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let p = &self.panes[i];
                if let (Some(v), Some(_)) = (&self.viewer, p.target()) {
                    let (x, y) = match delta {
                        MouseScrollDelta::LineDelta(x, y) => (x, y),
                        // 터치패드는 픽셀로 온다. 보통 한 칸이 40픽셀이다
                        MouseScrollDelta::PixelDelta(d) => {
                            let line = 40.0 * p.window.scale_factor();
                            ((d.x / line) as f32, (d.y / line) as f32)
                        }
                    };
                    // 창은 내용이 움직일 쪽을, 와이어는 휠을 굴린 쪽(아래 · 오른쪽이 +)을 준다
                    v.wheel(-x, -y);
                }
            }
            WindowEvent::RedrawRequested => {
                let over = self.panes[i].over_ui();
                for a in self.draw(events, i) {
                    self.act(events, i, a);
                }
                if let Some(p) = self.panes.get(i) {
                    // 메뉴가 닫혀 포인터 밑이 상대 화면이 됐다. 마우스를 움직이지 않아도 그 자리의 포인터 모양이 보이게 한다
                    if let (true, Some(v), Some(m), Some((x, y))) = (over, &self.viewer, p.monitor, p.target()) {
                        v.move_to(m, x, y);
                    }
                    p.show_cursor(&self.pointer);
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        self.follow_grab();
        let now = Instant::now();
        let quiet = self.viewer.as_ref().is_some_and(|v| v.quiet() > QUIET);
        if quiet != self.quiet {
            self.quiet = quiet;
            self.redraw_all();
        }
        if self.toast.as_ref().is_some_and(|(_, until)| *until <= now) {
            self.toast = None;
            self.redraw_all();
        }
        if self.rigging.is_some_and(|until| until <= now) {
            self.rigging = None;
            self.redraw_all();
        }
        if self.hangul.changed() {
            self.toggle_hangul();
        }
        if let Some((paths, place)) = self.files.take() {
            match &self.viewer {
                Some(v) if self.status == Status::Live && self.can.files => self.files.send(v, paths, place),
                _ => {}
            }
            self.redraw_all();
        }
        let hover = self.files.hovering().and_then(|id| self.panes.iter().find(|p| p.window.id() == id)).map(|p| {
            if self.files.follow(&p.window) {
                p.window.request_redraw();
            }
            now + files::FOLLOW
        });
        let (swept, sweep) = self.files.sweep();
        if swept {
            self.redraw_all();
        }
        let toast = self.toast.as_ref().map(|(_, until)| *until);
        let source = self.hangul.poll().map(|t| now + t);
        let mut next: Option<Instant> = [self.viewer.as_ref().map(|_| now + QUIET / 4), toast, source, hover, sweep].into_iter().flatten().min();
        for p in &mut self.panes {
            // 화면이 멈추면 그릴 일이 없어 막대의 숫자도 옛것으로 남는다
            let still = p.latency.now().is_none();
            if still != p.still {
                p.still = still;
                p.window.request_redraw();
            }
            if p.bar_from.is_some_and(|t| t <= now) {
                p.bar_from = None;
                p.bar_until = Some(now + HIDE);
                p.window.request_redraw();
            }
            if p.fullscreen() && p.bar_until.is_some_and(|t| t <= now) {
                p.bar_until = (p.over_ui() && p.bar.is_some()).then(|| now + HIDE);
                p.window.request_redraw();
            }
            if p.repaint_at.is_some_and(|t| t <= now) {
                p.repaint_at = None;
                p.window.request_redraw();
            }
            let regrab = (p.focused && self.prefs.system_keys && self.viewer.is_some() && !p.grabbed).then(|| now + REGRAB);
            let bar = p.bar_until.filter(|_| p.fullscreen());
            next = [next, p.bar_from, bar, p.repaint_at, regrab].into_iter().flatten().min();
        }
        events.set_control_flow(next.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }

    fn exiting(&mut self, _: &ActiveEventLoop) {
        self.release_all();
        for p in self.panes.iter().filter(|p| p.grabbed) {
            self.grabber.release(&p.window);
        }
        self.speaker.stop();
        for p in &self.panes {
            p.window.set_visible(false);
        }
        self.files = Files::default();
        if self.viewer.take().is_some() {
            self.link.finish();
        }
    }
}

fn remote_button(b: winit::event::MouseButton) -> Option<MouseButton> {
    use winit::event::MouseButton as B;
    Some(match b {
        B::Left => MouseButton::Left,
        B::Middle => MouseButton::Middle,
        B::Right => MouseButton::Right,
        B::Back => MouseButton::Back,
        B::Forward => MouseButton::Forward,
        B::Other(_) => return None,
    })
}

/// 배율만큼 줄인 포인터. 한 점에 드는 화소들의 평균이다
fn shrink(c: Cursor, scale: f32) -> Cursor {
    if scale < 1.25 || c.rgba.is_empty() {
        return c;
    }
    let to = |n: u16| ((f32::from(n) / scale).round() as u16).max(1);
    let (w, h) = (to(c.width), to(c.height));
    let mut rgba = Vec::with_capacity(usize::from(w) * usize::from(h) * 4);
    let span = |i: u16, to: u16, from: u16| {
        let at = |i: u16| (u32::from(i) * u32::from(from) / u32::from(to)) as usize;
        at(i)..at(i + 1).max(at(i) + 1).min(usize::from(from))
    };
    for y in 0..h {
        for x in 0..w {
            let (mut sum, mut n) = ([0u32; 4], 0);
            for sy in span(y, h, c.height) {
                for sx in span(x, w, c.width) {
                    let p = &c.rgba[(sy * usize::from(c.width) + sx) * 4..][..4];
                    let a = u32::from(p[3]);
                    // 안 보이는 화소의 색이 가장자리에 섞이지 않게 알파만큼 센다
                    for (s, v) in sum.iter_mut().zip([u32::from(p[0]) * a, u32::from(p[1]) * a, u32::from(p[2]) * a, a]) {
                        *s += v;
                    }
                    n += 1;
                }
            }
            let a = sum[3].max(1);
            rgba.extend([(sum[0] / a) as u8, (sum[1] / a) as u8, (sum[2] / a) as u8, (sum[3] / n.max(1)) as u8]);
        }
    }
    let hot = |v: u16, max: u16| ((f32::from(v) / scale) as u16).min(max - 1);
    Cursor { width: w, height: h, hot_x: hot(c.hot_x, w), hot_y: hot(c.hot_y, h), rgba }
}

fn shape(events: &ActiveEventLoop, c: Cursor) -> Pointer {
    if c.rgba.is_empty() {
        return Pointer::Hidden;
    }
    match CustomCursor::from_rgba(c.rgba, c.width, c.height, c.hot_x, c.hot_y) {
        Ok(source) => Pointer::Shape(events.create_custom_cursor(source)),
        Err(e) => {
            tracing::warn!(event = "bad_cursor", error = %e);
            Pointer::Unknown
        }
    }
}

fn icon() -> Option<Icon> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(include_bytes!("../icon.png"))).read_info().ok()?;
    let mut rgba = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut rgba).ok()?;
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
        return None;
    }
    Icon::from_rgba(rgba, info.width, info.height).ok()
}

/// 작업 표시줄이 이 창들을 한 프로그램으로 묶게 이름을 단다
#[cfg(target_os = "linux")]
fn named(a: WindowAttributes) -> WindowAttributes {
    // Wayland 의 앱 이름도 이 값을 쓴다
    winit::platform::x11::WindowAttributesExtX11::with_name(a, "thuminal-screen", "thuminal-screen")
}

#[cfg(not(target_os = "linux"))]
fn named(a: WindowAttributes) -> WindowAttributes {
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shrinks_the_pointer_without_dark_edges() {
        // 왼쪽 절반은 불투명한 흰색, 오른쪽 절반은 안 보이는 검정
        let rgba = (0..8 * 8).flat_map(|i| if i % 8 < 3 { [255, 255, 255, 255] } else { [0, 0, 0, 0] }).collect();
        let c = shrink(Cursor { width: 8, height: 8, hot_x: 7, hot_y: 2, rgba }, 2.0);
        assert_eq!((c.width, c.height, c.hot_x, c.hot_y, c.rgba.len()), (4, 4, 3, 1, 64));
        assert_eq!(c.rgba[..4], [255, 255, 255, 255]);
        assert_eq!(c.rgba[4..8], [255, 255, 255, 127]);
        assert_eq!(c.rgba[8..12], [0, 0, 0, 0]);
    }
}
