use std::process::{Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use thuminal_audio_pulse::Pulse;
use thuminal_clipboard::ClipboardBackend;
use thuminal_clipboard_x11::X11Clipboard;
use thuminal_codec_openh264::OpenH264;
use thuminal_codec_vaapi::Vaapi;
use thuminal_protocol::{ScreenAccess, ScreenGrant};
use thuminal_screen_core::host::InputFactory;
use thuminal_screen_core::{AudioSource, Capture, Codecs, InputSink, Monitor, MouseButton, Result, ScreenError, ScreenSource};
use thuminal_screen_wayland::{Wayland, WaylandInput};
use thuminal_screen_x11::{X11, X11Input};

/// 그래픽 카드를 확인하다 이만큼 지나면 못 쓰는 것으로 본다
const CHECK_TIMEOUT: Duration = Duration::from_secs(5);

/// 시험용: `THUMINAL_X11_DISPLAYS=95,96` 이면 그 X 서버만, 비워 두면(`THUMINAL_X11_DISPLAYS=`) Wayland 만 본다
fn x11() -> X11 {
    match only_x11() {
        Some(list) => X11::only(list.split(',').filter_map(|n| n.trim().parse().ok()).collect()),
        None => X11::all(),
    }
}

fn only_x11() -> Option<String> {
    std::env::var("THUMINAL_X11_DISPLAYS").ok()
}

/// Wayland 화면이 떠 있으면 그 어댑터. 허용받은 세션을 화면과 입력이 함께 써서 하나만 만든다
fn wayland() -> Option<&'static Wayland> {
    static WAYLAND: OnceLock<Wayland> = OnceLock::new();
    (only_x11().is_none_or(|l| l.is_empty()) && thuminal_screen_wayland::present()).then(|| WAYLAND.get_or_init(|| Wayland::new(super::home().join("screen-portal"))))
}

/// 미리 허락받을 것이 없다. Wayland 는 처음 연결할 때 데스크톱이 묻는다
pub fn permissions(_ask: Option<ScreenGrant>) -> ScreenAccess {
    ScreenAccess::default()
}

pub fn codecs() -> Arc<dyn Codecs> {
    Arc::new(Vaapi::new(Arc::new(OpenH264), gpu_usable))
}

/// 그래픽 카드로 인코딩해도 되는지 다른 프로세스에서 해 본다. 드라이버가 프로세스를 죽이거나 멈추게 해도 도우미는 산다
fn gpu_usable() -> bool {
    let started = Instant::now();
    let result = std::env::current_exe()
        .and_then(|exe| Command::new(exe).arg("check-encoder").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn())
        .and_then(|mut child| {
            while child.try_wait()?.is_none() {
                if started.elapsed() > CHECK_TIMEOUT {
                    child.kill()?;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            child.wait_with_output()
        });
    let (usable, why) = match &result {
        Ok(o) if o.status.success() => (true, String::new()),
        Ok(o) => (false, format!("{}: {}", o.status, String::from_utf8_lossy(&o.stderr).lines().last().unwrap_or_default())),
        Err(e) => (false, e.to_string()),
    };
    tracing::info!(event = "gpu_encoder_check", usable, why, took_ms = started.elapsed().as_millis() as u64);
    usable
}

/// `thuminal-screen check-encoder` 가 하는 일
pub fn check_encoder() -> std::result::Result<(), String> {
    thuminal_codec_vaapi::check(&OpenH264).map_err(|e| e.to_string())
}

/// 이 컴퓨터의 X11 화면들과 Wayland 화면. 한 컴퓨터에 둘 다 있을 수 있다 (Wayland 로 로그인하고 가상 X 화면을 따로 띄운 때)
struct Linux(X11);

impl Linux {
    fn owner(&self, monitor: u32) -> &dyn ScreenSource {
        match wayland() {
            Some(w) if thuminal_screen_wayland::owns(monitor) => w,
            _ => &self.0,
        }
    }
}

impl ScreenSource for Linux {
    fn monitors(&self) -> Result<Vec<Monitor>> {
        let Some(wayland) = wayland() else { return self.0.monitors() };
        // 앞에 앉아 쓰는 화면이 먼저다
        match (wayland.monitors(), self.0.monitors()) {
            (Ok(mut all), Ok(rest)) => {
                all.extend(rest.into_iter().map(|m| Monitor { primary: false, ..m }));
                Ok(all)
            }
            (Ok(all), Err(_)) | (Err(_), Ok(all)) => Ok(all),
            (Err(e), Err(_)) => Err(e),
        }
    }

    fn open(&self, monitor: u32) -> Result<Box<dyn Capture>> {
        self.owner(monitor).open(monitor)
    }

    fn keep_awake(&self) -> Box<dyn Send> {
        Box::new((self.0.keep_awake(), wayland().map(|w| w.keep_awake())))
    }

    fn fit(&self, monitor: u32, width: u32, height: u32) -> Result<Box<dyn Send>> {
        self.owner(monitor).fit(monitor, width, height)
    }

    fn can_fit(&self) -> bool {
        self.0.can_fit()
    }

    /// Wayland 화면이 있으면 키로 받는다 (포털로 글자를 넣는 것은 데스크톱마다 되고 안 된다)
    fn takes_text(&self) -> bool {
        wayland().is_none() && self.0.takes_text()
    }
}

/// 포인터가 마지막으로 간 화면에 키를 넣는다
struct LinuxInput {
    x11: Option<X11Input>,
    wayland: Option<WaylandInput>,
    on_wayland: bool,
}

impl LinuxInput {
    fn new() -> Result<Self> {
        let wayland = wayland().map(Wayland::input);
        let x11 = match X11Input::new(x11()) {
            Ok(x) => Some(x),
            Err(_) if wayland.is_some() => None,
            Err(e) => return Err(e),
        };
        Ok(Self { on_wayland: wayland.is_some(), x11, wayland })
    }

    fn sink(&mut self) -> Result<&mut dyn InputSink> {
        let sink = match self.on_wayland || self.x11.is_none() {
            true => self.wayland.as_mut().map(|w| w as &mut dyn InputSink),
            false => self.x11.as_mut().map(|x| x as &mut dyn InputSink),
        };
        sink.ok_or_else(|| ScreenError::Unavailable("입력을 넣을 화면이 없어요".into()))
    }
}

impl InputSink for LinuxInput {
    fn move_to(&mut self, monitor: u32, x: f32, y: f32) -> Result<()> {
        self.on_wayland = thuminal_screen_wayland::owns(monitor);
        self.sink()?.move_to(monitor, x, y)
    }

    fn button(&mut self, button: MouseButton, down: bool) -> Result<()> {
        self.sink()?.button(button, down)
    }

    fn wheel(&mut self, dx: f32, dy: f32) -> Result<()> {
        self.sink()?.wheel(dx, dy)
    }

    fn key(&mut self, hid: u16, down: bool) -> Result<()> {
        self.sink()?.key(hid, down)
    }

    fn text(&mut self, text: &str) -> Result<()> {
        self.sink()?.text(text)
    }

    fn secure_attention(&mut self) -> Result<()> {
        self.sink()?.secure_attention()
    }
}

pub fn screen() -> Arc<dyn ScreenSource> {
    Arc::new(Linux(x11()))
}

pub fn input() -> InputFactory {
    Arc::new(|| Ok(Box::new(LinuxInput::new()?)))
}

pub fn audio() -> Option<Arc<dyn AudioSource>> {
    let pulse = Pulse::new();
    pulse.found().then(|| Arc::new(pulse) as _)
}

pub fn clipboard() -> Arc<dyn ClipboardBackend> {
    Arc::new(X11Clipboard::new(x11()))
}
