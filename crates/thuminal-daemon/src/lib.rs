//! thuminal 데몬 로직.
//!
//! 엔진과 PTY 는 [`DaemonConfig`] 로 받는다. 어떤 어댑터를 끼울지는 실행 파일
//! (`thuminald`) 이 정한다.

pub mod agy;
pub mod app_update;
pub mod background;
pub mod browser_proxy;
pub mod chat;
pub mod claude_models;
pub mod claude_stream;
pub mod clipboard;
pub mod exec;
pub mod images;
pub mod interrupt;
pub mod last_turn;
pub mod layout;
pub mod lock;
pub mod manager;
pub mod orca;
pub mod persist;
pub mod procs;
pub mod profile_models;
pub mod push;
pub mod remote;
pub mod repo_icon;
pub mod screen;
pub mod screen_helper;
pub mod server;
pub mod session;
pub mod shell;
pub mod structured;
pub mod sys;
pub mod tailnet;
pub mod teams;
pub mod tickets;
pub mod transfer;
pub mod wake;
pub mod worktree_watch;

use std::sync::Arc;

use thuminal_engine::EngineFactory;
use thuminal_protocol::paths::Paths;
use thuminal_pty::PtySystem;
use thuminal_workspace::{Vcs, Workspace};
use tracing::info;

pub use server::read_frame;

pub struct DaemonConfig {
    pub paths: Paths,
    pub engine: Arc<dyn EngineFactory>,
    pub pty: Arc<dyn PtySystem>,
    pub vcs: Arc<dyn Vcs>,
    /// thuminal claude 플러그인 폴더 (셸 통합이 `claude --plugin-dir` 로 붙인다). 없으면 붙이지 않는다
    pub claude_plugin: Option<std::path::PathBuf>,
    /// 원격 접속이 내는 웹 화면 파일 폴더 (`apps/web` 빌드 결과). 없으면 웹소켓만 받는다
    pub web_root: Option<std::path::PathBuf>,
    /// 같은 Tailscale 계정의 기기를 알아보는 길. 없으면 원격 접속은 토큰으로만 연다
    pub tailnet: Option<Arc<dyn tailnet::Tailnet>>,
    /// 화면 · 클립보드 도우미(`thuminal-screen`)를 띄우는 길. 없으면 원격 제어를 받지 않고, 이 컴퓨터의 클립보드를 읽고 쓰지 않는다
    pub screen_helper: Option<Arc<dyn screen_helper::ScreenHelper>>,
}

#[derive(Debug, thiserror::Error)]
pub enum DaemonError {
    #[error("이미 데몬이 떠 있다 (pid {0:?})")]
    AlreadyRunning(Option<u32>),
    #[error("입출력 오류: {0}")]
    Io(#[from] std::io::Error),
}

/// 데몬 하나가 뜬 상태. `run` 이 끝나면 소켓을 지운다.
pub struct Daemon {
    pub server: Arc<server::Server>,
    listener: thuminal_ipc::Listener,
    paths: Paths,
    _lock: lock::InstanceLock,
}

impl Daemon {
    /// 잠금을 잡고 소켓을 연다. 여기까지 되면 클라이언트가 붙을 수 있다.
    pub fn bind(config: DaemonConfig) -> Result<Self, DaemonError> {
        let paths = config.paths;
        std::fs::create_dir_all(&paths.home)?;
        set_private(&paths.home);
        let lock = lock::InstanceLock::acquire(&paths.lock())?;
        let socket = paths.socket();
        let listener = thuminal_ipc::Listener::bind(&socket)?;
        let shell = shell::ShellIntegration::new(&paths.home, config.claude_plugin);
        shell.install();
        let workspace = Arc::new(Workspace::open(config.vcs, &paths.home));
        let manager = Arc::new(manager::Manager::new(config.engine, config.pty, socket.clone(), shell, &paths.home, workspace.clone()));
        // 워크트리 그룹은 티켓 상태 셋과 1:1 이다. 지난 상태를 티켓에 맞춘다
        for repo in workspace.repos() {
            manager.sync_ticket_groups(&repo.id);
        }
        let layouts = Arc::new(layout::Layouts::load(&paths.home));
        info!(event = "daemon_started", pid = std::process::id(), socket = %thuminal_ipc::display(&socket), engine = manager.engine_name());
        let teams = teams::Teams::new(manager.clone());
        let remote = remote::Remote::load(&paths.home, config.web_root, config.tailnet);
        let clipboard = clipboard::Clipboard::new(paths.home.clone(), config.screen_helper.clone(), workspace.computer_name(), manager.events.clone());
        let app = app_update::AppUpdates::new(&paths.home, manager.events.clone());
        let transfers = transfer::Transfers::load(&paths.home, manager.events.clone());
        let screens = screen::Screens::new(paths.home.clone(), config.screen_helper, manager.events.clone());
        Ok(Self { server: server::Server::new(manager, workspace, layouts, teams, remote, screens, clipboard, transfers, app), listener, paths, _lock: lock })
    }

    pub async fn run(self) {
        let Daemon { server, listener, paths, _lock } = self;
        let persist = Arc::new(persist::Persist::new(&paths.home));
        // 지난번 데몬이 종료 신호나 사고로 내려갔으면 그때 세션을 되살린다
        server.manager.restore(persist.take_previous());
        // 배치의 옛 세션 번호를 새 번호로 바꾸고, 칸에 없는 세션을 넣는다
        server.layouts.restore(&server.manager);
        let teams = tokio::spawn(server.teams.clone().watch());
        let remote = tokio::spawn(remote::watch(server.clone()));
        let tailnet = tokio::spawn(tailnet::watch(server.clone()));
        let push = tokio::spawn(push::watch(server.clone()));
        let push_clips = tokio::spawn(push::watch_clips(server.clone()));
        let clipboard = tokio::spawn(clipboard::watch(server.clone()));
        let transfers = tokio::spawn(transfer::watch(server.clone()));
        let worktrees = tokio::spawn(worktree_watch::watch(server.clone()));
        let chats = tokio::spawn(chat_loop(server.manager.clone()));
        let saver = tokio::spawn(save_loop(server.manager.clone(), server.layouts.clone(), persist.clone()));

        server.clone().serve(listener).await;
        saver.abort();
        chats.abort();
        teams.abort();
        push_clips.abort();
        remote.abort();
        tailnet.abort();
        push.abort();
        clipboard.abort();
        transfers.abort();
        worktrees.abort();
        // 저장 작업이 다른 스레드에서 쓰는 중일 수 있다. 끝난 뒤에 지우거나 남긴다
        let _ = saver.await;
        let mode = *server.stop_mode.lock().unwrap();
        match mode {
            server::StopMode::Clear => {
                persist.clear();
                server.layouts.clear();
            }
            server::StopMode::Keep => {
                save_all(&server.manager, &persist).await;
                server.layouts.save();
                // 구조화 claude 는 PTY 가 없어 데몬이 끝나도 하던 차례를 끝까지 돈다. 새 데몬이 같은 대화를 이어받기 전에 끝낸다
                // (기록에는 돌고 있는 세션만 남으므로 저장한 뒤에)
                server.manager.stop_structured(std::time::Duration::from_secs(4)).await;
            }
        }
        thuminal_ipc::cleanup(&paths.socket());
        info!(event = "daemon_stopped", pid = std::process::id(), ?mode);
    }
}

/// 세션 목록이나 배치가 바뀌면 1초 안에 기록을 쓰고, 30초마다 출력이 있었던 세션의 화면 저장본을 쓴다
async fn save_loop(manager: Arc<manager::Manager>, layouts: Arc<layout::Layouts>, persist: Arc<persist::Persist>) {
    let mut events = manager.events.subscribe();
    let mut dirty = true;
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
    let mut last_snap = 0u64;
    let mut n = 0u64;
    loop {
        tokio::select! {
            e = events.recv() => match e {
                // 대화 기록이 자란 것은 남길 세션 정보가 아니다
                Ok(e) if clipboard::is_event(&e) || transfer::is_event(&e) => {}
                Ok(thuminal_protocol::Event::AgentChatChanged { .. } | thuminal_protocol::Event::AgentChatPatch { .. } | thuminal_protocol::Event::ChatDraftChanged { .. }) => {}
                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => dirty = true,
                Err(_) => return,
            },
            _ = tick.tick() => {
                n += 1;
                manager.check_interrupted();
                // 기록을 처음 읽으면 오래 걸릴 수 있어 블로킹 스레드에서 센다
                let m = manager.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    m.check_claudes();
                    m.check_images();
                })
                .await;
                layouts.save_if_dirty();
                if dirty {
                    persist.save_records(&manager.list());
                    dirty = false;
                }
                if n % 30 == 0 {
                    let now = session::now_ms();
                    for s in manager.list() {
                        if s.last_output_at >= last_snap {
                            if let Ok(bytes) = manager.snapshot(s.id, thuminal_protocol::SnapshotFormat::Vt).await {
                                persist.save_snapshot(s.id.0, &bytes);
                            }
                        }
                    }
                    last_snap = now;
                }
            }
        }
    }
}

/// 에이전트 대화 기록이 자랐는지 0.25초마다 본다 (파일 크기만). 자랐으면 대화 보기에 알린다
async fn chat_loop(manager: Arc<manager::Manager>) {
    let mut tick = tokio::time::interval(std::time::Duration::from_millis(250));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        let m = manager.clone();
        let _ = tokio::task::spawn_blocking(move || m.check_chats()).await;
    }
}

/// 내려가기 전에 모든 세션의 기록과 화면 저장본을 남긴다
async fn save_all(manager: &manager::Manager, persist: &persist::Persist) {
    let list = manager.list();
    for s in &list {
        if let Ok(bytes) = manager.snapshot(s.id, thuminal_protocol::SnapshotFormat::Vt).await {
            persist.save_snapshot(s.id.0, &bytes);
        }
    }
    persist.save_records(&list);
    info!(event = "sessions_saved", count = list.len());
}

fn set_private(p: &std::path::Path) {
    let _ = sys::set_mode(p, 0o700);
}
