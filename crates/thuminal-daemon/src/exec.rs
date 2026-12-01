//! `Exec` 요청: 명령 한 줄을 PTY 없이 실행해 출력과 종료 코드를 돌려준다 (`thuminal run`).
//!
//! 다른 컴퓨터에 ssh 로 명령 하나를 돌리는 것을 대신한다. 사용자 셸로 돌려 PATH 같은 로그인 환경을 받는다:
//! 유닉스는 `$SHELL -lc <명령>`, Windows 는 PowerShell `-NoLogo -Command <명령>`. 환경은 세션과 같이 바깥의 `THUMINAL_*` 를
//! 지우고 이 데몬의 데이터 폴더 · CLI 를 넣는다 (`Manager::child_env`). 시간이 넘으면 프로세스 묶음째 멈춘다.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use thuminal_protocol::{EXEC_OUTPUT_MAX, ExecResult};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

/// 시간을 주지 않았을 때 기다리는 최대 시간
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(600);

pub struct ExecSpec {
    pub command: String,
    pub cwd: Option<String>,
    pub timeout_ms: Option<u64>,
    pub stdin: Option<String>,
    pub env: BTreeMap<String, String>,
    pub env_remove: Vec<String>,
}

pub async fn run(spec: ExecSpec) -> std::io::Result<ExecResult> {
    let home = thuminal_protocol::paths::user_home();
    let cwd = match spec.cwd.as_deref() {
        None | Some("") | Some("~") => home.clone(),
        Some(c) => match c.strip_prefix("~/").or_else(|| c.strip_prefix("~\\")) {
            Some(rest) => home.clone().map(|h| h.join(rest)),
            None => Some(PathBuf::from(c)),
        },
    };
    let mut cmd = shell_command(&spec.command);
    if let Some(d) = &cwd {
        cmd.current_dir(d);
    }
    for k in &spec.env_remove {
        cmd.env_remove(k);
    }
    cmd.envs(&spec.env)
        .stdin(if spec.stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // 시간이 넘었을 때 셸이 띄운 자식까지 한 번에 멈추게 새 프로세스 묶음으로 띄운다
    #[cfg(unix)]
    cmd.process_group(0);
    #[cfg(windows)]
    {
        // 창 없이 (CREATE_NO_WINDOW)
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn()?;
    if let (Some(text), Some(mut input)) = (spec.stdin, child.stdin.take()) {
        tokio::spawn(async move {
            let _ = input.write_all(text.as_bytes()).await;
        });
    }
    let out = tokio::spawn(read_capped(child.stdout.take()));
    let err = tokio::spawn(read_capped(child.stderr.take()));
    let limit = spec.timeout_ms.map_or(DEFAULT_TIMEOUT, Duration::from_millis);
    let (code, timed_out) = match tokio::time::timeout(limit, child.wait()).await {
        Ok(status) => (status?.code(), false),
        Err(_) => {
            stop_tree(&mut child).await;
            (None, true)
        }
    };
    let (stdout, cut_out) = out.await.unwrap_or_default();
    let (stderr, cut_err) = err.await.unwrap_or_default();
    Ok(ExecResult { code, stdout, stderr, timed_out, truncated: cut_out || cut_err })
}

/// 사용자 셸로 한 줄을 돌리는 명령
fn shell_command(line: &str) -> tokio::process::Command {
    #[cfg(windows)]
    {
        let mut c = tokio::process::Command::new(crate::shell::powershell());
        c.args(["-NoLogo", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", line]);
        c
    }
    #[cfg(not(windows))]
    {
        let shell = std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/sh".into());
        let mut c = tokio::process::Command::new(shell);
        c.args(["-l", "-c", line]);
        c
    }
}

/// 다 읽되 [`EXEC_OUTPUT_MAX`] 바이트까지만 담는다 (넘는 것은 버리고 계속 읽어 프로세스가 쓰다 막히지 않게 한다). (글, 잘랐는지)
async fn read_capped(pipe: Option<impl AsyncRead + Unpin>) -> (String, bool) {
    let Some(mut pipe) = pipe else { return (String::new(), false) };
    let mut kept = Vec::new();
    let mut cut = false;
    let mut buf = [0u8; 64 * 1024];
    loop {
        match pipe.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let room = EXEC_OUTPUT_MAX.saturating_sub(kept.len());
                kept.extend_from_slice(&buf[..n.min(room)]);
                cut |= n > room;
            }
        }
    }
    (String::from_utf8_lossy(&kept).into_owned(), cut)
}

/// 시간이 넘은 명령을 멈춘다. 유닉스는 프로세스 묶음 전체에 SIGKILL, Windows 는 `taskkill /T` 로 자식까지
async fn stop_tree(child: &mut tokio::process::Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        // SAFETY: 우리가 띄운 프로세스 묶음(pgid = pid)에 신호를 보낼 뿐이다
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    if let Some(pid) = child.id() {
        let _ = tokio::process::Command::new("taskkill").args(["/T", "/F", "/PID", &pid.to_string()]).creation_flags(0x0800_0000).status().await;
    }
    let _ = child.kill().await;
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn spec(command: &str) -> ExecSpec {
        ExecSpec { command: command.into(), cwd: Some("/".into()), timeout_ms: None, stdin: None, env: BTreeMap::new(), env_remove: vec![] }
    }

    #[tokio::test]
    async fn runs_and_reports() {
        let r = run(spec("echo out; echo err >&2; exit 3")).await.unwrap();
        assert_eq!((r.code, r.stdout.as_str(), r.stderr.as_str(), r.timed_out), (Some(3), "out\n", "err\n", false));
        let r = run(ExecSpec { stdin: Some("hi".into()), ..spec("cat") }).await.unwrap();
        assert_eq!(r.stdout, "hi");
        let r = run(spec("pwd")).await.unwrap();
        assert_eq!(r.stdout.trim(), "/");
    }

    #[tokio::test]
    async fn stops_on_timeout_with_children() {
        let t = std::time::Instant::now();
        let r = run(ExecSpec { timeout_ms: Some(300), ..spec("sleep 30 & sleep 30; echo never") }).await.unwrap();
        assert!(r.timed_out && r.code.is_none() && t.elapsed() < Duration::from_secs(5), "{r:?}");
    }

    #[tokio::test]
    async fn caps_output() {
        let r = run(spec(&format!("head -c {} /dev/zero | tr '\\0' a", EXEC_OUTPUT_MAX + 10))).await.unwrap();
        assert!(r.truncated);
        assert_eq!(r.stdout.len(), EXEC_OUTPUT_MAX);
    }
}
