//! 화면 도우미(`thuminal-screen host`)를 띄우는 길.
//!
//! 보통은 데몬이 사용자 권한으로 바로 띄운다([`UserHelper`]). 잠금 화면까지 제어하도록 권한 높은 서비스를 깔았으면 그쪽에 부탁하고,
//! 안 되면 [`ScreenHelper::fallback`] 으로 돌아간다. 어느 것을 쓸지는 실행 파일(`thuminald`)이 고른다.

use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;

use thuminal_protocol::ScreenLock;
use tracing::info;

/// 뜬 도우미. 꺼지면 끝나고 어떻게 꺼졌는지 준다
pub type Running = Pin<Box<dyn Future<Output = String> + Send>>;
pub type Launching<'a> = Pin<Box<dyn Future<Output = Result<Running, String>> + Send + 'a>>;
pub type Locking<'a> = Pin<Box<dyn Future<Output = Result<ScreenLock, String>> + Send + 'a>>;

pub trait ScreenHelper: Send + Sync + 'static {
    /// `home` 의 데몬에 붙을 도우미를 띄운다. 오류 글은 상대 화면에 그대로 뜬다
    fn launch<'a>(&'a self, home: &'a Path) -> Launching<'a>;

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
}

/// 이 데몬의 사용자 권한으로 띄운다. 인자는 `thuminal-screen` 실행 파일
pub struct UserHelper(pub PathBuf);

impl ScreenHelper for UserHelper {
    fn launch<'a>(&'a self, home: &'a Path) -> Launching<'a> {
        Box::pin(async move {
            let log = std::fs::create_dir_all(home.join("logs")).and_then(|_| std::fs::File::create(home.join("logs/screen.log")));
            let (out, err) = match log.and_then(|f| Ok((f.try_clone()?, f))) {
                Ok((a, b)) => (Stdio::from(a), Stdio::from(b)),
                Err(_) => (Stdio::null(), Stdio::null()),
            };
            let mut cmd = tokio::process::Command::new(&self.0);
            cmd.arg("host").arg("--home").arg(home).stdin(Stdio::null()).stdout(out).stderr(err);
            #[cfg(windows)]
            // 콘솔 창 없이 (CREATE_NO_WINDOW)
            cmd.creation_flags(0x0800_0000);
            let mut child = cmd.spawn().map_err(|e| format!("화면 도우미를 실행하지 못했어요: {e}"))?;
            info!(event = "screen_helper_started", pid = child.id());
            Ok(Box::pin(async move { child.wait().await.map_or_else(|e| e.to_string(), |s| s.to_string()) }) as Running)
        })
    }
}
