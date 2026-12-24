//! 입력 넣기 (XTEST).

use std::time::{Duration, Instant};

use thuminal_screen_core::{InputSink, Monitor, MouseButton, Result, ScreenError, keys};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, KEY_PRESS_EVENT, KEY_RELEASE_EVENT, MOTION_NOTIFY_EVENT};
use x11rb::protocol::xtest::ConnectionExt as _;

use crate::display::{Display, X11};

/// 모니터 자리를 다시 읽는 간격 (해상도를 바꾸면 자리가 바뀐다)
const REFRESH: Duration = Duration::from_secs(1);

pub struct X11Input {
    source: X11,
    displays: Vec<(Display, Vec<Monitor>)>,
    read_at: Instant,
    /// 포인터가 마지막으로 간 서버. 키는 이 서버에 넣는다
    current: usize,
    /// 한 칸이 되지 못하고 남은 휠
    wheel: (f32, f32),
}

impl X11Input {
    pub fn new(source: X11) -> Result<Self> {
        let displays = source.displays()?;
        for (d, _) in &displays {
            d.conn.xtest_get_version(2, 2).map_err(ScreenError::other)?.reply().map_err(|e| ScreenError::Unavailable(format!("X 서버가 입력을 받지 않아요: {e}")))?;
        }
        Ok(Self { source, displays, read_at: Instant::now(), current: 0, wheel: (0.0, 0.0) })
    }

    fn fake(&self, kind: u8, detail: u8, x: i16, y: i16) -> Result<()> {
        let d = &self.displays[self.current].0;
        d.conn.xtest_fake_input(kind, detail, 0, d.root(), x, y, 0).map_err(ScreenError::other)?;
        d.conn.flush().map_err(ScreenError::other)
    }

    fn find(&self, monitor: u32) -> Option<(usize, Monitor)> {
        self.displays.iter().enumerate().find_map(|(i, (_, ms))| Some((i, ms.iter().find(|m| m.id == monitor)?.clone())))
    }
}

impl InputSink for X11Input {
    fn move_to(&mut self, monitor: u32, x: f32, y: f32) -> Result<()> {
        if self.read_at.elapsed() > REFRESH || self.find(monitor).is_none() {
            self.read_at = Instant::now();
            for (d, monitors) in &mut self.displays {
                *monitors = d.monitors()?;
            }
            if self.find(monitor).is_none() {
                self.displays = self.source.displays()?;
                self.current = 0;
            }
        }
        let (at, m) = self.find(monitor).ok_or_else(|| ScreenError::Unavailable("그 모니터를 찾지 못했어요".into()))?;
        self.current = at;
        let place = |start: i32, size: u32, f: f32| (start + (f * size as f32) as i32).min(start + size as i32 - 1) as i16;
        self.fake(MOTION_NOTIFY_EVENT, 0, place(m.x, m.width, x), place(m.y, m.height, y))
    }

    fn button(&mut self, button: MouseButton, down: bool) -> Result<()> {
        let n = match button {
            MouseButton::Left => 1,
            MouseButton::Middle => 2,
            MouseButton::Right => 3,
            MouseButton::Back => 8,
            MouseButton::Forward => 9,
        };
        self.fake(if down { BUTTON_PRESS_EVENT } else { BUTTON_RELEASE_EVENT }, n, 0, 0)
    }

    /// X11 의 휠은 단추 4~7 이라 한 칸씩만 된다. 남은 것은 다음에 더한다
    fn wheel(&mut self, dx: f32, dy: f32) -> Result<()> {
        self.wheel.0 += dx;
        self.wheel.1 += dy;
        let (nx, ny) = (self.wheel.0.trunc(), self.wheel.1.trunc());
        self.wheel.0 -= nx;
        self.wheel.1 -= ny;
        for (n, minus, plus) in [(ny, 4, 5), (nx, 6, 7)] {
            let button = if n < 0.0 { minus } else { plus };
            for _ in 0..n.abs() as u32 {
                self.fake(BUTTON_PRESS_EVENT, button, 0, 0)?;
                self.fake(BUTTON_RELEASE_EVENT, button, 0, 0)?;
            }
        }
        Ok(())
    }

    fn key(&mut self, hid: u16, down: bool) -> Result<()> {
        // 지금의 X 서버는 모두 evdev 번호 + 8 을 쓴다 (Xorg · Xvfb · Xwayland 의 evdev 규칙)
        let Some(code) = keys::by_hid(hid).and_then(|k| u8::try_from(k.evdev + 8).ok()) else { return Ok(()) };
        self.fake(if down { KEY_PRESS_EVENT } else { KEY_RELEASE_EVENT }, code, 0, 0)
    }
}
