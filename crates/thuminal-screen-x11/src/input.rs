//! 입력 넣기 (XTEST).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use thuminal_screen_core::{InputSink, Monitor, MouseButton, Result, ScreenError, keys};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, KEY_PRESS_EVENT, KEY_RELEASE_EVENT, MOTION_NOTIFY_EVENT};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::wrapper::ConnectionExt as _;

use crate::display::{Display, X11};

/// 모니터 자리를 다시 읽는 간격 (해상도를 바꾸면 자리가 바뀐다)
const REFRESH: Duration = Duration::from_secs(1);

pub struct X11Input {
    source: X11,
    displays: Vec<(Display, Vec<Monitor>)>,
    read_at: Instant,
    /// 포인터가 마지막으로 간 서버. 키는 이 서버에 넣는다
    current: usize,
    /// 누른 키 · 단추(누름 이벤트 종류, 번호)와 그것을 넣은 서버. 누른 채 다른 서버로 넘어가도 누른 곳에서 뗀다
    down: HashMap<(u8, u8), u32>,
    /// 한 칸이 되지 못하고 남은 휠
    wheel: (f32, f32),
}

impl X11Input {
    pub fn new(source: X11) -> Result<Self> {
        let displays = source.displays()?;
        for (d, _) in &displays {
            d.conn.xtest_get_version(2, 2).map_err(ScreenError::other)?.reply().map_err(|e| ScreenError::Unavailable(format!("X 서버가 입력을 받지 않아요: {e}")))?;
        }
        Ok(Self { source, displays, read_at: Instant::now(), current: 0, down: HashMap::new(), wheel: (0.0, 0.0) })
    }

    fn fake(&mut self, kind: u8, detail: u8, x: i16, y: i16) -> Result<()> {
        let mut at = self.current;
        match kind {
            KEY_PRESS_EVENT | BUTTON_PRESS_EVENT => drop(self.down.insert((kind, detail), self.displays[at].0.number)),
            // 뗌은 누름 바로 다음 번호다
            KEY_RELEASE_EVENT | BUTTON_RELEASE_EVENT => {
                if let Some(number) = self.down.remove(&(kind - 1, detail))
                    && let Some(there) = self.displays.iter().position(|(d, _)| d.number == number)
                {
                    at = there;
                }
            }
            _ => {}
        }
        let d = &self.displays[at].0;
        d.conn.xtest_fake_input(kind, detail, 0, d.root(), x, y, 0).map_err(ScreenError::other)?;
        d.conn.flush().map_err(ScreenError::other)
    }

    fn find(&self, monitor: u32) -> Option<(usize, Monitor)> {
        self.displays.iter().enumerate().find_map(|(i, (_, ms))| Some((i, ms.iter().find(|m| m.id == monitor)?.clone())))
    }
}

impl Drop for X11Input {
    fn drop(&mut self) {
        // X 서버는 끊긴 연결이 남긴 요청을 버리기도 한다. 다 처리할 때까지 기다리지 않으면 마지막에 뗀 키가 눌린 채 남는다
        for (d, _) in &self.displays {
            let _ = d.conn.sync();
        }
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

    /// X11 에서는 바탕 화면이 받는 보통 단축키다 (로그아웃 창 등)
    fn secure_attention(&mut self) -> Result<()> {
        let keys = ["ControlLeft", "AltLeft", "Delete"].map(|k| keys::by_code(k).map_or(0, |k| k.hid));
        keys.iter().try_for_each(|k| self.key(*k, true))?;
        keys.iter().rev().try_for_each(|k| self.key(*k, false))
    }
}
