//! 도우미의 주 스레드. 모니터 이름(NSScreen) · 입력 소스(TIS) · 권한 창은 주 스레드의 앱 루프가 있어야 제대로 된다.

use std::ffi::CString;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};

static RUNNING: AtomicBool = AtomicBool::new(false);

/// 주 스레드에 앱 루프를 돌리고 `work` 는 다른 스레드에서 한다. `work` 가 끝나면 그 종료 코드로 프로세스를 끝낸다
pub fn run(work: impl FnOnce() -> i32 + Send + 'static) -> ! {
    let mtm = MainThreadMarker::new().expect("주 스레드에서 부른다");
    let app = NSApplication::sharedApplication(mtm);
    // Dock 과 ⌘Tab 에 보이지 않는다
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    // 창이 없는 앱은 macOS 가 재워(App Nap) 타이머가 몇 초씩 늦어진다
    let _awake = Activity::begin(NSActivityOptions::UserInitiatedAllowingIdleSystemSleep);
    RUNNING.store(true, Ordering::Release);
    // 지금의 실행 파일을 기억해 둔다
    replaced();
    std::thread::Builder::new()
        .name("helper".into())
        .spawn(move || {
            // 터지면 앱 루프만 남아 아무 일도 못 하는 프로세스가 된다
            let code = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or(101);
            std::process::exit(code)
        })
        .expect("스레드를 만들지 못했다");
    loop {
        app.run();
    }
}

/// 이 프로세스를 제 권한의 주인으로 만든다.
///
/// 앱이나 셸이 띄운 프로세스는 띄운 쪽이 책임 프로세스라 도우미 앱의 권한을 쓰지 못한다. 책임을 넘기는 옵션(Chromium · LLDB 도 쓰는,
/// 헤더에는 없는 함수)으로 같은 pid 에 자기를 다시 띄운다. 그 함수가 없거나 실패하면 그대로 이어 간다
pub fn own_permissions() {
    const DONE: &str = "THUMINAL_SCREEN_OWN";
    type Disclaim = unsafe extern "C" fn(*mut libc::posix_spawnattr_t, libc::c_int) -> libc::c_int;
    if std::env::var_os(DONE).is_some() {
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    let Ok(exe) = CString::new(exe.into_os_string().into_encoded_bytes()) else { return };
    let args: Vec<CString> = std::env::args_os().filter_map(|a| CString::new(a.into_encoded_bytes()).ok()).collect();
    let vars = std::env::vars_os().map(|(k, v)| [k.into_encoded_bytes(), v.into_encoded_bytes()].join(&b'=')).chain([format!("{DONE}=1").into_bytes()]);
    let vars: Vec<CString> = vars.filter_map(|v| CString::new(v).ok()).collect();
    let list = |v: &[CString]| -> Vec<*mut libc::c_char> { v.iter().map(|s| s.as_ptr().cast_mut()).chain([std::ptr::null_mut()]).collect() };
    let (argv, envp) = (list(&args), list(&vars));
    // SAFETY: 끝이 null 인 글 배열들을 넘긴다. 성공하면 이 프로세스가 새 실행으로 바뀌어 돌아오지 않는다
    unsafe {
        let found = libc::dlsym(libc::RTLD_DEFAULT, c"responsibility_spawnattrs_setdisclaim".as_ptr());
        if found.is_null() {
            return;
        }
        let disclaim = std::mem::transmute::<*mut libc::c_void, Disclaim>(found);
        let mut attr: libc::posix_spawnattr_t = std::mem::zeroed();
        if libc::posix_spawnattr_init(&mut attr) != 0 {
            return;
        }
        if disclaim(&mut attr, 1) == 0 && libc::posix_spawnattr_setflags(&mut attr, libc::POSIX_SPAWN_SETEXEC as libc::c_short) == 0 {
            libc::posix_spawn(std::ptr::null_mut(), exe.as_ptr(), std::ptr::null(), &attr, argv.as_ptr(), envp.as_ptr());
        }
        libc::posix_spawnattr_destroy(&mut attr);
    }
}

/// 표준 출력 · 오류를 이 파일에 이어 쓴다. LaunchServices 로 뜬 앱의 출력은 아무 데도 가지 않는다
pub fn log_to(path: &Path) -> std::io::Result<()> {
    let file = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    for out in [libc::STDOUT_FILENO, libc::STDERR_FILENO] {
        // SAFETY: 방금 연 파일과 표준 출력 번호를 넘긴다
        if unsafe { libc::dup2(file.as_raw_fd(), out) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

/// 이 프로세스가 뜬 뒤에 실행 파일이 새것으로 바뀌었나 (앱 업데이트)
pub fn replaced() -> bool {
    static FIRST: OnceLock<Option<u64>> = OnceLock::new();
    let now = || std::env::current_exe().and_then(std::fs::metadata).ok().map(|m| m.ino());
    let first = *FIRST.get_or_init(now);
    matches!((first, now()), (Some(a), Some(b)) if a != b)
}

/// 주 스레드에서 돌린다. 앱 루프가 없는 프로세스(단위 시험 등)면 영원히 기다리게 되므로 `None` 을 준다
pub fn on_main<R: Send>(f: impl FnOnce(MainThreadMarker) -> R + Send) -> Option<R> {
    if let Some(mtm) = MainThreadMarker::new() {
        return Some(f(mtm));
    }
    RUNNING.load(Ordering::Acquire).then(|| dispatch2::run_on_main(f))
}

/// 들고 있는 동안 macOS 가 이 프로세스를 재우지 않는다
pub struct Activity(Retained<ProtocolObject<dyn NSObjectProtocol>>);

// SAFETY: NSProcessInfo 의 활동 표식은 불투명한 값이고, 시작 · 끝은 어느 스레드에서나 할 수 있다
unsafe impl Send for Activity {}

impl Activity {
    pub fn begin(options: NSActivityOptions) -> Self {
        Self(NSProcessInfo::processInfo().beginActivityWithOptions_reason(options, &NSString::from_str("thuminal 원격 제어")))
    }
}

impl Drop for Activity {
    fn drop(&mut self) {
        // SAFETY: 위에서 받은 표식을 한 번만 끝낸다
        unsafe { NSProcessInfo::processInfo().endActivity(&self.0) };
    }
}
