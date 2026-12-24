//! 관리자만 바꿀 수 있는 자리의 파일인지 본다. SYSTEM 으로 실행할 것은 모두 여기를 지난다.

use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::path::{Component, Path, Prefix};

use windows::Win32::Foundation::{HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
use windows::Win32::Security::{ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, GetAce, INHERIT_ONLY_ACE, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID};
use windows::Win32::Storage::FileSystem::*;

use crate::token::{Sid, own};
use crate::{failed, wide};

/// 내용을 바꾸거나, 안에 새 파일(DLL)을 넣거나, 권한을 바꾸는 권리. `GENERIC_WRITE` · `GENERIC_ALL` 도 센다
const CHANGE: u32 = FILE_WRITE_DATA.0 | FILE_APPEND_DATA.0 | FILE_WRITE_EA.0 | FILE_WRITE_ATTRIBUTES.0 | SWAP;
/// 통째로 다른 것으로 바꿔치기하는 권리. 위 폴더들에는 이것만 본다 (`C:\` 에는 누구나 폴더를 만들 수 있다)
const SWAP: u32 = FILE_DELETE_CHILD.0 | DELETE.0 | WRITE_DAC.0 | WRITE_OWNER.0 | 0x4000_0000 | 0x1000_0000;

const ALLOW: u8 = 0;
const DENY: u8 = 1;

/// 파일과 그 폴더를 관리자만 바꿀 수 있고, 맨 위까지 어느 폴더도 바꿔치기할 수 없는지. 아니면 까닭을 준다
pub fn only_admins_can_write(file: &Path) -> Result<(), String> {
    let local = matches!(file.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)));
    if !local || !file.is_absolute() || file.components().any(|c| matches!(c, Component::ParentDir | Component::CurDir)) {
        return Err(format!("이 컴퓨터의 온전한 경로가 아니다: {}", file.display()));
    }
    for (depth, at) in file.ancestors().enumerate() {
        check(at, if depth < 2 { CHANGE } else { SWAP })?;
    }
    Ok(())
}

fn check(at: &Path, rights: u32) -> Result<(), String> {
    let bad = |why: String| format!("관리자만 쓸 수 있는 자리가 아니다: {} ({why})", at.display());
    let h = open(at).map_err(bad)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: 살아 있는 손잡이이고 지역 변수에 받는다
    unsafe { GetFileInformationByHandle(HANDLE(h.as_raw_handle()), &mut info) }.map_err(failed("읽지 못했다")).map_err(bad)?;
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err(bad("링크다".into()));
    }
    let (mut owner, mut dacl, mut all) = (PSID::default(), std::ptr::null_mut::<ACL>(), PSECURITY_DESCRIPTOR::default());
    // SAFETY: `owner` 와 `dacl` 은 `all` 안을 가리킨다. 다 본 뒤에 놓는다
    unsafe {
        GetSecurityInfo(HANDLE(h.as_raw_handle()), SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION, Some(&mut owner), None, Some(&mut dacl), None, Some(&mut all))
            .ok()
            .map_err(failed("권한을 읽지 못했다"))
            .map_err(bad)?;
        let result = Sid::read(owner).and_then(|o| if o.is_administrative() { others(dacl, rights) } else { Err(format!("주인이 {o}")) });
        LocalFree(Some(HLOCAL(all.0)));
        result.map_err(bad)
    }
}

/// 관리자가 아닌 누구에게 `rights` 가운데 하나라도 주면 오류다. 막는 항목은 세지 않는다 (더 엄하게만 본다)
///
/// # Safety
/// `dacl` 은 비었거나 살아 있는 ACL 이어야 한다
unsafe fn others(dacl: *const ACL, rights: u32) -> Result<(), String> {
    if dacl.is_null() {
        return Err("누구나 쓸 수 있다".into());
    }
    // SAFETY: 부르는 쪽이 지킨다. 항목은 ACL 안에 있고, 앞의 머리로 모양을 가른 뒤에 읽는다
    unsafe {
        for n in 0..u32::from((*dacl).AceCount) {
            let mut ace = std::ptr::null_mut();
            GetAce(dacl, n, &mut ace).map_err(failed("권한을 읽지 못했다"))?;
            let head = *ace.cast::<ACE_HEADER>();
            // 안에 생길 것에게만 물려주는 항목은 이 개체와 상관없다
            if head.AceType == DENY || u32::from(head.AceFlags) & INHERIT_ONLY_ACE.0 != 0 {
                continue;
            }
            if head.AceType != ALLOW {
                return Err(format!("모르는 권한 항목이다 ({})", head.AceType));
            }
            let ace = ace.cast::<ACCESS_ALLOWED_ACE>();
            let who = Sid::read(PSID((&raw mut (*ace).SidStart).cast()))?;
            if (*ace).Mask & rights != 0 && !who.is_administrative() {
                return Err(format!("{who} 도 바꿀 수 있다"));
            }
        }
    }
    Ok(())
}

/// 링크를 따라가지 않고 연다
fn open(at: &Path) -> Result<OwnedHandle, String> {
    // SAFETY: 받은 손잡이는 바로 주인이 생긴다
    unsafe {
        CreateFileW(&wide(at), (READ_CONTROL | FILE_READ_ATTRIBUTES).0, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, None, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT, None)
            .map(|h| own(h))
            .map_err(failed("열지 못했다"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn trusts_system_files() {
        for f in [r"C:\Windows\System32\cmd.exe", r"C:\Windows\System32\kernel32.dll"] {
            only_admins_can_write(Path::new(f)).unwrap();
        }
    }

    #[test]
    fn refuses_files_the_user_can_change() {
        let at = std::env::temp_dir().join(format!("thuminal-trust-{}.exe", std::process::id()));
        std::fs::write(&at, b"x").unwrap();
        let why = only_admins_can_write(&at).unwrap_err();
        std::fs::remove_file(&at).unwrap();
        assert!(why.contains("자리가 아니다"), "{why}");
        assert!(only_admins_can_write(&std::env::current_exe().unwrap()).is_err(), "빌드 폴더");
    }

    #[test]
    fn refuses_paths_that_are_not_plain() {
        for f in ["cmd.exe", r"\\server\share\cmd.exe", r"C:\Windows\System32\..\System32\cmd.exe", r"\\.\pipe\x", r"C:cmd.exe"] {
            assert!(only_admins_can_write(Path::new(f)).is_err(), "{f}");
        }
        assert!(only_admins_can_write(Path::new(r"C:\Windows\없는 파일.exe")).is_err());
    }

    /// 관리자 자리라도 누가 권한을 열어 두었으면 믿지 않는다. CI 의 관리자만 `Program Files` 에 만들 수 있다
    #[test]
    fn refuses_loosened_and_linked_places() {
        let root = Path::new(r"C:\Program Files").join(format!("thuminal-trust-{}", std::process::id()));
        if std::fs::create_dir(&root).is_err() {
            assert!(std::env::var_os("CI").is_none(), "CI 는 관리자다");
            return;
        }
        let file = root.join("a.exe");
        std::fs::write(&file, b"x").unwrap();
        // 만든 사람이 주인이면 그 사람이 (승인받지 않은 프로그램에서도) 권한을 바꿀 수 있다
        let owned = only_admins_can_write(&file);
        let icacls = |args: &[&str]| assert!(Command::new(r"C:\Windows\System32\icacls.exe").args(args).output().unwrap().status.success(), "{args:?}");
        let (dir, exe) = (root.to_str().unwrap(), file.to_str().unwrap());
        icacls(&[dir, "/setowner", "*S-1-5-32-544", "/T"]);
        // 주인을 바꿔도 만든 사람에게 준 권한이 남아 있다
        let granted = only_admins_can_write(&file);
        icacls(&[dir, "/reset", "/T"]);
        let clean = only_admins_can_write(&file);
        icacls(&[exe, "/grant", "*S-1-5-32-545:(M)"]);
        let loose_file = only_admins_can_write(&file);
        icacls(&[exe, "/remove", "*S-1-5-32-545"]);
        icacls(&[dir, "/grant", "*S-1-5-32-545:(W)"]);
        let loose_folder = only_admins_can_write(&file);
        icacls(&[dir, "/remove", "*S-1-5-32-545"]);
        // 폴더를 가리키는 링크 너머
        let link = Path::new(r"C:\Program Files").join(format!("thuminal-trust-link-{}", std::process::id()));
        assert!(Command::new(r"C:\Windows\System32\cmd.exe").args(["/c", "mklink", "/J"]).args([&link, &root]).output().unwrap().status.success());
        let linked = only_admins_can_write(&link.join("a.exe"));
        std::fs::remove_dir(&link).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        assert!(owned.unwrap_err().contains("주인이"));
        assert!(granted.is_err());
        clean.unwrap();
        assert!(loose_file.unwrap_err().contains("S-1-5-32-545"));
        assert!(loose_folder.unwrap_err().contains("S-1-5-32-545"));
        assert!(linked.unwrap_err().contains("링크"));
    }
}
