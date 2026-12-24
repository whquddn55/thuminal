//! GDI (`BitBlt`). GPU 가 없는 VM 에서도 된다. 바뀌었다는 소식이 없어 잡은 것을 앞 장과 견준다.

use std::time::{Duration, Instant};

use thuminal_screen_core::{Picture, Result, ScreenError};
use windows::Win32::Graphics::Gdi::*;

use super::Grab;
use crate::display::Display;
use crate::system::{failed, physical};

/// 잡는 간격. CPU 로 옮기고 견주므로 자주 하지 않는다
const EVERY: Duration = Duration::from_millis(33);
/// 모니터의 자리가 바뀌었는지 보는 간격
const LOOK: Duration = Duration::from_millis(500);

/// 화면을 옮겨 담는 그림 하나
struct Sheet {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    len: usize,
}

impl Sheet {
    fn new(width: u32, height: u32) -> Result<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: width as i32, biHeight: -(height as i32), biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        // SAFETY: 설명대로 가로 × 세로 × 4바이트의 그림이 만들어지고, 지울 때까지 `bits` 가 그것을 가리킨다
        unsafe {
            let dc = CreateCompatibleDC(None);
            let bitmap = match CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(b) => b,
                Err(e) => {
                    let _ = DeleteDC(dc);
                    return Err(failed("화면을 담을 그림을 만들지 못했다")(e));
                }
            };
            let old = SelectObject(dc, bitmap.into());
            Ok(Self { dc, bitmap, old, bits: bits.cast(), len: width as usize * height as usize * 4 })
        }
    }

    fn bytes(&self) -> &[u8] {
        // SAFETY: 만들 때의 크기다. GDI 는 `poll` 안에서만 여기에 쓴다
        unsafe { std::slice::from_raw_parts(self.bits, self.len) }
    }
}

impl Drop for Sheet {
    fn drop(&mut self) {
        // SAFETY: 이 값이 만든 것들이다. 고른 그림을 되돌린 뒤 지운다
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

pub struct Gdi {
    device: [u16; 32],
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    /// 앞 장과 이번 장
    sheets: [Sheet; 2],
    now: usize,
    first: bool,
    at: Option<Instant>,
    looked_at: Instant,
}

impl Gdi {
    pub fn new(display: &Display) -> Result<Self> {
        let m = &display.monitor;
        Ok(Self { device: display.device, x: m.x, y: m.y, width: m.width, height: m.height, sheets: [Sheet::new(m.width, m.height)?, Sheet::new(m.width, m.height)?], now: 0, first: true, at: None, looked_at: Instant::now() })
    }

    /// 모니터의 자리나 크기가 바뀌었다
    fn moved(&self) -> bool {
        !crate::display::displays().is_ok_and(|all| all.iter().any(|d| d.device == self.device && (d.monitor.x, d.monitor.y, d.monitor.width, d.monitor.height) == (self.x, self.y, self.width, self.height)))
    }
}

impl Grab for Gdi {
    fn poll(&mut self, timeout: Duration) -> Result<bool> {
        if let Some(rest) = self.at.and_then(|t| EVERY.checked_sub(t.elapsed())) {
            std::thread::sleep(rest.min(timeout));
            if rest > timeout {
                return Ok(false);
            }
        }
        self.at = Some(Instant::now());
        let _physical = physical();
        if self.looked_at.elapsed() > LOOK {
            self.looked_at = Instant::now();
            if self.moved() {
                return Err(ScreenError::Other("모니터의 자리가 바뀌었다".into()));
            }
        }
        let next = 1 - self.now;
        // SAFETY: 화면 DC 를 빌려 같은 크기의 그림에 옮기고 돌려준다
        unsafe {
            let screen = GetDC(None);
            let done = BitBlt(self.sheets[next].dc, 0, 0, self.width as i32, self.height as i32, Some(screen), self.x, self.y, SRCCOPY);
            ReleaseDC(None, screen);
            // GDI 가 미뤄 둔 그리기를 끝내야 바이트를 읽을 수 있다
            let _ = GdiFlush();
            done.map_err(failed("화면을 옮기지 못했다"))?;
        }
        if !self.first && self.sheets[0].bytes() == self.sheets[1].bytes() {
            return Ok(false);
        }
        self.first = false;
        self.now = next;
        Ok(true)
    }

    fn picture(&self) -> Option<Picture<'_>> {
        (!self.first).then(|| Picture::new(self.width, self.height, self.width as usize * 4, self.sheets[self.now].bytes()))
    }
}
