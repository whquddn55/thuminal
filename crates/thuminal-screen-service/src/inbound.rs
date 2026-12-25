//! 다른 컴퓨터가 들어오게 Windows 방화벽을 연다.
//!
//! 방화벽은 처음 문을 여는 프로그램을 보면 허용할지 묻고, 답할 때까지 그 실행 파일을 막는 규칙을 둔다. 막는 규칙은 Tailscale 이 넣은
//! 받는 규칙을 이기므로, 앞에 사람이 없으면 그 컴퓨터에 닿을 길이 없다. 관리자 승인을 한 번 받아 우리 실행 파일의 규칙을 받는 것으로 바꾼다.
//! 규칙은 실행 파일의 자리로 적힌다. 그래서 데몬은 업데이트해도 같은 자리(`runtime/daemon`)에서 돈다 (thuminal-client `runtime.rs`).

use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;

use windows::core::w;

use crate::Trouble;
use crate::install::{FIREWALL, elevate, elevated, system_folder, trouble};

const NAME: &str = "thuminal";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 관리자 승인을 받아 연다. 사용자가 고를 때까지 기다린다
pub async fn ask_inbound() -> Result<(), String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    elevate(me, w!("service allow-inbound")).await
}

/// 이 실행 파일과 그 옆 데몬이 들어오는 연결을 받게 한다 (관리자 권한으로 부른다)
pub fn allow_inbound() -> Result<(), Trouble> {
    elevated()?;
    let fail = trouble(FIREWALL);
    let me = std::env::current_exe().map_err(|e| fail(e.to_string()))?;
    let daemon = me.with_file_name("thuminald.exe");
    let netsh = system_folder().map_err(&fail)?.join("netsh.exe");
    for exe in [daemon, me].iter().filter(|p| p.is_file()) {
        // 이 실행 파일의 옛 규칙(묻는 창이 남긴 막는 규칙)을 먼저 지운다. 없으면 실패로 끝나는데, 그대로 둔다
        let _ = rule(&netsh, "delete", "name=all dir=in", exe);
        rule(&netsh, "add", &format!("name={NAME} dir=in action=allow enable=yes profile=any"), exe).map_err(&fail)?;
    }
    Ok(())
}

fn rule(netsh: &Path, what: &str, how: &str, exe: &Path) -> Result<(), String> {
    // netsh 는 `program="<경로>"` 를 한 낱말로 읽는다. Command 가 따옴표를 다르게 붙이지 않게 그대로 넘긴다
    let args = format!("advfirewall firewall {what} rule {how} program=\"{}\"", exe.display());
    let out = Command::new(netsh).raw_arg(args).creation_flags(CREATE_NO_WINDOW).output().map_err(|e| format!("netsh 를 실행하지 못했다: {e}"))?;
    if out.status.success() { Ok(()) } else { Err(format!("netsh {what}: {}", String::from_utf8_lossy(&out.stdout).trim())) }
}
