//! 모니터가 없는 Linux 컴퓨터에 가상 화면을 만든다.
//!
//! 화면이 없으면 앱도 원격 제어도 뜰 자리가 없다. systemd 사용자 서비스가 `virtual run` 을 켜 두고, 꽂힌 모니터도 볼 수 있는 화면도
//! 없을 때만 X 서버(Xvfb)와 데스크톱을 띄운다. 다른 프로그램이 만든 화면이 있으면 그것을 쓰도록 기다리기만 한다. 관리자 권한은 쓰지
//! 않고, 로그인하지 않아도 부팅하면 뜨게 linger 를 켠다. 앱은 데스크톱의 자동 실행(`~/.config/autostart`)이 띄운다.

use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use thuminal_protocol::paths::Paths;
use thuminal_protocol::{VirtualScreen, VirtualScreenState};
use thuminal_screen_x11::{Display, Held, Keys, VIRTUAL_AUTH, X11};
use tokio::process::{Child, Command};
use tracing::{info, warn};

const UNIT: &str = "thuminal-virtual-screen.service";
/// 보는 쪽이 해상도를 맞출 수 있는 가장 큰 크기. 만든 뒤에는 `SIZE` 로 줄여 쓴다
const LARGEST: &str = "5120x2880x24";
const SIZE: (u32, u32) = (1920, 1080);
/// 화면이 없을 때 다시 보는 틈
const POLL: Duration = Duration::from_secs(5);
/// 다른 화면이 있을 때 다시 보는 틈. 프로세스를 훑으므로 드물게 본다
const IDLE: Duration = Duration::from_secs(30);
const START: Duration = Duration::from_secs(15);
/// 데스크톱이 이보다 빨리 끝나면 되풀이해 죽는 것으로 보고 점점 드물게 띄운다
const STEADY: Duration = Duration::from_secs(60);
const RETRY_MAX: Duration = Duration::from_secs(120);

/// 가벼운 것부터. 그래픽 카드 없이 그리므로 무거운 데스크톱은 뒤에 둔다
const DESKTOPS: [(&str, &[&str], &str); 8] = [
    ("startxfce4", &[], "XFCE"),
    ("mate-session", &[], "MATE"),
    ("startlxqt", &[], "LXQt"),
    ("startlxde", &[], "LXDE"),
    ("cinnamon-session", &[], "X-Cinnamon"),
    ("startplasma-x11", &[], "KDE"),
    ("openbox-session", &[], "openbox"),
    ("gnome-session", &["--builtin"], "GNOME"),
];

/// 데스크톱에 물려주지 않는 것. 사용자 systemd 에는 다른 화면의 값이 들어 있기도 하다
const DROPPED: [&str; 10] = [
    "WAYLAND_DISPLAY",
    "DBUS_SESSION_BUS_ADDRESS",
    "SESSION_MANAGER",
    "XDG_SESSION_ID",
    "XDG_SEAT",
    "XDG_VTNR",
    "DESKTOP_SESSION",
    "GNOME_SHELL_SESSION_MODE",
    "INVOCATION_ID",
    "JOURNAL_STREAM",
];

/// 꽂힌 모니터가 없는가. `drm` 은 `/sys/class/drm`
fn no_monitor(drm: &Path, nvidia: bool) -> bool {
    let states: Vec<String> = std::fs::read_dir(drm).into_iter().flatten().flatten().filter_map(|e| std::fs::read_to_string(e.path().join("status")).ok()).collect();
    // NVIDIA 드라이버는 설정에 따라 단자를 알리지 않는다. 모르면 있는 것으로 친다
    !(states.is_empty() && nvidia) && !states.iter().any(|s| s.trim() == "connected")
}

fn headless() -> bool {
    no_monitor(Path::new("/sys/class/drm"), Path::new("/proc/driver/nvidia").exists())
}

fn has_screen() -> bool {
    X11::all().has_screen() || thuminal_screen_wayland::present()
}

fn dir(home: &Path) -> PathBuf {
    home.join("virtual")
}

fn installed(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(name).is_file()))
}

// ---- 켜고 끄기 ----

fn units() -> PathBuf {
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).or_else(|| dirs::home_dir().map(|h| h.join(".config")));
    config.unwrap_or_default().join("systemd/user")
}

/// 사용자 systemd 의 소켓이 있는 폴더. 데스크톱이 따로 띄운 D-Bus 안에서도 부를 수 있게 주소를 스스로 정한다
fn runtime() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(format!("/run/user/{}", thuminal_screen_x11::uid())))
}

fn systemctl(args: &[&str]) -> Result<String, String> {
    let at = runtime();
    let out = std::process::Command::new("systemctl")
        .arg("--user")
        .args(args)
        .env("DBUS_SESSION_BUS_ADDRESS", format!("unix:path={}", at.join("bus").display()))
        .env("XDG_RUNTIME_DIR", at)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("systemctl 을 실행하지 못했어요: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.success() { Ok(text) } else { Err(format!("systemctl {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim())) }
}

/// systemd 설정의 한 낱말
fn word(p: &Path) -> String {
    let s = p.display().to_string().replace('\\', "\\\\").replace('"', "\\\"").replace('%', "%%").replace('$', "$$");
    format!("\"{s}\"")
}

/// 서비스가 도는 실행 파일. 앱을 업데이트하면 설치본과 `runtime/` 의 자리가 바뀌므로 복사본을 둔다
fn copy_of(home: &Path) -> PathBuf {
    dir(home).join("thuminal-screen")
}

fn unit(home: &Path) -> String {
    format!(
        "# thuminal 이 만들었다. 설정 → 원격 접속의 \"가상 화면\" 이 켜고 끈다\n\
         [Unit]\nDescription=thuminal 가상 화면 (모니터가 없을 때)\nStartLimitIntervalSec=0\n\n\
         [Service]\nExecStart={} virtual run --home {}\nRestart=always\nRestartSec=5\n\
         # 터미널에서 돌던 것 하나가 메모리를 다 써도 화면은 남긴다\nOOMPolicy=continue\n\n\
         [Install]\nWantedBy=default.target\n",
        word(&copy_of(home)),
        word(home)
    )
}

/// 지금 실행 파일로 복사본을 바꾼다. 도는 것은 옛 파일을 쥐고 있어 그대로 산다
fn refresh(home: &Path) -> Result<(), String> {
    let (to, me) = (copy_of(home), std::env::current_exe().map_err(|e| e.to_string())?);
    let fail = |e: std::io::Error| format!("가상 화면 도우미를 복사하지 못했어요: {e}");
    let new = std::fs::read(me).map_err(fail)?;
    if std::fs::read(&to).is_ok_and(|old| old == new) {
        return Ok(());
    }
    std::fs::create_dir_all(dir(home)).map_err(fail)?;
    let half = to.with_extension("new");
    std::fs::write(&half, new).map_err(fail)?;
    std::fs::set_permissions(&half, std::fs::Permissions::from_mode(0o755)).map_err(fail)?;
    std::fs::rename(&half, &to).map_err(fail)
}

pub fn status(home: &Path) -> VirtualScreen {
    if !runtime().join("systemd/private").exists() {
        return VirtualScreen::default();
    }
    let on = units().join("default.target.wants").join(UNIT).exists();
    let ours = on && std::fs::read_to_string(units().join(UNIT)).is_ok_and(|t| t == unit(home));
    let mut problem = None;
    if ours && let Err(e) = refresh(home) {
        problem = Some(e);
    }
    let display = X11::all().virtual_display();
    if on && display.is_none() && !installed("Xvfb") {
        problem = Some("Xvfb가 없어 가상 화면을 만들 수 없어요. 터미널에서 sudo apt install xvfb를 실행해 주세요.".into());
    } else if on && systemctl(&["is-active", UNIT]).is_err() {
        problem = Some("가상 화면 서비스가 멈춰 있어요. 껐다가 다시 켜 주세요.".into());
    }
    VirtualScreen { state: if on { VirtualScreenState::On } else { VirtualScreenState::Off }, headless: headless(), display, problem }
}

pub fn set(home: &Path, on: bool) -> Result<VirtualScreen, String> {
    if status(home).state == VirtualScreenState::Unsupported {
        return Err("이 컴퓨터에서는 가상 화면을 만들 수 없어요. systemd 사용자 서비스가 필요해요.".into());
    }
    if on {
        refresh(home)?;
        let fail = |e: std::io::Error| format!("가상 화면 서비스를 등록하지 못했어요: {e}");
        std::fs::create_dir_all(units()).map_err(fail)?;
        std::fs::write(units().join(UNIT), unit(home)).map_err(fail)?;
        systemctl(&["daemon-reload"])?;
        systemctl(&["enable", "--now", UNIT])?;
        // 로그인하지 않아도 부팅하면 사용자 서비스가 뜨게 한다. 자기 것은 관리자 권한 없이 켤 수 있다
        // 로그인 세션 밖(데몬)에서 부르면 누구 것인지 알려 줘야 한다
        let linger = std::process::Command::new("loginctl").args(["enable-linger", &thuminal_screen_x11::uid().to_string()]).stdin(Stdio::null()).output();
        if !linger.as_ref().is_ok_and(|o| o.status.success()) {
            return Err("부팅할 때 저절로 켜지게 하지 못했어요. 터미널에서 loginctl enable-linger를 실행해 주세요.".into());
        }
    } else if X11::all().virtual_display().is_some() {
        // 지금 멈추면 그 화면의 앱과 터미널까지 꺼진다. 다음에 켤 때부터 만들지 않는다
        systemctl(&["disable", UNIT])?;
    } else {
        systemctl(&["disable", "--now", UNIT])?;
    }
    Ok(status(home))
}

// ---- 서비스 ----

/// 화면이 필요해질 때까지 지켜보다가 만든다. 스스로 끝나지 않는다
pub fn run(paths: Paths, settle: Duration) -> Result<(), String> {
    let at = dir(&paths.home);
    std::fs::create_dir_all(&at).map_err(|e| e.to_string())?;
    let auth = at.join(VIRTUAL_AUTH);
    // SAFETY: 아직 스레드가 하나다
    unsafe { std::env::set_var("XAUTHORITY", &auth) };
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    rt.block_on(async {
        info!(event = "virtual_screen_watching", headless = headless());
        // 부팅할 때 다른 화면(로그인한 데스크톱, 다른 프로그램의 가상 화면)이 먼저 뜰 틈을 준다
        tokio::time::sleep(settle).await;
        let mut missing = false;
        loop {
            let need = headless() && !has_screen();
            if need && missing {
                match session(&auth).await {
                    Ok(why) => warn!(event = "virtual_screen_ended", why),
                    Err(e) => warn!(event = "virtual_screen_failed", error = %e),
                }
                missing = headless();
            } else {
                // 화면이 잠깐 다시 뜨는 사이일 수 있어 두 번 이어 없을 때만 만든다
                missing = need;
            }
            tokio::time::sleep(if missing { POLL } else { IDLE }.min(settle)).await;
        }
    })
}

/// 아무도 쓰지 않는 번호. 로그인 화면이 쓰는 앞 번호를 피한다
fn free_number() -> Option<u32> {
    (90..200).find(|n| !Path::new(&format!("/tmp/.X11-unix/X{n}")).exists() && !Path::new(&format!("/tmp/.X{n}-lock")).exists())
}

/// 이 X 서버에만 맞는 새 열쇠
fn write_auth(file: &Path) -> std::io::Result<()> {
    let mut key = [0u8; 16];
    File::open("/dev/urandom")?.read_exact(&mut key)?;
    // 종류(FamilyWild) · 주소 · 번호(비우면 모두) · 이름 · 값
    let mut b = 0xffffu16.to_be_bytes().to_vec();
    for f in [b"".as_slice(), b"", b"MIT-MAGIC-COOKIE-1", &key] {
        b.extend((f.len() as u16).to_be_bytes());
        b.extend(f);
    }
    let _ = std::fs::remove_file(file);
    std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(file)?.write_all(&b)
}

/// X 서버와 데스크톱을 띄우고 X 서버가 끝날 때까지 지킨다
async fn session(auth: &Path) -> Result<String, String> {
    let number = free_number().ok_or("빈 화면 번호가 없다")?;
    write_auth(auth).map_err(|e| format!("열쇠를 쓰지 못했다: {e}"))?;
    let mut cmd = Command::new("Xvfb");
    cmd.arg(format!(":{number}")).args(["-screen", "0", LARGEST, "-nolisten", "tcp", "-noreset", "-s", "0", "-auth"]).arg(auth).stdin(Stdio::null()).kill_on_drop(true);
    thuminal_screen_x11::end_with_parent(cmd.as_std_mut());
    let mut x = cmd.spawn().map_err(|e| format!("Xvfb 를 실행하지 못했다: {e}"))?;
    let started = Instant::now();
    let display = loop {
        if let Ok(Some(s)) = x.try_wait() {
            return Err(format!("Xvfb 가 바로 끝났다: {s}"));
        }
        match Display::open(number, &mut Keys::default()) {
            Ok(d) => break d,
            Err(e) if started.elapsed() > START => return Err(e.to_string()),
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    };
    // 들고 있는 동안 이 크기다. 보는 쪽이 맞췄다 되돌리면 다시 이 크기가 된다
    let _size = Held::new(display, SIZE.0, SIZE.1).map_err(|e| warn!(event = "virtual_screen_size", error = %e)).ok();
    info!(event = "virtual_screen_started", display = number);
    let mut wait = POLL;
    loop {
        let born = Instant::now();
        let mut desktop = match desktop(number, auth) {
            Ok(d) => d,
            Err(e) => {
                warn!(event = "virtual_desktop_failed", error = %e);
                return Ok(ended(&mut x).await);
            }
        };
        tokio::select! {
            why = ended(&mut x) => return Ok(why),
            s = desktop.wait() => info!(event = "virtual_desktop_ended", status = ?s.map(|s| (s.code(), s.signal()))),
        }
        // 로그아웃했거나 죽었다. 화면은 두고 데스크톱만 다시 띄운다
        wait = if born.elapsed() > STEADY { POLL } else { (wait * 2).min(RETRY_MAX) };
        tokio::select! {
            why = ended(&mut x) => return Ok(why),
            () = tokio::time::sleep(wait) => {}
        }
    }
}

async fn ended(x: &mut Child) -> String {
    x.wait().await.map_or_else(|e| e.to_string(), |s| s.to_string())
}

/// 깔린 데스크톱을 띄운다. 다른 화면의 데스크톱과 섞이지 않게 D-Bus 를 따로 둔다
fn desktop(number: u32, auth: &Path) -> Result<Child, String> {
    let (program, args, name) = DESKTOPS.iter().find(|(p, ..)| installed(p)).ok_or("깔린 데스크톱이 없다 (sudo apt install xfce4)")?;
    let mut cmd = Command::new("dbus-run-session");
    cmd.args(["--", "sh", "-c"]);
    let input = [("ibus-daemon", "ibus", "ibus-daemon --daemonize --xim; exec \"$@\""), ("fcitx5", "fcitx", "fcitx5 -d; exec \"$@\"")].into_iter().find(|(p, ..)| installed(p));
    cmd.arg(input.map_or("exec \"$@\"", |(.., script)| script)).arg("thuminal-desktop-session").arg(program).args(*args);
    for (k, _) in std::env::vars_os() {
        let k = k.to_string_lossy().into_owned();
        if DROPPED.contains(&k.as_str()) || k.starts_with("THUMINAL_") {
            cmd.env_remove(k);
        }
    }
    if let Some((_, im, _)) = input {
        cmd.envs([("GTK_IM_MODULE", im), ("QT_IM_MODULE", im), ("CLUTTER_IM_MODULE", im)]).env("XMODIFIERS", format!("@im={im}"));
    }
    cmd.env("DISPLAY", format!(":{number}")).env("XAUTHORITY", auth).env("XDG_SESSION_TYPE", "x11").env("XDG_CURRENT_DESKTOP", name).env("XDG_RUNTIME_DIR", runtime());
    info!(event = "virtual_desktop_starting", program, input = input.map(|(p, ..)| p));
    cmd.stdin(Stdio::null()).spawn().map_err(|e| format!("데스크톱을 실행하지 못했다 (dbus-run-session): {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_whether_a_monitor_is_plugged_in() {
        let d = tempfile::tempdir().unwrap();
        let port = |name: &str, status: &str| {
            std::fs::create_dir_all(d.path().join(name)).unwrap();
            std::fs::write(d.path().join(name).join("status"), status).unwrap();
        };
        assert!(no_monitor(d.path(), false), "그래픽 카드가 없는 서버");
        assert!(!no_monitor(d.path(), true), "NVIDIA 가 단자를 알리지 않으면 모른다");
        port("card1-HDMI-A-1", "disconnected\n");
        assert!(no_monitor(d.path(), false) && no_monitor(d.path(), true));
        port("card1-DP-1", "connected\n");
        assert!(!no_monitor(d.path(), false));
    }

    #[test]
    fn unit_quotes_paths() {
        let u = unit(Path::new("/home/a b/100%"));
        assert!(u.contains("ExecStart=\"/home/a b/100%%/virtual/thuminal-screen\" virtual run --home \"/home/a b/100%%\"\n"), "{u}");
    }
}
