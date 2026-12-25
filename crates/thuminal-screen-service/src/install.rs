//! 서비스를 깔고 지우기, 지금 어떤지 읽기.
//!
//! `service install` · `uninstall` 은 관리자 승인을 받아 돈다. 앱(사용자 권한)은 `enable` · `disable` 로 그것을 부른다.
//! 까는 것은 지금 이 실행 파일의 복사본이다. 앱 폴더는 사용자가 쓸 수 있는 자리라 거기 것을 서비스로 돌리지 않는다.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use thuminal_protocol::screen_service::{Answer, Ask, NAME, PIPE, VERSION};
use thuminal_protocol::{ScreenLock, ScreenLockState};
use thuminal_tailnet::TailscaleAt;
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, ERROR_CANCELLED, ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SERVICE_NOT_ACTIVE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1, SE_FILE_OBJECT, SetNamedSecurityInfoW};
use windows::Win32::Security::{GetSecurityDescriptorOwner, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES};
use windows::Win32::Storage::FileSystem::{CreateDirectoryW, FILE_SHARE_READ};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::Services::*;
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
use windows::Win32::UI::Shell::{FOLDERID_ProgramFiles, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
use windows::core::{BOOL, HSTRING, PCWSTR, PWSTR, w};

use crate::attention::{self, Policy, policy};
use crate::guard::Account;
use crate::token::{Token, folder, own, raw};
use crate::{failed, trust, wide};

const EXE: &str = "thuminal-screen.exe";
/// 폴더의 권한. 물려받지 않고 새로 정한다: SYSTEM 과 관리자는 모두, 사용자는 읽고 실행하기만
const WHO: PCWSTR = w!("O:BAG:BAD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)");
/// 서비스와 도우미에 필요한 것만 남긴다: 사용자 토큰 얻기, 그 세션에 프로세스 띄우기, 사용자로 잠깐 바꾸기
const PRIVILEGES: &str = "SeTcbPrivilege\0SeAssignPrimaryTokenPrivilege\0SeIncreaseQuotaPrivilege\0SeImpersonatePrivilege\0SeChangeNotifyPrivilege\0\0";

/// 깔린 것 옆에 적어 두는 것
#[derive(Serialize, Deserialize)]
struct Kept {
    account: Account,
    /// Ctrl+Alt+Del 정책을 우리가 바꿨다. 지울 때 되돌린다
    policy_changed: bool,
}

pub struct Installed {
    pub exe: PathBuf,
    pub account: Account,
}

impl Installed {
    pub fn log(&self, name: &str) -> PathBuf {
        self.exe.with_file_name("logs").join(name)
    }
}

/// 깔리는 자리 (`C:\Program Files\thuminal-screen`)
fn place() -> Result<PathBuf, String> {
    Ok(folder(&FOLDERID_ProgramFiles, None).ok_or("Program Files 를 찾지 못했다")?.join(NAME))
}

/// 이 프로세스가 깔린 자리에서 돌고, 그 자리를 관리자만 쓸 수 있는지
pub fn installed_here() -> Result<Installed, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let right = place()?.join(EXE);
    if !exe.as_os_str().eq_ignore_ascii_case(&right) {
        return Err(format!("깔린 자리의 것이 아니다: {}", exe.display()));
    }
    trust::only_admins_can_write(&right)?;
    let kept = kept(&right.with_file_name("state.json")).ok_or("깔 때 적어 둔 것이 없다")?;
    Ok(Installed { exe: right, account: kept.account })
}

fn kept(at: &Path) -> Option<Kept> {
    serde_json::from_slice(&fs::read(at).ok()?).ok()
}

/// Tailscale 의 CLI. 관리자만 쓸 수 있는 자리의 것만 부른다
pub fn tailscale() -> Result<TailscaleAt, String> {
    let bin = folder(&FOLDERID_ProgramFiles, None).ok_or("Program Files 를 찾지 못했다")?.join(r"Tailscale\tailscale.exe");
    trust::only_admins_can_write(&bin)?;
    Ok(TailscaleAt(bin))
}

// ───────────── 깔기 · 지우기 (관리자) ─────────────

/// 관리자로 돈 쪽이 종료 코드로 알려 주는 까닭
#[derive(Debug)]
pub struct Trouble {
    pub code: i32,
    /// 로그 · 표준 오류에 적을 것
    pub detail: String,
}

const NOT_ADMIN: i32 = 10;
const NO_TAILSCALE: i32 = 11;
const FILES: i32 = 12;
const SERVICE: i32 = 13;
const SILENT: i32 = 14;
pub(crate) const FIREWALL: i32 = 15;

pub(crate) fn trouble(code: i32) -> impl Fn(String) -> Trouble {
    move |detail| Trouble { code, detail }
}

fn explain(code: u32) -> String {
    match code as i32 {
        NOT_ADMIN => "관리자 권한으로 실행되지 않았어요".into(),
        NO_TAILSCALE => "이 컴퓨터의 Tailscale 계정을 확인하지 못했어요. Tailscale을 연결한 뒤 다시 켜 주세요".into(),
        FILES => "Program Files 폴더에 파일을 쓰지 못했어요".into(),
        SERVICE => "Windows 서비스를 등록하지 못했어요".into(),
        SILENT => "Windows 서비스가 시작되지 않았어요".into(),
        FIREWALL => "Windows 방화벽 규칙을 바꾸지 못했어요".into(),
        n => format!("알 수 없는 까닭으로 실패했어요 ({n})"),
    }
}

/// 복사하고, 계정을 적어 두고, 서비스를 등록해 시작한다. 이미 깔려 있으면 새것으로 바꾼다
pub fn install() -> Result<(), Trouble> {
    elevated()?;
    // 계정을 모르면 아무것도 바꾸지 않는다
    let account = account().map_err(trouble(NO_TAILSCALE))?;
    let dir = place().map_err(trouble(FILES))?;
    let scm = Scm::open(SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE).map_err(trouble(SERVICE))?;
    let old = scm.service(SERVICE_ALL_ACCESS).map_err(trouble(SERVICE))?;
    let fresh = old.is_none();
    let done = (|| {
        if let Some(s) = &old {
            s.stop().map_err(trouble(SERVICE))?;
        }
        copy(&dir).map_err(trouble(FILES))?;
        let state = dir.join("state.json");
        // 바꾸기 전에 먼저 적는다. 도중에 실패해도 지울 때 되돌릴 수 있다
        let changes = policy() == Policy::Unset || kept(&state).is_some_and(|k| k.policy_changed);
        let json = serde_json::to_vec_pretty(&Kept { account, policy_changed: changes }).map_err(|e| trouble(FILES)(e.to_string()))?;
        fs::write(&state, json).map_err(|e| trouble(FILES)(e.to_string()))?;
        attention::allow().map_err(trouble(SERVICE))?;
        let exe = dir.join(EXE);
        trust::only_admins_can_write(&exe).map_err(trouble(FILES))?;
        let service = scm.register(old, &exe).map_err(trouble(SERVICE))?;
        service.start().map_err(trouble(SILENT))?;
        let until = Instant::now() + Duration::from_secs(15);
        while !matches!(block_on(hello()), Ok(Ok(VERSION))) {
            if Instant::now() > until {
                return Err(trouble(SILENT)("서비스가 답하지 않는다".into()));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        Ok(())
    })();
    if done.is_err() && fresh {
        // 반쯤 깔린 채로 두지 않는다
        let _ = uninstall();
    }
    done
}

/// 서비스 · 파일 · 바꾼 정책을 모두 되돌린다
pub fn uninstall() -> Result<(), Trouble> {
    elevated()?;
    let dir = place().map_err(trouble(FILES))?;
    let scm = Scm::open(SC_MANAGER_CONNECT).map_err(trouble(SERVICE))?;
    if let Some(s) = scm.service(SERVICE_ALL_ACCESS).map_err(trouble(SERVICE))? {
        s.stop().map_err(trouble(SERVICE))?;
        s.delete().map_err(trouble(SERVICE))?;
    }
    if kept(&dir.join("state.json")).is_some_and(|k| k.policy_changed) {
        attention::restore().map_err(trouble(SERVICE))?;
    }
    remove(&dir).map_err(trouble(FILES))
}

pub(crate) fn elevated() -> Result<(), Trouble> {
    match Token::of_this_process() {
        Ok(t) if t.is_elevated() => Ok(()),
        _ => Err(trouble(NOT_ADMIN)("관리자 권한이 아니다".into())),
    }
}

/// 켜는 사람의 지금 계정. 이 계정의 기기만 들인다
fn account() -> Result<Account, String> {
    let tailscale = tailscale()?;
    block_on(async {
        let tailnet = tailscale.status().await?;
        if tailnet.me.tagged {
            return Err("태그 기기는 계정이 없다".into());
        }
        Ok(Account { control: tailscale.control().await?, user: tailnet.me.user })
    })?
}

fn copy(dir: &Path) -> Result<(), String> {
    let text = |what: &'static str| move |e: io::Error| format!("{what}: {e}");
    make_folder(dir)?;
    make_folder(&dir.join("logs"))?;
    let me = std::env::current_exe().map_err(text("실행 파일을 찾지 못했다"))?;
    let (exe, new) = (dir.join(EXE), dir.join("thuminal-screen.new"));
    // 복사하는 동안 바꾸거나 지우지 못하게 연다
    let mut from = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ.0).open(&me).map_err(text("실행 파일을 읽지 못했다"))?;
    let mut to = File::create(&new).map_err(text("복사하지 못했다"))?;
    io::copy(&mut from, &mut to).and_then(|_| to.sync_all()).map_err(text("복사하지 못했다"))?;
    drop(to);
    give_to_admins(&new)?;
    // 방금 멈춘 것이 아직 쥐고 있을 수 있다
    retry(|| fs::rename(&new, &exe)).map_err(text("새것으로 바꾸지 못했다"))
}

fn retry(mut f: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        match f() {
            Err(_) if Instant::now() < until => std::thread::sleep(Duration::from_millis(100)),
            done => return done,
        }
    }
}

/// 관리자만 쓸 수 있는 폴더. 이미 있으면 그대로 두고, 쓰기 전에 [`trust`] 가 본다
fn make_folder(at: &Path) -> Result<(), String> {
    let mut who = PSECURITY_DESCRIPTOR::default();
    // SAFETY: 권한 설명은 만들 때까지 살아 있고, 그 뒤에 놓는다
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(WHO, SDDL_REVISION_1, &mut who, None).map_err(failed("폴더의 권한을 만들지 못했다"))?;
        let attributes = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: who.0, bInheritHandle: false.into() };
        let made = CreateDirectoryW(&wide(at), Some(&attributes));
        LocalFree(Some(HLOCAL(who.0)));
        match made {
            Err(e) if e.code() != ERROR_ALREADY_EXISTS.to_hresult() => Err(failed("폴더를 만들지 못했다")(e)),
            _ => Ok(()),
        }
    }
}

/// 만든 사람이 주인으로 남으면 그 사람이 승인 없이 권한을 바꿀 수 있다
fn give_to_admins(file: &Path) -> Result<(), String> {
    let mut who = PSECURITY_DESCRIPTOR::default();
    let (mut owner, mut defaulted) = (PSID::default(), BOOL::default());
    // SAFETY: `owner` 는 `who` 안을 가리킨다. 다 쓴 뒤에 놓는다
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(w!("O:BA"), SDDL_REVISION_1, &mut who, None).map_err(failed("주인을 정하지 못했다"))?;
        let done = GetSecurityDescriptorOwner(who, &mut owner, &mut defaulted).and_then(|_| SetNamedSecurityInfoW(&wide(file), SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION, Some(owner), None, None, None).ok());
        LocalFree(Some(HLOCAL(who.0)));
        done.map_err(failed("주인을 바꾸지 못했다"))
    }
}

/// 돌고 있는 실행 파일은 지울 수 없지만 옮길 수는 있다. 옮겨 두고 폴더를 지운 뒤, 옮긴 것은 이 프로세스가 끝나면 cmd 가 지운다
fn remove(dir: &Path) -> Result<(), String> {
    let text = |e: io::Error| format!("파일을 지우지 못했다: {e}");
    if !dir.exists() {
        return Ok(());
    }
    let system = system_folder()?;
    // 지울 폴더에서 돌고 있으면 폴더가 잡혀 지워지지 않는다
    std::env::set_current_dir(&system).map_err(text)?;
    let me = std::env::current_exe().map_err(text)?;
    let exe = dir.join(EXE);
    if me.as_os_str().eq_ignore_ascii_case(&exe) {
        let old = dir.with_file_name(format!("{NAME}-{}.old", std::process::id()));
        fs::rename(&exe, &old).map_err(text)?;
        // 환경 변수(PATH)는 사용자가 정할 수 있으므로 모두 비우고 온전한 경로만 쓴다
        let (old, ping) = (old.display(), system.join("ping.exe"));
        std::process::Command::new(system.join("cmd.exe"))
            .raw_arg(format!(r#"/d /c "for /l %i in (1,1,60) do @(del /f /q "{old}" 2>nul & if not exist "{old}" (exit) else ("{}" -n 2 127.0.0.1 >nul))""#, ping.display()))
            .env_clear()
            .env("SystemRoot", system.parent().unwrap_or(&system))
            .current_dir(&system)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            // 창 없이 (CREATE_NO_WINDOW)
            .creation_flags(0x0800_0000)
            .spawn()
            .map_err(text)?;
    }
    retry(|| fs::remove_dir_all(dir)).map_err(text)
}

pub(crate) fn system_folder() -> Result<PathBuf, String> {
    let mut room = [0u16; 260];
    // SAFETY: 길이를 함께 넘긴다
    let n = unsafe { GetSystemDirectoryW(Some(&mut room)) } as usize;
    if n == 0 || n >= room.len() { Err("시스템 폴더를 찾지 못했다".into()) } else { Ok(PathBuf::from(String::from_utf16_lossy(&room[..n]))) }
}

// ───────────── 서비스 관리자 (SCM) ─────────────

struct Scm(SC_HANDLE);
struct Service(SC_HANDLE);

impl Drop for Scm {
    fn drop(&mut self) {
        // SAFETY: 이 값이 가진 손잡이다
        let _ = unsafe { CloseServiceHandle(self.0) };
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        // SAFETY: 이 값이 가진 손잡이다
        let _ = unsafe { CloseServiceHandle(self.0) };
    }
}

impl Scm {
    fn open(access: u32) -> Result<Self, String> {
        // SAFETY: 이 컴퓨터의 것을 연다
        unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), access) }.map(Self).map_err(failed("서비스 목록을 열지 못했다"))
    }

    fn service(&self, access: u32) -> Result<Option<Service>, String> {
        // SAFETY: 이름은 부르는 동안 살아 있다
        match unsafe { OpenServiceW(self.0, &HSTRING::from(NAME), access) } {
            Ok(s) => Ok(Some(Service(s))),
            Err(e) if e.code() == ERROR_SERVICE_DOES_NOT_EXIST.to_hresult() => Ok(None),
            Err(e) => Err(failed("서비스를 열지 못했다")(e)),
        }
    }

    /// 새로 등록하거나 설정을 맞춘다. 경로에 빈칸이 있어 따옴표로 감싼다 (안 그러면 `C:\Program.exe` 가 먼저 불린다)
    fn register(&self, old: Option<Service>, exe: &Path) -> Result<Service, String> {
        let line = HSTRING::from(format!("\"{}\" service run", exe.display()));
        let title = w!("thuminal 잠금 화면 제어");
        let none = PCWSTR::null();
        // SAFETY: 글과 구조체는 부르는 동안 살아 있다
        unsafe {
            let service = match old {
                Some(s) => {
                    ChangeServiceConfigW(s.0, SERVICE_WIN32_OWN_PROCESS, SERVICE_AUTO_START, SERVICE_ERROR_NORMAL, &line, none, None, none, w!("LocalSystem"), none, title).map_err(failed("서비스 설정을 바꾸지 못했다"))?;
                    s
                }
                None => Service(
                    CreateServiceW(self.0, &HSTRING::from(NAME), title, SERVICE_ALL_ACCESS, SERVICE_WIN32_OWN_PROCESS, SERVICE_AUTO_START, SERVICE_ERROR_NORMAL, &line, none, None, none, none, none)
                        .map_err(failed("서비스를 등록하지 못했다"))?,
                ),
            };
            let mut about: Vec<u16> = "같은 Tailscale 계정의 기기에서 이 컴퓨터의 잠금 화면과 관리자 승인 창까지 보고 조작하게 합니다. thuminal 설정에서 끄면 지워집니다.\0".encode_utf16().collect();
            let about = SERVICE_DESCRIPTIONW { lpDescription: PWSTR(about.as_mut_ptr()) };
            let _ = ChangeServiceConfig2W(service.0, SERVICE_CONFIG_DESCRIPTION, Some((&raw const about).cast()));
            let mut privileges: Vec<u16> = PRIVILEGES.encode_utf16().collect();
            let privileges = SERVICE_REQUIRED_PRIVILEGES_INFOW { pmszRequiredPrivileges: PWSTR(privileges.as_mut_ptr()) };
            ChangeServiceConfig2W(service.0, SERVICE_CONFIG_REQUIRED_PRIVILEGES_INFO, Some((&raw const privileges).cast())).map_err(failed("서비스의 권한을 줄이지 못했다"))?;
            // 죽으면 5초 뒤 다시 띄운다. 하루 동안 멀쩡하면 처음부터 다시 센다
            let mut again = [SC_ACTION { Type: SC_ACTION_RESTART, Delay: 5_000 }; 3];
            let again = SERVICE_FAILURE_ACTIONSW { dwResetPeriod: 86_400, cActions: 3, lpsaActions: again.as_mut_ptr(), ..Default::default() };
            ChangeServiceConfig2W(service.0, SERVICE_CONFIG_FAILURE_ACTIONS, Some((&raw const again).cast())).map_err(failed("서비스 설정을 바꾸지 못했다"))?;
            Ok(service)
        }
    }
}

impl Service {
    fn start(&self) -> Result<(), String> {
        // SAFETY: 살아 있는 손잡이다
        match unsafe { StartServiceW(self.0, None) } {
            Err(e) if e.code() != ERROR_SERVICE_ALREADY_RUNNING.to_hresult() => Err(failed("서비스를 시작하지 못했다")(e)),
            _ => Ok(()),
        }
    }

    fn stop(&self) -> Result<(), String> {
        let mut status = SERVICE_STATUS::default();
        let until = Instant::now() + Duration::from_secs(20);
        // SAFETY: 살아 있는 손잡이이고 지역 변수에 받는다
        unsafe {
            if let Err(e) = ControlService(self.0, SERVICE_CONTROL_STOP, &mut status) {
                return if e.code() == ERROR_SERVICE_NOT_ACTIVE.to_hresult() { Ok(()) } else { Err(failed("서비스를 멈추지 못했다")(e)) };
            }
            while Instant::now() < until {
                QueryServiceStatus(self.0, &mut status).map_err(failed("서비스 상태를 읽지 못했다"))?;
                if status.dwCurrentState == SERVICE_STOPPED {
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        Err("서비스가 멈추지 않는다".into())
    }

    fn delete(&self) -> Result<(), String> {
        // SAFETY: 살아 있는 손잡이다
        unsafe { DeleteService(self.0) }.map_err(failed("서비스를 지우지 못했다"))
    }
}

// ───────────── 앱이 부르는 것 (사용자 권한) ─────────────

pub async fn status() -> Result<ScreenLock, String> {
    let policy = policy();
    let there = Scm::open(SC_MANAGER_CONNECT)?.service(SERVICE_QUERY_STATUS)?.is_some();
    let state = if !there {
        ScreenLockState::Off
    } else {
        match hello().await {
            Ok(VERSION) => ScreenLockState::On,
            Ok(_) => ScreenLockState::Outdated,
            Err(_) => ScreenLockState::Broken,
        }
    };
    let blocked = "이 컴퓨터의 Windows 정책이 막고 있어 Ctrl+Alt+Del은 보낼 수 없어요";
    let notice = match (state, policy) {
        (ScreenLockState::Off, Policy::Unset) => Some("켜면 Ctrl+Alt+Del을 보낼 수 있게 하는 Windows 정책(SoftwareSASGeneration)도 함께 바뀌어요. 끄면 원래대로 되돌려요"),
        (ScreenLockState::Off, Policy::Blocked) => Some(blocked),
        _ => None,
    };
    let problem = match (state, policy) {
        (ScreenLockState::On, p) if p != Policy::Allowed => Some(blocked),
        (ScreenLockState::Outdated, _) => Some("잠금 화면 제어를 업데이트해야 해요. 그동안 잠금 화면은 볼 수 없어요"),
        (ScreenLockState::Broken, _) => Some("Windows 서비스 thuminal-screen이 답하지 않아요. 껐다가 다시 켜 주세요"),
        _ => None,
    };
    Ok(ScreenLock { state, notice: notice.map(String::from), problem: problem.map(String::from) })
}

pub async fn enable() -> Result<ScreenLock, String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    elevate(me, w!("service install")).await?;
    status().await
}

/// 깔린 것이 스스로 지운다. 그것이 없으면 이 실행 파일이 한다
pub async fn disable() -> Result<ScreenLock, String> {
    let installed = place()?.join(EXE);
    let exe = if installed.is_file() { installed } else { std::env::current_exe().map_err(|e| e.to_string())? };
    elevate(exe, w!("service uninstall")).await?;
    status().await
}

/// 깔린 서비스의 버전
async fn hello() -> Result<u32, String> {
    let asked = async {
        let (mut rd, mut wr) = thuminal_ipc::connect_system(PIPE).await.map_err(|e| e.to_string())?;
        crate::talk::ask(&mut rd, &mut wr, &Ask::Hello).await
    };
    match tokio::time::timeout(Duration::from_secs(3), asked).await {
        Ok(Ok(Answer::Hello { version })) => Ok(version),
        Ok(Ok(a)) => Err(format!("서비스가 다른 답을 했다: {a:?}")),
        Ok(Err(e)) => Err(e),
        Err(_) => Err("서비스가 답하지 않는다".into()),
    }
}

fn block_on<T>(f: impl Future<Output = T>) -> Result<T, String> {
    tokio::runtime::Builder::new_current_thread().enable_all().build().map(|rt| rt.block_on(f)).map_err(|e| e.to_string())
}

/// 관리자 승인 창을 띄우고, 승인받아 돈 것이 끝날 때까지 기다린다
pub(crate) async fn elevate(exe: PathBuf, args: PCWSTR) -> Result<(), String> {
    let args = args.0 as usize;
    let code = tokio::task::spawn_blocking(move || {
        let file = wide(&exe);
        let folder = wide(&system_folder()?);
        let mut ask = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            lpVerb: w!("runas"),
            lpFile: PCWSTR(file.as_ptr()),
            lpParameters: PCWSTR(args as *const u16),
            lpDirectory: PCWSTR(folder.as_ptr()),
            nShow: SW_HIDE.0,
            ..Default::default()
        };
        // SAFETY: 글은 부르는 동안 살아 있다 (`args` 는 코드에 박힌 글이다). 받은 프로세스 손잡이는 바로 주인이 생긴다
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            ShellExecuteExW(&mut ask).map_err(|e| if e.code() == ERROR_CANCELLED.to_hresult() { "관리자 승인을 받지 못했어요".into() } else { format!("관리자 승인 창을 띄우지 못했어요: {}", e.message()) })?;
            if ask.hProcess.is_invalid() {
                return Err("관리자 승인 창을 띄우지 못했어요".to_string());
            }
            let process = own(ask.hProcess);
            WaitForSingleObject(raw(&process), INFINITE);
            let mut code = 0;
            GetExitCodeProcess(raw(&process), &mut code).map_err(|e| e.message())?;
            Ok(code)
        }
    })
    .await
    .map_err(|e| e.to_string())??;
    if code == 0 { Ok(()) } else { Err(explain(code)) }
}
