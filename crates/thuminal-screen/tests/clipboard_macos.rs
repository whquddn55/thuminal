//! macOS 의 클립보드 공유를 끝에서 끝까지 본다: 다른 프로그램이 복사 → 도우미 앱 → 데몬 → 다른 데몬, 그리고 거꾸로.
//! 클립보드가 하나뿐이라 도우미는 한쪽(a)에만 있고, 다른 쪽은 기록만 맞춘다. 이 맥의 진짜 클립보드를 덮어쓰므로 쓰고 있는 맥에서는
//! 돌리지 않는다 (`THUMINAL_LIVE=1` 이나 CI 에서만).
#![cfg(target_os = "macos")]

mod computer;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use computer::{Desk, Net, free_port, wait};
use thuminal_protocol::*;

/// 이 맥의 클립보드를 보는 도우미 앱
struct Mac;

impl Desk for Mac {
    fn helper(&self, dir: &Path) -> PathBuf {
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts/bundle-screen-app.sh");
        assert!(Command::new(script).arg(env!("CARGO_BIN_EXE_thuminal-screen")).arg(dir).arg("debug").status().unwrap().success());
        dir.join("thuminal-screen.app")
    }
}

type Computer = computer::Computer<Mac>;

/// 클립보드도 도우미를 찾는 길(이 프로세스의 자식)도 하나라 한 번에 하나씩 한다
static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn skip() -> bool {
    std::env::var_os("CI").is_none() && std::env::var_os("THUMINAL_LIVE").is_none()
}

fn run(program: &str, args: &[&str], input: &str) -> String {
    use std::io::Write;
    let mut c = Command::new(program).args(args).env("LC_ALL", "en_US.UTF-8").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    c.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let out = c.wait_with_output().unwrap();
    assert!(out.status.success(), "{program} {args:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn copy(text: &str) {
    run("pbcopy", &[], text);
}

fn paste() -> String {
    run("pbpaste", &[], "")
}

fn script(s: &str) -> String {
    run("osascript", &["-e", s], "").trim().to_string()
}

/// AppKit 으로 클립보드에 넣는 다른 프로그램. `p` 가 비운 클립보드다
fn put(what: &str) {
    run("osascript", &["-l", "JavaScript", "-e", &format!("ObjC.import('AppKit'); const p = $.NSPasteboard.generalPasteboard; p.clearContents; {what}")], "");
}

/// 권한의 주인인 프로세스. 헤더에 없는 함수라 실행할 때 찾는다
fn responsible(pid: u32) -> Option<u32> {
    unsafe extern "C" {
        fn dlsym(handle: *mut std::ffi::c_void, name: *const std::ffi::c_char) -> *mut std::ffi::c_void;
    }
    type Ask = unsafe extern "C" fn(i32) -> i32;
    // SAFETY: 이름으로 찾은 함수를 알려진 서명으로 부른다. -2 는 RTLD_DEFAULT 다
    unsafe {
        let found = dlsym(-2isize as _, c"responsibility_get_pid_responsible_for_pid".as_ptr());
        (!found.is_null()).then(|| std::mem::transmute::<*mut std::ffi::c_void, Ask>(found)(pid as i32) as u32)
    }
}

/// 시험이 떨어지면 도우미의 기록을 찍는다
struct Log(PathBuf);

impl Drop for Log {
    fn drop(&mut self) {
        if std::thread::panicking() {
            println!("{}\n지금 클립보드: {}", std::fs::read_to_string(&self.0).unwrap_or_default(), script("clipboard info"));
        }
    }
}

fn helpers() -> Vec<u32> {
    let out = Command::new("pgrep").args(["-P", &std::process::id().to_string(), "thuminal-screen"]).output().unwrap();
    String::from_utf8(out.stdout).unwrap().lines().map(|l| l.parse().unwrap()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn copies_go_both_ways() {
    if skip() {
        return;
    }
    let _one = ONE.lock().await;
    let net: Net = vec![("a", free_port()), ("b", free_port())];
    let (a, b) = (Computer::start("a", &net, Some(Mac)).await, Computer::start("b", &net, None).await);
    let _log = Log(a.home().join("logs/clipboard.log"));
    assert!(a.status().await.available);
    copy("켜기 전");
    a.look().await;
    b.look().await;
    a.on().await;
    a.ready().await;
    a.linked(1).await;
    b.linked(1).await;
    assert!(a.texts().await.is_empty(), "켜기 전에 복사한 것은 남기지 않는다");
    // 앱 안의 실행 파일을 바로 띄워도 권한의 주인은 데몬이 아니라 도우미다
    let pids = helpers();
    assert_eq!(pids.len(), 1, "{pids:?}");
    println!("도우미 {} 의 책임 프로세스 {:?}, 시험은 {}", pids[0], responsible(pids[0]), std::process::id());
    assert_eq!(responsible(pids[0]), Some(pids[0]));

    // 글
    let start = Instant::now();
    copy("안녕 b");
    wait("b 에 글이 온다", async || b.texts().await == ["안녕 b"]).await;
    println!("글 복사 → 다른 컴퓨터의 기록 {:?}", start.elapsed());

    // 그림
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let icon = root.join("그림.png");
    let icns = concat!(env!("CARGO_MANIFEST_DIR"), "/../../apps/desktop/src-tauri/icons/icon.icns");
    run("sips", &["-s", "format", "png", icns, "--out", icon.to_str().unwrap()], "");
    let start = Instant::now();
    script(&format!("set the clipboard to (read (POSIX file \"{}\") as «class PNGf»)", icon.display()));
    wait("b 에 그림이 온다", async || b.clips().await.first().is_some_and(|c| c.kind == ClipKind::Image && c.state == ClipState::Here)).await;
    println!("그림 {}KB 복사 → 다른 컴퓨터 {:?}", std::fs::metadata(&icon).unwrap().len() / 1024, start.elapsed());
    assert_eq!(b.clips().await[0].size, std::fs::metadata(&icon).unwrap().len());

    // 비밀로 표시한 것은 남지 않는다
    put("p.setStringForType('hunter2', 'public.utf8-plain-text'); p.setStringForType('', 'org.nspasteboard.ConcealedType')");
    assert_eq!(paste(), "hunter2");
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(a.clips().await.len(), 2);

    // 파일. AppleScript 의 `set the clipboard to POSIX file` 은 아무도 보지 않아도 가끔 빈 클립보드를 남겨 쓰지 않는다
    let file = root.join("한글 파일.txt");
    std::fs::write(&file, "내용").unwrap();
    put(&format!("p.writeObjects($.NSArray.arrayWithObject($.NSURL.fileURLWithPath('{}')))", file.display()));
    wait("b 에 파일이 온다", async || b.clips().await[0].kind == ClipKind::Files && b.clips().await[0].state == ClipState::Here).await;
    assert_eq!(b.texts().await, ["한글 파일.txt", "", "안녕 b"]);

    // b 가 옛것을 다시 복사하면 이 맥의 클립보드에 들어오고, 그것을 새 복사로 되돌려 보내지 않는다
    let again = async |n: usize| {
        let id = b.clips().await[n].id;
        b.c.request(Request::CopyClip { id }).await.unwrap();
    };
    again(2).await;
    let took = wait("이 맥에 글을 붙여 넣는다", async || paste() == "안녕 b").await;
    println!("다른 컴퓨터에서 복사 → 이 맥에 붙여 넣기 {took:?}");
    again(2).await;
    wait("이 맥에 그림을 붙여 넣는다", async || script("clipboard info").contains("PNGf")).await;
    again(2).await;
    let furl = "POSIX path of (the clipboard as «class furl»)";
    wait("이 맥에 파일을 붙여 넣는다", async || script("clipboard info").contains("furl")).await;
    let got = script(furl);
    println!("받은 파일 {got}");
    assert_eq!(std::fs::read_to_string(&got).unwrap(), "내용");
    let names: Vec<_> = std::fs::read_dir(Path::new(&got).parent().unwrap()).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(names, ["한글 파일.txt"], "이름의 한글이 자모로 풀리지 않는다");
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(a.texts().await, ["한글 파일.txt", "", "안녕 b"]);

    // 지우면 이 맥의 클립보드에서도 사라진다
    b.c.request(Request::RemoveClips { ids: vec![], all: true }).await.unwrap();
    wait("이 맥의 클립보드도 비운다", async || script("clipboard info").is_empty()).await;

    // 끄면 도우미가 끝난다
    a.set(Request::SetClipboard { on: Some(false), paused: None, pause_minutes: None, limit: None }).await;
    wait("도우미가 끝난다", async || helpers().is_empty()).await;
    let log = std::fs::read_to_string(a.home().join("logs/clipboard.log")).unwrap();
    assert!(log.contains("clipboard_ended"), "{log}");
}

/// 데몬이 하듯 앱 안의 실행 파일을 바로 띄운다
fn spawn(app: &Path, home: &Path) -> Child {
    let log = std::fs::File::create(home.join("helper.log")).unwrap();
    Command::new(app.join("Contents/MacOS/thuminal-screen")).arg("clipboard").arg("--home").arg(home).stdin(Stdio::piped()).stderr(log).spawn().unwrap()
}

/// 도우미는 권한의 주인이 되려고 같은 pid 로 자기를 다시 띄운다. 그 뒤에도 표준 입력과 종료 코드가 데몬에 이어진다
#[tokio::test(flavor = "multi_thread")]
async fn the_helper_keeps_stdin_and_exit_code() {
    if skip() {
        return;
    }
    let _one = ONE.lock().await;
    let net: Net = vec![("a", free_port())];
    let a = Computer::start("a", &net, None).await;
    a.on().await;
    let app = Mac.helper(a.home());
    let mut child = spawn(&app, a.home());
    let log = a.home().join("helper.log");
    wait("도우미가 붙는다", async || std::fs::read_to_string(&log).unwrap().contains("clipboard_ready")).await;
    assert_eq!(responsible(child.id()), Some(child.id()), "다시 떠서 권한의 주인이 됐다");
    assert!(child.try_wait().unwrap().is_none());
    drop(child.stdin.take());
    let start = Instant::now();
    assert_eq!(child.wait().unwrap().code(), Some(0));
    println!("표준 입력을 닫고 {:?} 뒤에 끝났다", start.elapsed());

    // 붙을 데몬이 없으면 1 로 끝난다
    let alone = tempfile::Builder::new().prefix("thmc").tempdir_in("/tmp").unwrap();
    let mut child = spawn(&app, alone.path());
    assert_eq!(child.wait().unwrap().code(), Some(1), "{}", std::fs::read_to_string(alone.path().join("helper.log")).unwrap());
}

/// 앞으로의 macOS 처럼 다른 앱이 복사한 것을 읽을 때 묻게 켠 뒤에만 한다 (screen.yml "붙여넣기 권한").
/// 창은 한 번만 뜨고, 한 번 허용한 뒤로는 시스템 설정에서 늘 허용할 때까지 읽지 않는다
#[tokio::test(flavor = "multi_thread")]
#[ignore = "macOS 설정을 바꾼 뒤에만"]
async fn asks_at_most_once() {
    use thuminal_screen_core::{InputSink, MouseButton, ScreenSource};
    use thuminal_screen_macos::{MacInput, Screens};
    let _one = ONE.lock().await;
    let net: Net = vec![("a", free_port())];
    let a = Computer::start("a", &net, Some(Mac)).await;
    let path = a.home().join("logs/clipboard.log");
    let _log = Log(path.clone());
    a.on().await;
    a.ready().await;
    // 도우미가 띄운 창의 가운데. 화면에 대한 비율이다
    let asking = async |name: &str| {
        tokio::time::sleep(Duration::from_secs(3)).await;
        if let Some(dir) = std::env::var_os("THUMINAL_PROBE_DIR") {
            let _ = Command::new("screencapture").arg("-x").arg(Path::new(&dir).join(format!("mac-paste-{name}.png"))).status();
        }
        let list = "ObjC.import('CoreGraphics'); ObjC.import('AppKit'); const s = $.NSScreen.screens.objectAtIndex(0).frame.size; \
            ObjC.deepUnwrap(ObjC.castRefToObject($.CGWindowListCopyWindowInfo(1, 0))).filter(w => w.kCGWindowOwnerName.startsWith('thuminal')) \
            .map(w => w.kCGWindowBounds).map(b => (b.X + b.Width / 2) / s.width + ' ' + (b.Y + b.Height * 0.72) / s.height).join('\\n')";
        let found = run("osascript", &["-l", "JavaScript", "-e", list], "");
        println!("{name}: 창 {found:?}");
        found.lines().filter_map(|l| l.split_once(' ')).map(|(x, y)| (x.parse::<f32>().unwrap(), y.trim().parse::<f32>().unwrap())).collect::<Vec<_>>()
    };
    copy("첫째");
    let windows = asking("asked").await;
    assert_eq!(windows.len(), 1, "처음에는 묻는다");
    // 위 단추가 허용이다
    let m = Screens.monitors().unwrap().into_iter().find(|m| m.primary).unwrap();
    let mut mouse = MacInput::new().unwrap();
    mouse.move_to(m.id, windows[0].0, windows[0].1).unwrap();
    mouse.button(MouseButton::Left, true).unwrap();
    std::thread::sleep(Duration::from_millis(80));
    mouse.button(MouseButton::Left, false).unwrap();
    wait("허용하면 읽는다", async || a.texts().await == ["첫째"]).await;
    for text in ["둘째", "셋째"] {
        copy(text);
        assert!(asking(text).await.is_empty(), "다시 묻지 않는다");
    }
    assert_eq!(a.texts().await, ["첫째"], "묻게 되어 있으면 읽지 않는다");
    let log = std::fs::read_to_string(&path).unwrap();
    assert_eq!(log.matches("pasteboard_not_allowed").count(), 1, "까닭을 한 번 적는다");

    // 설정 → 권한에 줄이 보인다
    let (app, out) = (a.home().join("thuminal-screen.app"), a.home().join("access.json"));
    run("open", &["-n", "-g", app.to_str().unwrap(), "--args", "permissions", "--out", out.to_str().unwrap()], "");
    wait("권한을 적는다", async || std::fs::read_to_string(&out).is_ok_and(|t| t.contains("\"clipboard\":false"))).await;
    run("open", &["x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension?Privacy_Pasteboard"], "");
    tokio::time::sleep(Duration::from_secs(5)).await;
    asking("settings").await;
    let _ = Command::new("killall").arg("System Settings").status();
}
