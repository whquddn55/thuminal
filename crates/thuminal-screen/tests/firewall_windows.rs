//! 방화벽을 여는 것(`service allow-inbound`)이 우리 실행 파일의 막는 규칙을 받는 규칙으로 바꾸는지 본다.
//! 관리자 권한으로 진짜 방화벽 규칙을 바꾸므로 CI 에서만 한다. 규칙은 임시 폴더의 복사본에만 건다.
#![cfg(windows)]

use std::path::Path;
use std::process::Command;

/// PowerShell 한 줄의 출력
fn ps(script: &str) -> String {
    let out = Command::new("powershell").args(["-NoProfile", "-NonInteractive", "-Command", script]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// 그 실행 파일에 걸린 규칙들의 동작 (`Allow` · `Block`)
fn rules(exe: &Path) -> Vec<String> {
    let script = format!("Get-NetFirewallApplicationFilter -Program '{}' -ErrorAction SilentlyContinue | Get-NetFirewallRule | ForEach-Object {{ \"$($_.Direction) $($_.Action) $($_.Enabled)\" }}", exe.display());
    ps(&script).lines().map(|l| l.trim().to_string()).collect()
}

#[test]
fn opens_the_firewall_for_both_programs() {
    if std::env::var_os("CI").is_none() {
        println!("건너뜀: CI 에서만 돈다");
        return;
    }
    let t = tempfile::Builder::new().prefix("thm 방화벽").tempdir().unwrap();
    // 임시 폴더는 짧은 이름(RUNNER~1)으로 올 수 있다. 규칙에는 실행 파일이 제 자리로 아는 경로가 적힌다
    let (screen, daemon) = (t.path().join("thuminal-screen.exe"), t.path().join("thuminald.exe"));
    std::fs::copy(env!("CARGO_BIN_EXE_thuminal-screen"), &screen).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_thuminal-screen"), &daemon).unwrap();
    // 묻는 창에서 취소했거나 아직 답하지 않은 때 남는 규칙
    ps(&format!("New-NetFirewallRule -DisplayName 'thuminal test' -Direction Inbound -Action Block -Program '{}' | Out-Null", daemon.display()));
    assert_eq!(rules(&daemon), ["Inbound Block True"]);

    // 두 번 눌러도 규칙이 쌓이지 않는다
    for _ in 0..2 {
        let out = Command::new(&screen).args(["service", "allow-inbound"]).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }
    let after = (rules(&daemon), rules(&screen));
    for exe in [&daemon, &screen] {
        ps(&format!("Get-NetFirewallApplicationFilter -Program '{}' | Get-NetFirewallRule | Remove-NetFirewallRule", exe.display()));
    }
    assert_eq!(after, (vec!["Inbound Allow True".to_string()], vec!["Inbound Allow True".to_string()]));
}
