//! 누구인지 (토큰 · SID)와, 잠깐 그 사용자가 되기.

use std::ffi::c_void;
use std::marker::PhantomData;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::path::PathBuf;

use windows::Win32::Foundation::{HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{ConvertSidToStringSidW, GetSecurityInfo, SE_KERNEL_OBJECT};
use windows::Win32::Security::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Pipes::{GetNamedPipeServerProcessId, ImpersonateNamedPipeClient};
use windows::Win32::System::RemoteDesktop::WTSQueryUserToken;
use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentThread, OpenProcess, OpenProcessToken, OpenThreadToken, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::Shell::{KF_FLAG_DEFAULT, SHGetKnownFolderPath};
use windows::core::{GUID, PWSTR};

use crate::failed;

pub fn raw(h: &OwnedHandle) -> HANDLE {
    HANDLE(h.as_raw_handle())
}

/// # Safety
/// 막 만들어 주인이 없는 손잡이여야 한다
pub unsafe fn own(h: HANDLE) -> OwnedHandle {
    // SAFETY: 부르는 쪽이 지킨다
    unsafe { OwnedHandle::from_raw_handle(h.0) }
}

/// 계정 하나. 글로 비교한다 (`S-1-5-18`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sid(String);

impl Sid {
    /// # Safety
    /// `sid` 는 부르는 동안 살아 있는 SID 여야 한다
    pub unsafe fn read(sid: PSID) -> Result<Self, String> {
        let mut text = PWSTR::null();
        // SAFETY: 받은 글은 옮겨 적은 뒤 놓는다
        unsafe {
            ConvertSidToStringSidW(sid, &mut text).map_err(failed("계정을 읽지 못했다"))?;
            let read = text.to_string();
            LocalFree(Some(HLOCAL(text.0.cast())));
            read.map(Self).map_err(|e| e.to_string())
        }
    }

    pub fn is_system(&self) -> bool {
        self.0 == "S-1-5-18"
    }

    /// 이 계정들은 이미 이 컴퓨터를 마음대로 할 수 있다: SYSTEM, 관리자들, TrustedInstaller
    pub fn is_administrative(&self) -> bool {
        self.is_system() || self.0 == "S-1-5-32-544" || self.0 == "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"
    }
}

impl std::fmt::Display for Sid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// 어떤 프로세스 · 스레드가 누구의 권한으로 도는지
#[derive(Debug)]
pub struct Token(OwnedHandle);

impl Token {
    pub fn of_this_process() -> Result<Self, String> {
        // SAFETY: 이 프로세스를 가리키는 가짜 손잡이라 닫지 않는다
        unsafe { Self::of_process(GetCurrentProcess()) }
    }

    /// # Safety
    /// 살아 있는 프로세스 손잡이여야 한다
    unsafe fn of_process(process: HANDLE) -> Result<Self, String> {
        let mut h = HANDLE::default();
        // SAFETY: 받은 손잡이는 바로 주인이 생긴다
        unsafe {
            OpenProcessToken(process, TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY, &mut h).or_else(|_| OpenProcessToken(process, TOKEN_QUERY, &mut h)).map_err(failed("프로세스의 계정을 읽지 못했다"))?;
            Ok(Self(own(h)))
        }
    }

    /// 그 세션에 로그인한 사용자. SYSTEM 만 부를 수 있다. 관리자로 로그인했어도 낮춘(승인 전) 권한의 것이다
    pub fn of_session(session: u32) -> Result<Self, String> {
        let mut h = HANDLE::default();
        // SAFETY: 받은 손잡이는 바로 주인이 생긴다
        unsafe {
            WTSQueryUserToken(session, &mut h).map_err(failed("그 세션에 로그인한 사용자가 없다"))?;
            Ok(Self(own(h)))
        }
    }

    /// 이 파이프에 붙은 상대. 무엇이든 하나 읽은 뒤에 부른다
    pub fn of_pipe_client(pipe: RawHandle) -> Result<Self, String> {
        // SAFETY: 이 스레드만 잠깐 상대가 되고 곧바로 돌아온다. `As` 가 되돌리지 못하면 프로세스를 끝낸다
        unsafe {
            ImpersonateNamedPipeClient(HANDLE(pipe)).map_err(failed("붙은 상대를 알 수 없다"))?;
            let _back = As(PhantomData);
            let mut h = HANDLE::default();
            OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, true, &mut h).map_err(failed("붙은 상대를 알 수 없다"))?;
            Ok(Self(own(h)))
        }
    }

    /// 이 파이프를 낸 프로세스의 것
    pub fn of_pipe_server(pipe: RawHandle) -> Result<Self, String> {
        let mut pid = 0;
        // SAFETY: 살아 있는 파이프다. 연 프로세스 손잡이는 주인이 생긴다
        unsafe {
            GetNamedPipeServerProcessId(HANDLE(pipe), &mut pid).map_err(failed("파이프를 낸 프로세스를 알 수 없다"))?;
            let process = own(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).map_err(failed("파이프를 낸 프로세스를 열지 못했다"))?);
            Self::of_process(raw(&process))
        }
    }

    pub fn raw(&self) -> HANDLE {
        raw(&self.0)
    }

    pub fn user(&self) -> Result<Sid, String> {
        let info = self.info(TokenUser)?;
        // SAFETY: Windows 가 TOKEN_USER 로 채웠고, 안의 SID 는 같은 메모리에 있다
        unsafe { Sid::read((*info.as_ptr().cast::<TOKEN_USER>()).User.Sid) }
    }

    pub fn session(&self) -> Result<u32, String> {
        self.number(TokenSessionId)
    }

    /// 관리자 승인을 받은 권한인가
    pub fn is_elevated(&self) -> bool {
        self.number(TokenElevation).is_ok_and(|n| n != 0)
    }

    /// u32 하나로 답하는 것. `TokenElevation` 은 크기가 꼭 맞지 않으면 실패한다
    fn number(&self, what: TOKEN_INFORMATION_CLASS) -> Result<u32, String> {
        let (mut out, mut need) = (0u32, 0);
        // SAFETY: 지역 변수에 그 크기만큼 받는다
        unsafe { GetTokenInformation(self.raw(), what, Some((&raw mut out).cast()), size_of::<u32>() as u32, &mut need) }.map_err(failed("계정을 읽지 못했다"))?;
        Ok(out)
    }

    /// 크기가 정해지지 않은 것. 8바이트로 맞춘 메모리에 받는다
    fn info(&self, what: TOKEN_INFORMATION_CLASS) -> Result<Vec<u64>, String> {
        let mut need = 0;
        // SAFETY: 크기를 먼저 묻고 그만큼 준비해 받는다
        unsafe {
            let _ = GetTokenInformation(self.raw(), what, None, 0, &mut need);
            let mut out = vec![0u64; (need as usize).div_ceil(8)];
            GetTokenInformation(self.raw(), what, Some(out.as_mut_ptr().cast::<c_void>()), need, &mut need).map_err(failed("계정을 읽지 못했다"))?;
            Ok(out)
        }
    }

    /// 이 사용자의 폴더. 이 사용자가 정한 자리라 믿을 곳이 아니다
    pub fn folder(&self, which: &GUID) -> Option<PathBuf> {
        folder(which, Some(self.raw()))
    }

    /// 돌려준 값이 사는 동안 이 스레드가 하는 일은 이 사용자의 권한으로 한다
    pub fn become_user(&self) -> Result<As, String> {
        // SAFETY: 살아 있는 토큰이다
        unsafe { ImpersonateLoggedOnUser(self.raw()) }.map_err(failed("사용자의 권한으로 바꾸지 못했다"))?;
        Ok(As(PhantomData))
    }
}

/// 알려진 폴더. 환경 변수는 사용자가 바꿀 수 있어 보지 않는다
pub fn folder(which: &GUID, of: Option<HANDLE>) -> Option<PathBuf> {
    // SAFETY: 받은 글은 옮겨 적은 뒤 놓는다
    unsafe {
        let text = SHGetKnownFolderPath(which, KF_FLAG_DEFAULT, of).ok()?;
        let path = text.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(text.0.cast()));
        path
    }
}

/// 이 스레드가 다른 사용자로 있는 동안 산다. 다른 스레드로 옮길 수 없다
#[must_use]
pub struct As(PhantomData<*const ()>);

impl Drop for As {
    fn drop(&mut self) {
        // SAFETY: 이 스레드의 설정만 되돌린다
        if unsafe { RevertToSelf() }.is_err() {
            // 엉뚱한 권한으로 계속 돌면 안 된다
            std::process::abort();
        }
    }
}

/// 파이프 같은 커널 개체의 주인
pub fn owner(object: RawHandle) -> Result<Sid, String> {
    let (mut owner, mut all) = (PSID::default(), PSECURITY_DESCRIPTOR::default());
    // SAFETY: `owner` 는 `all` 안을 가리킨다. 옮겨 적은 뒤에 놓는다
    unsafe {
        GetSecurityInfo(HANDLE(object), SE_KERNEL_OBJECT, OWNER_SECURITY_INFORMATION, Some(&mut owner), None, None, None, Some(&mut all)).ok().map_err(failed("파이프의 주인을 읽지 못했다"))?;
        let sid = Sid::read(owner);
        LocalFree(Some(HLOCAL(all.0)));
        sid
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_who_runs_this() {
        let me = Token::of_this_process().unwrap();
        let sid = me.user().unwrap();
        assert!(sid.to_string().starts_with("S-1-5-21-"), "{sid}");
        assert!(!sid.is_administrative(), "관리자 그룹에 든 사용자와 관리자 그룹은 다르다");
        assert!(me.session().unwrap() > 0);
        assert!(me.number(TokenElevation).is_ok());
        assert!(me.is_elevated() || std::env::var_os("CI").is_none(), "CI 는 관리자다");
    }

    #[test]
    fn becomes_a_user_and_comes_back() {
        let user = |t: Result<Token, String>| t.unwrap().user().unwrap();
        let thread = || {
            let mut h = HANDLE::default();
            // SAFETY: 받은 손잡이는 바로 주인이 생긴다
            unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, true, &mut h).ok().map(|_| Token(own(h))) }
        };
        assert!(thread().is_none());
        let me = Token::of_this_process().unwrap();
        let acting = me.become_user().unwrap();
        assert_eq!(user(Ok(thread().unwrap())), me.user().unwrap());
        drop(acting);
        assert!(thread().is_none(), "되돌아왔다");
    }
}
