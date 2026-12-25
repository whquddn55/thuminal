//! 이 컴퓨터 앱의 업데이트를 다른 컴퓨터에서 부탁받는다.
//!
//! 내려받아 서명을 확인하고 설치하는 것은 앱이 한다 (tauri-plugin-updater, `src-tauri/src/update.rs`). 데몬은 부탁을 앱에 넘기고
//! 진행을 모두에게 알린다. 앱이 꺼져 있으면 지난번에 앱이 알려 준 자리(`app.json`)에서 켠다. 받을 버전이나 주소는 상대가 정하지 못한다.
//!
//! 새 앱의 데몬 빌드 id 가 다르면 데몬도 다시 시작돼 이 상태는 사라진다. 부탁한 쪽은 연결이 끊겼다가 새 버전으로 다시 붙는 것으로 안다.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thuminal_protocol::{AppUpdatePhase as Phase, AppUpdateStatus, Event};
use tokio::sync::broadcast;
use tracing::{info, warn};

/// 켠 앱이 이 안에 오지 않으면 켜지지 못한 것이다 (느린 컴퓨터의 첫 실행까지 본다)
const START_WAIT: Duration = Duration::from_secs(90);
/// 설치하러 끝난 앱이 이 안에 다시 오지 않으면 설치하지 못한 것이다
const INSTALL_WAIT: Duration = Duration::from_secs(300);

/// 앱이 있는 자리 (`app.json`). 앱이 켜질 때마다 새로 적는다
#[derive(Serialize, Deserialize)]
struct Place {
    exe: PathBuf,
}

#[derive(Default)]
struct State {
    status: AppUpdateStatus,
    /// 앱의 연결
    app: Option<u64>,
    /// 단계가 바뀔 때마다 는다. 앞 단계에 건 기다림이 뒤 단계를 끝내지 않게 한다
    turn: u64,
}

pub struct AppUpdates {
    file: PathBuf,
    events: broadcast::Sender<Event>,
    state: Mutex<State>,
}

fn busy(p: Phase) -> bool {
    matches!(p, Phase::Waiting | Phase::Checking | Phase::Downloading | Phase::Installing)
}

impl AppUpdates {
    pub fn new(home: &Path, events: broadcast::Sender<Event>) -> Arc<Self> {
        Arc::new(Self { file: home.join("app.json"), events, state: Mutex::default() })
    }

    pub fn status(&self) -> AppUpdateStatus {
        self.state.lock().unwrap().status.clone()
    }

    /// 상태를 바꾸고 알린다. 바꾼 뒤의 상태와 차례
    fn change(&self, f: impl FnOnce(&mut State)) -> (AppUpdateStatus, u64) {
        let mut s = self.state.lock().unwrap();
        let before = s.status.clone();
        f(&mut s);
        if s.status.phase != before.phase {
            s.turn += 1;
        }
        if s.status != before {
            let _ = self.events.send(Event::AppUpdateChanged { update: s.status.clone() });
        }
        (s.status.clone(), s.turn)
    }

    fn fail(s: &mut State, why: &str) {
        warn!(event = "app_update_failed", why);
        (s.status.phase, s.status.percent, s.status.error) = (Phase::Failed, None, Some(why.into()));
    }

    /// `turn` 이 그대로인 채 `wait` 가 지나면 실패로 끝낸다
    fn expire(self: &Arc<Self>, turn: u64, wait: Duration, why: &'static str) {
        let me = Arc::downgrade(self);
        tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            if let Some(me) = me.upgrade() {
                me.change(|s| {
                    if s.turn == turn {
                        Self::fail(s, why);
                    }
                });
            }
        });
    }

    /// 이 연결이 이 컴퓨터의 앱이다. 돌려준 상태가 `Waiting` 이면 앱이 바로 업데이트를 시작한다
    pub fn join(&self, conn: u64, version: String, exe: PathBuf) -> AppUpdateStatus {
        if exe.is_absolute() {
            let saved = serde_json::to_vec(&Place { exe }).ok().map(|b| std::fs::write(&self.file, b));
            if let Some(Err(e)) = saved {
                warn!(event = "app_place_save_failed", error = %e);
            }
        }
        self.change(|s| {
            s.app = Some(conn);
            if s.status.phase == Phase::Installing {
                if s.status.version.as_deref() == Some(version.as_str()) {
                    info!(event = "app_updated", version);
                    s.status.phase = Phase::Latest;
                } else {
                    Self::fail(s, "새 버전을 설치하지 못했어요. 그 컴퓨터에서 직접 업데이트해 주세요");
                }
            }
            s.status.app = Some(version);
        })
        .0
    }

    pub fn leave(self: &Arc<Self>, conn: u64) {
        let mut installing = false;
        let (_, turn) = self.change(|s| {
            if s.app != Some(conn) {
                return;
            }
            s.app = None;
            match s.status.phase {
                Phase::Checking | Phase::Downloading => Self::fail(s, "앱이 꺼져 업데이트를 마치지 못했어요"),
                Phase::Installing => installing = true,
                _ => {}
            }
        });
        if installing {
            self.expire(turn, INSTALL_WAIT, "설치하러 끝난 앱이 다시 켜지지 않았어요. 그 컴퓨터에서 확인해 주세요");
        }
    }

    /// 앱에 업데이트를 부탁한다. 이미 하는 중이면 그 상태를 돌려준다. 앱이 꺼져 있으면 켠다
    pub fn start(self: &Arc<Self>) -> Result<AppUpdateStatus, String> {
        let (running, app) = {
            let s = self.state.lock().unwrap();
            (busy(s.status.phase), s.app.is_some())
        };
        if running {
            return Ok(self.status());
        }
        if !app {
            let place: Place = std::fs::read(&self.file).ok().and_then(|b| serde_json::from_slice(&b).ok()).ok_or("그 컴퓨터에서 thuminal 앱을 한 번도 켜지 않아 업데이트할 수 없어요")?;
            launch(&place.exe).map_err(|e| format!("그 컴퓨터의 thuminal 앱을 켜지 못했어요: {e}"))?;
            info!(event = "app_launched", exe = %place.exe.display());
        }
        let (status, turn) = self.change(|s| {
            s.status = AppUpdateStatus { app: s.status.app.take(), phase: Phase::Waiting, ..Default::default() };
        });
        info!(event = "app_update_asked", running = app);
        if app {
            let _ = self.events.send(Event::AppUpdateWanted);
        }
        self.expire(turn, START_WAIT, "그 컴퓨터의 thuminal 앱이 답하지 않아요");
        Ok(status)
    }

    /// 앱이 진행을 알린다. 다른 연결의 것은 버린다
    pub fn progress(&self, conn: u64, phase: Phase, version: Option<String>, percent: Option<u8>, error: Option<String>) {
        self.change(|s| {
            if s.app == Some(conn) {
                s.status = AppUpdateStatus { app: s.status.app.take(), phase, version, percent, error };
            }
        });
    }
}

/// 앱을 켠다. 데몬이 내려가도 산다
fn launch(exe: &Path) -> std::io::Result<()> {
    use std::process::{Command, Stdio};
    if !exe.is_file() {
        return Err(std::io::Error::other("앱이 그 자리에 없어요"));
    }
    // macOS 는 번들째 열어야 Dock · 권한이 제 앱으로 붙는다. `-g`: 쓰던 창 앞으로 나오지 않는다
    let bundle = exe.ancestors().nth(3).filter(|p| cfg!(target_os = "macos") && p.extension().is_some_and(|e| e == "app"));
    let mut cmd = match bundle {
        Some(app) => {
            let mut c = Command::new("/usr/bin/open");
            c.arg("-g").arg(app);
            c
        }
        None => Command::new(exe),
    };
    // 앞서 켠 AppImage 가 데몬에 남긴 변수는 이미 없는 마운트를 가리킨다
    let (set, remove) = crate::manager::without_appimage(&std::env::vars().collect());
    cmd.envs(set);
    for k in remove {
        cmd.env_remove(k);
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let mut child = cmd.spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new() -> (tempfile::TempDir, Arc<AppUpdates>, broadcast::Receiver<Event>) {
        let t = tempfile::tempdir().unwrap();
        let (tx, rx) = broadcast::channel(32);
        let u = AppUpdates::new(t.path(), tx);
        (t, u, rx)
    }

    #[tokio::test]
    async fn asks_the_running_app_and_follows_it() {
        let (_t, u, mut rx) = new();
        assert_eq!(u.join(7, "0.4.0".into(), "/x/app".into()).phase, Phase::Idle);
        assert_eq!(u.start().unwrap().phase, Phase::Waiting);
        let mut wanted = 0;
        while let Ok(e) = rx.try_recv() {
            wanted += usize::from(e == Event::AppUpdateWanted);
        }
        assert_eq!(wanted, 1);
        // 하는 중에 또 부탁해도 앱에 다시 알리지 않는다
        u.progress(7, Phase::Downloading, Some("0.4.1".into()), Some(40), None);
        assert_eq!(u.start().unwrap().percent, Some(40));
        // 앱이 아닌 연결이 알린 것은 버린다
        u.progress(8, Phase::Failed, None, None, Some("x".into()));
        assert_eq!(u.status().phase, Phase::Downloading);
        // 설치하러 끝났다가 새 버전으로 온다
        u.progress(7, Phase::Installing, Some("0.4.1".into()), None, None);
        u.leave(7);
        assert_eq!(u.status().phase, Phase::Installing);
        let s = u.join(9, "0.4.1".into(), "/x/app".into());
        assert_eq!((s.phase, s.app.as_deref()), (Phase::Latest, Some("0.4.1")));
    }

    #[tokio::test]
    async fn tells_what_went_wrong() {
        let (t, u, _rx) = new();
        assert!(u.start().unwrap_err().contains("한 번도 켜지 않아"));
        let gone = t.path().join("no such app");
        u.join(1, "0.4.0".into(), gone.clone());
        u.progress(1, Phase::Downloading, Some("0.4.1".into()), Some(3), None);
        u.leave(1);
        assert_eq!(u.status().phase, Phase::Failed);
        assert!(u.start().unwrap_err().contains("켜지 못했어요"));
        // 설치했다는데 옛 버전으로 다시 왔다
        u.join(2, "0.4.0".into(), gone.clone());
        u.progress(2, Phase::Installing, Some("0.4.1".into()), None, None);
        u.leave(2);
        assert_eq!(u.join(3, "0.4.0".into(), gone).phase, Phase::Failed);
    }

    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn starts_the_app_where_it_was() {
        use std::os::unix::fs::PermissionsExt;
        let (t, u, _rx) = new();
        let (exe, mark) = (t.path().join("app"), t.path().join("started"));
        std::fs::write(&exe, format!("#!/bin/sh\necho x > '{}'\n", mark.display())).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        u.join(1, "0.4.0".into(), exe);
        u.leave(1);
        assert_eq!(u.start().unwrap().phase, Phase::Waiting);
        for _ in 0..500 {
            if mark.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(mark.exists(), "앱을 켜지 않았다");
        // 켠 앱이 끝내 오지 않으면 실패로 끝낸다
        tokio::time::sleep(START_WAIT + Duration::from_secs(1)).await;
        assert_eq!(u.status().phase, Phase::Failed);
    }
}
