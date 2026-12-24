//! 마우스 포인터의 모양. 화면 그림에는 넣지 않고 따로 보낸다.

use std::time::{Duration, Instant};

use thuminal_screen_core::Cursor;
use thuminal_screen_core::host::cursor_changed;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::system::physical;

/// 프로그램이 제 포인터를 고쳐 그리면 손잡이는 그대로다. 이 간격으로 그림도 다시 읽는다
const REREAD: Duration = Duration::from_millis(500);

/// 지금 포인터를 지켜본다
pub struct Cursors {
    handle: HCURSOR,
    hidden: bool,
    read_at: Option<Instant>,
    last: Option<Cursor>,
}

impl Cursors {
    pub fn new() -> Self {
        Self { handle: HCURSOR::default(), hidden: false, read_at: None, last: None }
    }

    /// 모양이 바뀌었으면 준다
    pub fn changed(&mut self) -> Option<Cursor> {
        let _physical = physical();
        let mut info = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..Default::default() };
        // SAFETY: 크기를 적은 구조체에 받는다. 보안 데스크톱이 떠 있으면 실패하고, 그때는 앞의 모양을 둔다
        unsafe { GetCursorInfo(&mut info) }.ok()?;
        let hidden = hides(info.flags, info.hCursor.is_invalid());
        let same = hidden == self.hidden && info.hCursor == self.handle;
        if same && self.read_at.is_some_and(|t| t.elapsed() < REREAD) {
            return None;
        }
        (self.hidden, self.handle, self.read_at) = (hidden, info.hCursor, Some(Instant::now()));
        let now = if hidden { Cursor::default() } else { shape(info.hCursor).or_else(arrow)? };
        cursor_changed(&mut self.last, now)
    }
}

/// 프로그램이 포인터를 숨겼나. 터치로 쓰거나 마우스가 없어 Windows 가 그리지 않는 것은 숨긴 것이 아니다: 원격 마우스를 쓰는 사람은 봐야 한다
fn hides(flags: CURSORINFO_FLAGS, none: bool) -> bool {
    if flags == CURSOR_SHOWING {
        return none;
    }
    // SAFETY: 값 하나를 읽는다
    let mouse = unsafe { GetSystemMetrics(SM_MOUSEPRESENT) } != 0;
    flags != CURSOR_SUPPRESSED && mouse
}

fn arrow() -> Option<Cursor> {
    // SAFETY: Windows 가 가진 화살표라 닫지 않는다
    shape(unsafe { LoadCursorW(None, IDC_ARROW) }.ok()?)
}

/// 포인터 손잡이의 그림
pub fn shape(handle: HCURSOR) -> Option<Cursor> {
    if handle.is_invalid() {
        return None;
    }
    let mut info = ICONINFO::default();
    // SAFETY: 실패하면 거르고, 받은 그림 둘은 아래에서 지운다
    unsafe { GetIconInfo(HICON(handle.0), &mut info) }.ok()?;
    let mask = Bits::read(info.hbmMask);
    let color = (!info.hbmColor.is_invalid()).then(|| Bits::read(info.hbmColor)).flatten();
    // SAFETY: GetIconInfo 가 이 호출을 위해 새로 만든 그림들이다
    unsafe {
        let _ = DeleteObject(info.hbmMask.into());
        if !info.hbmColor.is_invalid() {
            let _ = DeleteObject(info.hbmColor.into());
        }
    }
    build(mask?, color, info.xHotspot, info.yHotspot)
}

/// 32비트로 읽은 그림 (0xAARRGGBB)
struct Bits {
    width: usize,
    height: usize,
    px: Vec<u32>,
}

impl Bits {
    fn read(bitmap: HBITMAP) -> Option<Self> {
        let mut b = BITMAP::default();
        // SAFETY: BITMAP 하나를 그 크기만큼 받는다
        if unsafe { GetObjectW(bitmap.into(), size_of::<BITMAP>() as i32, Some((&raw mut b).cast())) } == 0 {
            return None;
        }
        let (width, height) = (usize::try_from(b.bmWidth).ok()?, usize::try_from(b.bmHeight).ok()?);
        if width == 0 || height == 0 || width > 512 || height > 1024 {
            return None;
        }
        let mut px = vec![0u32; width * height];
        let mut header = BITMAPINFO {
            // 높이가 음수면 위에서 아래로 준다
            bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: b.bmWidth, biHeight: -b.bmHeight, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
            ..Default::default()
        };
        // SAFETY: 가로 × 세로 × 4바이트 자리를 주고, 32비트라 줄 맞춤 바이트가 없다. 빌린 DC 는 돌려준다
        let lines = unsafe {
            let dc = GetDC(None);
            let lines = GetDIBits(dc, bitmap, 0, height as u32, Some(px.as_mut_ptr().cast()), &mut header, DIB_RGB_COLORS);
            ReleaseDC(None, dc);
            lines
        };
        (lines as usize == height).then_some(Self { width, height, px })
    }
}

/// 화면을 뒤집어 보이는 점. 그림으로는 뒤집을 수 없어 검은 점에 흰 테두리를 둘러 어느 바탕에서나 보이게 한다
const INVERT: u32 = 0x0100_0000;

fn build(mask: Bits, color: Option<Bits>, hot_x: u32, hot_y: u32) -> Option<Cursor> {
    let (w, h, mut px) = match color {
        Some(c) => {
            let has_alpha = c.px.iter().any(|p| p >> 24 != 0);
            let px = c
                .px
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    let rgb = p & 0xff_ffff;
                    let clear = mask.px.get(i).is_some_and(|m| m & 0xff_ffff != 0);
                    match (has_alpha, clear) {
                        (true, _) => *p,
                        (false, false) => 0xff00_0000 | rgb,
                        (false, true) if rgb == 0 => 0,
                        (false, true) => INVERT,
                    }
                })
                .collect();
            (c.width, c.height, px)
        }
        // 흑백: 위 절반이 AND, 아래 절반이 XOR 다
        None => {
            let h = mask.height / 2;
            let (and, xor) = mask.px.split_at(mask.width * h);
            let on = |p: &u32| p & 0xff_ffff != 0;
            let px: Vec<u32> = and
                .iter()
                .zip(xor)
                .map(|(a, x)| match (on(a), on(x)) {
                    (false, false) => 0xff00_0000,
                    (false, true) => 0xffff_ffff,
                    (true, false) => 0,
                    (true, true) => INVERT,
                })
                .collect();
            (mask.width, h, px)
        }
    };
    if px.contains(&INVERT) {
        // 테두리가 그림 끝에 걸리면 잘린다. 글자 포인터는 가운데에 있어 자리가 남는다
        let old = px.clone();
        let inverted = |x: isize, y: isize| x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h && old[y as usize * w + x as usize] == INVERT;
        for (i, p) in px.iter_mut().enumerate() {
            let (x, y) = ((i % w) as isize, (i / w) as isize);
            if *p == INVERT {
                *p = 0xff00_0000;
            } else if *p >> 24 == 0 && (-1..=1).any(|dy| (-1..=1).any(|dx| inverted(x + dx, y + dy))) {
                *p = 0xffff_ffff;
            }
        }
    }
    let rgba = px.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, (p >> 24) as u8]).collect();
    Some(Cursor { width: w as u16, height: h as u16, hot_x: hot_x as u16, hot_y: hot_y as u16, rgba })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(width: usize, px: &[u32]) -> Bits {
        Bits { width, height: px.len() / width, px: px.to_vec() }
    }

    fn at(c: &Cursor, x: usize, y: usize) -> [u8; 4] {
        c.rgba[(y * c.width as usize + x) * 4..][..4].try_into().unwrap()
    }

    #[test]
    fn reads_every_kind_of_cursor() {
        const W: u32 = 0xff_ffff;
        // 흑백: 검정 · 흰색 · 투명 · 반전, 그리고 반전 옆의 투명은 흰 테두리가 된다
        let c = build(bits(5, &[0, 0, W, W, W, /* XOR */ 0, W, 0, W, 0]), None, 1, 0).unwrap();
        assert_eq!((c.width, c.height, c.hot_x), (5, 1, 1));
        assert_eq!([at(&c, 0, 0), at(&c, 1, 0), at(&c, 3, 0)], [[0, 0, 0, 255], [255; 4], [0, 0, 0, 255]]);
        assert_eq!([at(&c, 2, 0), at(&c, 4, 0)], [[255; 4], [255; 4]]);
        // 알파가 있는 색 포인터는 그대로
        let c = build(bits(2, &[0, 0]), Some(bits(2, &[0x8010_2030, 0])), 0, 0).unwrap();
        assert_eq!([at(&c, 0, 0), at(&c, 1, 0)], [[0x10, 0x20, 0x30, 0x80], [0; 4]]);
        // 알파가 없으면 마스크가 투명을 정한다
        let c = build(bits(3, &[0, W, W]), Some(bits(3, &[0x10_2030, 0, 0])), 0, 0).unwrap();
        assert_eq!([at(&c, 0, 0), at(&c, 1, 0)], [[0x10, 0x20, 0x30, 255], [0; 4]]);
    }

    #[test]
    fn reads_the_system_arrow_and_text_cursors() {
        for id in [IDC_ARROW, IDC_IBEAM, IDC_HAND, IDC_SIZEALL, IDC_WAIT] {
            // SAFETY: Windows 가 가진 포인터다
            let c = shape(unsafe { LoadCursorW(None, id) }.unwrap()).unwrap();
            assert_eq!(c.rgba.len(), c.width as usize * c.height as usize * 4);
            let seen = c.rgba.chunks(4).filter(|p| p[3] > 0).count();
            assert!(seen > 20 && seen < c.rgba.len() / 4, "{id:?} 에 보이는 점이 {seen}개");
            assert!(c.hot_x < c.width && c.hot_y < c.height);
        }
    }
}
