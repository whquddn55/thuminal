//! 원격 제어 창(`thuminal-screen view`)을 띄운다. 앱과 CLI 가 같이 쓴다.
//!
//! 창은 다른 프로세스라 앱을 꺼도 남는다. 표준 입력에 `raise` 한 줄을 쓰면 창이 앞으로 나온다.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use thuminal_protocol::paths::Paths;

/// 로그가 이보다 크면 새로 쓴다
const MAX_LOG: u64 = 1 << 20;

pub struct View {
    child: Child,
    log: PathBuf,
    /// 이번 실행의 로그가 시작하는 자리
    from: u64,
}

impl View {
    /// `base` 는 원격 접속 주소, `token` 은 예전 접속 토큰(없으면 빈 글)
    pub fn open(paths: &Paths, name: &str, base: &str, token: &str) -> std::io::Result<Self> {
        // 설치본이 아니라 복사본을 띄운다. 창을 열어 둔 채로도 앱을 업데이트할 수 있다
        let bin = crate::runtime::prepare_daemon(paths).with_file_name(format!("thuminal-screen{}", std::env::consts::EXE_SUFFIX));
        std::fs::create_dir_all(paths.logs())?;
        let log = paths.logs().join("screen-view.log");
        let fresh = std::fs::metadata(&log).is_ok_and(|m| m.len() > MAX_LOG);
        let mut options = std::fs::OpenOptions::new();
        // 여러 창이 같은 파일에 이어 쓴다
        let file = if fresh { options.write(true).truncate(true) } else { options.create(true).append(true) }.open(&log)?;
        let from = file.metadata()?.len();
        let mut cmd = Command::new(bin);
        cmd.args(["view", "--base", base, "--name", name, "--home"]).arg(&paths.home).env("THUMINAL_SCREEN_TOKEN", token);
        cmd.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(file);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // 앱이나 셸을 끝내는 신호가 창까지 가지 않게 한다
            cmd.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
        }
        Ok(Self { child: cmd.spawn()?, log, from })
    }

    /// 창을 앞으로 부른다. 이미 닫혔으면 거짓
    pub fn raise(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None)) && self.child.stdin.as_mut().is_some_and(|i| i.write_all(b"raise\n").and_then(|_| i.flush()).is_ok())
    }

    /// 창을 열지 못하고 바로 끝났는지 잠깐 지켜본다 (화면이 없는 컴퓨터, GPU 를 열지 못함 등)
    pub async fn started(&mut self) -> Result<(), String> {
        for _ in 0..15 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            match self.child.try_wait() {
                Ok(None) => {}
                Ok(Some(s)) if s.success() => return Ok(()),
                Ok(Some(_)) => return Err(self.last_line().unwrap_or_else(|| "원격 제어 창이 바로 꺼졌어요".into())),
                Err(e) => return Err(e.to_string()),
            }
        }
        Ok(())
    }

    fn last_line(&self) -> Option<String> {
        let mut f = std::fs::File::open(&self.log).ok()?;
        f.seek(SeekFrom::Start(self.from)).ok()?;
        let mut text = Vec::new();
        f.read_to_end(&mut text).ok()?;
        String::from_utf8_lossy(&text).lines().rfind(|l| !l.trim().is_empty()).map(str::to_owned)
    }
}
