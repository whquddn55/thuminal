//! 서비스를 실제로 깔고, 이 컴퓨터의 다른 프로그램 노릇과 tailnet 의 다른 기기 노릇을 해 본다.
//!
//! 서비스 · 정책 · 사용자 암호를 바꾸므로 쓰고 버리는 CI 컴퓨터에서만 돈다 (`setup.ps1` 이 `THUMINAL_INSTALL_TESTS` 를 켠다).
//! 다른 기기(100.64.0.2)는 컨테이너 안의 중계다 (`relay.rs`). 보는 쪽은 이 시험이고, 도우미에게는 그 주소에서 온 것으로 보인다.
#![cfg(windows)]

mod peer;
mod windows_side;

use std::net::IpAddr;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use thuminal_protocol::screen_service::{Answer, Ask, VERSION};
use thuminal_protocol::{ScreenLock, ScreenLockState};
use thuminal_screen_core::viewer::{Ended, Event};
use thuminal_screen_service::trust;

use peer::{Daemon, Watching, ask};
use windows_side::*;

const PROGRAM: &str = r"C:\Program Files\thuminal-screen\thuminal-screen.exe";
const LOGS: &str = r"C:\Program Files\thuminal-screen\logs";
const POLICIES: &str = r"HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System";
const PEER: &str = "100.64.0.2";
const ME: &str = "100.64.0.1";

/// 컴퓨터가 하나라 한 번에 하나씩 돌린다. 준비되지 않은 컴퓨터면 `None`
fn alone() -> Option<MutexGuard<'static, ()>> {
    static ONE: Mutex<()> = Mutex::new(());
    std::env::var_os("THUMINAL_INSTALL_TESTS")?;
    Some(ONE.lock().unwrap_or_else(|e| e.into_inner()))
}

fn block_on<T>(f: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap().block_on(f)
}

/// 켜져 있게 한다. 앱이 하는 것처럼 `enable` 로 켠다
fn installed() -> ScreenLock {
    tailscale_says("https://controlplane.tailscale.com", 7, 7);
    let now = lock("status");
    if now.state == ScreenLockState::On {
        return now;
    }
    let on = lock("enable");
    assert_eq!(on.state, ScreenLockState::On, "{on:?}");
    on
}

#[test]
fn installs_a_copy_only_administrators_can_change() {
    let Some(_one) = alone() else { return };
    installed();
    lock("disable");
    let before = lock("status");
    assert_eq!(before.state, ScreenLockState::Off);
    assert!(before.notice.unwrap().contains("SoftwareSASGeneration"), "켜기 전에 바뀌는 정책을 알린다");

    installed();
    trust::only_admins_can_write(Path::new(PROGRAM)).unwrap();
    assert_eq!(std::fs::read(PROGRAM).unwrap(), std::fs::read(exe()).unwrap());
    assert!(trust::only_admins_can_write(&exe()).is_err(), "빌드 폴더의 것은 믿지 않는다");
    let service = powershell("(Get-ItemProperty HKLM:\\SYSTEM\\CurrentControlSet\\Services\\thuminal-screen) | Format-List ImagePath, ObjectName, Start, RequiredPrivileges");
    println!("{service}");
    assert!(service.contains(&format!("\"{PROGRAM}\" service run")), "빈칸이 있는 경로를 감쌌다");
    assert!(service.contains("LocalSystem"));
    assert_eq!(powershell(&format!("(Get-ItemProperty '{POLICIES}').SoftwareSASGeneration")).trim(), "3");
    // 까는 데 쓴 것이 남지 않았다
    let mut left: Vec<_> = std::fs::read_dir(Path::new(PROGRAM).parent().unwrap()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    left.sort();
    assert_eq!(left, ["logs", "state.json", "thuminal-screen.exe"]);
    // 이미 켜져 있어도 다시 깔 수 있다 (업데이트)
    assert_eq!(lock("enable").state, ScreenLockState::On);
}

#[test]
fn turning_off_puts_everything_back() {
    let Some(_one) = alone() else { return };
    installed();
    assert_eq!(lock("disable").state, ScreenLockState::Off);
    assert!(!Path::new(PROGRAM).parent().unwrap().exists());
    assert_eq!(powershell(&format!("$null -eq (Get-ItemProperty '{POLICIES}').SoftwareSASGeneration")).trim(), "True", "정책도 되돌린다");
    assert_eq!(powershell("(Get-Service thuminal-screen -ErrorAction SilentlyContinue | Measure-Object).Count").trim(), "0");
    // 스스로를 지우던 실행 파일도 곧 사라진다
    until("남은 실행 파일", Duration::from_secs(20), || powershell("(Get-ChildItem 'C:\\Program Files\\thuminal-screen*' | Measure-Object).Count").trim() == "0");
    // 이미 꺼져 있어도 끌 수 있다
    assert_eq!(lock("disable").state, ScreenLockState::Off);

    // 회사 정책이 정해 둔 것은 건드리지 않는다
    powershell(&format!("Set-ItemProperty '{POLICIES}' SoftwareSASGeneration 0 -Type DWord"));
    let blocked = installed();
    println!("{blocked:?}");
    assert!(blocked.problem.unwrap().contains("Ctrl+Alt+Del"));
    lock("disable");
    let after = powershell(&format!("(Get-ItemProperty '{POLICIES}').SoftwareSASGeneration"));
    powershell(&format!("Remove-ItemProperty '{POLICIES}' SoftwareSASGeneration"));
    assert_eq!(after.trim(), "0");
}

#[test]
fn does_not_turn_on_without_a_tailscale_account() {
    let Some(_one) = alone() else { return };
    installed();
    lock("disable");
    let cli = Path::new(r"C:\Program Files\Tailscale\tailscale.exe");
    let away = cli.with_extension("away");
    std::fs::rename(cli, &away).unwrap();
    let missing = run(&["service", "enable"]);
    std::fs::rename(&away, cli).unwrap();
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("Tailscale 계정을 확인하지 못했어요"), "{missing:?}");

    // 사용자가 바꿀 수 있는 CLI 는 부르지 않는다
    powershell("icacls 'C:\\Program Files\\Tailscale\\tailscale.exe' /grant '*S-1-5-32-545:(M)'");
    let loose = run(&["service", "install"]);
    powershell("icacls 'C:\\Program Files\\Tailscale\\tailscale.exe' /remove '*S-1-5-32-545'");
    assert_eq!(loose.status.code(), Some(11), "{loose:?}");
    assert!(String::from_utf8_lossy(&loose.stderr).contains("S-1-5-32-545"), "{loose:?}");
    assert_eq!(lock("status").state, ScreenLockState::Off, "반쯤 깔린 것이 없다");
}

#[test]
fn a_service_in_a_users_folder_does_nothing() {
    let Some(_one) = alone() else { return };
    installed();
    let dir = std::env::temp_dir().join(format!("thuminal-user-place-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("logs")).unwrap();
    let copy = dir.join("thuminal-screen.exe");
    std::fs::copy(exe(), &copy).unwrap();
    // 누가 우리 실행 파일을 사용자의 폴더에서 SYSTEM 으로 돌리게 등록해도
    for what in ["run", "host"] {
        powershell(&format!("New-Service thuminal-trust-test -BinaryPathName '\"{}\" service {what}' | Out-Null", copy.display()));
        let started = powershell("try { Start-Service thuminal-trust-test -ErrorAction Stop; 'started' } catch { \"$_\" }");
        println!("{what}: {started}");
        powershell("sc.exe delete thuminal-trust-test");
        assert_ne!(started.trim(), "started");
        until("서비스 지우기", Duration::from_secs(10), || powershell("(Get-Service thuminal-trust-test -ErrorAction SilentlyContinue | Measure-Object).Count").trim() == "0");
    }
    assert_eq!(std::fs::read_dir(dir.join("logs")).unwrap().count(), 0, "사용자의 폴더에는 로그도 쓰지 않는다");
    std::fs::remove_dir_all(&dir).unwrap();
    // SYSTEM 이 아니면 깔린 것도 돌지 않는다
    for what in ["run", "host"] {
        let out = std::process::Command::new(PROGRAM).args(["service", what]).output().unwrap();
        assert!(!out.status.success(), "{what}: {out:?}");
    }
}

#[test]
fn runs_as_system_only_while_the_daemon_asks() {
    let Some(_one) = alone() else { return };
    installed();
    block_on(async {
        let daemon = Daemon::start().await;
        let helper = processes("service host");
        println!("{helper}");
        assert!(helper.contains("SYSTEM") && helper.contains(&format!("세션 {}", session())), "{helper}");
        // 연결을 놓으면 내려간다
        drop(daemon);
        until("도우미가 내려가기", Duration::from_secs(8), || processes("service host").trim().is_empty());

        // 새 데몬이 부탁하면 앞의 것이 비킨다
        let first = Daemon::start().await;
        let second = Daemon::start_again(&first).await;
        assert_eq!(processes("service host").trim().lines().count(), 1);
        drop(second);
        drop(first);

        // 다른 버전이 부탁하면 거절한다
        let (answer, _held) = ask(&Ask::Launch { version: VERSION + 1 }).await;
        assert!(matches!(&answer, Answer::Refused { message } if message.contains("버전")), "{answer:?}");
    });
}

#[test]
fn stopping_the_service_takes_the_helper_down() {
    let Some(_one) = alone() else { return };
    installed();
    block_on(async {
        let mut daemon = Daemon::start().await;
        powershell("Stop-Service thuminal-screen");
        assert!(processes("service host").trim().is_empty(), "멈춘 뒤에는 남지 않는다");
        daemon.left().await;
    });
    assert_eq!(lock("status").state, ScreenLockState::Broken);
    powershell("Start-Service thuminal-screen");
    until("서비스가 다시 답하기", Duration::from_secs(10), || lock("status").state == ScreenLockState::On);
}

// ───────────── 이 컴퓨터의 프로그램이 권한을 빌리려 할 때 ─────────────

#[test]
fn refuses_127_0_0_1() {
    refuses(&["127.0.0.1", "127.9.9.9", "::1", "::ffff:127.0.0.1"], "자기 화면");
}

#[test]
fn refuses_the_addresses_of_this_computer() {
    let own = powershell("(Get-NetIPAddress).IPAddress | ForEach-Object { ($_ -split '%')[0] }");
    let own: Vec<&str> = own.split_whitespace().collect();
    assert!(std::env::var_os("THUMINAL_INSTALL_TESTS").is_none() || own.contains(&ME), "{own:?}");
    refuses(&own, "자기 화면");
}

#[test]
fn refuses_addresses_outside_tailscale() {
    refuses(&["192.168.77.5", "8.8.8.8", "2001:db8::9"], "Tailscale로만");
}

/// 이 주소들을 들이라고 하면 그 까닭으로 거절한다
fn refuses(from: &[&str], why: &str) {
    let Some(_one) = alone() else { return };
    installed();
    block_on(async {
        let mut daemon = Daemon::start().await;
        for at in from {
            let answer = daemon.admit(at, ME, &ticket()).await;
            println!("{at}: {answer:?}");
            assert!(answer.unwrap_err().contains(why), "{at}");
        }
    });
}

#[test]
fn refuses_other_accounts() {
    let Some(_one) = alone() else { return };
    installed();
    block_on(async {
        let mut daemon = Daemon::start().await;
        daemon.admit(PEER, ME, &ticket()).await.unwrap();
        // 상대가 다른 사람의 기기다
        tailscale_says("https://controlplane.tailscale.com", 7, 8);
        assert!(daemon.admit(PEER, ME, &ticket()).await.unwrap_err().contains("같은 Tailscale 계정"));
        // 이 컴퓨터의 Tailscale 을 자기 계정으로 바꿔 로그인했다
        tailscale_says("https://controlplane.tailscale.com", 8, 8);
        assert!(daemon.admit(PEER, ME, &ticket()).await.unwrap_err().contains("계정이 달라요"));
        // 번호를 흉내 내는 제어 서버로 바꿨다
        tailscale_says("https://evil.example", 7, 7);
        assert!(daemon.admit(PEER, ME, &ticket()).await.unwrap_err().contains("계정이 달라요"));
        tailscale_says("https://controlplane.tailscale.com", 7, 7);
        daemon.admit(PEER, ME, &ticket()).await.unwrap();
    });
}

#[test]
fn does_not_trust_what_the_daemon_sends() {
    let Some(_one) = alone() else { return };
    installed();
    block_on(async {
        let mut daemon = Daemon::start().await;
        for bad in ["", "짧다", "../../../../Windows/System32", "\" & calc.exe", &"a".repeat(5000)] {
            assert!(daemon.admit(PEER, ME, bad).await.unwrap_err().contains("표"), "{bad:.40}");
        }
        for listen in ["0.0.0.0", "127.0.0.1", PEER] {
            assert!(daemon.admit(PEER, listen, &ticket()).await.unwrap_err().contains("내보내지 않아요"), "{listen}");
        }
        // 다른 기기에게 준 표를 이 컴퓨터에서 쓰지 못한다
        let ticket = ticket();
        let door = daemon.admit(PEER, ME, &ticket).await.unwrap();
        let direct = Watching::connect((ME.parse::<IpAddr>().unwrap(), door.0).into(), &door.1, &ticket).await;
        assert!(direct.is_err(), "이 컴퓨터에서 붙었다");
    });
}

#[test]
fn refuses_another_users_daemon() {
    let Some(_one) = alone() else { return };
    installed();
    let note = Path::new(r"C:\Users\Public\squatter.txt");
    let _ = std::fs::remove_file(note);
    // 다른 사용자가 우리 데몬의 이름을 먼저 차지하고, 붙는 것을 기다린다
    let name = peer::daemon_pipe();
    let mut squatter = as_other(&format!(
        "$p = [IO.Pipes.NamedPipeServerStream]::new('{name}', 'InOut', 1, 'Byte', 'Asynchronous'); 'ready' > {0}; $p.WaitForConnection(); 'connected' >> {0}; $b = [byte[]]::new(64); $n = $p.Read($b, 0, 64); \"read $n\" >> {0}",
        note.display()
    ));
    let said = || std::fs::read(note).map(|b| String::from_utf16_lossy(&b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect::<Vec<_>>())).unwrap_or_default();
    until("차지하기", Duration::from_secs(30), || said().contains("ready"));
    block_on(async {
        let (answer, mut held) = ask(&Ask::Launch { version: VERSION }).await;
        assert_eq!(answer, Answer::Started);
        // 도우미는 붙어 보고 바로 그만둔다
        assert_eq!(held.answer(Duration::from_secs(10)).await, Answer::Ended);
    });
    let log = std::fs::read_to_string(format!(r"{LOGS}\helper.log")).unwrap();
    println!("{log}");
    until("읽기가 끝나기", Duration::from_secs(10), || said().contains("read"));
    squatter.kill();
    println!("{}", said());
    assert!(log.contains("다른 사용자의 데몬"));
    assert!(said().contains("read 0"), "아무 말도 하지 않는다");
}

#[test]
fn refuses_requests_from_another_user() {
    let Some(_one) = alone() else { return };
    installed();
    let note = Path::new(r"C:\Users\Public\asker.txt");
    let _ = std::fs::remove_file(note);
    let mut asker = as_other(&format!(
        "$p = [IO.Pipes.NamedPipeClientStream]::new('.', 'ProtectedPrefix\\Administrators\\thuminal-screen', [IO.Pipes.PipeDirection]::InOut); \
         & {{ try {{ $p.Connect(3000); $w = [IO.StreamWriter]::new($p); $w.Write('{{\"ask\":\"launch\",\"version\":{VERSION}}}' + [char]10); $w.Flush(); [IO.StreamReader]::new($p).ReadLine() }} catch {{ \"error $_\" }} }} > {}.part; Move-Item {0}.part {0}",
        note.display()
    ));
    until("답", Duration::from_secs(30), || note.exists());
    asker.kill();
    let said = powershell(&format!("Get-Content {}", note.display()));
    println!("{said}");
    assert!(said.contains("refused") || said.contains("denied"), "{said}");
    assert!(processes("service host").trim().is_empty());
}

#[test]
fn only_the_helper_can_send_ctrl_alt_del() {
    let Some(_one) = alone() else { return };
    installed();
    block_on(async {
        let (answer, _held) = ask(&Ask::Attention).await;
        assert!(matches!(&answer, Answer::Refused { message } if message.contains("도우미만")), "{answer:?}");
    });
    assert_eq!(input_desktop(), "Default");
}

// ───────────── 다른 기기에서 보고 조작하기 ─────────────

#[test]
fn shows_and_unlocks_the_lock_screen() {
    let Some(_one) = alone() else { return };
    installed();
    let password = known_password();
    block_on(async {
        let mut daemon = Daemon::start().await;
        let mut v = daemon.watch().await;
        assert!(v.can.secure_attention && v.can.files);
        until("보통 화면", Duration::from_secs(20), || input_desktop() == "Default");
        let usual = v.picture("lock-1-desktop").await;

        lock_this_computer();
        until("잠기기", Duration::from_secs(10), || input_desktop() != "Default");
        // 잠금 화면으로 넘어가 새 그림이 온다
        let locked = v.changed_from(&usual, 0.05, "lock-2-locked").await;
        assert_eq!(cannot_see(), "잠금 화면이라 볼 수 없어요. 그 컴퓨터의 설정 → 원격 접속에서 켤 수 있어요");

        // Ctrl+Alt+Del 을 눌러야 암호를 묻는다
        v.viewer.secure_attention();
        let asking = v.changed_from(&locked, 0.002, "lock-3-after-ctrl-alt-del").await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        v.type_text(&password).await;
        v.changed_from(&asking, 0.0001, "lock-4-typed").await;
        v.press(&["Enter"]).await;
        until("풀리기", Duration::from_secs(15), || input_desktop() == "Default");
        println!("입력 데스크톱: {}", input_desktop());
        v.changed_from(&asking, 0.05, "lock-5-unlocked").await;
        print_log("잠금 화면");
    });
}

#[test]
fn shows_and_answers_the_consent_prompt() {
    let Some(_one) = alone() else { return };
    installed();
    let password = known_password();
    let proof = Path::new(r"C:\Users\Public\elevated.txt");
    let _ = std::fs::remove_file(proof);
    block_on(async {
        let mut daemon = Daemon::start().await;
        let mut v = daemon.watch().await;
        until("보통 화면", Duration::from_secs(20), || input_desktop() == "Default");
        let usual = v.picture("uac-1-desktop").await;
        // 관리자가 아닌 사용자가 관리자 권한으로 무엇을 실행하려 한다. CI 의 관리자(기본 Administrator)는 묻지 않게 되어 있어 이렇게 한다
        let _asking = as_other(&format!("Start-Process cmd.exe -Verb RunAs -WindowStyle Hidden -ArgumentList '/c \"whoami /groups > {}\"'", proof.display()));
        until("승인 창", Duration::from_secs(30), || input_desktop() != "Default");
        let asked = v.changed_from(&usual, 0.02, "uac-2-prompt").await;
        assert_eq!(cannot_see(), "관리자 승인 창이 떠 있어 볼 수 없어요. 그 컴퓨터의 설정 → 원격 접속에서 켤 수 있어요");
        v.type_text(&password).await;
        v.changed_from(&asked, 0.0001, "uac-3-typed").await;
        v.press(&["Enter"]).await;
        until("승인되기", Duration::from_secs(15), || std::fs::read(proof).is_ok_and(|b| b.len() > 100) && input_desktop() == "Default");
        v.picture("uac-4-after").await;
        print_log("승인 창");
    });
    let groups = powershell(&format!("Get-Content {}", proof.display()));
    assert!(groups.contains("High Mandatory Level"), "{groups}");
}

#[test]
fn files_are_written_with_the_users_rights() {
    let Some(_one) = alone() else { return };
    installed();
    let name = format!("thuminal-받은-{}.txt", std::process::id());
    let from = std::env::temp_dir().join(&name);
    std::fs::write(&from, "안녕").unwrap();
    block_on(async {
        let mut daemon = Daemon::start().await;
        let v = daemon.watch().await;
        v.try_send(&from).await.unwrap();
    });
    let downloads = Path::new(&std::env::var("USERPROFILE").unwrap()).join("Downloads");
    let at = downloads.join(&name);
    assert_eq!(std::fs::read_to_string(&at).unwrap(), "안녕");
    std::fs::remove_file(&at).unwrap();

    // 이 사용자가 쓸 수 없으면 도우미도 쓰지 못한다. SYSTEM 에게는 막지 않았다
    let user = std::env::var("USERNAME").unwrap();
    powershell(&format!("icacls '{}' /deny '{user}:(W)'", downloads.display()));
    let refused = block_on(async {
        let mut daemon = Daemon::start().await;
        let v = daemon.watch().await;
        v.try_send(&from).await
    });
    powershell(&format!("icacls '{}' /remove:d '{user}'", downloads.display()));
    std::fs::remove_file(&from).unwrap();
    assert!(refused.unwrap_err().contains("권한이 없어요"));
    assert!(!at.exists());
}

#[test]
fn sound_comes_from_the_users_process() {
    let Some(_one) = alone() else { return };
    installed();
    if powershell("(Get-PnpDevice -Class AudioEndpoint -Status OK -ErrorAction SilentlyContinue | Measure-Object).Count").trim() == "0" {
        println!("이 컴퓨터에는 소리 장치가 없어 보지 못했다");
        return;
    }
    block_on(async {
        let mut daemon = Daemon::start().await;
        let v = daemon.watch().await;
        v.viewer.audio(true);
        until("소리 프로세스", Duration::from_secs(10), || !processes("service sound").trim().is_empty());
        let who = processes("service sound");
        println!("{who}");
        assert!(who.contains(&std::env::var("USERNAME").unwrap()), "{who}");
        play_tone();
        let heard = v.next(Duration::from_secs(10), |e| matches!(e, Event::Sound(_)));
        println!("{heard:?}");
        v.viewer.audio(false);
        until("소리 프로세스가 끝나기", Duration::from_secs(10), || processes("service sound").trim().is_empty());
    });
}

#[test]
fn lets_go_when_the_account_changes() {
    let Some(_one) = alone() else { return };
    installed();
    block_on(async {
        let mut daemon = Daemon::start().await;
        let v = daemon.watch().await;
        tailscale_says("https://controlplane.tailscale.com", 9, 9);
        let Event::Disconnected(why) = v.next(Duration::from_secs(20), |e| matches!(e, Event::Disconnected(_))) else { unreachable!() };
        tailscale_says("https://controlplane.tailscale.com", 7, 7);
        assert_eq!(why, Some(Ended::Refused));
    });
}

/// 사용자 권한 도우미가 볼 수 없다고 알리는 글
fn cannot_see() -> String {
    let out = run(&["monitors"]);
    assert!(!out.status.success(), "{out:?}");
    String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or_default().into()
}

/// 이 컴퓨터의 관리자들의 암호를 아는 것으로 바꾼다
fn known_password() -> String {
    // 화면에서 칠 수 있게 글자와 숫자만 쓴다
    let password = format!("Tm7{}", &ticket()[..9]);
    // 승인 창은 관리자 가운데 하나를 골라 보인다
    powershell(&format!("Get-LocalGroupMember -SID S-1-5-32-544 | ForEach-Object {{ net user ($_.Name -split '\\\\')[-1] {password} }}"));
    password
}

/// 친 암호나 키가 로그에 없는지도 본다
fn print_log(what: &str) {
    for file in ["service.log", "helper.log"] {
        let log = std::fs::read_to_string(format!(r"{LOGS}\{file}")).unwrap_or_default();
        println!("── {what}: {file}\n{log}");
        assert!(!log.contains("Tm7") && !log.contains("key"), "키 입력을 적었다");
    }
}
