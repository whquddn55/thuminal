//! 데몬이 잠금 화면 제어 서비스를 켜고 끄고, 없으면 사용자 권한 도우미로 돌아가는지 본다.
//!
//! 이 컴퓨터에 서비스를 깔므로 쓰고 버리는 CI 컴퓨터에서만 돈다. 준비는 `thuminal-screen-service/tests/installed/setup.ps1` 이 한다.
#![cfg(windows)]

use std::process::{Child, Command};
use std::time::Duration;

use thuminal_client::{Client, ClientError};
use thuminal_protocol::paths::{Paths, standard_home};
use thuminal_protocol::{Request, Response, ScreenLock, ScreenLockState};

struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

async fn lock(c: &Client, request: Request) -> ScreenLock {
    match c.request(request).await.unwrap() {
        Response::ScreenLock { lock } => lock,
        r => panic!("{r:?}"),
    }
}

/// 떠 있는 도우미가 누구의 권한인지
fn helper() -> String {
    let script = r#"Get-CimInstance Win32_Process -Filter "Name='thuminal-screen.exe'" | Where-Object { $_.CommandLine -match ' host' } | ForEach-Object { (Invoke-CimMethod -InputObject $_ -MethodName GetOwner).User }"#;
    String::from_utf8_lossy(&Command::new("powershell.exe").args(["-NoProfile", "-Command", script]).output().unwrap().stdout).trim().into()
}

#[tokio::test(flavor = "multi_thread")]
async fn uses_the_service_when_it_is_there() {
    if std::env::var_os("THUMINAL_INSTALL_TESTS").is_none() {
        return;
    }
    let paths = Paths::new(standard_home());
    let screen = std::env::var("THUMINAL_SCREEN_EXE").unwrap();
    let _daemon = Daemon(Command::new(env!("CARGO_BIN_EXE_thuminald")).env_remove("THUMINAL_HOME").env("THUMINAL_SCREEN", screen).spawn().unwrap());
    let c = loop {
        match Client::connect(&paths, "시험 앱").await {
            Ok(c) => break c,
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    };
    let me = std::env::var("USERNAME").unwrap();
    // 이 컴퓨터에서 자기 화면을 연다. 사용자 권한 도우미만 받아 준다
    let open = async || match c.request(Request::OpenScreen).await {
        Ok(Response::ScreenOffer { .. }) => Ok(()),
        Err(ClientError::Daemon(_, why)) => Err(why),
        r => panic!("{r:?}"),
    };

    // 앞의 시험이 깔아 둔 것이 있으면 지운다
    lock(&c, Request::SetScreenLock { on: false }).await;
    let off = lock(&c, Request::GetScreenLock).await;
    println!("{off:?}");
    assert_eq!(off.state, ScreenLockState::Off);
    open().await.unwrap();
    assert_eq!(helper(), me);

    // 켜면 떠 있던 도우미가 비키고, 다음 것은 SYSTEM 으로 뜬다
    let on = lock(&c, Request::SetScreenLock { on: true }).await;
    println!("{on:?}");
    assert_eq!(on.state, ScreenLockState::On);
    let refused = open().await.unwrap_err();
    assert!(refused.contains("자기 화면"), "{refused}");
    assert_eq!(helper(), "SYSTEM");

    // 서비스가 죽으면 사용자 권한으로 돌아간다
    assert!(Command::new("sc.exe").args(["stop", "thuminal-screen"]).status().unwrap().success());
    tokio::time::sleep(Duration::from_secs(3)).await;
    open().await.unwrap();
    assert_eq!(helper(), me);
    assert_eq!(lock(&c, Request::GetScreenLock).await.state, ScreenLockState::Broken);

    // 끄면 모두 지운다
    assert_eq!(lock(&c, Request::SetScreenLock { on: false }).await.state, ScreenLockState::Off);
    open().await.unwrap();
    assert_eq!(helper(), me);
}
