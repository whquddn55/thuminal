//! 입력 넣기 (`SendInput`).
//!
//! 키는 글자가 아니라 자판의 자리(스캔 코드)로 넣어 이 컴퓨터의 자판 배열과 입력기가 글자를 만든다. 한/영 · 한자만 가상 키로 넣는다:
//! 스캔 코드가 자판 종류마다 달라서 엉뚱한 키가 된다.

use std::time::{Duration, Instant};

use thuminal_screen_core::keys::{self, HANGUL, HANJA};
use thuminal_screen_core::{InputSink, Monitor, MouseButton, Result, ScreenError};
use tracing::debug;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, POINT};
use windows::Win32::Security::{GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenIntegrityLevel};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetSystemMetrics, GetWindowThreadProcessId, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_SWAPBUTTON, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WHEEL_DELTA, WindowFromPoint, XBUTTON1, XBUTTON2,
};

use crate::display::displays;
use crate::system::{follow_desktop, physical};

/// 모니터 자리를 다시 읽는 간격 (해상도를 바꾸면 자리가 바뀐다)
const REFRESH: Duration = Duration::from_secs(1);
/// 아무 데도 쓰지 않는 가상 키. Alt · Win 을 눌렀다 떼기만 하면 메뉴가 열리므로 사이에 끼운다
const NOTHING: VIRTUAL_KEY = VIRTUAL_KEY(0xe8);

pub struct WindowsInput {
    monitors: Vec<Monitor>,
    read_at: Instant,
    /// 누르고 있는 보조 키 (HID 0xe0~0xe7)
    modifiers: Vec<u16>,
    /// 1/120 칸이 되지 못하고 남은 휠
    wheel: (f32, f32),
    /// 이 프로세스의 권한 높이
    level: u32,
}

impl WindowsInput {
    pub fn new() -> Result<Self> {
        // SAFETY: 이 프로세스를 가리키는 가짜 손잡이라 닫지 않는다
        let level = level(unsafe { GetCurrentProcess() }).unwrap_or(0);
        Ok(Self { monitors: list()?, read_at: Instant::now(), modifiers: Vec::new(), wheel: (0.0, 0.0), level })
    }

    fn send(&self, inputs: &[INPUT]) -> Result<()> {
        // 잠금 화면이나 관리자 승인 창으로 넘어갔으면 따라간다. 옛 데스크톱에 넣은 것은 아무 데도 가지 않는다
        if !follow_desktop() {
            return Err(ScreenError::Unavailable("잠금 화면이나 관리자 승인 창은 원격으로 조작할 수 없어요".into()));
        }
        // SAFETY: 입력 배열과 하나의 크기를 넘긴다
        if unsafe { SendInput(inputs, size_of::<INPUT>() as i32) } as usize == inputs.len() {
            return Ok(());
        }
        Err(ScreenError::Unavailable(format!("Windows 가 입력을 받지 않았어요 ({})", windows::core::Error::from_thread().message())))
    }

    /// 권한이 더 높은 창에 넣은 입력은 Windows 가 말없이 버린다
    fn allowed(&self, window: HWND) -> Result<()> {
        let mut pid = 0;
        // SAFETY: 이미 닫힌 창이면 0 을 준다
        unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
        if pid == 0 {
            return Ok(());
        }
        // SAFETY: 연 손잡이는 바로 닫는다
        let theirs = unsafe {
            match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                Ok(p) => {
                    let l = level(p);
                    let _ = CloseHandle(p);
                    l
                }
                Err(_) => None,
            }
        };
        // 권한이 높은 프로세스는 읽는 것부터 막힌다
        if theirs.is_some_and(|l| l <= self.level) {
            return Ok(());
        }
        debug!(event = "screen_input_blocked", pid, level = ?theirs);
        Err(ScreenError::Unavailable("관리자 권한으로 실행한 창은 원격으로 조작할 수 없어요".into()))
    }

    /// 한/영 · 한자. 보조 키가 눌린 채면 다른 단축키가 되므로 잠깐 떼었다가 되돌린다. 뗄 때는 할 일이 없다
    fn toggle(&mut self, vk: VIRTUAL_KEY) -> Result<()> {
        // Alt · Win 은 다른 키 없이 떼면 메뉴가 열린다
        let guard = self.modifiers.iter().any(|m| matches!(m, 0xe2 | 0xe3 | 0xe6 | 0xe7));
        let mut inputs = Vec::new();
        let nothing = [virtual_key(NOTHING, true), virtual_key(NOTHING, false)];
        if guard {
            inputs.extend(nothing);
        }
        inputs.extend(self.modifiers.iter().filter_map(|m| scan(*m, false)));
        inputs.extend([virtual_key(vk, true), virtual_key(vk, false)]);
        inputs.extend(self.modifiers.iter().filter_map(|m| scan(*m, true)));
        if guard {
            inputs.extend(nothing);
        }
        self.send(&inputs)
    }
}

fn list() -> Result<Vec<Monitor>> {
    Ok(displays()?.into_iter().map(|d| d.monitor).collect())
}

/// 프로세스의 권한 높이 (무결성 수준). 보통 앱은 0x2000, 관리자는 0x3000 이다
fn level(process: HANDLE) -> Option<u32> {
    let mut token = HANDLE::default();
    // SAFETY: 연 토큰은 닫는다. 받을 자리는 SID 가 들 만큼 넉넉하고 8바이트로 맞춰 있다. SID 는 그 자리 안을 가리킨다
    unsafe {
        OpenProcessToken(process, TOKEN_QUERY, &mut token).ok()?;
        let mut buffer = [0u64; 16];
        let mut used = 0;
        let read = GetTokenInformation(token, TokenIntegrityLevel, Some(buffer.as_mut_ptr().cast()), size_of_val(&buffer) as u32, &mut used);
        let _ = CloseHandle(token);
        read.ok()?;
        let sid = (*buffer.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        let count = *GetSidSubAuthorityCount(sid);
        (count > 0).then(|| *GetSidSubAuthority(sid, u32::from(count) - 1))
    }
}

fn keyboard(vk: VIRTUAL_KEY, scan: u16, flags: KEYBD_EVENT_FLAGS, down: bool) -> INPUT {
    let flags = if down { flags } else { flags | KEYEVENTF_KEYUP };
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: scan, dwFlags: flags, ..Default::default() } } }
}

fn virtual_key(vk: VIRTUAL_KEY, down: bool) -> INPUT {
    // SAFETY: 번호를 바꾸기만 한다
    let scan = unsafe { MapVirtualKeyW(u32::from(vk.0), MAPVK_VK_TO_VSC) } as u16;
    keyboard(vk, scan, KEYBD_EVENT_FLAGS(0), down)
}

fn scan(hid: u16, down: bool) -> Option<INPUT> {
    // Pause 는 스캔 코드가 여섯 바이트짜리라 하나로 넣을 수 없다
    if hid == 0x48 {
        return Some(keyboard(VK_PAUSE, 0x45, KEYBD_EVENT_FLAGS(0), down));
    }
    let code = scan_code(hid)?;
    let extended = if code & 0xe000 != 0 { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) };
    Some(keyboard(VIRTUAL_KEY(0), code & 0xff, KEYEVENTF_SCANCODE | extended, down))
}

/// HID 번호 → PC 자판의 스캔 코드(Set 1). 0xe0 이 앞에 붙는 확장 키는 0xe000 을 더해 준다
pub fn scan_code(hid: u16) -> Option<u16> {
    Some(match hid {
        0x46 => 0xe037, // PrintScreen
        0x49 => 0xe052, // Insert
        0x4a => 0xe047, // Home
        0x4b => 0xe049, // PageUp
        0x4c => 0xe053, // Delete
        0x4d => 0xe04f, // End
        0x4e => 0xe051, // PageDown
        0x4f => 0xe04d, // →
        0x50 => 0xe04b, // ←
        0x51 => 0xe050, // ↓
        0x52 => 0xe048, // ↑
        0x54 => 0xe035, // 숫자판 /
        0x58 => 0xe01c, // 숫자판 Enter
        0x65 => 0xe05d, // 메뉴
        0x67 => 0x59,   // 숫자판 =
        0x68..=0x72 => hid - 0x68 + 0x64, // F13~F23
        0x73 => 0x76,   // F24
        0x7f => 0xe020, // 소리 끄기
        0x80 => 0xe030, // 소리 크게
        0x81 => 0xe02e, // 소리 작게
        0x85 => 0x7e,   // 숫자판 ,
        0x87 => 0x73,   // ろ
        0x88 => 0x70,   // かな
        0x89 => 0x7d,   // ¥
        0x8a => 0x79,   // 変換
        0x8b => 0x7b,   // 無変換
        0xe3 => 0xe05b, // 왼쪽 Win
        0xe4 => 0xe01d, // 오른쪽 Ctrl
        0xe6 => 0xe038, // 오른쪽 Alt
        0xe7 => 0xe05c, // 오른쪽 Win
        0x48 | HANGUL | HANJA => return None,
        // 나머지는 Linux 입력 번호와 스캔 코드가 같다 (둘 다 PC/XT 자판의 번호다)
        _ => keys::by_hid(hid).map(|k| k.evdev).filter(|c| *c <= 0x58)?,
    })
}

fn mouse(flags: MOUSE_EVENT_FLAGS, data: u32, dx: i32, dy: i32) -> INPUT {
    INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: data, dwFlags: flags, ..Default::default() } } }
}

/// 가상 화면 안 `offset` 번째 픽셀을 가리키는 절대 좌표. Windows 는 `좌표 × 크기 / 65536` 의 소수점 아래를 버린다. 픽셀 가운데를 줘서 한 칸 밀리지 않게 한다
fn absolute(offset: i32, size: i32) -> i32 {
    ((i64::from(offset) * 65536 + 32768) / i64::from(size.max(1))) as i32
}

impl InputSink for WindowsInput {
    fn move_to(&mut self, monitor: u32, x: f32, y: f32) -> Result<()> {
        if self.read_at.elapsed() > REFRESH || !self.monitors.iter().any(|m| m.id == monitor) {
            self.read_at = Instant::now();
            self.monitors = list()?;
        }
        let m = self.monitors.iter().find(|m| m.id == monitor).ok_or_else(|| ScreenError::Unavailable("그 모니터를 찾지 못했어요".into()))?;
        let place = |start: i32, size: u32, f: f32| (start + (f * size as f32) as i32).min(start + size as i32 - 1);
        let (px, py) = (place(m.x, m.width, x), place(m.y, m.height, y));
        let _physical = physical();
        // SAFETY: 값들을 읽는다
        let (left, top, width, height) = unsafe { (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN), GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN)) };
        self.send(&[mouse(MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK, 0, absolute(px - left, width), absolute(py - top, height))])
    }

    fn button(&mut self, button: MouseButton, down: bool) -> Result<()> {
        // 왼손잡이 설정이면 Windows 가 두 단추를 바꿔 읽는다. 보는 쪽은 이미 뜻(고르기 · 메뉴)을 보냈으므로 미리 바꿔 둔다
        // SAFETY: 값 하나를 읽는다
        let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
        let button = match button {
            MouseButton::Left if swapped => MouseButton::Right,
            MouseButton::Right if swapped => MouseButton::Left,
            b => b,
        };
        let (press, release, data) = match button {
            MouseButton::Left => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, 0),
            MouseButton::Right => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, 0),
            MouseButton::Middle => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, 0),
            MouseButton::Back => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, XBUTTON1),
            MouseButton::Forward => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, XBUTTON2),
        };
        self.send(&[mouse(if down { press } else { release }, u32::from(data), 0, 0)])?;
        if down {
            let _physical = physical();
            let mut at = POINT::default();
            // SAFETY: 지역 변수에 받는다
            let under = unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut at).map(|()| WindowFromPoint(at)) };
            self.allowed(under.unwrap_or_default())?;
        }
        Ok(())
    }

    /// 한 칸이 120 이라 잔 휠(터치패드)도 그대로 들어간다. 남은 것은 다음에 더한다
    fn wheel(&mut self, dx: f32, dy: f32) -> Result<()> {
        self.wheel.0 += dx * WHEEL_DELTA as f32;
        self.wheel.1 += dy * WHEEL_DELTA as f32;
        let (nx, ny) = (self.wheel.0.trunc(), self.wheel.1.trunc());
        self.wheel.0 -= nx;
        self.wheel.1 -= ny;
        let mut inputs = Vec::new();
        if ny != 0.0 {
            // Windows 의 세로 휠은 위가 양수다
            inputs.push(mouse(MOUSEEVENTF_WHEEL, (-ny as i32) as u32, 0, 0));
        }
        if nx != 0.0 {
            inputs.push(mouse(MOUSEEVENTF_HWHEEL, (nx as i32) as u32, 0, 0));
        }
        if inputs.is_empty() { Ok(()) } else { self.send(&inputs) }
    }

    /// 글자 하나를 `VK_PACKET` 으로 넣는다. 입력기를 거치지 않고 `WM_CHAR` 로 온다
    fn text(&mut self, text: &str) -> Result<()> {
        let mut inputs = Vec::new();
        for c in text.chars() {
            match c {
                '\n' | '\t' => {
                    let vk = if c == '\n' { VK_RETURN } else { VK_TAB };
                    inputs.extend([virtual_key(vk, true), virtual_key(vk, false)]);
                }
                c if c.is_control() => {}
                c => {
                    let units = c.encode_utf16(&mut [0; 2]).to_vec();
                    inputs.extend(units.iter().map(|u| keyboard(VIRTUAL_KEY(0), *u, KEYEVENTF_UNICODE, true)));
                    inputs.extend(units.iter().map(|u| keyboard(VIRTUAL_KEY(0), *u, KEYEVENTF_UNICODE, false)));
                }
            }
        }
        if inputs.is_empty() {
            return Ok(());
        }
        self.send(&inputs)?;
        // SAFETY: 지금 앞에 있는 창을 묻는다. 없으면 빈 손잡이다
        self.allowed(unsafe { GetForegroundWindow() })
    }

    fn key(&mut self, hid: u16, down: bool) -> Result<()> {
        match hid {
            HANGUL | HANJA if !down => return Ok(()),
            HANGUL => self.toggle(VK_HANGUL)?,
            HANJA => self.toggle(VK_HANJA)?,
            _ => {
                let Some(input) = scan(hid, down) else { return Ok(()) };
                if (0xe0..=0xe7).contains(&hid) {
                    self.modifiers.retain(|m| *m != hid);
                    if down {
                        self.modifiers.push(hid);
                    }
                }
                self.send(&[input])?;
            }
        }
        if down {
            // SAFETY: 지금 앞에 있는 창을 묻는다. 없으면 빈 손잡이다
            self.allowed(unsafe { GetForegroundWindow() })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_has_its_own_scan_code() {
        let mut seen = std::collections::HashMap::new();
        for k in keys::KEYS {
            let Some(code) = scan_code(k.hid) else {
                assert!([0x48, HANGUL, HANJA].contains(&k.hid), "{} 에 스캔 코드가 없다", k.code);
                continue;
            };
            assert_eq!(seen.insert(code, k.code), None, "{} 의 {code:#x}", k.code);
        }
        let of = |code: &str| scan_code(keys::by_code(code).unwrap().hid).unwrap();
        assert_eq!([of("KeyA"), of("Escape"), of("F11"), of("F13"), of("F23")], [0x1e, 0x01, 0x57, 0x64, 0x6e]);
        assert_eq!([of("ArrowUp"), of("Numpad8"), of("ControlRight"), of("ControlLeft")], [0xe048, 0x48, 0xe01d, 0x1d]);
    }

    #[test]
    fn absolute_positions_land_on_the_same_pixel() {
        for size in [640, 1024, 1920, 3840, 5760, 11_520] {
            for p in (0..size).step_by(7).chain([size - 1]) {
                assert_eq!(i64::from(absolute(p, size)) * i64::from(size) / 65536, i64::from(p), "{p}/{size}");
            }
        }
    }

    #[test]
    fn knows_its_own_level() {
        // SAFETY: 닫지 않아도 되는 이 프로세스의 가짜 핸들이다
        let me = level(unsafe { GetCurrentProcess() }).unwrap();
        assert!((0x1000..=0x4000).contains(&me), "{me:#x}");
    }
}
