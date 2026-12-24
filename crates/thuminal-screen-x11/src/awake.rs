//! 꺼진 화면을 켜고, 보는 동안 화면 보호기 · 절전이 끼어들지 못하게 한다.

use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use tracing::debug;
use x11rb::connection::RequestConnection;
use x11rb::protocol::dpms::{self, ConnectionExt as _};
use x11rb::protocol::screensaver::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{ConnectionExt as _, ScreenSaver};
use x11rb::wrapper::ConnectionExt as _;

use crate::display::{Display, Keys};

/// 바탕 화면(GNOME 등)은 X 서버의 타이머가 아니라 마지막 입력 때를 보고 화면을 끈다. 가장 짧은 설정(1분)보다 자주 되돌린다
const NUDGE: Duration = Duration::from_secs(25);

/// 들고 있는 동안 깨어 있다. X 서버는 연결이 끊기면 타이머를 되살리므로 도우미가 죽어도 남지 않는다
pub struct Awake {
    _stop: mpsc::Sender<()>,
}

impl Awake {
    pub fn new(numbers: Vec<u32>) -> Self {
        let (stop, stopped) = mpsc::channel();
        let mut keys = Keys::default();
        let displays: Vec<_> = numbers.into_iter().filter_map(|n| Display::open_with(n, &mut keys).ok()).filter(|d| wake(d).is_ok()).collect();
        std::thread::spawn(move || {
            while !displays.is_empty() && stopped.recv_timeout(NUDGE) == Err(RecvTimeoutError::Timeout) {
                for d in &displays {
                    let _ = d.conn.force_screen_saver(ScreenSaver::RESET).map(|c| c.check());
                }
            }
        });
        Self { _stop: stop }
    }
}

fn wake(d: &Display) -> Result<(), Box<dyn std::error::Error>> {
    let c = &d.conn;
    // 타이머를 멈춘다 (DPMS 타이머도 함께 멈춘다)
    if c.extension_information(screensaver::X11_EXTENSION_NAME)?.is_some() {
        c.screensaver_query_version(1, 1)?.reply()?;
        c.screensaver_suspend(1)?.check()?;
    }
    if c.extension_information(dpms::X11_EXTENSION_NAME)?.is_some() && c.dpms_info()?.reply()?.state {
        // 전원 관리를 모르는 화면이면 거절한다. 그때는 꺼져 있지도 않다
        if let Err(e) = c.dpms_force_level(dpms::DPMSMode::ON)?.check() {
            debug!(event = "dpms_on_failed", display = d.number, error = %e);
        }
    }
    c.force_screen_saver(ScreenSaver::RESET)?.check()?;
    c.sync()?;
    Ok(())
}
