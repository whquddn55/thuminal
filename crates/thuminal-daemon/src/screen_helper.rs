//! 도우미 `thuminal-screen` 을 띄우는 길.
//!
//! 보통은 데몬이 사용자 권한으로 바로 띄운다([`UserHelper`]). 잠금 화면까지 제어하도록 권한 높은 서비스를 깔았으면 그쪽에 부탁하고,
//! 안 되면 [`ScreenHelper::fallback`] 으로 돌아간다. 어느 것을 쓸지는 실행 파일(`thuminald`)이 고른다.

use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use thuminal_protocol::{ScreenAccess, ScreenGrant, ScreenLock, VirtualScreen};
use tracing::{info, warn};

/// 뜬 도우미. 꺼지면 끝나고 어떻게 꺼졌는지 준다
pub type Running = Pin<Box<dyn Future<Output = String> + Send>>;
pub type Launching<'a> = Pin<Box<dyn Future<Output = Result<Running, String>> + Send + 'a>>;
pub type Accessing<'a> = Pin<Box<dyn Future<Output = Result<ScreenAccess, String>> + Send + 'a>>;
pub type Locking<'a> = Pin<Box<dyn Future<Output = Result<ScreenLock, String>> + Send + 'a>>;
pub type Virtual<'a> = Pin<Box<dyn Future<Output = Result<VirtualScreen, String>> + Send + 'a>>;

pub trait ScreenHelper: Send + Sync + 'static {
    /// `home` 의 데몬에 붙을 도우미를 띄운다. 오류 글은 상대 화면에 그대로 뜬다
    fn launch<'a>(&'a self, home: &'a Path) -> Launching<'a>;

    /// 화면을 내보내는 데 필요한 OS 권한을 묻는다. `ask` 를 주면 그 권한의 OS 창을 띄운다
    fn access<'a>(&'a self, home: &'a Path, ask: Option<ScreenGrant>) -> Accessing<'a>;

    /// 클립보드 도우미(`thuminal-screen clipboard`)를 띄우는 명령. 표준 입력이 닫히면 끝나고, 종료 코드로 까닭을 알린다
    fn clipboard(&self, home: &Path) -> tokio::process::Command;

    /// 이것으로 뜨지 않거나, 떠서 금방 죽으면 대신 쓸 것
    fn fallback(&self) -> Option<Arc<dyn ScreenHelper>> {
        None
    }

    /// 잠금 화면까지 제어하는 도우미가 깔렸는지
    fn lock(&self) -> Locking<'_> {
        Box::pin(async { Ok(ScreenLock::default()) })
    }

    /// 그것을 깔거나 지운다. 사용자가 관리자 승인 창에서 고를 때까지 기다린다
    fn set_lock(&self, _on: bool) -> Locking<'_> {
        Box::pin(async { Err("이 컴퓨터에서는 잠금 화면을 제어할 수 없어요".into()) })
    }

    /// 모니터가 없을 때 쓸 가상 화면의 상태. `on` 을 주면 켜거나 끈다
    fn virtual_screen<'a>(&'a self, _home: &'a Path, _on: Option<bool>) -> Virtual<'a> {
        Box::pin(async { Ok(VirtualScreen::default()) })
    }
}

/// 권한을 묻는 도우미가 답할 때까지
const ACCESS: Duration = Duration::from_secs(10);
/// 가상 화면 서비스를 켜고 끌 때까지
#[cfg(target_os = "linux")]
const VIRTUAL: Duration = Duration::from_secs(30);
/// 관리자 승인 창에서 사용자가 고를 때까지
const APPROVE: Duration = Duration::from_secs(180);

/// 도우미를 띄우는 명령.
///
/// macOS 의 화면 기록 · 손쉬운 사용 권한은 "책임 프로세스" 에 붙는다. 데몬이 바로 실행하면 그것이 데몬을 띄운 앱이나 셸이 되므로,
/// 도우미 앱(`.app`)은 LaunchServices(`open`)로 띄워 도우미 자신이 권한의 주인이 되게 한다
fn command(helper: &Path) -> tokio::process::Command {
    #[cfg_attr(not(windows), expect(unused_mut, reason = "Windows 만 옵션을 더한다"))]
    let mut c = if is_app(helper) {
        let mut c = tokio::process::Command::new("/usr/bin/open");
        // -W 끝날 때까지 기다린다 (도우미가 꺼진 것을 안다), -n 보는 창이 같은 앱으로 떠 있어도 새로 띄운다, -g 앞으로 내지 않는다
        c.args(["-W", "-n", "-g"]).arg(helper).arg("--args");
        c
    } else {
        tokio::process::Command::new(helper)
    };
    #[cfg(windows)]
    // 콘솔 창 없이 (CREATE_NO_WINDOW)
    c.creation_flags(0x0800_0000);
    c
}

fn is_app(helper: &Path) -> bool {
    helper.extension().is_some_and(|e| e == "app")
}

/// LaunchServices 로 띄운 앱의 작업 폴더는 `/` 라 온 경로로 준다
fn whole(p: &Path) -> PathBuf {
    std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf())
}

/// 화면을 내는 도우미. `open` 으로 띄우면 표준 출력이 이어지지 않아 로그 파일을 알려 준다
fn host(helper: &Path, home: &Path, log: &Path) -> tokio::process::Command {
    let mut c = command(helper);
    c.arg("host").arg("--home").arg(whole(home));
    if is_app(helper) {
        c.arg("--log").arg(whole(log));
    }
    c
}

/// 이 데몬의 사용자 권한으로 띄운다. 인자는 `thuminal-screen` 실행 파일이나, macOS 의 도우미 앱(`.app`)
pub struct UserHelper(pub PathBuf);

impl ScreenHelper for UserHelper {
    fn launch<'a>(&'a self, home: &'a Path) -> Launching<'a> {
        Box::pin(async move {
            let log = home.join("logs/screen.log");
            let file = std::fs::create_dir_all(home.join("logs")).and_then(|_| std::fs::File::create(&log));
            let (out, err) = match file.and_then(|f| Ok((f.try_clone()?, f))) {
                Ok((a, b)) => (Stdio::from(a), Stdio::from(b)),
                Err(_) => (Stdio::null(), Stdio::null()),
            };
            let mut cmd = host(&self.0, home, &log);
            cmd.stdin(Stdio::null()).stdout(out).stderr(err);
            let mut child = cmd.spawn().map_err(|e| format!("화면 도우미를 실행하지 못했어요: {e}"))?;
            info!(event = "screen_helper_started", pid = child.id());
            Ok(Box::pin(async move { child.wait().await.map_or_else(|e| e.to_string(), |s| s.to_string()) }) as Running)
        })
    }

    /// `open` 으로 띄우면 표준 입력과 종료 코드가 이어지지 않는다. 앱 안의 실행 파일을 바로 띄우면 스스로 권한의 주인이 된다
    fn clipboard(&self, home: &Path) -> tokio::process::Command {
        let inside = self.0.join("Contents/MacOS/thuminal-screen");
        let mut c = command(if is_app(&self.0) { &inside } else { &self.0 });
        c.arg("clipboard").arg("--home").arg(home);
        c
    }

    #[cfg(target_os = "linux")]
    fn virtual_screen<'a>(&'a self, home: &'a Path, on: Option<bool>) -> Virtual<'a> {
        Box::pin(async move {
            let mut cmd = command(&self.0);
            cmd.args(["virtual", on.map_or("status", |on| if on { "on" } else { "off" }), "--home"]).arg(whole(home)).stdin(Stdio::null()).kill_on_drop(true);
            let out = tokio::time::timeout(VIRTUAL, cmd.output()).await.map_err(|_| "가상 화면 설정이 응답하지 않아요".to_string())?.map_err(|e| format!("화면 도우미를 실행하지 못했어요: {e}"))?;
            serde_json::from_slice(&out.stdout).map_err(|_| {
                let why = String::from_utf8_lossy(&out.stderr).trim().to_string();
                warn!(event = "virtual_screen_failed", why);
                why
            })
        })
    }

    /// 권한은 도우미에 붙고, 도는 프로세스는 새로 허락받은 것을 모르므로 물을 때마다 새로 띄운다
    fn access<'a>(&'a self, home: &'a Path, ask: Option<ScreenGrant>) -> Accessing<'a> {
        Box::pin(async move {
            // `open` 으로 띄우면 출력을 받을 수 없어 파일로 받는다
            let out = whole(home).join(format!("screen-access-{}.json", crate::remote::random_hex(8)));
            let mut cmd = command(&self.0);
            cmd.args(["permissions", "--out"]).arg(&out);
            match ask {
                Some(ScreenGrant::Screen) => cmd.args(["--ask", "screen"]),
                Some(ScreenGrant::Input) => cmd.args(["--ask", "input"]),
                Some(ScreenGrant::Inbound) => cmd.args(["--ask", "inbound"]),
                None => &mut cmd,
            };
            cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
            let ended = tokio::time::timeout(if ask == Some(ScreenGrant::Inbound) { APPROVE } else { ACCESS }, cmd.status()).await;
            let text = std::fs::read(&out);
            let _ = std::fs::remove_file(&out);
            let access = text.ok().and_then(|t| serde_json::from_slice::<ScreenAccess>(&t).ok());
            access.ok_or_else(|| {
                warn!(event = "screen_access_failed", ?ended);
                "원격 제어 권한을 확인하지 못했어요".into()
            })
        })
    }
}
