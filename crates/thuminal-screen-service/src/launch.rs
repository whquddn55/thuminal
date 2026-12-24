//! 정해 준 토큰으로 프로세스 띄우기.
//!
//! 인자는 코드에 적힌 것뿐이다. 데몬이나 상대가 준 글을 넣지 않는다. 물려줄 손잡이도 목록으로 정한다: SYSTEM 의 손잡이가
//! 사용자 권한 프로세스로 새면 그것으로 권한을 얻을 수 있다.

use std::ffi::c_void;
use std::fs::File;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::path::Path;
use std::time::Duration;

use windows::Win32::Foundation::{HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation, WAIT_OBJECT_0};
use windows::Win32::Security::{DuplicateTokenEx, SecurityImpersonation, SetTokenInformation, TOKEN_ALL_ACCESS, TokenPrimary, TokenSessionId};
use windows::Win32::System::JobObjects::*;
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::Threading::*;
use windows::core::{PCWSTR, PWSTR};

use crate::token::{Token, own, raw};
use crate::{failed, wide};

/// 띄운 프로세스. 버리면 함께 끝난다
pub struct Child {
    process: OwnedHandle,
    job: OwnedHandle,
    pub pid: u32,
}

impl Child {
    /// 끝났으면 종료 코드
    pub fn wait(&self, timeout: Duration) -> Option<u32> {
        let ms = u32::try_from(timeout.as_millis()).unwrap_or(INFINITE - 1);
        // SAFETY: 살아 있는 손잡이다
        unsafe {
            if WaitForSingleObject(raw(&self.process), ms) != WAIT_OBJECT_0 {
                return None;
            }
            let mut code = 0;
            let _ = GetExitCodeProcess(raw(&self.process), &mut code);
            Some(code)
        }
    }

    /// 그것이 띄운 것까지 모두 끝낸다
    pub fn kill(&self) {
        // SAFETY: 살아 있는 손잡이다
        let _ = unsafe { TerminateJobObject(raw(&self.job), 1) };
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        self.kill();
    }
}

/// 이 프로세스(SYSTEM)의 권한을 그 세션에서 쓰는 토큰
pub fn system_in(session: u32) -> Result<OwnedHandle, String> {
    let me = Token::of_this_process()?;
    let mut h = HANDLE::default();
    // SAFETY: 받은 손잡이는 바로 주인이 생긴다. 세션 번호는 u32 하나다
    unsafe {
        DuplicateTokenEx(me.raw(), TOKEN_ALL_ACCESS, None, SecurityImpersonation, TokenPrimary, &mut h).map_err(failed("권한을 옮기지 못했다"))?;
        let token = own(h);
        SetTokenInformation(raw(&token), TokenSessionId, (&raw const session).cast(), size_of::<u32>() as u32).map_err(failed("권한을 그 세션으로 옮기지 못했다"))?;
        Ok(token)
    }
}

/// 이쪽이 쓰는 끝과, 물려줄 끝
pub struct Pipe {
    pub read: OwnedHandle,
    pub write: OwnedHandle,
}

pub fn pipe() -> Result<Pipe, String> {
    let (mut read, mut write) = (HANDLE::default(), HANDLE::default());
    // SAFETY: 받은 손잡이는 바로 주인이 생긴다
    unsafe {
        CreatePipe(&mut read, &mut write, None, 0).map_err(failed("파이프를 만들지 못했다"))?;
        Ok(Pipe { read: own(read), write: own(write) })
    }
}

/// 표준 입출력. 없는 것은 비워 둔다
#[derive(Default)]
pub struct Stdio<'a> {
    pub input: Option<&'a OwnedHandle>,
    pub output: Option<&'a OwnedHandle>,
    pub log: Option<&'a File>,
}

/// `exe` 를 그 토큰의 세션에서 창 없이 띄운다. 이쪽이 죽어도 함께 끝나게 묶는다
pub fn launch(token: HANDLE, exe: &Path, args: &[&'static str], io: Stdio<'_>) -> Result<Child, String> {
    let program = exe.to_str().filter(|p| !p.contains('"')).ok_or("실행 파일의 경로가 이상하다")?;
    // 경로에 빈칸이 있어도 다른 것이 실행되지 않게 감싼다
    let mut line: Vec<u16> = format!("\"{program}\" {}", args.join(" ")).encode_utf16().chain([0]).collect();
    let mut desktop: Vec<u16> = "winsta0\\default\0".encode_utf16().collect();
    let folder = wide(exe.parent().ok_or("실행 파일의 폴더를 모른다")?);

    let std = [io.input.map(raw), io.output.map(raw), io.log.map(|f| HANDLE(f.as_raw_handle()))];
    let given: Vec<HANDLE> = std.iter().flatten().copied().collect();
    let job = job()?;
    // SAFETY: 모든 글과 목록은 이 함수가 끝날 때까지 산다. 받은 손잡이는 바로 주인이 생긴다
    unsafe {
        for h in &given {
            SetHandleInformation(*h, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT).map_err(failed("손잡이를 물려주지 못했다"))?;
        }
        let list = Inherit::new(&given)?;
        let start = STARTUPINFOEXW {
            StartupInfo: STARTUPINFOW {
                cb: size_of::<STARTUPINFOEXW>() as u32,
                lpDesktop: PWSTR(desktop.as_mut_ptr()),
                dwFlags: STARTF_USESTDHANDLES,
                hStdInput: std[0].unwrap_or_default(),
                hStdOutput: std[1].or(std[2]).unwrap_or_default(),
                hStdError: std[2].unwrap_or_default(),
                ..Default::default()
            },
            lpAttributeList: list.raw(),
        };
        let mut made = PROCESS_INFORMATION::default();
        // 묶기 전에 다른 것을 띄우지 못하게 멈춘 채로 만든다
        let flags = CREATE_SUSPENDED | CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT;
        CreateProcessAsUserW(Some(token), &wide(exe), Some(PWSTR(line.as_mut_ptr())), None, None, !given.is_empty(), flags, None, PCWSTR(folder.as_ptr()), &start.StartupInfo, &mut made)
            .map_err(failed("프로세스를 띄우지 못했다"))?;
        let (process, thread) = (own(made.hProcess), own(made.hThread));
        for h in &given {
            let _ = SetHandleInformation(*h, HANDLE_FLAG_INHERIT.0, Default::default());
        }
        if let Err(e) = AssignProcessToJobObject(raw(&job), raw(&process)) {
            let _ = TerminateProcess(raw(&process), 1);
            return Err(failed("프로세스를 묶지 못했다")(e));
        }
        let child = Child { process, job, pid: made.dwProcessId };
        if ResumeThread(raw(&thread)) == u32::MAX {
            return Err(failed("프로세스를 시작하지 못했다")(windows::core::Error::from_thread()));
        }
        Ok(child)
    }
}

/// 이 손잡이가 닫히면(이쪽이 죽어도) 안의 프로세스가 모두 끝난다
fn job() -> Result<OwnedHandle, String> {
    // SAFETY: 받은 손잡이는 바로 주인이 생기고, 설정은 지역 변수다
    unsafe {
        let job = own(CreateJobObjectW(None, PCWSTR::null()).map_err(failed("프로세스 묶음을 만들지 못했다"))?);
        let mut limit = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limit.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(raw(&job), JobObjectExtendedLimitInformation, (&raw const limit).cast(), size_of_val(&limit) as u32).map_err(failed("프로세스 묶음을 정하지 못했다"))?;
        Ok(job)
    }
}

/// 물려줄 손잡이의 목록 (`PROC_THREAD_ATTRIBUTE_HANDLE_LIST`)
struct Inherit {
    room: Vec<u64>,
    /// 목록이 이 메모리를 가리킨다
    _handles: Vec<HANDLE>,
}

impl Inherit {
    fn new(handles: &[HANDLE]) -> Result<Self, String> {
        let handles = handles.to_vec();
        let count = u32::from(!handles.is_empty());
        let mut size = 0;
        // SAFETY: 크기를 먼저 묻고 그만큼 준비한다. 손잡이들은 목록보다 오래 산다 (함께 들고 있고, 옮겨도 자리가 바뀌지 않는다)
        unsafe {
            let _ = InitializeProcThreadAttributeList(None, count, None, &mut size);
            let mut room = vec![0u64; size.div_ceil(8)];
            let list = LPPROC_THREAD_ATTRIBUTE_LIST(room.as_mut_ptr().cast::<c_void>());
            InitializeProcThreadAttributeList(Some(list), count, None, &mut size).map_err(failed("물려줄 목록을 만들지 못했다"))?;
            let me = Self { room, _handles: handles };
            if count > 0 {
                UpdateProcThreadAttribute(me.raw(), 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize, Some(me._handles.as_ptr().cast()), size_of_val(me._handles.as_slice()), None, None).map_err(failed("물려줄 목록을 채우지 못했다"))?;
            }
            Ok(me)
        }
    }

    fn raw(&self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        LPPROC_THREAD_ATTRIBUTE_LIST(self.room.as_ptr().cast_mut().cast::<c_void>())
    }
}

impl Drop for Inherit {
    fn drop(&mut self) {
        // SAFETY: `new` 에서 만든 목록이다
        unsafe { DeleteProcThreadAttributeList(self.raw()) };
    }
}
