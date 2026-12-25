//! 방화벽을 여는 것(`service allow-inbound`)이 우리 실행 파일의 막는 규칙을 받는 규칙으로 바꾸는지 본다.
//! 관리자 권한으로 진짜 방화벽 규칙을 바꾸므로 CI 에서만 한다. 규칙은 임시 폴더의 복사본에만 건다.
#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::process::Command;

/// PowerShell 한 줄의 출력. 실패하면 까닭과 함께 멈춘다
fn ps(script: &str) -> String {
    let script = format!("$ErrorActionPreference = 'Stop'; {script}");
    let out = Command::new("powershell").args(["-NoProfile", "-NonInteractive", "-Command", &script]).output().unwrap();
    assert!(out.status.success(), "{script}\n{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// 그 폴더 밑 실행 파일들의 규칙: `<파일 이름> <방향 1=받기> <동작 0=막기 1=받기> <켜짐>`
fn rules(dir: &str) -> Vec<String> {
    let script = format!(
        "(New-Object -ComObject HNetCfg.FwPolicy2).Rules | Where-Object {{ $_.ApplicationName -like '*\\{dir}\\*' }} | ForEach-Object {{ \"$(Split-Path -Leaf $_.ApplicationName) $($_.Direction) $($_.Action) $($_.Enabled)\" }}"
    );
    let mut all: Vec<String> = ps(&script).lines().map(|l| l.trim().to_string()).collect();
    all.sort();
    all
}

fn block(exe: &Path) {
    ps(&format!("$r = New-Object -ComObject HNetCfg.FWRule; $r.Name = 'thuminal test'; $r.ApplicationName = '{}'; $r.Direction = 1; $r.Action = 0; $r.Enabled = $true; (New-Object -ComObject HNetCfg.FwPolicy2).Rules.Add($r)", exe.display()));
}

#[test]
fn opens_the_firewall_for_both_programs() {
    if std::env::var_os("CI").is_none() {
        println!("건너뜀: CI 에서만 돈다");
        return;
    }
    // 사용자 폴더 이름에 흔한 빈칸과 한글이 든 자리. 방화벽은 짧은 이름(CI 의 임시 폴더 RUNNER~1)이 든 경로를 받지 않아 긴 이름으로 바꾼다
    let t = tempfile::tempdir().unwrap();
    let name = format!("thm 방화벽 {}", std::process::id());
    let dir = PathBuf::from(t.path().canonicalize().unwrap().to_string_lossy().trim_start_matches("\\\\?\\")).join(&name);
    std::fs::create_dir(&dir).unwrap();
    let (screen, daemon) = (dir.join("thuminal-screen.exe"), dir.join("thuminald.exe"));
    std::fs::copy(env!("CARGO_BIN_EXE_thuminal-screen"), &screen).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_thuminal-screen"), &daemon).unwrap();
    // 묻는 창에서 취소했거나 아직 답하지 않은 때 남는 규칙
    block(&daemon);
    assert_eq!(rules(&name), ["thuminald.exe 1 0 True"]);

    // 두 번 눌러도 규칙이 쌓이지 않는다
    for _ in 0..2 {
        let out = Command::new(&screen).args(["service", "allow-inbound"]).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }
    let after = rules(&name);
    for exe in [&daemon, &screen] {
        let _ = Command::new("netsh").args(["advfirewall", "firewall", "delete", "rule", "name=all"]).arg(format!("program={}", exe.display())).output();
    }
    assert_eq!(after, ["thuminal-screen.exe 1 1 True", "thuminald.exe 1 1 True"]);
}
