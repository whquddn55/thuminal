//! `thuminal update`: 앱에 업데이트를 부탁하고 끝까지 지켜본다. `--host` 와 쓰면 그 컴퓨터의 앱이 스스로 받아 설치한다.

use std::time::{Duration, Instant};

use thuminal_client::Client;
use thuminal_protocol::{APP_UPDATE_PROTOCOL_MINOR, AppUpdatePhase as Phase, AppUpdateStatus, Event, Request, Response};
use tokio::sync::broadcast::error::RecvError;

use crate::{Res, connect, remote};

/// 앱과 데몬이 다시 켜져 다시 붙을 때까지
const RETURN: Duration = Duration::from_secs(300);

pub async fn run() -> Res<()> {
    let mut c = connect().await?;
    remote::need_minor(&c, APP_UPDATE_PROTOCOL_MINOR, "update")?;
    let mut events = c.events();
    let mut now = ask(&c, Request::UpdateApp).await?;
    let before = now.app.clone();
    let (mut said, mut installing) = (String::new(), false);
    loop {
        installing |= now.phase == Phase::Installing;
        match (now.phase, &now.app) {
            (Phase::Failed, _) => return Err(now.error.unwrap_or_else(|| "까닭을 알 수 없다".into()).into()),
            // 데몬까지 바뀌었으면 새 데몬은 이 업데이트를 모른다. 앱이 새 버전으로 온 것이 끝이다
            (Phase::Latest | Phase::Idle, Some(app)) => {
                println!("{}", if before.as_ref() == Some(app) { format!("이미 최신 버전이다: {app}") } else { format!("업데이트했다: {} → {app}", before.as_deref().unwrap_or("?")) });
                return Ok(());
            }
            _ => {}
        }
        let line = describe(&now);
        if !line.is_empty() && line != said {
            println!("{line}");
            said = line;
        }
        let gone = tokio::select! {
            e = events.recv() => match e {
                Ok(Event::AppUpdateChanged { update }) => { now = update; false }
                Ok(_) => false,
                Err(RecvError::Lagged(_)) => { now = ask(&c, Request::GetAppUpdate).await?; false }
                Err(RecvError::Closed) => true,
            },
            _ = c.closed() => true,
        };
        if gone {
            if !installing {
                return Err("업데이트하는 도중에 연결이 끊겼다".into());
            }
            c = again().await?;
            events = c.events();
            now = ask(&c, Request::GetAppUpdate).await?;
        }
    }
}

async fn ask(c: &Client, request: Request) -> Res<AppUpdateStatus> {
    match c.request(request).await? {
        Response::AppUpdate { update } => Ok(update),
        r => Err(format!("예상하지 못한 응답: {r:?}").into()),
    }
}

/// 설치하고 다시 켜진 데몬에 붙는다
async fn again() -> Res<Client> {
    let until = Instant::now() + RETURN;
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        match connect().await {
            Ok(c) => return Ok(c),
            Err(e) if Instant::now() > until => return Err(format!("설치하러 끊긴 뒤 다시 붙지 못했다: {e}").into()),
            Err(_) => {}
        }
    }
}

fn describe(u: &AppUpdateStatus) -> String {
    let version = u.version.as_deref().unwrap_or("새 버전");
    match u.phase {
        Phase::Waiting => "앱을 기다린다".into(),
        Phase::Checking => "새 버전을 확인한다".into(),
        // 줄이 너무 많지 않게 20% 마다
        Phase::Downloading => format!("{version} 내려받는 중 {}%", u.percent.unwrap_or(0) / 20 * 20),
        Phase::Installing => format!("{version} 설치하는 중 (그 컴퓨터 화면에서 암호나 관리자 승인을 물을 수 있다)"),
        Phase::Idle | Phase::Latest | Phase::Failed => String::new(),
    }
}
