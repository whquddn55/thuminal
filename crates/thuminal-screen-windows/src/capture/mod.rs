//! 모니터 하나 잡기.
//!
//! 길이 셋이다. 위에서부터 써 보고, 첫 화면이 제때 오는 것을 쓴다.
//! 1. Windows Graphics Capture: 돌아간 모니터 · 여러 GPU · 전체 화면 게임을 Windows 가 알아서 한다. 노란 테두리를 끌 수 없는
//!    옛 Windows(10)에서는 쓰지 않는다.
//! 2. DXGI Desktop Duplication: Windows 10 과, 1 이 안 되는 곳.
//! 3. GDI: GPU 가 없는 VM. 바뀌었는지 알 수 없어 앞 장과 견준다.
//!
//! 잠금 화면과 관리자 승인 창은 다른 데스크톱(`Winlogon`)에 있다. 권한 높은 도우미면 스레드를 그리로 옮겨 다시 연다. 1 은 거기서
//! 되지 않고, 데스크톱이 바뀌어도 알려 주지 않으므로 이름을 스스로 본다.
//!
//! 화면이 잠기거나 해상도가 바뀌거나 드라이버가 다시 시작되면 어느 길이든 끊긴다. 그때는 오류로 끝내지 않고 다시 연다.

mod dxgi;
mod gdi;
mod wgc;

use std::time::{Duration, Instant};

use thuminal_screen_core::{Capture, Cursor, Picture, Result, ScreenError};
use tracing::{debug, info};
use windows::Win32::Graphics::Dxgi::Common::DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
use windows::Win32::Graphics::Dxgi::{IDXGIAdapter1, IDXGIOutput, IDXGIOutput6};
use windows::core::Interface;

use crate::cursor::Cursors;
use crate::display::{Display, find};
use crate::gpu::{adapters, is_software};
use crate::system::{USUAL_DESKTOP, com, follow_desktop, hidden, input_desktop, physical};

/// 첫 화면이 이만큼 오지 않으면 다음 길로 간다
const FIRST: Duration = Duration::from_millis(1200);
/// 끊긴 뒤 이만큼 다시 열리지 않으면 까닭을 알린다. 해상도를 바꾸는 동안은 모니터가 잠깐 없다
const GRACE: Duration = Duration::from_secs(6);
/// 끊긴 뒤 다시 여는 간격
const RETRY: Duration = Duration::from_millis(250);
/// HDR 을 켜고 끄거나 밝기를 바꾸는 것을 보는 간격
const RECHECK: Duration = Duration::from_secs(2);
/// 데스크톱이 바뀌었는지 보는 간격
const LOOK: Duration = Duration::from_millis(100);

/// 잡는 길
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    Wgc,
    Dxgi,
    Gdi,
}

impl Way {
    pub const ALL: [Self; 3] = [Self::Wgc, Self::Dxgi, Self::Gdi];

    pub fn name(self) -> &'static str {
        match self {
            Self::Wgc => "Windows Graphics Capture",
            Self::Dxgi => "DXGI Desktop Duplication",
            Self::Gdi => "GDI",
        }
    }

    /// `wgc` · `dxgi` · `gdi`
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name.trim().to_ascii_lowercase().as_str() {
            "wgc" => Self::Wgc,
            "dxgi" => Self::Dxgi,
            "gdi" => Self::Gdi,
            _ => return None,
        })
    }
}

/// 길 하나로 모니터를 잡고 있는 것. 오류를 주면 버리고 다시 연다
trait Grab {
    /// 새 그림이 왔으면 참
    fn poll(&mut self, timeout: Duration) -> Result<bool>;
    fn picture(&self) -> Option<Picture<'_>>;
}

/// 모니터가 꽂힌 GPU 의 출력과 색
struct Output {
    adapter: IDXGIAdapter1,
    output: IDXGIOutput,
    light: Light,
}

/// 모니터의 밝기. HDR 이면 SDR 흰색의 nit
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Light(Option<f32>);

impl Light {
    /// scRGB(1.0 = 80nit)에서 SDR 흰색을 1 로 만드는 배수. SDR 이면 0
    fn gain(self) -> f32 {
        self.0.map_or(0.0, |white| 80.0 / white.max(1.0))
    }
}

/// GPU 가 없는 VM 에서는 없을 수 있다
fn output(d: &Display) -> Option<Output> {
    for adapter in adapters() {
        // SAFETY: 끝을 넘으면 오류를 주고, 거기서 멈춘다
        for output in (0..).map_while(|n| unsafe { adapter.EnumOutputs(n) }.ok()) {
            // SAFETY: 읽기만 한다
            if unsafe { output.GetDesc() }.is_ok_and(|o| o.DeviceName == d.device) {
                // SAFETY: 읽기만 한다. IDXGIOutput6 이 없는 옛 Windows 는 HDR 도 없다
                let hdr = output.cast::<IDXGIOutput6>().and_then(|o| unsafe { o.GetDesc1() }).is_ok_and(|o| o.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020);
                return Some(Output { adapter, output, light: Light(hdr.then(|| d.sdr_white())) });
            }
        }
    }
    None
}

pub struct MonitorCapture {
    id: u32,
    only: Option<Way>,
    /// 끊겨서 다시 여는 동안은 비어 있다
    open: Option<(Way, Box<dyn Grab>)>,
    /// 여는 동안 받아 둔 첫 장을 아직 주지 않았다. 멈춘 화면이면 다음 장은 오지 않는다
    unseen: bool,
    light: Light,
    lost_at: Option<Instant>,
    checked_at: Instant,
    /// 잡고 있는 데스크톱의 이름과 마지막으로 본 때
    desktop: Option<String>,
    looked_at: Instant,
    cursor: Cursors,
}

impl MonitorCapture {
    pub fn new(id: u32, only: Option<Way>) -> Result<Self> {
        com();
        if !follow_desktop() {
            return Err(hidden());
        }
        let now = Instant::now();
        let mut me = Self { id, only, open: None, unseen: true, light: Light::default(), lost_at: None, checked_at: now, desktop: None, looked_at: now, cursor: Cursors::new() };
        me.start()?;
        Ok(me)
    }

    /// 첫 화면이 오는 길을 찾아 연다
    fn start(&mut self) -> Result<()> {
        let _physical = physical();
        let display = find(self.id)?;
        let output = output(&display);
        let mut last = None;
        self.desktop = input_desktop();
        let usual = self.desktop.as_deref() == Some(USUAL_DESKTOP);
        let ways = match (self.only, &output) {
            (Some(way), _) => vec![way],
            (None, Some(o)) if !is_software(&o.adapter) => Way::ALL.to_vec(),
            (None, _) => vec![Way::Gdi, Way::Dxgi, Way::Wgc],
        };
        for way in ways.into_iter().filter(|w| usual || *w != Way::Wgc) {
            let opened = Instant::now();
            let made: Result<Box<dyn Grab>> = match (way, &output) {
                (Way::Wgc, _) => wgc::Wgc::new(&display, output.as_ref()).map(|g| Box::new(g) as _),
                (Way::Dxgi, Some(o)) => dxgi::Dxgi::new(&display, o).map(|g| Box::new(g) as _),
                (Way::Dxgi, None) => Err(ScreenError::Unavailable("이 모니터가 꽂힌 GPU 를 찾지 못했다".into())),
                (Way::Gdi, _) => gdi::Gdi::new(&display).map(|g| Box::new(g) as _),
            };
            let first = made.and_then(|mut g| {
                while opened.elapsed() < FIRST {
                    if g.poll(Duration::from_millis(50))? {
                        return Ok(g);
                    }
                }
                Err(ScreenError::Other("첫 화면이 오지 않았다".into()))
            });
            match first {
                Ok(g) => {
                    let light = output.as_ref().map(|o| o.light).unwrap_or_default();
                    info!(event = "screen_capture", monitor = self.id, way = way.name(), desktop = self.desktop, hdr = light.0.is_some(), first_ms = opened.elapsed().as_millis() as u64);
                    self.open = Some((way, g));
                    self.light = light;
                    self.checked_at = Instant::now();
                    return Ok(());
                }
                Err(e) => {
                    info!(event = "screen_capture_unavailable", monitor = self.id, way = way.name(), error = %e);
                    last = Some(e);
                }
            }
        }
        Err(ScreenError::Unavailable(format!("이 모니터의 화면을 잡지 못했어요: {}", last.map_or_else(String::new, |e| e.to_string()))))
    }

    fn poll(&mut self, timeout: Duration) -> Result<bool> {
        if self.open.is_none() {
            return self.reopen(timeout);
        }
        if self.looked_at.elapsed() > LOOK {
            self.looked_at = Instant::now();
            let now = input_desktop();
            if now != self.desktop {
                info!(event = "screen_desktop_changed", monitor = self.id, from = self.desktop, to = now);
                (self.open, self.lost_at) = (None, None);
                return self.reopen(Duration::ZERO);
            }
        }
        if self.checked_at.elapsed() > RECHECK {
            self.checked_at = Instant::now();
            // GDI 는 밝기를 모른다
            let light = find(self.id).ok().and_then(|d| output(&d)).map(|o| o.light);
            if light.is_some_and(|l| l != self.light) {
                info!(event = "screen_light_changed", monitor = self.id, ?light);
                self.open = None;
                return Ok(false);
            }
        }
        let Some((way, grab)) = &mut self.open else { return Ok(false) };
        match grab.poll(timeout) {
            Ok(new) => {
                if new {
                    self.lost_at = None;
                }
                Ok(new)
            }
            Err(e) => {
                debug!(event = "screen_capture_lost", monitor = self.id, way = way.name(), error = %e);
                self.open = None;
                self.lost_at.get_or_insert_with(Instant::now);
                Ok(false)
            }
        }
    }

    fn reopen(&mut self, timeout: Duration) -> Result<bool> {
        std::thread::sleep(timeout.min(RETRY));
        // 잠금 화면이나 관리자 승인 창이 떠 있으면 풀릴 때까지 기다린다
        if !follow_desktop() {
            self.lost_at = None;
            return Ok(false);
        }
        match self.start() {
            Ok(()) => {
                self.lost_at = None;
                Ok(true)
            }
            Err(e) if self.lost_at.get_or_insert_with(Instant::now).elapsed() > GRACE => Err(e),
            Err(_) => Ok(false),
        }
    }
}

impl Capture for MonitorCapture {
    fn next(&mut self, timeout: Duration) -> Result<Option<Picture<'_>>> {
        let new = std::mem::take(&mut self.unseen) || self.poll(timeout)?;
        Ok(if new { self.last() } else { None })
    }

    fn last(&mut self) -> Option<Picture<'_>> {
        self.open.as_ref().and_then(|(_, g)| g.picture())
    }

    fn cursor(&mut self) -> Option<Cursor> {
        self.cursor.changed()
    }

    fn name(&self) -> String {
        match &self.open {
            Some((way, _)) if self.light.0.is_some() => format!("{} (HDR → SDR)", way.name()),
            Some((way, _)) => way.name().into(),
            None => "끊김".into(),
        }
    }
}
