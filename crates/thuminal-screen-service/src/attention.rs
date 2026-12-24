//! Ctrl+Alt+Del 보내기 (`SendSAS`)와, 그것을 허용하는 Windows 정책.
//!
//! 정책은 "Disable or enable software Secure Attention Sequence" 다. 값의 뜻은 Windows 에 들어 있는 정책 정의
//! (`C:\Windows\PolicyDefinitions\WinLogon.admx`)에 있다: 0 없음, 1 서비스, 2 접근성 앱, 3 둘 다. 정하지 않으면 보안 데스크톱의
//! 접근성 앱만 보낼 수 있다 (Policy CSP `ADMX_WinLogon/SoftwareSASGeneration`).

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, FreeLibrary};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, REG_DWORD, RRF_RT_REG_DWORD, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW};
use windows::core::{BOOL, PCWSTR, s, w};

use crate::failed;

const KEY: PCWSTR = w!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System");
const NAME: PCWSTR = w!("SoftwareSASGeneration");
/// 서비스와 접근성 앱. 1(서비스만)로 하면 정하지 않았을 때 되던 화상 키보드의 Ctrl+Alt+Del 이 안 된다
const BOTH: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    /// 아무도 정하지 않았다. 서비스는 보내지 못한다
    Unset,
    /// 서비스도 보낼 수 있다
    Allowed,
    /// 누가(회사 정책 등) 서비스는 못 보내게 정해 두었다. 바꾸지 않는다
    Blocked,
}

pub fn policy() -> Policy {
    match read() {
        None => Policy::Unset,
        Some(1 | 3) => Policy::Allowed,
        Some(_) => Policy::Blocked,
    }
}

fn read() -> Option<u32> {
    let (mut value, mut size) = (0u32, size_of::<u32>() as u32);
    // SAFETY: DWORD 하나를 받는다
    let done = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, KEY, NAME, RRF_RT_REG_DWORD, None, Some((&raw mut value).cast()), Some(&mut size)) };
    // 읽지 못한 것은 정한 것으로 본다. 정하지 않은 줄 알고 덮어쓰면 안 된다
    if done.is_ok() { Some(value) } else if done == ERROR_FILE_NOT_FOUND { None } else { Some(0) }
}

/// 정하지 않은 때만 허용한다
pub fn allow() -> Result<(), String> {
    if policy() != Policy::Unset {
        return Ok(());
    }
    let both = BOTH;
    // SAFETY: DWORD 하나를 쓴다
    unsafe { RegSetKeyValueW(HKEY_LOCAL_MACHINE, KEY, NAME, REG_DWORD.0, Some((&raw const both).cast()), size_of::<u32>() as u32) }.ok().map_err(failed("Windows 정책을 바꾸지 못했다"))
}

/// 우리가 바꾼 것을 되돌린다. 그 뒤에 누가 다른 값으로 바꿨으면 그대로 둔다
pub fn restore() -> Result<(), String> {
    if read() != Some(BOTH) {
        return Ok(());
    }
    // SAFETY: 값 하나를 지운다
    unsafe { RegDeleteKeyValueW(HKEY_LOCAL_MACHINE, KEY, NAME) }.ok().map_err(failed("Windows 정책을 되돌리지 못했다"))
}

/// 이 컴퓨터 앞의 세션에 보낸다. 서비스만 부를 수 있다. Windows 가 보냈는지 알려 주지 않는다
pub fn send() -> Result<(), String> {
    if policy() != Policy::Allowed {
        return Err("Windows 정책이 Ctrl+Alt+Del 보내기를 막고 있어요".into());
    }
    // SAFETY: 시스템 폴더의 것만 읽고, 함수의 모양은 문서(sas.h)대로다. FALSE 는 사용자가 아니라 서비스가 부른다는 뜻이다
    unsafe {
        let sas = LoadLibraryExW(w!("sas.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).map_err(failed("sas.dll 을 읽지 못했다"))?;
        let found = GetProcAddress(sas, s!("SendSAS"));
        if let Some(f) = found {
            let send: unsafe extern "system" fn(BOOL) = std::mem::transmute(f);
            send(false.into());
        }
        let _ = FreeLibrary(sas);
        found.map(|_| ()).ok_or_else(|| "sas.dll 에 SendSAS 가 없다".into())
    }
}
