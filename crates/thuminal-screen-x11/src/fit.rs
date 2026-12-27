//! 모니터 해상도를 보는 창에 맞췄다가 되돌린다 (RandR).

use thuminal_screen_core::{Result, ScreenError, closest_mode};
use tracing::{info, warn};
use x11rb::connection::Connection;
use x11rb::protocol::randr::{self, ConnectionExt as _, ModeInfo, Rotation};
use x11rb::protocol::xproto::ConnectionExt as _;

use crate::display::Display;

/// 진짜 모니터가 아닌 출력 이름. 여기에만 없는 해상도를 새로 만든다 (진짜 모니터는 못 받는 신호면 검어진다)
const VIRTUAL: [&str; 5] = ["screen", "default", "virtual", "dummy", "vnc"];

fn failed(e: impl std::error::Error) -> ScreenError {
    ScreenError::Unavailable(format!("X 서버가 해상도를 바꾸지 못했어요: {e}"))
}

/// 출력 하나와 그것을 켜 둔 CRTC
struct Output {
    id: u32,
    is_virtual: bool,
    modes: Vec<ModeInfo>,
    crtc: u32,
    now: randr::GetCrtcInfoReply,
}

impl Output {
    fn read(d: &Display, monitor: &str) -> Result<Self> {
        let (c, root) = (&d.conn, d.root());
        let monitors = c.randr_get_monitors(root, true).map_err(failed)?.reply().map_err(failed)?;
        let res = c.randr_get_screen_resources_current(root).map_err(failed)?.reply().map_err(failed)?;
        for m in monitors.monitors {
            let name = c.get_atom_name(m.name).map_err(failed)?.reply().map_err(failed)?;
            if name.name != monitor.as_bytes() {
                continue;
            }
            // 여러 출력을 하나로 묶은 모니터(타일 모니터)는 따로 바꿀 수 없다
            let [id] = m.outputs[..] else { break };
            let info = c.randr_get_output_info(id, res.config_timestamp).map_err(failed)?.reply().map_err(failed)?;
            if info.crtc == 0 {
                break;
            }
            let now = c.randr_get_crtc_info(info.crtc, res.config_timestamp).map_err(failed)?.reply().map_err(failed)?;
            // 출력 하나를 나눠 만든 모니터(`xrandr --setmonitor`)는 해상도를 바꿔도 크기가 그대로다
            if (now.width, now.height) != (m.width, m.height) {
                break;
            }
            let label = String::from_utf8_lossy(&info.name).to_lowercase();
            return Ok(Self {
                id,
                is_virtual: VIRTUAL.iter().any(|v| label.starts_with(v)),
                modes: res.modes.iter().filter(|m| info.modes.contains(&m.id)).copied().collect(),
                crtc: info.crtc,
                now,
            });
        }
        Err(ScreenError::Unavailable("이 모니터는 해상도를 바꿀 수 없어요".into()))
    }

    fn turned(&self) -> bool {
        u16::from(self.now.rotation) & u16::from(Rotation::ROTATE90 | Rotation::ROTATE270) != 0
    }
}

/// 이 모니터의 해상도를 바꿀 수 있는가
pub fn possible(d: &Display, monitor: &str) -> bool {
    Output::read(d, monitor).is_ok_and(|o| o.is_virtual || o.modes.iter().any(|m| (m.width, m.height) != (o.modes[0].width, o.modes[0].height)))
}

/// 들고 있는 동안 해상도가 바뀌어 있다
pub struct Fitted {
    display: Display,
    crtc: u32,
    before: randr::GetCrtcInfoReply,
    screen: (u16, u16),
    /// 새로 만든 모드와 그것을 단 출력
    made: Option<(u32, u32)>,
}

impl Fitted {
    pub fn new(display: Display, monitor: &str, width: u32, height: u32) -> Result<Self> {
        let out = Output::read(&display, monitor)?;
        let want = if out.turned() { (height, width) } else { (width, height) };
        let c = &display.conn;
        let geometry = c.get_geometry(display.root()).map_err(failed)?.reply().map_err(failed)?;
        let mut me = Self { crtc: out.crtc, before: out.now.clone(), screen: (geometry.width, geometry.height), made: None, display };
        let size = |m: &ModeInfo| (u32::from(m.width), u32::from(m.height));
        let listed = closest_mode(out.modes.iter().map(size), want).and_then(|best| out.modes.iter().filter(|m| size(m) == best).max_by_key(|m| rate(m)));
        let mode = match listed {
            Some(m) if size(m) == want || !out.is_virtual => m.id,
            None if !out.is_virtual => return Err(ScreenError::Unavailable("이 모니터가 받는 해상도를 알 수 없어요".into())),
            _ => me.make_mode(out.id, want)?,
        };
        if mode != out.now.mode {
            me.set(mode)?;
            info!(event = "x11_fit", monitor, width, height, mode);
        }
        Ok(me)
    }

    /// 없는 해상도를 만든다. 화면 전체가 커질 수 있는 만큼까지만 된다
    fn make_mode(&mut self, output: u32, (w, h): (u32, u32)) -> Result<u32> {
        let (c, root) = (&self.display.conn, self.display.root());
        let range = c.randr_get_screen_size_range(root).map_err(failed)?.reply().map_err(failed)?;
        let room = (f64::from(range.max_width) / f64::from(w)).min(f64::from(range.max_height) / f64::from(h)).min(1.0);
        // 영상 코덱은 짝수 크기만 받는다
        let even = |v: u32| ((f64::from(v) * room) as u16 / 2 * 2).max(2);
        let (width, height) = (even(w), even(h));
        let name = format!("thuminal-{width}x{height}");
        let info = ModeInfo {
            id: 0,
            width,
            height,
            dot_clock: u32::from(width) * u32::from(height) * 60,
            hsync_start: width,
            hsync_end: width,
            htotal: width,
            hskew: 0,
            vsync_start: height,
            vsync_end: height,
            vtotal: height,
            name_len: name.len() as u16,
            mode_flags: 0u32.into(),
        };
        let mode = c.randr_create_mode(root, info, name.as_bytes()).map_err(failed)?.reply().map_err(failed)?.mode;
        self.made = Some((mode, output));
        self.display.conn.randr_add_output_mode(output, mode).map_err(failed)?.check().map_err(failed)?;
        Ok(mode)
    }

    fn set(&self, mode: u32) -> Result<()> {
        let (c, root) = (&self.display.conn, self.display.root());
        let res = c.randr_get_screen_resources_current(root).map_err(failed)?.reply().map_err(failed)?;
        // 화면 전체가 모든 모니터를 담아야 한다. 커질 때는 먼저 키우고, 줄어들 때는 그대로 둔다
        let m = res.modes.iter().find(|m| m.id == mode).ok_or_else(|| ScreenError::Unavailable("그 해상도가 사라졌어요".into()))?;
        let turned = u16::from(self.before.rotation) & u16::from(Rotation::ROTATE90 | Rotation::ROTATE270) != 0;
        let (w, h) = if turned { (m.height, m.width) } else { (m.width, m.height) };
        let now = c.get_geometry(root).map_err(failed)?.reply().map_err(failed)?;
        let need = (now.width.max(self.before.x as u16 + w), now.height.max(self.before.y as u16 + h));
        if need != (now.width, now.height) {
            self.resize(need)?;
        }
        let b = &self.before;
        let done = c.randr_set_crtc_config(self.crtc, 0, res.config_timestamp, b.x, b.y, mode, b.rotation, &b.outputs).map_err(failed)?.reply().map_err(failed)?;
        if done.status != randr::SetConfig::SUCCESS {
            return Err(ScreenError::Unavailable("X 서버가 그 해상도를 받지 않았어요".into()));
        }
        Ok(())
    }

    fn resize(&self, (w, h): (u16, u16)) -> Result<()> {
        // 96dpi 로 친 크기. 바탕 화면이 배율을 여기서 정하기도 한다
        let mm = |v: u16| (f64::from(v) * 25.4 / 96.0) as u32;
        self.display.conn.randr_set_screen_size(self.display.root(), w, h, mm(w), mm(h)).map_err(failed)?.check().map_err(failed)
    }
}

impl Drop for Fitted {
    fn drop(&mut self) {
        // 그사이 사용자가 다른 해상도로 바꿨어도 처음 것으로 되돌린다
        if let Err(e) = self.set(self.before.mode) {
            warn!(event = "x11_unfit_failed", error = %e);
        }
        let c = &self.display.conn;
        if c.get_geometry(self.display.root()).ok().and_then(|g| g.reply().ok()).is_some_and(|g| (g.width, g.height) != self.screen) {
            let _ = self.resize(self.screen);
        }
        if let Some((mode, output)) = self.made {
            let _ = c.randr_delete_output_mode(output, mode).map(|r| r.check());
            let _ = c.randr_destroy_mode(mode).map(|r| r.check());
        }
        let _ = c.flush();
    }
}

/// 이 서버의 첫 모니터를 이 크기로 둔다. 놓으면 되돌린다
pub struct Held(#[expect(dead_code, reason = "들고 있기만 한다")] Fitted);

impl Held {
    pub fn new(display: Display, width: u32, height: u32) -> Result<Self> {
        let monitors = display.monitors()?;
        let first = monitors.first().ok_or_else(|| ScreenError::Unavailable("모니터가 없어요".into()))?;
        let name = crate::display::randr_name(first).to_string();
        Fitted::new(display, &name, width, height).map(Self)
    }
}

fn rate(m: &ModeInfo) -> u32 {
    m.dot_clock / (u32::from(m.htotal) * u32::from(m.vtotal)).max(1)
}
