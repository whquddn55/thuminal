//! 앱 업데이트 (tauri-plugin-updater).
//!
//! GitHub Release 의 `latest.json` 을 보고 새 버전이 있으면 화면에 알린다. 설치는 사용자가 고를 때만 한다.
//! 내려받은 파일은 설치본을 만들 때 쓴 키(`TAURI_SIGNING_PRIVATE_KEY`)의 서명을 `tauri.conf.json` 의 공개 키로 확인한다.
//!
//! 내려받는 동안 진행(받은 바이트 · 전체 크기)을 화면에 채널로 보낸다. 화면은 앱이 다시 시작될 때까지 오른쪽 아래에 진행을 띄운다.
//!
//! 데몬은 건드리지 않는다. 데몬은 설치본 밖 복사본(`runtime/<데몬 빌드 id>/`, thuminal-client `runtime`)으로 돌아
//! 설치본을 바꿔도 그대로 산다 (Windows 도 덮어쓸 파일이 잠겨 있지 않고, Linux AppImage 도 마운트가 사라져도 산다).
//! 다시 시작한 앱이 떠 있는 데몬의 빌드 id 를 보고 다를 때만 세션을 남긴 채 다시 시작한다 (`replace_stale_daemon`).
//! 그때는 세션이 화면 저장본으로 되살아나고 claude 는 `--resume` 으로 이어지지만, 터미널 안에서 돌던 프로세스는 다시 시작해야 한다.
//!
//! 다른 컴퓨터가 부탁한 업데이트(`watch`)도 같은 길로 받는다. 부탁은 데몬이 전하고(daemon `app_update.rs`), 진행을 데몬에 알리면 데몬이
//! 부탁한 쪽과 이 앱 화면에 퍼뜨린다. 앞에 사람이 없으므로 묻지 않고, Linux deb 는 암호 없는 sudo 가 되면 그것으로 설치한다.
//!
//! 업데이트를 묻기 전에 이번 버전의 데몬 빌드 id(Release 에 함께 올리는 `daemon-build.json`)와 떠 있는 데몬의 빌드 id 를
//! 견줘 데몬이 다시 시작되는지 알려 준다. 데몬 코드가 그대로인 업데이트에서 터미널이 끊긴다고 겁주지 않기 위해서다.

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, State};
use thuminal_client::Client;
use thuminal_protocol::{APP_UPDATE_PROTOCOL_MINOR, AppUpdatePhase as Phase, Event, Request, Response};
use tauri_plugin_updater::{Update, UpdaterExt};
use tokio::sync::Mutex;

use crate::{AppState, CmdResult};

/// 릴리스 자산 주소. 태그(`v<버전>`) 밑에 데몬 빌드 id 를 담은 `daemon-build.json` 을 함께 올린다
const RELEASE_DOWNLOAD_URL: &str = "https://github.com/whquddn55/thuminal/releases/download";

/// 마지막으로 확인한 업데이트 (설치할 때 그대로 쓴다)
#[derive(Default)]
pub struct Pending(Mutex<Option<Update>>);

#[derive(Serialize)]
pub struct UpdateInfo {
    /// 새 버전
    version: String,
    /// 지금 버전
    current: String,
    /// 릴리스 설명
    notes: Option<String>,
    /// 업데이트할 때 떠 있는 데몬을 다시 시작하는지. 새 버전의 데몬 빌드 id 를 읽지 못했으면 null
    daemon_restart: Option<bool>,
}

#[derive(Deserialize)]
struct DaemonBuildInfo {
    version: String,
    daemon_build: String,
}

/// 떠 있는 데몬과 새 버전의 빌드 id 가 다르면 데몬이 다시 시작된다 (`replace_stale_daemon` 과 같은 기준)
fn daemon_restart_needed(current: Option<&str>, next: Option<&str>) -> Option<bool> {
    match (current, next) {
        (Some(current), Some(next)) => Some(current != next),
        _ => None,
    }
}

/// Release 에 올린 `daemon-build.json` 에서 새 버전의 데몬 빌드 id 를 읽는다. 없거나 버전이 다르면 모른다
async fn fetch_daemon_build(version: &str) -> Option<String> {
    // 데몬 push.rs 와 같은 TLS 설정 (rustls 암호 구현을 이 프로세스에서 한 번 고른다)
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder().timeout(Duration::from_secs(6)).build().ok()?;
    let res = client
        .get(format!("{RELEASE_DOWNLOAD_URL}/v{version}/daemon-build.json"))
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .ok()?;
    if !res.status().is_success() {
        return None;
    }
    let info: DaemonBuildInfo = res.json().await.ok()?;
    if info.version != version || info.daemon_build.is_empty() {
        return None;
    }
    Some(info.daemon_build)
}

/// 새 버전이 있는지 본다. 없으면 null
#[tauri::command]
pub async fn update_check(app: AppHandle, state: State<'_, AppState>, pending: State<'_, Pending>) -> CmdResult<Option<UpdateInfo>> {
    let update = app.updater().map_err(|e| e.to_string())?.check().await.map_err(|e| format!("업데이트를 확인하지 못했어요: {e}"))?;
    let info = match update.as_ref() {
        Some(u) => {
            let next = fetch_daemon_build(&u.version).await;
            let current = state.local().await.ok().map(|c| c.daemon_build().to_string());
            Some(UpdateInfo {
                version: u.version.clone(),
                current: u.current_version.clone(),
                notes: u.body.clone(),
                daemon_restart: daemon_restart_needed(current.as_deref(), next.as_deref()),
            })
        }
        None => None,
    };
    *pending.0.lock().await = update;
    Ok(info)
}

/// 설치 진행. 내려받는 동안 `download` 를 여러 번, 다 받으면 `install` 을 한 번 보낸다
#[derive(Serialize, Clone)]
#[serde(rename_all = "snake_case", tag = "phase")]
pub enum UpdateProgress {
    /// total: 전체 바이트 (서버가 알려 주지 않으면 null)
    Download { downloaded: u64, total: Option<u64> },
    Install,
}

/// 진행을 이 간격에 한 번까지만 보낸다 (조각마다 보내면 화면이 바쁘다)
const PROGRESS_EVERY: Duration = Duration::from_millis(150);

/// 확인해 둔 업데이트를 내려받아 설치하고 앱을 다시 시작한다
#[tauri::command]
pub async fn update_install(app: AppHandle, pending: State<'_, Pending>, progress: Channel<UpdateProgress>) -> CmdResult<()> {
    let update = pending.0.lock().await.take().ok_or("확인한 업데이트가 없어요")?;
    let mut downloaded = 0u64;
    let mut last: Option<Instant> = None;
    let on_chunk = |len: usize, total: Option<u64>| {
        downloaded += len as u64;
        let done = total.is_some_and(|t| downloaded >= t);
        if done || last.is_none_or(|t| t.elapsed() >= PROGRESS_EVERY) {
            last = Some(Instant::now());
            let _ = progress.send(UpdateProgress::Download { downloaded, total });
        }
    };
    let bytes = match update.download(on_chunk, || {}).await {
        Ok(b) => b,
        Err(e) => {
            // 되돌려 놓아야 다음 확인까지 기다리지 않고 바로 다시 해 볼 수 있다
            *pending.0.lock().await = Some(update);
            return Err(format!("업데이트를 내려받지 못했어요: {e}"));
        }
    };
    let _ = progress.send(UpdateProgress::Install);
    tracing::info!(event = "update_install", version = %update.version);
    // Windows 는 설치 프로그램을 띄우고 앱이 끝난다. 설치 프로그램이 끝나면 앱을 다시 띄운다
    update.install(bytes).map_err(|e| format!("업데이트를 설치하지 못했어요: {e}"))?;
    app.restart();
}

pub fn manage(app: &AppHandle) {
    app.manage(Pending::default());
}

/// 로컬 데몬에 이 컴퓨터의 앱이라고 알리고, 다른 컴퓨터가 부탁한 업데이트를 한다. 데몬에 다시 붙을 때마다 새로 알린다
pub async fn watch(app: AppHandle) {
    let state = app.state::<AppState>();
    loop {
        let client = state.client.lock().await.clone().filter(|c| !c.is_closed());
        if let Some(c) = client.filter(|c| c.hello().is_some_and(|(_, _, minor)| minor >= APP_UPDATE_PROTOCOL_MINOR)) {
            let mut events = c.events();
            let here = Request::AppHere { version: env!("CARGO_PKG_VERSION").into(), exe: place() };
            let mut wanted = matches!(c.request(here).await, Ok(Response::AppUpdate { update }) if update.phase == Phase::Waiting);
            loop {
                if std::mem::take(&mut wanted) {
                    asked(&app, &c).await;
                }
                tokio::select! {
                    e = events.recv() => match e {
                        Ok(Event::AppUpdateWanted) => wanted = true,
                        Ok(_) => {}
                        // 밀려서 놓친 것 가운데 있었을 수 있다
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            wanted = matches!(c.request(Request::GetAppUpdate).await, Ok(Response::AppUpdate { update }) if update.phase == Phase::Waiting);
                        }
                        Err(_) => break,
                    },
                    _ = c.closed() => break,
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// 앱이 꺼졌을 때 데몬이 켤 자리. AppImage 는 마운트가 아니라 그 파일이다
fn place() -> String {
    std::env::var_os("APPIMAGE").map(std::path::PathBuf::from).or_else(|| std::env::current_exe().ok()).map(|p| p.display().to_string()).unwrap_or_default()
}

/// 부탁받은 업데이트를 하고 앱을 다시 시작한다. 실패하면 까닭을 알리고 그대로 둔다
async fn asked(app: &AppHandle, c: &Client) {
    let tell = |phase, version: Option<String>, percent, error| async move {
        let _ = c.request(Request::AppUpdateProgress { phase, version, percent, error }).await;
    };
    tell(Phase::Checking, None, None, None).await;
    let done = async {
        let update = app.updater().map_err(|e| e.to_string())?.check().await.map_err(|e| format!("업데이트를 확인하지 못했어요: {e}"))?;
        let Some(update) = update else {
            tell(Phase::Latest, None, None, None).await;
            return Ok(false);
        };
        let version = Some(update.version.clone());
        tell(Phase::Downloading, version.clone(), Some(0), None).await;
        // 받는 쪽이 기다리지 않게 진행은 따로 보낸다
        let (seen, mut look) = tokio::sync::watch::channel(0u8);
        let mut got = 0u64;
        let download = update.download(
            |len, total| {
                got += len as u64;
                let percent = total.filter(|t| *t > 0).map_or(0, |t| (got * 100 / t).min(100) as u8);
                seen.send_if_modified(|p| std::mem::replace(p, percent) != percent);
            },
            || {},
        );
        let report = async {
            while look.changed().await.is_ok() {
                let percent = *look.borrow_and_update();
                tell(Phase::Downloading, version.clone(), Some(percent), None).await;
                tokio::time::sleep(PROGRESS_EVERY).await;
            }
        };
        let bytes = tokio::select! {
            b = download => b.map_err(|e| format!("업데이트를 내려받지 못했어요: {e}"))?,
            _ = report => unreachable!("받는 동안 보내는 쪽이 살아 있다"),
        };
        tell(Phase::Installing, version, None, None).await;
        tracing::info!(event = "update_install", version = %update.version, asked = true);
        // Windows 는 설치 프로그램을 띄우고 앱이 끝난다. 설치하는 동안 암호를 물으며 오래 멈출 수 있어 따로 돌린다
        tokio::task::spawn_blocking(move || install_quietly(&update, &bytes)).await.map_err(|e| e.to_string())??;
        Ok::<_, String>(true)
    }
    .await;
    match done {
        Ok(true) => app.restart(),
        Ok(false) => {}
        Err(e) => {
            tracing::warn!(event = "asked_update_failed", error = %e);
            tell(Phase::Failed, None, None, Some(e)).await;
        }
    }
}

/// 되도록 묻지 않고 설치한다. deb 는 암호 없는 sudo 가 안 되면 그 컴퓨터 화면에 암호 창이 뜬다
fn install_quietly(update: &Update, bytes: &[u8]) -> CmdResult<()> {
    #[cfg(target_os = "linux")]
    if tauri::utils::platform::bundle_type() == Some(tauri::utils::config::BundleType::Deb) && sudo_deb(bytes).is_some() {
        return Ok(());
    }
    update.install(bytes).map_err(|e| format!("업데이트를 설치하지 못했어요. 그 컴퓨터에서 직접 업데이트해 주세요: {e}"))
}

#[cfg(target_os = "linux")]
fn sudo_deb(bytes: &[u8]) -> Option<()> {
    let dir = tempfile::Builder::new().prefix("thuminal-update").tempdir().ok()?;
    let file = dir.path().join("thuminal.deb");
    std::fs::write(&file, bytes).ok()?;
    let out = std::process::Command::new("sudo").args(["-n", "dpkg", "-i"]).arg(&file).stdin(std::process::Stdio::null()).output().ok()?;
    if !out.status.success() {
        tracing::info!(event = "sudo_install_skipped", error = %String::from_utf8_lossy(&out.stderr).trim());
        return None;
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daemon_restart_compares_live_and_next_build() {
        assert_eq!(daemon_restart_needed(Some("aaa"), Some("aaa")), Some(false));
        assert_eq!(daemon_restart_needed(Some("old"), Some("new")), Some(true));
        assert_eq!(daemon_restart_needed(Some(""), Some("new")), Some(true));
        assert_eq!(daemon_restart_needed(Some("old"), None), None);
        assert_eq!(daemon_restart_needed(None, Some("new")), None);
    }
}
