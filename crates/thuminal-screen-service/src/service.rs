//! SYSTEM 서비스. 화면은 만지지 않고 셋만 한다: 버전 알리기, 이 컴퓨터 앞의 세션에 도우미 띄우기, Ctrl+Alt+Del 보내기.
//!
//! 부탁하는 쪽은 믿지 않는다. 누구인지는 연결의 토큰으로 보고, 띄울 것은 늘 이 서비스 자신의 실행 파일이다.

use std::fs::File;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use thuminal_protocol::screen_service::{Answer, Ask, PIPE, VERSION};
use tokio::io::AsyncReadExt;
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use tokio::sync::{Mutex, Semaphore, watch};
use tracing::{error, info, warn};
use windows::Win32::Foundation::{ERROR_CALL_NOT_IMPLEMENTED, HLOCAL, LocalFree, NO_ERROR};
use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId;
use windows::Win32::System::Services::*;
use windows::core::{PWSTR, w};

use crate::install::installed_here;
use crate::launch::{Child, Stdio, launch, pipe, system_in};
use crate::talk::{hear, say};
use crate::token::{Sid, Token, raw};
use crate::{attention, failed, trust};

/// 부탁을 보낼 때까지 기다리는 시간. 붙기만 하고 가만히 있는 연결을 오래 두지 않는다
const ASK: Duration = Duration::from_secs(2);
/// 한 번에 받는 연결
const ROOM: u32 = 8;
/// 도우미가 스스로 정리할 시간 (바꾼 해상도와 눌린 키를 되돌린다)
const TIDY: Duration = Duration::from_secs(5);

/// SYSTEM 이 주인이다. 관리자와 SYSTEM 은 모두, 이 컴퓨터에 로그인한 사용자는 읽고 쓰기만 (0x12019b: 새 파이프 개체를 만드는 0x4 가 빠졌다).
/// 네트워크로 들어온 것은 막는다
const WHO: windows::core::PCWSTR = w!("O:SYG:SYD:P(D;;GA;;;NU)(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x12019b;;;IU)");

/// SCM 이 알려 준 것
#[derive(Clone, Copy, Default)]
struct Told {
    stop: bool,
    /// 세션이 바뀐 횟수
    sessions: u64,
}

static TOLD: OnceLock<watch::Sender<Told>> = OnceLock::new();
static EXE: OnceLock<PathBuf> = OnceLock::new();

/// `service run`. SCM 이 부른다. 깔린 자리가 아니면 아무것도 하지 않고 끝난다 (로그도 쓰지 않는다: 사용자가 쓸 수 있는 자리일 수 있다)
pub fn run(log_to: impl FnOnce(File)) -> Result<(), String> {
    if !Token::of_this_process()?.user()?.is_system() {
        return Err("이 명령은 Windows 가 서비스로 부른다".into());
    }
    let here = installed_here()?;
    if let Ok(f) = File::create(here.log("service.log")) {
        log_to(f);
    }
    let _ = EXE.set(here.exe);
    let mut name: Vec<u16> = "thuminal-screen\0".encode_utf16().collect();
    let table = [SERVICE_TABLE_ENTRYW { lpServiceName: PWSTR(name.as_mut_ptr()), lpServiceProc: Some(main) }, SERVICE_TABLE_ENTRYW::default()];
    // SAFETY: 표는 빈 항목으로 끝나고, 서비스가 멈출 때까지 이 호출이 돌아오지 않는다
    unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) }.map_err(failed("Windows 가 서비스로 부르지 않았다"))
}

unsafe extern "system" fn main(_: u32, _: *mut PWSTR) {
    let (tell, told) = watch::channel(Told::default());
    let _ = TOLD.set(tell);
    // SAFETY: 처리기는 끝까지 사는 함수다
    let Ok(service) = (unsafe { RegisterServiceCtrlHandlerExW(w!("thuminal-screen"), Some(control), None) }) else { return };
    let report = |state, code: u32| {
        let accepts = if state == SERVICE_RUNNING { SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN | SERVICE_ACCEPT_SESSIONCHANGE } else { 0 };
        let status = SERVICE_STATUS { dwServiceType: SERVICE_WIN32_OWN_PROCESS, dwCurrentState: state, dwControlsAccepted: accepts, dwWin32ExitCode: code, dwWaitHint: 10_000, ..Default::default() };
        // SAFETY: 위에서 받은 손잡이다
        let _ = unsafe { SetServiceStatus(service, &status) };
    };
    report(SERVICE_START_PENDING, 0);
    let work = || -> Result<(), String> {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().map_err(|e| e.to_string())?;
        rt.block_on(async {
            let door = open(true)?;
            report(SERVICE_RUNNING, 0);
            info!(event = "service_ready", version = VERSION);
            serve(door, told).await;
            Ok(())
        })
    };
    let code = match work() {
        Ok(()) => 0,
        Err(e) => {
            error!(event = "service_failed", error = %e);
            1
        }
    };
    info!(event = "service_stopped");
    report(SERVICE_STOPPED, code);
}

unsafe extern "system" fn control(what: u32, _: u32, _: *mut std::ffi::c_void, _: *mut std::ffi::c_void) -> u32 {
    let Some(tell) = TOLD.get() else { return NO_ERROR.0 };
    match what {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => tell.send_modify(|t| t.stop = true),
        SERVICE_CONTROL_SESSIONCHANGE => tell.send_modify(|t| t.sessions += 1),
        SERVICE_CONTROL_INTERROGATE => {}
        _ => return ERROR_CALL_NOT_IMPLEMENTED.0,
    }
    NO_ERROR.0
}

fn open(first: bool) -> Result<NamedPipeServer, String> {
    let mut who = PSECURITY_DESCRIPTOR::default();
    // SAFETY: 권한 설명은 파이프를 만들 때까지 살아 있고, 그 뒤에 놓는다
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(WHO, SDDL_REVISION_1, &mut who, None).map_err(failed("파이프의 권한을 만들지 못했다"))?;
        let mut attributes = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: who.0, bInheritHandle: false.into() };
        let made = ServerOptions::new().first_pipe_instance(first).reject_remote_clients(true).max_instances(ROOM as usize * 2).create_with_security_attributes_raw(PIPE, (&raw mut attributes).cast());
        LocalFree(Some(HLOCAL(who.0)));
        made.map_err(|e| format!("파이프를 만들지 못했다: {e}"))
    }
}

async fn serve(mut door: NamedPipeServer, told: watch::Receiver<Told>) {
    let mut stop = told.clone();
    let desk = Arc::new(Desk { one: Mutex::new(()), turn: watch::channel(0).0 });
    let room = Arc::new(Semaphore::new(ROOM as usize));
    loop {
        tokio::select! {
            came = door.connect() => {
                let fresh = loop {
                    match open(false) {
                        Ok(p) => break p,
                        Err(e) => {
                            warn!(event = "service_pipe", error = %e);
                            tokio::time::sleep(Duration::from_millis(200)).await;
                        }
                    }
                };
                let caller = std::mem::replace(&mut door, fresh);
                let Ok(seat) = room.clone().try_acquire_owned() else { continue };
                if came.is_err() {
                    continue;
                }
                let (desk, told) = (desk.clone(), told.clone());
                tokio::spawn(async move {
                    if let Err(e) = desk.hear(caller, told).await {
                        info!(event = "service_ask_failed", error = %e);
                    }
                    drop(seat);
                });
            }
            _ = stop.wait_for(|t| t.stop) => break,
        }
    }
    // 띄운 도우미가 정리하고 내려갈 때까지
    let _ = tokio::time::timeout(TIDY + Duration::from_secs(2), room.acquire_many(ROOM)).await;
}

struct Desk {
    /// 도우미는 하나만 띄운다
    one: Mutex<()>,
    /// 새 부탁이 올 때마다 는다. 앞의 것은 이것을 보고 비킨다 (데몬이 다시 뜨면 새 데몬이 부른다)
    turn: watch::Sender<u64>,
}

impl Desk {
    async fn hear(&self, mut pipe: NamedPipeServer, told: watch::Receiver<Told>) -> Result<(), String> {
        let ask = tokio::time::timeout(ASK, hear::<Ask>(&mut pipe)).await.map_err(|_| "부탁이 오지 않았다")??;
        let (who, session) = Token::of_pipe_client(pipe.as_raw_handle()).and_then(|t| Ok((t.user()?, t.session()?)))?;
        let refuse = |message: String| {
            warn!(event = "service_refused", ?ask, %who, session, message);
            Answer::Refused { message }
        };
        let answer = match ask {
            Ask::Hello => Answer::Hello { version: VERSION },
            // 도우미만 부를 수 있다. 사용자 권한 프로그램이 부르게 두면 화면을 마음대로 바꿀 수 있다
            Ask::Attention if !who.is_system() || session != console() => refuse("도우미만 보낼 수 있다".into()),
            Ask::Attention => match tokio::task::spawn_blocking(attention::send).await.map_err(|e| e.to_string())? {
                Ok(()) => {
                    info!(event = "service_attention", session);
                    Answer::Done
                }
                Err(e) => refuse(e),
            },
            Ask::Launch { version } if version != VERSION => refuse(format!("버전이 다르다 (데몬 {version}, 서비스 {VERSION})")),
            Ask::Launch { .. } => match self.host(&mut pipe, told, &who, session).await {
                Ok(()) => {
                    // 부탁한 쪽이 끊어서 끝났으면 받을 곳이 없다
                    let _ = say(&mut pipe, &Answer::Ended).await;
                    return Ok(());
                }
                Err(e) => refuse(e),
            },
        };
        say(&mut pipe, &answer).await
    }

    /// 도우미를 띄우고, 부탁한 연결이 살아 있는 동안 둔다
    async fn host(&self, pipe: &mut NamedPipeServer, mut told: watch::Receiver<Told>, who: &Sid, session: u32) -> Result<(), String> {
        may_launch(who, session)?;
        let mut turn = self.turn.subscribe();
        self.turn.send_modify(|n| *n += 1);
        turn.borrow_and_update();
        let _one = self.one.lock().await;
        if turn.has_changed().unwrap_or(true) {
            return Err("새 부탁이 왔다".into());
        }
        // 기다리는 사이에 바뀌었을 수 있다
        may_launch(who, session)?;
        let (child, leash) = tokio::task::spawn_blocking(move || start(session)).await.map_err(|e| e.to_string())??;
        info!(event = "service_helper_started", pid = child.pid, session);
        say(pipe, &Answer::Started).await?;

        let child = Arc::new(child);
        let mut ended = tokio::task::spawn_blocking({
            let child = child.clone();
            move || child.wait(Duration::MAX)
        });
        let (why, done) = tokio::select! {
            code = &mut ended => (format!("스스로 꺼졌다 ({:?})", code.ok().flatten()), true),
            _ = hung_up(pipe) => ("부탁한 쪽이 끊었다".into(), false),
            _ = turn.changed() => ("새 부탁이 왔다".into(), false),
            why = leave(&mut told, who, session) => (why, false),
        };
        // 표준 입력을 닫으면 도우미가 정리하고 꺼진다
        drop(leash);
        if !done && tokio::time::timeout(TIDY, &mut ended).await.is_err() {
            warn!(event = "service_helper_killed", pid = child.pid);
            child.kill();
            let _ = ended.await;
        }
        info!(event = "service_helper_ended", pid = child.pid, why);
        Ok(())
    }
}

fn start(session: u32) -> Result<(Child, OwnedHandle), String> {
    let exe = EXE.get().ok_or("실행 파일을 모른다")?;
    // 떠 있는 동안 누가 권한을 바꿨을 수도 있다
    trust::only_admins_can_write(exe)?;
    let token = system_in(session)?;
    let leash = pipe()?;
    let log = File::create(installed_here()?.log("helper.log")).map_err(|e| format!("로그 파일을 만들지 못했다: {e}"))?;
    let child = launch(raw(&token), exe, &["service", "host"], Stdio { input: Some(&leash.read), log: Some(&log), ..Default::default() })?;
    Ok((child, leash.write))
}

/// 이 컴퓨터 앞에서 쓰는 세션
fn console() -> u32 {
    // SAFETY: 인자가 없다. 없으면 u32::MAX 다
    unsafe { WTSGetActiveConsoleSessionId() }
}

/// 이 컴퓨터 앞의 세션에 로그인한 바로 그 사용자만 부탁할 수 있다
fn may_launch(who: &Sid, session: u32) -> Result<(), String> {
    if session == 0 || session == u32::MAX || session != console() {
        return Err(format!("이 컴퓨터 앞의 세션이 아니다 ({session})"));
    }
    if Token::of_session(session)?.user()? != *who {
        return Err("그 세션에 로그인한 사용자가 아니다".into());
    }
    Ok(())
}

/// 상대가 연결을 끊을 때까지. 더 보내는 말은 버린다
async fn hung_up(pipe: &mut NamedPipeServer) {
    let mut rest = [0u8; 64];
    while matches!(pipe.read(&mut rest).await, Ok(n) if n > 0) {}
}

/// 도우미를 내려야 할 때까지: 서비스가 멈추거나, 로그아웃 · 사용자 바꾸기로 그 세션이 이 컴퓨터 앞의 것이 아니게 됐다.
/// 잠그는 것으로는 내리지 않는다
async fn leave(told: &mut watch::Receiver<Told>, who: &Sid, session: u32) -> String {
    loop {
        if told.changed().await.is_err() || told.borrow_and_update().stop {
            return "서비스가 멈춘다".into();
        }
        if let Err(e) = may_launch(who, session) {
            return e;
        }
    }
}
