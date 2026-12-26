//! OS 마다 다른 작은 일: 파일 권한, 프로세스가 살았는지 · 끝내기.
//! 유닉스는 libc 로, Windows 는 sysinfo 로 한다 (Windows 에는 신호가 없어 끝내기는 곧바로 끝낸다).

use std::io;
use std::path::Path;

/// 파일 · 폴더 권한을 정한다 (`0o600`, `0o700`, `0o755`). Windows 는 폴더 권한을 물려받으므로 하지 않는다
pub fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Ok(())
    }
}

/// 이 폴더가 있는 디스크의 남은 용량 (바이트). 알 수 없으면 None
pub fn free_space(dir: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
        // SAFETY: statvfs 는 0 으로 채운 구조체에 값을 써 주고, 경로는 0 으로 끝난다
        let s = unsafe {
            let mut s: libc::statvfs = std::mem::zeroed();
            if libc::statvfs(path.as_ptr(), &mut s) != 0 {
                return None;
            }
            s
        };
        // OS 마다 필드의 크기가 다르다
        #[allow(clippy::unnecessary_cast)]
        Some(s.f_bavail as u64 * s.f_frsize as u64)
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetDiskFreeSpaceExW(dir: *const u16, available: *mut u64, total: *mut u64, free: *mut u64) -> i32;
        }
        let path: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
        let mut free = 0u64;
        // SAFETY: 경로는 0 으로 끝나고, 쓰지 않는 값에는 null 을 줄 수 있다
        let ok = unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
        (ok != 0).then_some(free)
    }
}

/// 사용자 계정에 정해 둔 로그인 셸 (passwd). 데스크톱 세션이 물려준 `$SHELL` 이 계정 설정과 다를 수 있어
/// (Linux 에서 `chsh` 뒤 다시 로그인하지 않았거나 원격 데스크톱 세션) 계정 설정을 먼저 본다
#[cfg(unix)]
pub fn login_shell() -> Option<String> {
    // SAFETY: getpwuid_r 에 넉넉한 버퍼를 주고, 돌려받은 pw_shell 은 그 버퍼 안을 가리킨다
    unsafe {
        let mut pw: libc::passwd = std::mem::zeroed();
        let mut out: *mut libc::passwd = std::ptr::null_mut();
        let mut buf = vec![0 as libc::c_char; 16 * 1024];
        if libc::getpwuid_r(libc::getuid(), &mut pw, buf.as_mut_ptr(), buf.len(), &mut out) != 0 || out.is_null() || pw.pw_shell.is_null() {
            return None;
        }
        let shell = std::ffi::CStr::from_ptr(pw.pw_shell).to_string_lossy().into_owned();
        (!shell.is_empty() && Path::new(&shell).is_file()).then_some(shell)
    }
}

/// 그 pid 의 프로세스가 살아 있는지
pub fn alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        i32::try_from(pid).is_ok_and(|p| p > 0 && unsafe { libc::kill(p, 0) } == 0)
    }
    #[cfg(windows)]
    {
        win::process(pid, |_| ()).is_some()
    }
}

/// 부모 프로세스 번호
pub fn parent(pid: u32) -> Option<u32> {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: proc_pidinfo 는 0 으로 채운 구조체에 그 크기만큼만 써 준다
        let (n, info) = unsafe {
            let mut info: libc::proc_bsdinfo = std::mem::zeroed();
            let size = std::mem::size_of::<libc::proc_bsdinfo>() as i32;
            (libc::proc_pidinfo(i32::try_from(pid).ok()?, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) == size, info)
        };
        n.then_some(info.pbi_ppid)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // `번호 (이름) 상태 부모 …`. 이름에 괄호 · 공백이 들 수 있어 마지막 괄호 뒤부터 읽는다
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        stat.rsplit_once(')')?.1.split_whitespace().nth(1)?.parse().ok()
    }
    #[cfg(windows)]
    {
        win::process(pid, |p| p.parent().map(|p| p.as_u32())).flatten()
    }
}

/// `pid` 가 `ancestor` 자신이거나 그 자손인지
pub fn is_within(pid: u32, ancestor: u32) -> bool {
    let mut at = pid;
    for _ in 0..64 {
        if at == ancestor {
            return true;
        }
        match parent(at) {
            Some(p) if p > 1 && p != at => at = p,
            _ => return false,
        }
    }
    false
}

/// 프로세스에 끝내라고 한다. 유닉스는 SIGTERM 이라 그 프로세스가 정리하고 끝난다. Windows 는 곧바로 끝낸다
pub fn terminate(pid: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        let raw = i32::try_from(pid).ok().filter(|p| *p > 1).ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        if unsafe { libc::kill(raw, libc::SIGTERM) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        match win::process(pid, |p| p.kill()) {
            Some(true) => Ok(()),
            Some(false) => Err(io::Error::from(io::ErrorKind::PermissionDenied)),
            None => Err(io::Error::from(io::ErrorKind::NotFound)),
        }
    }
}

/// 프로세스를 곧바로 끝낸다. 유닉스는 SIGKILL, Windows 는 `terminate` 와 같다
pub fn kill(pid: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        let raw = i32::try_from(pid).ok().filter(|p| *p > 1).ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        if unsafe { libc::kill(raw, libc::SIGKILL) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        terminate(pid)
    }
}

/// 실행 파일 이름 (경로 없이). 다른 프로세스를 잘못 끄지 않게 확인할 때 쓴다
pub fn process_name(pid: u32) -> Option<String> {
    #[cfg(unix)]
    {
        let out = std::process::Command::new("ps").args(["-o", "comm=", "-p", &pid.to_string()]).output().ok()?;
        let comm = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (!comm.is_empty()).then_some(comm)
    }
    #[cfg(windows)]
    {
        win::process(pid, |p| p.name().to_string_lossy().into_owned())
    }
}

#[cfg(windows)]
mod win {
    use sysinfo::{Pid, Process, ProcessRefreshKind, ProcessesToUpdate, System};

    /// 그 pid 하나만 읽어 `f` 를 부른다
    pub fn process<T>(pid: u32, f: impl FnOnce(&Process) -> T) -> Option<T> {
        let mut sys = System::new();
        let pid = Pid::from_u32(pid);
        sys.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, ProcessRefreshKind::nothing());
        sys.process(pid).map(f)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn walks_up_to_an_ancestor() {
        let me = std::process::id();
        let up = super::parent(me).expect("부모가 있다");
        assert!(super::alive(me));
        assert!(super::is_within(me, me));
        assert!(super::is_within(me, up));
        assert!(!super::is_within(up, me));
    }
}
