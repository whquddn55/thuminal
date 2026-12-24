//! 이 컴퓨터에 하는 일: 명령 돌리기, 다른 사용자 노릇, 잠그기, 데스크톱 이름 읽기.

use std::hash::{BuildHasher, RandomState};
use std::path::PathBuf;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use serde_json::json;
use thuminal_protocol::ScreenLock;
use thuminal_screen_service::token::Token;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY};
use windows::Win32::System::Shutdown::LockWorkStation;
use windows::Win32::System::StationsAndDesktops::{CloseDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, GetUserObjectInformationW, OpenInputDesktop, UOI_NAME};
use windows::Win32::System::Threading::{CREATE_NO_WINDOW, CreateProcessWithLogonW, LOGON_WITH_PROFILE, PROCESS_INFORMATION, STARTUPINFOW, TerminateProcess};
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

/// 빌드한 `thuminal-screen.exe`
pub fn exe() -> PathBuf {
    std::env::var_os("THUMINAL_SCREEN_EXE").expect("THUMINAL_SCREEN_EXE").into()
}

pub fn run(args: &[&str]) -> Output {
    Command::new(exe()).args(args).output().unwrap()
}

/// `service <무엇>` 을 돌려 상태를 받는다
pub fn lock(what: &str) -> ScreenLock {
    let out = run(&["service", what]);
    assert!(out.status.success(), "{what}: {}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap()
}

pub fn powershell(script: &str) -> String {
    let out = Command::new("powershell.exe").args(["-NoProfile", "-Command", &format!("[Console]::OutputEncoding = [Text.Encoding]::UTF8; {script}")]).output().unwrap();
    if !out.stderr.is_empty() {
        println!("{script}\n  → {}", String::from_utf8_lossy(&out.stderr));
    }
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[track_caller]
pub fn until(what: &str, within: Duration, mut done: impl FnMut() -> bool) {
    let from = Instant::now();
    while !done() {
        assert!(from.elapsed() < within, "{what}: {within:?} 안에 되지 않았다");
        std::thread::sleep(Duration::from_millis(100));
    }
    println!("{what}: {:?}", from.elapsed());
}

/// 명령줄에 이 글이 든 `thuminal-screen.exe` 들: 번호, 사용자, 세션
pub fn processes(with: &str) -> String {
    powershell(&format!(
        "Get-CimInstance Win32_Process -Filter \"Name='thuminal-screen.exe'\" | Where-Object {{ $_.CommandLine -match '{with}' }} | ForEach-Object {{ \"$($_.ProcessId) $((Invoke-CimMethod -InputObject $_ -MethodName GetOwner).User) 세션 $($_.SessionId)\" }}"
    ))
}

pub fn session() -> u32 {
    Token::of_this_process().unwrap().session().unwrap()
}

/// 가짜 Tailscale 이 답할 것: 이 컴퓨터(100.64.0.1)와 다른 기기(100.64.0.2)의 계정
pub fn tailscale_says(control: &str, me: i64, peer: i64) {
    let node = |id: &str, user: i64| json!({ "ID": id, "HostName": id, "OS": "windows", "UserID": user, "TailscaleIPs": [format!("100.64.0.{}", if id == "me" { 1 } else { 2 })], "Online": true });
    let at = std::path::Path::new(r"C:\Program Files\Tailscale");
    std::fs::write(at.join("status.json"), json!({ "BackendState": "Running", "Self": node("me", me), "Peer": { "key": node("peer", peer) } }).to_string()).unwrap();
    std::fs::write(at.join("prefs.json"), json!({ "ControlURL": control }).to_string()).unwrap();
}

/// 데몬이 만드는 것과 같은 모양의 표
pub fn ticket() -> String {
    (0..3).map(|n| format!("{:016x}", RandomState::new().hash_one(n))).collect()
}

/// 다른 사용자가 돌리는 PowerShell
pub struct Other(PROCESS_INFORMATION);

impl Other {
    pub fn kill(&mut self) {
        let h = std::mem::take(&mut self.0);
        if h.hProcess != HANDLE::default() {
            // SAFETY: `as_other` 가 받은 손잡이고 한 번만 닫는다
            unsafe {
                let _ = TerminateProcess(h.hProcess, 1);
                let _ = CloseHandle(h.hProcess);
                let _ = CloseHandle(h.hThread);
            }
        }
    }
}

impl Drop for Other {
    fn drop(&mut self) {
        self.kill();
    }
}

pub fn as_other(script: &str) -> Other {
    let password = HSTRING::from(std::env::var("THUMINAL_OTHER_PASSWORD").expect("THUMINAL_OTHER_PASSWORD"));
    let mut line: Vec<u16> = format!("powershell.exe -NoProfile -Command \"{}\"", script.replace('"', "\\\"")).encode_utf16().chain([0]).collect();
    let start = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    let mut made = PROCESS_INFORMATION::default();
    // SAFETY: 글과 구조체는 부르는 동안 살아 있다
    unsafe {
        CreateProcessWithLogonW(w!("thuminal-other"), w!("."), &password, LOGON_WITH_PROFILE, PCWSTR::null(), Some(PWSTR(line.as_mut_ptr())), CREATE_NO_WINDOW, None, w!(r"C:\Users\Public"), &start, &mut made).unwrap();
    }
    Other(made)
}

/// 이 시험의 권한으로 본, 지금 입력을 받는 데스크톱
pub fn input_desktop() -> String {
    // SAFETY: 연 손잡이는 바로 닫고, 이름은 크기를 함께 넘겨 받는다
    unsafe {
        let Ok(d) = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) else { return "볼 수 없음".into() };
        let mut name = [0u16; 64];
        let _ = GetUserObjectInformationW(HANDLE(d.0), UOI_NAME, Some(name.as_mut_ptr().cast()), size_of_val(&name) as u32, None);
        let _ = CloseDesktop(d);
        String::from_utf16_lossy(&name).trim_end_matches('\0').into()
    }
}

pub fn lock_this_computer() {
    // SAFETY: 인자가 없다
    unsafe { LockWorkStation() }.unwrap();
}

/// 440Hz 를 3초 동안 튼다
pub fn play_tone() {
    let rate = 48_000u32;
    let pcm: Vec<u8> = (0..rate * 3).map(|i| ((f64::from(i) * 440.0 * std::f64::consts::TAU / f64::from(rate)).sin() * 9000.0) as i16).flat_map(i16::to_le_bytes).collect();
    let mut wav = Vec::new();
    wav.extend(b"RIFF");
    wav.extend((pcm.len() as u32 + 36).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    // PCM, 한 채널
    wav.extend([1, 0, 1, 0]);
    wav.extend(rate.to_le_bytes());
    wav.extend((rate * 2).to_le_bytes());
    wav.extend([2, 0, 16, 0]);
    wav.extend(b"data");
    wav.extend((pcm.len() as u32).to_le_bytes());
    wav.extend(pcm);
    // 트는 동안 남아 있어야 한다
    let wav = wav.leak();
    // SAFETY: 메모리는 끝까지 산다
    let _ = unsafe { PlaySoundW(PCWSTR(wav.as_ptr().cast()), None, SND_MEMORY | SND_ASYNC) };
}
