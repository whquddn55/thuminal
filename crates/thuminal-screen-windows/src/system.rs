//! 여러 곳에서 쓰는 Windows 살림: 오류 바꾸기, 배율, COM, 데스크톱, 알림 개체.

use std::cell::Cell;
use std::sync::OnceLock;
use std::time::Duration;

use thuminal_screen_core::ScreenError;
use windows::Win32::Foundation::{CloseHandle, GENERIC_ALL, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Com::CoIncrementMTAUsage;
use windows::Win32::System::RemoteDesktop::{WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK, WTSFreeMemory, WTSINFOEXW, WTSQuerySessionInformationW, WTSSessionInfoEx};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_ACCESS_FLAGS, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, GetThreadDesktop, GetUserObjectInformationW, HDESK, OpenInputDesktop, SetThreadDesktop, UOI_NAME,
};
use windows::Win32::System::Threading::{CreateEventW, GetCurrentThreadId, SetEvent, WaitForSingleObject};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext};
use windows::core::PWSTR;

/// 무엇을 하다 난 오류인지 붙인다
pub fn failed(what: &'static str) -> impl Fn(windows::core::Error) -> ScreenError {
    move |e| ScreenError::Other(format!("{what}: {e}"))
}

/// 이 값이 사는 동안 이 스레드의 좌표가 실제 픽셀이다
pub struct Physical(DPI_AWARENESS_CONTEXT);

pub fn physical() -> Physical {
    // SAFETY: 이 스레드의 설정만 바꾸고, 버릴 때 되돌린다
    Physical(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
}

impl Drop for Physical {
    fn drop(&mut self) {
        // SAFETY: 위에서 받은 앞선 값을 그대로 돌려준다
        unsafe { SetThreadDpiAwarenessContext(self.0) };
    }
}

/// 이 프로세스에서 COM · WinRT 를 쓸 수 있게 한다. 스레드마다 준비하지 않아도 된다
pub fn com() {
    static MTA: OnceLock<()> = OnceLock::new();
    MTA.get_or_init(|| {
        // SAFETY: 인자가 없다. 되돌리지 않고 프로세스가 끝날 때까지 둔다
        if let Err(e) = unsafe { CoIncrementMTAUsage() } {
            tracing::warn!(event = "com_failed", error = %e);
        }
    });
}

/// 보통 쓰는 데스크톱. 잠금 화면과 관리자 승인 창은 `Winlogon` 에 있다
pub const USUAL_DESKTOP: &str = "Default";

thread_local! {
    /// 이 스레드를 옮겨 놓은 데스크톱. 쓰는 동안 닫을 수 없어, 다음 것으로 옮긴 뒤에 닫는다
    static MOVED: Cell<Option<HDESK>> = const { Cell::new(None) };
}

/// 지금 입력을 받는 데스크톱의 이름. 볼 권한이 없으면(잠금 화면, 관리자 승인 창) `None`
pub fn input_desktop() -> Option<String> {
    // SAFETY: 연 손잡이는 바로 닫는다
    unsafe {
        let desktop = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS).ok()?;
        let name = desktop_name(desktop);
        let _ = CloseDesktop(desktop);
        Some(name)
    }
}

/// 이 스레드를 지금 입력을 받는 데스크톱으로 옮긴다. 잠금 화면이나 관리자 승인 창이 떠 있고 볼 권한이 없으면 거짓이다.
/// SYSTEM 서비스가 띄운 도우미라면 잠금 화면(Winlogon 데스크톱)으로도 따라간다
pub fn follow_desktop() -> bool {
    // SAFETY: 연 손잡이는 옮기지 않으면 닫는다. 옮긴 뒤에는 이 스레드가 쓰므로 다음에 옮길 때까지 둔다
    unsafe {
        let Ok(desktop) = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_ACCESS_FLAGS(GENERIC_ALL.0)) else { return false };
        let (now, next) = (GetThreadDesktop(GetCurrentThreadId()).map(|d| desktop_name(d)).unwrap_or_default(), desktop_name(desktop));
        if now == next {
            let _ = CloseDesktop(desktop);
            return true;
        }
        if let Err(e) = SetThreadDesktop(desktop) {
            // 이 스레드가 창이나 훅을 가졌으면 옮기지 못한다
            tracing::warn!(event = "screen_desktop_stuck", now, next, error = %e);
            let _ = CloseDesktop(desktop);
            return false;
        }
        tracing::debug!(event = "screen_desktop", now, next);
        if let Some(old) = MOVED.replace(Some(desktop)) {
            let _ = CloseDesktop(old);
        }
        true
    }
}

/// # Safety
/// 살아 있는 데스크톱 손잡이여야 한다
unsafe fn desktop_name(desktop: HDESK) -> String {
    let mut name = [0u16; 128];
    // SAFETY: 크기를 함께 넘긴다
    match unsafe { GetUserObjectInformationW(HANDLE(desktop.0), UOI_NAME, Some(name.as_mut_ptr().cast()), size_of_val(&name) as u32, None) } {
        Ok(()) => text(&name),
        Err(_) => String::new(),
    }
}

/// 볼 수 없는 데스크톱이 떠 있을 때 상대에게 보일 까닭
pub fn hidden() -> ScreenError {
    let what = if locked() { "잠금 화면이라" } else { "관리자 승인 창이 떠 있어" };
    ScreenError::Waiting(format!("{what} 볼 수 없어요. 그 컴퓨터의 설정 → 원격 접속에서 켤 수 있어요"))
}

/// 이 세션이 잠겼나
fn locked() -> bool {
    let (mut info, mut size) = (PWSTR::null(), 0);
    // SAFETY: Windows 가 WTSINFOEXW 로 채운 것을 읽고 놓는다
    unsafe {
        if WTSQuerySessionInformationW(None, WTS_CURRENT_SESSION, WTSSessionInfoEx, &mut info, &mut size).is_err() {
            return false;
        }
        let found = info.0.cast::<WTSINFOEXW>();
        let locked = size as usize >= size_of::<WTSINFOEXW>() && (*found).Level == 1 && (*found).Data.WTSInfoExLevel1.SessionFlags == WTS_SESSIONSTATE_LOCK as i32;
        WTSFreeMemory(info.0.cast());
        locked
    }
}

/// 저절로 꺼지는 알림 개체 (Win32 event)
pub struct Signal(HANDLE);

// SAFETY: 커널 개체의 손잡이라 어느 스레드에서 써도 된다
unsafe impl Send for Signal {}
unsafe impl Sync for Signal {}

impl Signal {
    pub fn new() -> windows::core::Result<Self> {
        // SAFETY: 이름 없는 개체를 새로 만든다
        unsafe { CreateEventW(None, false, false, None) }.map(Self)
    }

    pub fn set(&self) {
        // SAFETY: 살아 있는 손잡이다
        let _ = unsafe { SetEvent(self.0) };
    }

    /// 켜졌으면 참
    pub fn wait(&self, timeout: Duration) -> bool {
        // SAFETY: 살아 있는 손잡이다
        unsafe { WaitForSingleObject(self.0, timeout.as_millis().min(60_000) as u32) == WAIT_OBJECT_0 }
    }

    pub fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for Signal {
    fn drop(&mut self) {
        // SAFETY: 이 값이 가진 손잡이다
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// 0 에서 끝나는 UTF-16 글
pub fn text(wide: &[u16]) -> String {
    let end = wide.iter().position(|c| *c == 0).unwrap_or(wide.len());
    String::from_utf16_lossy(&wide[..end])
}
