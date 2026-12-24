//! SYSTEM 서비스의 파이프에 붙기.

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, IntoRawHandle, OwnedHandle, RawHandle};
use std::time::Duration;

use tokio::net::windows::named_pipe::NamedPipeClient;
use windows::Win32::Foundation::{ERROR_PIPE_BUSY, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT};
use windows::Win32::Security::{IsWellKnownSid, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, WinLocalSystemSid};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_NONE, OPEN_EXISTING, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT};
use windows::core::HSTRING;

use crate::{Reader, Writer};

/// 읽기 · 쓰기와 소유자 읽기. `GENERIC_WRITE` 는 파이프 개체를 새로 만드는 권리(0x4)까지 달라는 것이라 서비스가 받아 주지 않는다
const ACCESS: u32 = 0x0012_019b;

/// SYSTEM 이 낸 파이프에만 붙는다. 같은 이름을 다른 프로그램이 먼저 차지했으면 `PermissionDenied` 다.
/// 서비스가 없으면 `NotFound` 다. 상대는 이쪽이 누구인지 알기만 할 뿐 이쪽 권한으로 일하지 못한다
pub async fn connect_system(name: &str) -> io::Result<(Reader, Writer)> {
    let mut tries = 0;
    let pipe = loop {
        match open(name) {
            Ok(p) => break p,
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32) && tries < 50 => {
                tries += 1;
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(e) => return Err(e),
        }
    };
    if !owned_by_system(pipe.as_raw_handle())? {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "SYSTEM 의 파이프가 아니다"));
    }
    // SAFETY: 방금 겹침(overlapped)으로 연 파이프이고, 여기서 소유를 넘긴다
    let client = unsafe { NamedPipeClient::from_raw_handle(pipe.into_raw_handle()) }?;
    let (rd, wr) = tokio::io::split(client);
    Ok((Box::new(rd), Box::new(wr)))
}

fn open(name: &str) -> io::Result<OwnedHandle> {
    // SAFETY: 이름은 부르는 동안 살아 있고, 받은 손잡이는 바로 주인이 생긴다
    unsafe {
        let h = CreateFileW(&HSTRING::from(name), ACCESS, FILE_SHARE_NONE, None, OPEN_EXISTING, FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION, None).map_err(plain)?;
        Ok(OwnedHandle::from_raw_handle(h.0))
    }
}

/// `io::Error` 가 종류(`NotFound` 등)를 알게 Win32 번호로 바꾼다
fn plain(e: windows::core::Error) -> io::Error {
    let code = e.code().0 as u32;
    if code & 0xffff_0000 == 0x8007_0000 { io::Error::from_raw_os_error((code & 0xffff) as i32) } else { io::Error::other(e) }
}

fn owned_by_system(pipe: RawHandle) -> io::Result<bool> {
    let (mut owner, mut all) = (PSID::default(), PSECURITY_DESCRIPTOR::default());
    // SAFETY: `owner` 는 `all` 안을 가리킨다. 다 본 뒤에 `all` 을 놓는다
    unsafe {
        GetSecurityInfo(HANDLE(pipe), SE_KERNEL_OBJECT, OWNER_SECURITY_INFORMATION, Some(&mut owner), None, None, None, Some(&mut all)).ok().map_err(plain)?;
        let system = !owner.is_invalid() && IsWellKnownSid(owner, WinLocalSystemSid).as_bool();
        LocalFree(Some(HLOCAL(all.0)));
        Ok(system)
    }
}
