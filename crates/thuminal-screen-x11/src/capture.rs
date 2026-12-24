//! 모니터 하나 잡기. 바뀐 곳이 있을 때(DAMAGE)만 공유 메모리(MIT-SHM)로 받아 온다.

use std::os::fd::{AsRawFd, RawFd};
use std::time::{Duration, Instant};

use thuminal_screen_core::{Capture, Cursor, Monitor, Picture, Result, ScreenError, host::cursor_changed};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::damage::{self, ConnectionExt as _};
use x11rb::protocol::randr::{self, ConnectionExt as _};
use x11rb::protocol::shm::{self, ConnectionExt as _};
use x11rb::protocol::xfixes::{self, ConnectionExt as _};
use x11rb::protocol::xproto::ImageFormat;

use crate::display::Display;

pub struct X11Capture {
    display: Display,
    monitor: Monitor,
    damage: u32,
    shm: Shm,
    /// 다음 `next` 가 화면을 받아 와야 한다
    dirty: bool,
    grabbed: bool,
    cursor_dirty: bool,
    cursor: Option<Cursor>,
}

impl X11Capture {
    pub fn new(display: Display, monitor: Monitor) -> Result<Self> {
        let e = |e: x11rb::errors::ConnectionError| ScreenError::other(e);
        let c = &display.conn;
        let root = display.root();
        let pixels = c.setup().pixmap_formats.iter().find(|f| f.depth == display.screen().root_depth).map(|f| f.bits_per_pixel);
        let visual = display.screen().allowed_depths.iter().flat_map(|d| &d.visuals).find(|v| v.visual_id == display.screen().root_visual);
        if pixels != Some(32) || visual.is_none_or(|v| v.red_mask != 0xff0000 || v.blue_mask != 0xff) {
            return Err(ScreenError::Unavailable(format!("X 서버 :{} 의 색 형식을 다루지 못해요", display.number)));
        }
        c.damage_query_version(1, 1).map_err(e)?.reply().map_err(ScreenError::other)?;
        c.xfixes_query_version(5, 0).map_err(e)?.reply().map_err(ScreenError::other)?;
        c.shm_query_version().map_err(e)?.reply().map_err(ScreenError::other)?;
        let damage = c.generate_id().map_err(ScreenError::other)?;
        c.damage_create(damage, root, damage::ReportLevel::BOUNDING_BOX).map_err(e)?.check().map_err(ScreenError::other)?;
        c.xfixes_select_cursor_input(root, xfixes::CursorNotifyMask::DISPLAY_CURSOR).map_err(e)?;
        c.randr_select_input(root, randr::NotifyMask::SCREEN_CHANGE | randr::NotifyMask::CRTC_CHANGE).map_err(e)?;
        let shm = Shm::attach(&display, monitor.width as usize * monitor.height as usize * 4)?;
        Ok(Self { display, monitor, damage, shm, dirty: true, grabbed: false, cursor_dirty: true, cursor: None })
    }

    fn handle(&mut self, event: Event) -> Result<()> {
        match event {
            Event::DamageNotify(d) => {
                let (m, a) = (&self.monitor, d.area);
                let apart = a.x as i32 >= m.x + m.width as i32 || a.y as i32 >= m.y + m.height as i32 || a.x as i32 + a.width as i32 <= m.x || a.y as i32 + a.height as i32 <= m.y;
                if apart {
                    // 옆 모니터만 바뀌었다. 비워 둬야 다음 변화를 또 알린다
                    self.reset_damage()?;
                } else {
                    self.dirty = true;
                }
            }
            Event::XfixesCursorNotify(_) => self.cursor_dirty = true,
            Event::RandrScreenChangeNotify(_) | Event::RandrNotify(_) => self.resize()?,
            _ => {}
        }
        Ok(())
    }

    /// 해상도나 자리가 바뀌었다
    fn resize(&mut self) -> Result<()> {
        let id = self.monitor.id;
        let now = self.display.monitors()?.into_iter().find(|m| m.id == id).ok_or_else(|| ScreenError::Unavailable("모니터가 꺼졌거나 빠졌어요".into()))?;
        if now != self.monitor {
            if (now.width, now.height) != (self.monitor.width, self.monitor.height) {
                self.shm = Shm::attach(&self.display, now.width as usize * now.height as usize * 4)?;
                self.grabbed = false;
            }
            self.monitor = now;
            self.dirty = true;
        }
        Ok(())
    }

    fn reset_damage(&self) -> Result<()> {
        self.display.conn.damage_subtract(self.damage, x11rb::NONE, x11rb::NONE).map_err(ScreenError::other)?;
        Ok(())
    }

    fn drain(&mut self) -> Result<()> {
        while let Some(e) = self.display.conn.poll_for_event().map_err(ScreenError::other)? {
            self.handle(e)?;
        }
        Ok(())
    }

    fn grab(&mut self) -> Result<()> {
        // 먼저 비우고 받는다. 받는 사이 바뀐 것은 새 알림으로 온다
        self.reset_damage()?;
        let (c, m) = (&self.display.conn, &self.monitor);
        c.shm_get_image(self.display.root(), m.x as i16, m.y as i16, m.width as u16, m.height as u16, !0, ImageFormat::Z_PIXMAP.into(), self.shm.seg, 0)
            .map_err(ScreenError::other)?
            .reply()
            .map_err(ScreenError::other)?;
        self.dirty = false;
        self.grabbed = true;
        Ok(())
    }

    fn picture(&self) -> Picture<'_> {
        let (width, height) = (self.monitor.width, self.monitor.height);
        Picture { width, height, stride: width as usize * 4, data: self.shm.bytes() }
    }
}

impl Capture for X11Capture {
    fn next(&mut self, timeout: Duration) -> Result<Option<Picture<'_>>> {
        let until = Instant::now() + timeout;
        self.drain()?;
        while !self.dirty {
            self.display.conn.flush().map_err(ScreenError::other)?;
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            wait_readable(self.display.conn.stream().as_raw_fd(), left);
            self.drain()?;
            if self.cursor_dirty && !self.dirty {
                return Ok(None);
            }
        }
        self.grab()?;
        Ok(Some(self.picture()))
    }

    fn last(&mut self) -> Option<Picture<'_>> {
        self.grabbed.then(|| self.picture())
    }

    fn cursor(&mut self) -> Option<Cursor> {
        if !std::mem::take(&mut self.cursor_dirty) {
            return None;
        }
        let i = self.display.conn.xfixes_get_cursor_image().ok()?.reply().ok()?;
        // 32비트 ARGB, 알파가 곱해진 값이다
        let rgba = i
            .cursor_image
            .iter()
            .flat_map(|p| {
                let [a, r, g, b] = p.to_be_bytes();
                let plain = |c: u8| if a == 0 { 0 } else { (c as u32 * 255 / a as u32).min(255) as u8 };
                [plain(r), plain(g), plain(b), a]
            })
            .collect();
        cursor_changed(&mut self.cursor, Cursor { width: i.width, height: i.height, hot_x: i.xhot, hot_y: i.yhot, rgba })
    }
}

fn wait_readable(fd: RawFd, timeout: Duration) {
    let mut p = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
    // SAFETY: pollfd 하나를 가리키는 유효한 포인터와 개수 1 을 넘긴다
    unsafe { libc::poll(&mut p, 1, timeout.as_millis().clamp(1, 60_000) as i32) };
}

/// X 서버와 함께 쓰는 메모리
struct Shm {
    seg: shm::Seg,
    ptr: *mut u8,
    len: usize,
}

impl Shm {
    fn attach(display: &Display, len: usize) -> Result<Self> {
        let c = &display.conn;
        // SAFETY: 새 공유 메모리를 만들어 이 프로세스에 붙인다. 실패는 바로 아래에서 거른다
        let (id, ptr) = unsafe {
            let id = libc::shmget(libc::IPC_PRIVATE, len, libc::IPC_CREAT | 0o600);
            if id < 0 {
                return Err(ScreenError::Unavailable(format!("공유 메모리를 만들지 못했어요: {}", std::io::Error::last_os_error())));
            }
            (id, libc::shmat(id, std::ptr::null(), 0))
        };
        let seg = c.generate_id().map_err(ScreenError::other);
        let attached = seg.and_then(|seg| {
            if ptr as isize == -1 {
                return Err(ScreenError::Unavailable(format!("공유 메모리를 열지 못했어요: {}", std::io::Error::last_os_error())));
            }
            c.shm_attach(seg, id as u32, false).map_err(ScreenError::other)?.check().map_err(ScreenError::other)?;
            Ok(seg)
        });
        // SAFETY: 양쪽이 붙은 뒤(또는 실패한 뒤) 지우기로 표시한다. 둘 다 떨어지면 커널이 없앤다. 프로세스가 죽어도 남지 않는다
        unsafe { libc::shmctl(id, libc::IPC_RMID, std::ptr::null_mut()) };
        match attached {
            Ok(seg) => Ok(Self { seg, ptr: ptr.cast(), len }),
            Err(e) => {
                if ptr as isize != -1 {
                    // SAFETY: 위에서 붙인 주소다
                    unsafe { libc::shmdt(ptr) };
                }
                Err(e)
            }
        }
    }

    fn bytes(&self) -> &[u8] {
        // SAFETY: `len` 바이트로 만들어 붙인 메모리다. X 서버는 `grab` 이 답을 기다리는 동안에만 쓴다
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
}

impl Drop for Shm {
    fn drop(&mut self) {
        // SAFETY: `attach` 에서 붙인 주소다. X 서버 쪽은 연결이 끊길 때 떨어진다
        unsafe { libc::shmdt(self.ptr.cast()) };
    }
}
