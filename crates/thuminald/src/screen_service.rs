//! 잠금 화면 · 관리자 승인 창까지 보는 도우미. 깔아 둔 Windows 서비스(`thuminal-screen service run`, SYSTEM)에 띄워 달라고 한다.
//!
//! 이 데몬은 사용자 권한이라 부탁만 한다. 누구의 세션에 무엇을 띄울지, 누구를 들일지는 서비스와 도우미가 스스로 확인한다.
//! 서비스가 없거나 거절하면 사용자 권한 도우미를 쓴다.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use thuminal_daemon::screen_helper::{Accessing, Launching, Locking, Running, ScreenHelper};
use thuminal_protocol::ScreenGrant;
use thuminal_protocol::paths::standard_home;
use thuminal_protocol::screen_service::{Answer, Ask, LONGEST, PIPE, VERSION};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tracing::info;

/// 서비스가 답할 때까지. 앞서 띄운 도우미를 내리느라 몇 초 걸릴 수 있다
const REPLY: Duration = Duration::from_secs(10);

pub struct ServiceHelper {
    /// `thuminal-screen` 실행 파일. 깔기 · 지우기 · 상태 읽기를 맡긴다
    pub exe: PathBuf,
    pub user: Arc<dyn ScreenHelper>,
}

impl ScreenHelper for ServiceHelper {
    fn launch<'a>(&'a self, home: &'a Path) -> Launching<'a> {
        Box::pin(async move {
            // 도우미는 데이터 폴더를 스스로 정한다. 개발 데몬처럼 다른 폴더면 찾아올 수 없다
            if home != standard_home() {
                return Err("정해진 데이터 폴더가 아니라 서비스를 쓰지 않는다".into());
            }
            let (rd, mut wr) = thuminal_ipc::connect_system(PIPE).await.map_err(|e| match e.kind() {
                io::ErrorKind::NotFound => "잠금 화면 제어를 켜지 않았다".to_string(),
                _ => format!("서비스에 붙지 못했다: {e}"),
            })?;
            let mut rd = BufReader::new(rd);
            let mut ask = serde_json::to_vec(&Ask::Launch { version: VERSION }).map_err(|e| e.to_string())?;
            ask.push(b'\n');
            wr.write_all(&ask).await.map_err(|e| e.to_string())?;
            match tokio::time::timeout(REPLY, answer(&mut rd)).await {
                Ok(Ok(Answer::Started)) => {}
                Ok(Ok(Answer::Refused { message })) => return Err(format!("서비스가 거절했다: {message}")),
                Ok(Ok(a)) => return Err(format!("서비스가 다른 답을 했다: {a:?}")),
                Ok(Err(e)) => return Err(format!("서비스의 답을 읽지 못했다: {e}")),
                Err(_) => return Err("서비스가 답하지 않는다".into()),
            }
            info!(event = "screen_service_helper_started");
            Ok(Box::pin(async move {
                // 이 연결을 쥔 동안 도우미가 산다
                let _held = wr;
                format!("{:?}", answer(&mut rd).await)
            }) as Running)
        })
    }

    fn access<'a>(&'a self, home: &'a Path, ask: Option<ScreenGrant>) -> Accessing<'a> {
        self.user.access(home, ask)
    }

    /// 클립보드는 로그인한 사용자의 것이라 늘 사용자 권한으로 다룬다
    fn clipboard(&self, home: &Path) -> tokio::process::Command {
        self.user.clipboard(home)
    }

    fn fallback(&self) -> Option<Arc<dyn ScreenHelper>> {
        Some(self.user.clone())
    }

    fn lock(&self) -> Locking<'_> {
        Box::pin(self.service("status"))
    }

    fn set_lock(&self, on: bool) -> Locking<'_> {
        Box::pin(self.service(if on { "enable" } else { "disable" }))
    }
}

impl ServiceHelper {
    /// `thuminal-screen service <무엇>`. 상태를 JSON 으로 찍거나, 까닭을 표준 오류의 마지막 줄에 찍고 실패한다
    async fn service(&self, what: &str) -> Result<thuminal_protocol::ScreenLock, String> {
        let mut cmd = tokio::process::Command::new(&self.exe);
        // 콘솔 창 없이 (CREATE_NO_WINDOW)
        cmd.args(["service", what]).stdin(Stdio::null()).creation_flags(0x0800_0000);
        let out = cmd.output().await.map_err(|e| format!("화면 도우미를 실행하지 못했어요: {e}"))?;
        if !out.status.success() {
            let why = String::from_utf8_lossy(&out.stderr);
            return Err(why.lines().last().filter(|l| !l.is_empty()).unwrap_or("화면 도우미가 답하지 않아요").to_string());
        }
        serde_json::from_slice(&out.stdout).map_err(|e| format!("화면 도우미의 답을 읽지 못했어요: {e}"))
    }
}

async fn answer(rd: &mut (impl AsyncBufRead + Unpin)) -> io::Result<Answer> {
    let mut line = Vec::new();
    rd.take(LONGEST as u64).read_until(b'\n', &mut line).await?;
    serde_json::from_slice(&line).map_err(io::Error::other)
}
