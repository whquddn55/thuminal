//! 열어 둔 클립보드. 한 번에 한 프로그램만 열 수 있어 짧게 쥐고, 버리면 닫힌다.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use thuminal_clipboard::{ClipboardError, Result};
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows::core::{PCWSTR, w};

/// 다른 프로그램이 쥐고 있으면 이만큼 다시 해 본다. 복사할 때마다 Windows 의 기록(Win+V)과 클립보드 관리 프로그램이 연다
pub const BUSY: Duration = Duration::from_secs(2);
pub const RETRY: Duration = Duration::from_millis(15);

/// 한 형식에서 읽는 가장 큰 크기
const MAX: usize = 1 << 30;

/// 이름으로 등록하는 형식
pub struct Names {
    pub html: u32,
    pub png: u32,
    /// 브라우저 몇몇이 쓰는 이름
    pub image_png: u32,
    /// 탐색기가 붙여 넣을 때 옮길지 복사할지
    pub effect: u32,
    /// 있기만 하면 비밀이다
    pub hidden: [u32; 2],
    /// 값이 0 이면 비밀이다
    pub history: u32,
    pub cloud: u32,
}

pub fn names() -> &'static Names {
    static NAMES: OnceLock<Names> = OnceLock::new();
    // SAFETY: 끝에 NUL 이 있는 고정 문자열이다
    let name = |s: PCWSTR| unsafe { RegisterClipboardFormatW(s) };
    NAMES.get_or_init(|| Names {
        html: name(w!("HTML Format")),
        png: name(w!("PNG")),
        image_png: name(w!("image/png")),
        effect: name(w!("Preferred DropEffect")),
        hidden: [name(w!("ExcludeClipboardContentFromMonitorProcessing")), name(w!("Clipboard Viewer Ignore"))],
        history: name(w!("CanIncludeInClipboardHistory")),
        cloud: name(w!("CanUploadToCloudClipboard")),
    })
}

/// 클립보드가 바뀔 때마다 커지는 수
pub fn sequence() -> u32 {
    // SAFETY: 인자가 없다
    unsafe { GetClipboardSequenceNumber() }
}

/// 지금 내용을 넣은 창. 창 없이 넣었거나 그 창이 닫혔으면 없다
pub fn owner() -> Option<HWND> {
    // SAFETY: 인자가 없다
    unsafe { GetClipboardOwner() }.ok()
}

/// 화면이 잠겨 있으면 Windows 가 누구에게도 열어 주지 않는다. 다른 프로그램이 쥔 때와 오류 번호(5)가 같아 가르지 못한다
pub fn busy() -> ClipboardError {
    ClipboardError::Busy("화면이 잠겨 있거나 다른 프로그램이 클립보드를 쥐고 있어요".into())
}

pub struct Open(());

impl Open {
    /// 다른 프로그램이 쥐고 있으면 None. 바꾸려면 새 주인이 될 이 스레드의 창을 준다
    pub fn now(window: Option<HWND>) -> Option<Self> {
        // SAFETY: 창은 부르는 쪽의 것이고, 닫는 것은 Drop 이 한다
        unsafe { OpenClipboard(window) }.is_ok().then_some(Self(()))
    }

    pub fn wait() -> Result<Self> {
        let start = Instant::now();
        loop {
            if let Some(open) = Self::now(None) {
                return Ok(open);
            }
            if start.elapsed() > BUSY {
                return Err(busy());
            }
            std::thread::sleep(RETRY);
        }
    }

    /// 넣은 차례대로 온다. Windows 가 대신 바꿔 줄 수 있는 형식은 그 뒤에 온다
    pub fn formats(&self) -> Vec<u32> {
        let mut all = Vec::new();
        // SAFETY: 클립보드를 열어 두었다. 0 에서 시작해 0 이 오면 끝이다
        let next = |f| unsafe { EnumClipboardFormats(f) };
        let mut f = next(0);
        while f != 0 {
            all.push(f);
            f = next(f);
        }
        all
    }

    /// 전역 메모리로 오는 형식의 내용. 복사한 프로그램이 이때 만들어 주기도 해서 오래 걸릴 수 있다
    pub fn get(&self, format: u32) -> Option<Vec<u8>> {
        // SAFETY: 클립보드를 열어 두었다. 받은 메모리는 클립보드의 것이라 닫기 전에 베끼고, 잠근 동안 크기만큼만 읽는다.
        // 전역 메모리가 아니면 크기가 0 이거나 잠기지 않는다
        unsafe {
            let h = HGLOBAL(GetClipboardData(format).ok()?.0);
            let size = GlobalSize(h);
            if size == 0 || size > MAX {
                return None;
            }
            let at = GlobalLock(h);
            if at.is_null() {
                return None;
            }
            let bytes = std::slice::from_raw_parts(at.cast::<u8>(), size).to_vec();
            let _ = GlobalUnlock(h);
            Some(bytes)
        }
    }

    /// 비우고 이 창이 주인이 된다
    pub fn clear(&self) -> Result<()> {
        // SAFETY: 클립보드를 열어 두었다
        unsafe { EmptyClipboard() }.map_err(ClipboardError::other)
    }

    pub fn set(&self, format: u32, bytes: &[u8]) -> Result<()> {
        // SAFETY: 새로 잡은 메모리에 그 크기만큼 쓴다. 넣고 나면 클립보드의 것이고, 넣지 못했을 때만 우리가 푼다
        unsafe {
            let h = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)).map_err(ClipboardError::other)?;
            let at = GlobalLock(h);
            let done = if at.is_null() {
                Err(ClipboardError::Failed("메모리가 모자라요".into()))
            } else {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), at.cast::<u8>(), bytes.len());
                let _ = GlobalUnlock(h);
                SetClipboardData(format, Some(HANDLE(h.0))).map(drop).map_err(ClipboardError::other)
            };
            if done.is_err() {
                let _ = GlobalFree(Some(h));
            }
            done
        }
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: 이 스레드가 연 것을 닫는다
        let _ = unsafe { CloseClipboard() };
    }
}
