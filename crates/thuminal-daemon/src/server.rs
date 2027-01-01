//! 유닉스 소켓 서버: 연결마다 읽기 루프 + 쓰기 루프 + 이벤트 전달.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use thuminal_protocol::{
    ClientMessage, ErrorBody, ErrorCode, Frame, PROTOCOL_MAJOR, PROTOCOL_MINOR, Request, Response, ResponseResult,
    ServerMessage,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Notify, mpsc};
use tracing::{debug, info, warn};

use thuminal_protocol::{Event, FileBytes, WORKTREE_LABEL};
use thuminal_workspace::{Workspace, WorkspaceError};

use crate::layout::Layouts;
use crate::manager::Manager;
use crate::teams::{Call, Teams};
use crate::screen::RemotePeer;
use crate::session::now_ms;

/// 데몬이 내려갈 때 세션 기록을 어떻게 할지
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopMode {
    /// 종료 신호(재부팅, 로그아웃): 기록을 남겨 다음에 되살린다
    Keep,
    /// 사용자가 `daemon stop` 으로 내렸다: 기록을 지운다
    Clear,
}

pub struct Server {
    pub manager: Arc<Manager>,
    pub stop_mode: std::sync::Mutex<StopMode>,
    pub workspace: Arc<Workspace>,
    pub layouts: Arc<Layouts>,
    pub teams: Arc<Teams>,
    pub remote: Arc<crate::remote::Remote>,
    pub screens: crate::screen::Screens,
    pub clipboard: Arc<crate::clipboard::Clipboard>,
    pub transfers: Arc<crate::transfer::Transfers>,
    pub app: Arc<crate::app_update::AppUpdates>,
    pub shutdown: Arc<Notify>,
    pub started_at: u64,
    next_conn: AtomicU64,
}

impl Server {
    pub fn new(
        manager: Arc<Manager>,
        workspace: Arc<Workspace>,
        layouts: Arc<Layouts>,
        teams: Arc<Teams>,
        remote: Arc<crate::remote::Remote>,
        screens: crate::screen::Screens,
        clipboard: Arc<crate::clipboard::Clipboard>,
        transfers: Arc<crate::transfer::Transfers>,
        app: Arc<crate::app_update::AppUpdates>,
    ) -> Arc<Self> {
        Arc::new(Self { manager, workspace, layouts, teams, remote, screens, clipboard, transfers, app, stop_mode: std::sync::Mutex::new(StopMode::Keep), shutdown: Arc::new(Notify::new()), started_at: now_ms(), next_conn: AtomicU64::new(1) })
    }

    fn screen_status(&self) -> thuminal_protocol::ScreenStatus {
        let allowed = self.remote.screen_allowed();
        // 막은 직후에는 도우미가 아직 끊는 중일 수 있다
        let watchers = if allowed { self.screens.watchers() } else { Vec::new() };
        thuminal_protocol::ScreenStatus { available: self.screens.available(), allowed, watchers, monitors: self.screens.monitors() }
    }

    pub async fn serve(self: Arc<Self>, mut listener: thuminal_ipc::Listener) {
        loop {
            tokio::select! {
                accepted = listener.accept() => match accepted {
                    Ok((rd, wr)) => {
                        let me = self.clone();
                        tokio::spawn(async move { me.serve_stream(rd, wr, None).await });
                    }
                    Err(e) => warn!(event = "accept_failed", error = %e),
                },
                _ = self.shutdown.notified() => break,
            }
        }
    }

    /// 프레임 스트림 하나를 연결로 받는다. 로컬 연결(유닉스 소켓 · named pipe) 말고도 원격 접속(웹소켓을 이은 파이프)이 쓴다.
    /// `remote` 는 원격 연결의 상대다. 원격 연결은 원격 접속 설정을 바꾸지 못한다
    pub async fn serve_stream<R, W>(self: Arc<Self>, mut rd: R, mut wr: W, remote: Option<RemotePeer>)
    where
        R: tokio::io::AsyncRead + Unpin + Send + 'static,
        W: tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        let conn = self.next_conn.fetch_add(1, Ordering::Relaxed);
        let (tx, mut rx) = mpsc::unbounded_channel::<Frame>();

        let writer = tokio::spawn(async move {
            while let Some(frame) = rx.recv().await {
                if wr.write_all(&frame.encode()).await.is_err() {
                    break;
                }
            }
        });

        let mut hello = false;
        let mut events: Option<tokio::task::JoinHandle<()>> = None;
        let mut client = String::new();
        // `queue_key` 가 같은 요청의 마지막 것이 끝나면 닫히는 신호
        let mut queued: std::collections::HashMap<String, tokio::sync::oneshot::Receiver<()>> = Default::default();
        loop {
            let frame = match read_frame(&mut rd).await {
                Ok(Some(f)) => f,
                Ok(None) => break,
                Err(e) => {
                    debug!(event = "conn_read_error", conn, error = %e);
                    break;
                }
            };
            match frame {
                Frame::Json(bytes) => {
                    let msg: ClientMessage = match serde_json::from_slice(&bytes) {
                        Ok(m) => m,
                        Err(e) => {
                            warn!(event = "bad_message", conn, error = %e);
                            // 모르는 요청(새 화면이 옛 데몬에 보낸 것)이면 그 요청에만 오류로 답하고 연결은 둔다.
                            // 끊으면 화면이 다시 붙어 같은 요청을 또 보내며 맴돈다
                            let id = serde_json::from_slice::<serde_json::Value>(&bytes).ok().and_then(|v| v.get("id").and_then(serde_json::Value::as_u64));
                            match id {
                                Some(id) => {
                                    let _ = tx.send(err_frame(id, ErrorCode::InvalidRequest, format!("데몬이 모르는 요청이에요: {e}")));
                                    continue;
                                }
                                None => break,
                            }
                        }
                    };
                    let ClientMessage::Request { id, request } = msg;
                    if !hello {
                        match &request {
                            Request::Hello { protocol_major, client: name, .. } if *protocol_major == PROTOCOL_MAJOR => {
                                hello = true;
                                client = name.clone();
                                info!(event = "client_hello", conn, client = %client);
                                // 이벤트는 hello 뒤부터 보낸다
                                let mut sub = self.manager.events.subscribe();
                                let etx = tx.clone();
                                let (name, peer) = (client.clone(), remote.clone());
                                events = Some(tokio::spawn(async move {
                                    loop {
                                        match sub.recv().await {
                                            Ok(event) => {
                                                if !crate::clipboard::wants(&name, peer.as_ref(), &event) {
                                                    continue;
                                                }
                                                if crate::transfer::is_event(&event) && !crate::transfer::allowed(peer.as_ref()) {
                                                    continue;
                                                }
                                                if etx.send(Frame::json(&ServerMessage::Event { event })).is_err() {
                                                    break;
                                                }
                                            }
                                            Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                                                warn!(event = "events_lagged", conn, skipped = n);
                                            }
                                            Err(_) => break,
                                        }
                                    }
                                }));
                            }
                            Request::Hello { protocol_major, .. } => {
                                let _ = tx.send(err_frame(id, ErrorCode::VersionMismatch, format!("데몬은 프로토콜 {PROTOCOL_MAJOR}, 클라이언트는 {protocol_major}")));
                                break;
                            }
                            _ => {
                                let _ = tx.send(err_frame(id, ErrorCode::InvalidRequest, "hello 를 먼저 보내야 해요".into()));
                                break;
                            }
                        }
                    }
                    // git·파일처럼 오래 걸리는 요청은 따로 돌린다. 기다리는 동안에도 같은 연결의 키 입력·붙기·크기 요청이
                    // 바로 처리되게 한다 (응답은 id 로 짝을 맞추므로 순서가 바뀌어도 된다).
                    // 세션·배치 요청은 순서가 중요해(붙기 → 떼기 등) 받은 차례대로 처리한다
                    if remote.is_some() && local_only(&request) {
                        let _ = tx.send(err_frame(id, ErrorCode::InvalidRequest, "원격 연결에서는 원격 접속 설정을 바꿀 수 없어요".into()));
                        continue;
                    }
                    if crate::clipboard::is_request(&request) && !crate::clipboard::allowed(remote.as_ref()) {
                        let _ = tx.send(err_frame(id, ErrorCode::InvalidRequest, "클립보드는 같은 Tailscale 계정의 기기에서만 쓸 수 있어요".into()));
                        continue;
                    }
                    if crate::transfer::is_request(&request) && !crate::transfer::allowed(remote.as_ref()) {
                        let _ = tx.send(err_frame(id, ErrorCode::InvalidRequest, "파일은 같은 Tailscale 계정의 기기끼리만 주고받을 수 있어요".into()));
                        continue;
                    }
                    if is_slow(&request) {
                        let (me, tx, client, remote) = (self.clone(), tx.clone(), client.clone(), remote.clone());
                        tokio::spawn(async move {
                            if let Some(frame) = me.handle(conn, &client, remote.as_ref(), id, request, &tx).await {
                                let _ = tx.send(frame);
                            }
                        });
                    } else if let Some(key) = queue_key(&request) {
                        // 오래 걸리지만 차례가 중요한 것: 같은 열쇠끼리만 앞의 것이 끝나기를 기다린다
                        let (done, wait) = tokio::sync::oneshot::channel::<()>();
                        let prev = queued.insert(key, wait);
                        let (me, tx, client, remote) = (self.clone(), tx.clone(), client.clone(), remote.clone());
                        tokio::spawn(async move {
                            if let Some(prev) = prev {
                                let _ = prev.await;
                            }
                            if let Some(frame) = me.handle(conn, &client, remote.as_ref(), id, request, &tx).await {
                                let _ = tx.send(frame);
                            }
                            drop(done);
                        });
                    } else if let Some(frame) = self.handle(conn, &client, remote.as_ref(), id, request, &tx).await {
                        let _ = tx.send(frame);
                    }
                }
                Frame::Input { session, data } => {
                    if hello {
                        self.remote.push.note_input(&client);
                        let _ = self.manager.input(session, data);
                    }
                }
                other => warn!(event = "unexpected_frame", conn, kind = ?other.kind()),
            }
        }
        self.manager.detach_all(conn);
        self.screens.leave(conn);
        self.clipboard.leave(conn);
        self.app.leave(conn);
        self.manager.mark_seen(self.remote.push.clear_watching(conn));
        if let Some(e) = events {
            e.abort();
        }
        drop(tx);
        let _ = writer.await;
        debug!(event = "conn_closed", conn);
    }

    /// 응답 프레임을 돌려준다. `Attach` 는 세션 스레드가 저장본과 응답을 순서대로 보내므로 None.
    async fn handle(&self, conn: u64, client: &str, remote: Option<&RemotePeer>, id: u64, request: Request, tx: &mpsc::UnboundedSender<Frame>) -> Option<Frame> {
        let m = &self.manager;
        let kind = request_kind(&request);
        // 기능 사용을 나중에 셀 수 있게 요청 종류마다 한 줄 남긴다
        // 대화 보기가 이어 읽는 요청은 일하는 동안 초마다 몇 번씩 온다. 처음 읽을 때만 남긴다.
        // 화면 글 읽기도 대화 보기가 상태 줄을 옮기려고 2초마다 보내므로 남기지 않는다
        // git 상태 · 프로세스 목록은 화면이 몇 초마다 묻는 것이라 쓰임새를 세는 데 쓸모없고 로그만 키운다
        if !matches!(request, Request::AgentChat { offset, .. } if offset > 0)
            && !matches!(request, Request::ReadScreen { .. } | Request::ReportAgentUsage { .. } | Request::GitStatus { .. } | Request::ListProcesses | Request::SyncClips { .. } | Request::ClipboardTouched | Request::AppUpdateProgress { .. })
        {
            info!(event = "request", conn, client, kind);
        }
        let result: Result<Response, ErrorBody> = match request {
            Request::Hello { .. } => Ok(Response::Hello {
                daemon_version: env!("CARGO_PKG_VERSION").into(),
                protocol_major: PROTOCOL_MAJOR,
                protocol_minor: PROTOCOL_MINOR,
                pid: std::process::id(),
                engine: m.engine_name().into(),
                daemon_build: thuminal_protocol::DAEMON_BUILD.into(),
            }),
            Request::Status => Ok(Response::Status {
                daemon_version: env!("CARGO_PKG_VERSION").into(),
                pid: std::process::id(),
                started_at: self.started_at,
                sessions: m.len(),
                engine: m.engine_name().into(),
            }),
            Request::CreateSession(mut req) => {
                // 시작 폴더가 git 워크트리 안이면 워크트리 꼬리표를 단다 (앱 사이드바가 이 꼬리표로 묶는다)
                if !req.labels.contains_key(WORKTREE_LABEL) {
                    if let Some(cwd) = req.cwd.clone() {
                        let ws = self.workspace.clone();
                        if let Ok(Some(root)) = tokio::task::spawn_blocking(move || ws.worktree_of(std::path::Path::new(&cwd))).await {
                            req.labels.insert(WORKTREE_LABEL.into(), root.to_string_lossy().into_owned());
                        }
                    }
                }
                // 꼬리표의 workspace 새 탭 끝에 넣는다
                m.create(req).inspect(|session| self.layouts.place(m, session)).map(|session| Response::Session { session })
            }
            Request::ListSessions => Ok(Response::Sessions { sessions: m.list() }),
            Request::Attach { session, snapshot } => match m.attach(session, conn, tx.clone(), snapshot, id) {
                Ok(()) => return None,
                Err(e) => Err(e),
            },
            Request::Detach { session } => m.detach(session, conn).map(|_| Response::Ok),
            Request::Resize { session, cols, rows } => m.resize(session, cols, rows).await.map(|session| Response::Session { session }),
            Request::SendText { session, text } => m.send_text(session, text).await.map(|()| Response::Ok),
            Request::SendKeys { session, keys, asked_at } => m.send_keys(session, keys, asked_at).await.map(|()| Response::Ok),
            Request::ReadScreen { session, format, scrollback } => {
                m.read_screen(session, format, scrollback).await.map(|text| Response::Screen { text })
            }
            Request::SetLabels { session, labels } => m.set_labels(session, labels).map(|session| Response::Session { session }),
            Request::SetWatching { sessions } => {
                m.mark_seen(self.remote.push.set_watching(conn, sessions));
                Ok(Response::Ok)
            }
            Request::ReportAgentUsage { session, usage } => m.report_usage(session, usage).map(|()| Response::Ok),
            Request::ReportAgent {
                session,
                kind,
                profile,
                event,
                agent_session_id,
                transcript,
                prompt,
                last_assistant_message,
                tool_name,
                notification_type,
                source,
                model,
                cwd,
                agent_id,
                pid,
                background,
            } => {
                let report = crate::manager::AgentReport {
                    kind,
                    profile,
                    event,
                    agent_session_id,
                    transcript,
                    prompt,
                    last_assistant_message,
                    tool_name,
                    notification_type,
                    source,
                    model,
                    cwd,
                    agent_id,
                    pid,
                    background,
                };
                m.report_agent(session, report).map(|session| Response::Session { session })
            }
            Request::Kill { session } => m.kill(session).map(|_| Response::Ok),
            Request::Remove { session } => m.remove(session).map(|_| {
                self.layouts.session_removed(m, session);
                Response::Ok
            }),
            Request::Ticket { op } => {
                // sqlite 와 git 을 부른다
                let manager = m.clone();
                tokio::task::spawn_blocking(move || manager.ticket(op))
                    .await
                    .map_err(|e| ErrorBody { code: ErrorCode::Internal, message: e.to_string() })
                    .and_then(|r| r)
            }
            Request::GetLayout { workspace } => Ok(Response::Layouts { layouts: self.layouts.get(workspace.as_deref()) }),
            Request::Layout { op } => {
                // 세션을 만들 수 있어(PTY 띄우기) 블로킹 스레드에서 돌린다
                let (layouts, manager) = (self.layouts.clone(), m.clone());
                tokio::task::spawn_blocking(move || layouts.op(&manager, op))
                    .await
                    .map_err(|e| ErrorBody { code: ErrorCode::Internal, message: e.to_string() })
                    .and_then(|r| r)
                    .map(|out| Response::LayoutResult { layouts: out.layouts, created: out.created })
            }
            Request::LayoutBatch { ops } => {
                let (layouts, manager) = (self.layouts.clone(), m.clone());
                tokio::task::spawn_blocking(move || layouts.batch(&manager, ops))
                    .await
                    .map_err(|e| ErrorBody { code: ErrorCode::Internal, message: e.to_string() })
                    .and_then(|r| r)
                    .map(|(layouts, created)| Response::LayoutResult { layouts, created })
            }
            Request::SetTerminalColors { colors } => m.set_colors(colors).map(|_| Response::Ok),
            Request::GetTerminalColors => Ok(Response::TerminalColors { colors: m.colors() }),
            Request::Tmux { session, pane, argv, cwd, env } => {
                let out = self.teams.call(Call { session, pane, argv, cwd, env }).await;
                Ok(Response::Tmux { stdout: out.stdout, stderr: out.stderr, code: out.code })
            }
            Request::GetRemote => Ok(Response::Remote { remote: self.remote.status() }),
            Request::SetRemote { enabled, port, lan } => self
                .remote
                .set(enabled, port, lan)
                .await
                .map(|remote| Response::Remote { remote })
                .map_err(|message| ErrorBody { code: ErrorCode::InvalidRequest, message }),
            Request::PairRemote { name } => {
                let (device, urls) = self.remote.pair(&name).await;
                Ok(Response::RemotePaired { device, urls })
            }
            Request::RotateRemoteToken => Ok(Response::Remote { remote: self.remote.rotate_token() }),
            Request::RemoveRemoteDevice { id } => self
                .remote
                .remove_device(&id)
                .map(|remote| Response::Remote { remote })
                .map_err(|message| ErrorBody { code: ErrorCode::NotFound, message }),
            Request::ScanOrca => {
                let registered: Vec<String> = self.workspace.repos().into_iter().map(|r| r.path).collect();
                match tokio::task::spawn_blocking(move || crate::orca::scan(&registered)).await {
                    Ok(Ok(scan)) => Ok(Response::OrcaScan { scan }),
                    Ok(Err(message)) => Err(ErrorBody { code: ErrorCode::InvalidRequest, message }),
                    Err(e) => Err(ErrorBody { code: ErrorCode::Internal, message: e.to_string() }),
                }
            }
            Request::StopClaudeSession { session_id } => match tokio::task::spawn_blocking(move || crate::orca::stop_session(&session_id)).await {
                Ok(Ok(())) => Ok(Response::Ok),
                Ok(Err(message)) => Err(ErrorBody { code: ErrorCode::InvalidRequest, message }),
                Err(e) => Err(ErrorBody { code: ErrorCode::Internal, message: e.to_string() }),
            },
            Request::TailnetHosts { refresh } => {
                if refresh {
                    crate::tailnet::poll(self, true).await;
                }
                Ok(Response::TailnetHosts { hosts: self.remote.tailnet.hosts(), error: self.remote.tailnet.error() })
            }
            Request::WakeHost { node } => self
                .remote
                .tailnet
                .wake(&node, self.workspace.computer_name())
                .await
                .map(|by| Response::HostWoken { by })
                .map_err(|message| ErrorBody { code: ErrorCode::InvalidRequest, message }),
            // 같은 계정이면 이미 터미널을 쓸 수 있고, 받는 것은 서명을 확인한 최신 버전뿐이다
            Request::UpdateApp if remote.is_some_and(|p| !p.account) => {
                Err(ErrorBody { code: ErrorCode::InvalidRequest, message: "업데이트는 같은 Tailscale 계정의 기기에서만 부탁할 수 있어요".into() })
            }
            Request::UpdateApp => self.app.start().map(|update| Response::AppUpdate { update }).map_err(|message| ErrorBody { code: ErrorCode::InvalidRequest, message }),
            Request::GetAppUpdate => Ok(Response::AppUpdate { update: self.app.status() }),
            Request::AppHere { version, exe } => Ok(Response::AppUpdate { update: self.app.join(conn, version, exe.into()) }),
            Request::AppUpdateProgress { phase, version, percent, error } => {
                self.app.progress(conn, phase, version, percent, error);
                Ok(Response::Ok)
            }
            Request::OpenScreen => {
                let opened = if self.remote.screen_allowed() {
                    self.screens.open(remote, remote.map_or_else(|| client.to_string(), |p| self.remote.device_name(&p.device))).await
                } else {
                    Err("그 컴퓨터가 원격 제어를 허용하지 않아요. 그 컴퓨터의 설정 → 원격 접속에서 켜 주세요".into())
                };
                opened
                    .map(|o| Response::ScreenOffer { port: o.port, fingerprint: o.fingerprint, ticket: o.ticket })
                    .map_err(|message| ErrorBody { code: ErrorCode::InvalidRequest, message })
            }
            Request::GetScreen => Ok(Response::ScreenStatus { screen: self.screen_status() }),
            Request::SetScreen { allowed } => {
                self.remote.allow_screen(allowed);
                if !allowed {
                    self.screens.kick(None);
                    self.screens.ask_remove_monitors();
                }
                Ok(Response::ScreenStatus { screen: self.screen_status() })
            }
            Request::ScreenAccess { ask } => self
                .screens
                .access(ask)
                .await
                .map(|access| Response::ScreenAccess { access })
                .map_err(|message| ErrorBody { code: ErrorCode::InvalidRequest, message }),
            Request::KickScreen { id } => {
                self.screens.kick(id);
                Ok(Response::Ok)
            }
            Request::GetScreenLock => self.screens.lock().await.map(|lock| Response::ScreenLock { lock }).map_err(|message| ErrorBody { code: ErrorCode::Internal, message }),
            Request::SetScreenLock { on } => self.screens.set_lock(on).await.map(|lock| Response::ScreenLock { lock }).map_err(|message| ErrorBody { code: ErrorCode::InvalidRequest, message }),
            Request::GetVirtualScreen => self.screens.virtual_screen(None).await.map(|screen| Response::VirtualScreen { screen }).map_err(|message| ErrorBody { code: ErrorCode::Internal, message }),
            Request::SetVirtualScreen { on } => self.screens.virtual_screen(Some(on)).await.map(|screen| Response::VirtualScreen { screen }).map_err(|message| ErrorBody { code: ErrorCode::InvalidRequest, message }),
            Request::ScreenHost => {
                self.screens.join(conn, tx.clone());
                Ok(Response::Ok)
            }
            Request::ScreenListening { ticket, port, fingerprint, error } => {
                self.screens.listening(conn, &ticket, error.map_or(Ok((port, fingerprint)), Err));
                Ok(Response::Ok)
            }
            Request::ScreenWatchers { watchers } => {
                self.screens.set_watchers(conn, watchers);
                Ok(Response::Ok)
            }
            Request::ScreenMonitors { count } => {
                self.screens.set_monitors(conn, count);
                Ok(Response::Ok)
            }
            Request::RemoveScreenMonitors => {
                self.screens.remove_monitors().await;
                Ok(Response::ScreenStatus { screen: self.screen_status() })
            }
            req @ (Request::GetClipboard
            | Request::SetClipboard { .. }
            | Request::SetClipboardDevice { .. }
            | Request::ListClips { .. }
            | Request::CopyClip { .. }
            | Request::RemoveClips { .. }
            | Request::PinClip { .. }
            | Request::FetchClip { .. }
            | Request::ClipImage { .. }
            | Request::ClipText { .. }
            | Request::ClipboardHost { .. }
            | Request::ClipboardTouched
            | Request::ClipboardCaptured { .. }
            | Request::SyncClips { .. }) => self.clipboard_request(conn, remote, req, tx).await,
            req @ (Request::ListTransfers | Request::SendFiles { .. } | Request::ControlTransfer { .. } | Request::BrowseFolder { .. }) => crate::transfer::request(self, remote, req).await,
            Request::BrowserProxy { url } => {
                let (port, ticket) = self.remote.browser_proxy(&url).unzip();
                Ok(Response::BrowserProxy { port, ticket })
            }
            Request::GetAgentSettings => Ok(Response::AgentSettings { settings: m.agent_settings(), skills: m.plugin_skills() }),
            Request::SetAgentSettings { settings } => {
                m.set_agent_settings(settings.clone());
                Ok(Response::AgentSettings { settings, skills: m.plugin_skills() })
            }
            Request::FindCommands { names } => tokio::task::spawn_blocking(move || crate::shell::find_commands(&names))
                .await
                .map(|found| Response::Commands { found })
                .map_err(|e| ErrorBody { code: ErrorCode::Internal, message: e.to_string() }),
            Request::ResolvePath { path, bases } => Ok(match resolve_path(&path, &bases) {
                Some((p, is_dir)) => Response::ResolvedPath { path: Some(p.to_string_lossy().into_owned()), is_dir },
                None => Response::ResolvedPath { path: None, is_dir: false },
            }),
            Request::SavePasteImage { data, ext } => match tokio::task::spawn_blocking(move || save_paste_image(&data, &ext)).await {
                Ok(Ok(path)) => Ok(Response::Saved { path: path.to_string_lossy().into_owned() }),
                Ok(Err(message)) => Err(ErrorBody { code: ErrorCode::InvalidRequest, message }),
                Err(e) => Err(ErrorBody { code: ErrorCode::Internal, message: e.to_string() }),
            },
            Request::SavePasteFile { data, name } => match tokio::task::spawn_blocking(move || save_paste_file(&data, &name)).await {
                Ok(Ok(path)) => Ok(Response::Saved { path: path.to_string_lossy().into_owned() }),
                Ok(Err(message)) => Err(ErrorBody { code: ErrorCode::InvalidRequest, message }),
                Err(e) => Err(ErrorBody { code: ErrorCode::Internal, message: e.to_string() }),
            },
            Request::RunningAgents { sessions, names } => {
                let roots: Vec<_> = sessions.iter().filter_map(|&id| Some((id, m.info(id).ok()?.pid?))).collect();
                match tokio::task::spawn_blocking(move || crate::procs::running_agents(&roots, &names)).await {
                    Ok(found) => Ok(Response::RunningAgents { found }),
                    Err(e) => Err(ErrorBody { code: ErrorCode::Internal, message: e.to_string() }),
                }
            }
            Request::ListProcesses => {
                let (roots, ws) = (self.process_roots(), self.workspace.clone());
                tokio::task::spawn_blocking(move || {
                    let worktrees = all_worktrees(&ws, &roots);
                    crate::procs::report(&crate::procs::snapshot(false), &roots, &worktrees, std::process::id())
                })
                .await
                .map(|report| Response::Processes { report: Box::new(report) })
                .map_err(|e| ErrorBody { code: ErrorCode::Internal, message: e.to_string() })
            }
            Request::StopProcess { pid, port, force } => {
                let (roots, ws) = (self.process_roots(), self.workspace.clone());
                match tokio::task::spawn_blocking(move || crate::procs::stop_port_process(pid, port, force, &roots, &all_worktrees(&ws, &roots))).await {
                    Ok(Ok(())) => {
                        info!(event = "process_stopped", pid, port, force);
                        Ok(Response::Ok)
                    }
                    Ok(Err(message)) => Err(ErrorBody { code: ErrorCode::InvalidRequest, message }),
                    Err(e) => Err(ErrorBody { code: ErrorCode::Internal, message: e.to_string() }),
                }
            }
            Request::AgentImages { session } => {
                let m = m.clone();
                tokio::task::spawn_blocking(move || m.agent_images(session))
                    .await
                    .map_err(|e| ErrorBody { code: ErrorCode::Internal, message: e.to_string() })
                    .and_then(|r| r)
                    .map(|images| Response::AgentImages { images })
            }
            Request::AgentChat { session, transcript, offset, stamp, tail, subagent } => {
                let m = m.clone();
                tokio::task::spawn_blocking(move || m.agent_chat(session, transcript.as_deref(), offset, stamp.as_deref(), tail, subagent.as_deref()))
                    .await
                    .map_err(|e| ErrorBody { code: ErrorCode::Internal, message: e.to_string() })
                    .and_then(|r| r)
                    .map(|chat| Response::AgentChat { chat })
            }
            Request::AgentSessions { session } => {
                let m = m.clone();
                tokio::task::spawn_blocking(move || m.agent_sessions(session))
                    .await
                    .map_err(|e| ErrorBody { code: ErrorCode::Internal, message: e.to_string() })
                    .and_then(|r| r)
                    .map(|sessions| Response::AgentSessions { sessions })
            }
            Request::ChatSend { session, text, images, uuid, priority } => {
                m.chat_send(session, text, images, uuid, priority).await.map(|()| Response::Ok)
            }
            Request::ChatAnswer { session, request_id, behavior, updated_input, message } => {
                m.chat_answer(session, request_id, behavior, updated_input, message).await.map(|()| Response::Ok)
            }
            Request::ChatControl { session, control } => m.chat_control(session, control).await.map(|value| Response::ChatControl { value }),
            Request::GetChatDraft { session } => m.chat_draft(session).map(|draft| Response::ChatDraft { draft }),
            Request::SetChatDraft { session, draft } => m.set_chat_draft(session, draft).map(|draft| Response::ChatDraft { draft }),
            Request::Exec { command, cwd, timeout_ms, stdin } => {
                let (env, env_remove) = m.child_env();
                info!(event = "exec", client = %client, cwd = ?cwd, len = command.len());
                crate::exec::run(crate::exec::ExecSpec { command, cwd, timeout_ms, stdin, env, env_remove })
                    .await
                    .map(|result| Response::Exec { result })
                    .map_err(|e| ErrorBody { code: ErrorCode::SpawnFailed, message: format!("명령을 실행하지 못했어요: {e}") })
            }
            Request::ClaudeCommands { session } => {
                let m = m.clone();
                tokio::task::spawn_blocking(move || m.claude_commands(session))
                    .await
                    .map_err(|e| ErrorBody { code: ErrorCode::Internal, message: e.to_string() })
                    .and_then(|r| r)
                    .map(|commands| Response::ClaudeCommands { commands })
            }
            Request::ClaudeModels => tokio::task::spawn_blocking(crate::claude_models::list)
                .await
                .map(|models| Response::ClaudeModels { models })
                .map_err(|e| ErrorBody { code: ErrorCode::Internal, message: e.to_string() }),
            Request::ClaudeProfileModels { profile } => match crate::profile_models::fetch(&profile).await {
                Ok(models) => Ok(Response::ClaudeProfileModels { models }),
                Err(message) => Err(ErrorBody { code: ErrorCode::InvalidRequest, message }),
            },
            Request::AgentImage { session, id, thumb } => {
                let m = m.clone();
                tokio::task::spawn_blocking(move || m.agent_image(session, &id, thumb))
                    .await
                    .map_err(|e| ErrorBody { code: ErrorCode::Internal, message: e.to_string() })
                    .and_then(|r| r)
                    .map(|(media_type, bytes)| {
                        use base64::Engine as _;
                        Response::AgentImageData { media_type, data: base64::engine::general_purpose::STANDARD.encode(bytes) }
                    })
            }
            Request::ListRepos => Ok(Response::Repos { repos: self.workspace.repos() }),
            Request::ListGroups => Ok(Response::Groups { groups: self.workspace.groups() }),
            Request::RepoIcon { repo } => match self.workspace.repos().into_iter().find(|r| r.id == repo) {
                None => Err(ErrorBody { code: ErrorCode::NotFound, message: format!("등록하지 않은 저장소예요: {repo}") }),
                Some(r) => match tokio::task::spawn_blocking(move || crate::repo_icon::find(std::path::Path::new(&r.path))).await {
                    Ok(found) => Ok(Response::RepoIcon {
                        icon: found.map(|i| {
                            use base64::Engine as _;
                            thuminal_protocol::RepoIcon { mime: i.mime.into(), data: base64::engine::general_purpose::STANDARD.encode(&i.bytes), file: i.file }
                        }),
                    }),
                    Err(e) => Err(ErrorBody { code: ErrorCode::Internal, message: e.to_string() }),
                },
            },
            req @ (Request::AddRepo { .. }
            | Request::AddRepos { .. }
            | Request::RemoveRepo { .. }
            | Request::SetGroups { .. }
            | Request::ListWorktrees { .. }
            | Request::CreateWorktree { .. }
            | Request::RemoveWorktree { .. }
            | Request::UpdateWorktree { .. }
            | Request::SetWorktreeGroups { .. }
            | Request::GitStatus { .. }
            | Request::GitDiff { .. }
            | Request::GitCompare { .. }
            | Request::GitStage { .. }
            | Request::GitUnstage { .. }
            | Request::GitDiscard { .. }
            | Request::GitCommit { .. }
            | Request::GitPush { .. }
            | Request::ListBranches { .. }
            | Request::ListDir { .. }
            | Request::ReadFile { .. }
            | Request::ReadFileBytes { .. }
            | Request::WriteFile { .. }
            | Request::SearchText { .. }
            | Request::ListFiles { .. }
            | Request::GitLineCounts { .. }) => self.workspace_request(req).await,
            Request::Restart => {
                // 종료 신호를 받았을 때와 같다: 세션 기록과 화면 저장본을 남기고 내려간다
                info!(event = "restart_requested", conn);
                *self.stop_mode.lock().unwrap() = StopMode::Keep;
                self.shutdown.notify_one();
                Ok(Response::Ok)
            }
            Request::Shutdown => {
                info!(event = "shutdown_requested", conn);
                *self.stop_mode.lock().unwrap() = StopMode::Clear;
                m.kill_all();
                self.shutdown.notify_one();
                Ok(Response::Ok)
            }
        };
        Some(Frame::json(&ServerMessage::Response {
            id,
            result: match result {
                Ok(r) => ResponseResult::Ok(r),
                Err(e) => ResponseResult::Err(e),
            },
        }))
    }
}

impl Server {
    /// 리소스를 셀 세션들: 셸 pid 가 있고 돌고 있는 세션
    fn process_roots(&self) -> Vec<crate::procs::SessionRoot> {
        self.manager
            .list()
            .into_iter()
            .filter(|s| matches!(s.state, thuminal_protocol::SessionState::Running))
            .filter_map(|s| Some(crate::procs::SessionRoot { session: s.id, pid: s.pid?, worktree: s.labels.get(WORKTREE_LABEL).cloned() }))
            .collect()
    }

    /// 저장소와 워크트리 요청. git 명령이 막을 수 있어 블로킹 스레드에서 돌린다
    async fn workspace_request(&self, req: Request) -> Result<Response, ErrorBody> {
        let ws = self.workspace.clone();
        // 목록이 바뀌는 요청과 git 상태가 바뀌는 요청을 나눠 알린다
        let changes = matches!(
            req,
            Request::AddRepo { .. }
                | Request::AddRepos { .. }
                | Request::RemoveRepo { .. }
                | Request::SetGroups { .. }
                | Request::CreateWorktree { .. }
                | Request::RemoveWorktree { .. }
                | Request::UpdateWorktree { .. }
                | Request::SetWorktreeGroups { .. }
        );
        let removed_worktree = match &req {
            Request::RemoveWorktree { path, .. } => Some(path.clone()),
            _ => None,
        };
        let git_changed = match &req {
            Request::GitStage { worktree, .. }
            | Request::GitUnstage { worktree, .. }
            | Request::GitDiscard { worktree, .. }
            | Request::GitCommit { worktree, .. }
            | Request::GitPush { worktree }
            | Request::WriteFile { worktree, .. } => Some(worktree.clone()),
            _ => None,
        };
        let manager = self.manager.clone();
        let result = tokio::task::spawn_blocking(move || -> Result<Response, WorkspaceError> {
            Ok(match req {
                Request::AddRepo { path } => {
                    let repo = ws.add_repo(std::path::Path::new(&path))?;
                    manager.sync_ticket_groups(&repo.id);
                    Response::Repo { repo }
                }
                Request::AddRepos { path } => {
                    let repos = ws.add_repos(std::path::Path::new(&path))?;
                    for r in &repos {
                        manager.sync_ticket_groups(&r.id);
                    }
                    Response::Repos { repos }
                }
                Request::UpdateWorktree { path, name, pinned, parent, group } => {
                    ws.update_worktree(&path, name, pinned, parent, group)?;
                    Response::Ok
                }
                Request::SetWorktreeGroups { repo, groups } => Response::Repo { repo: ws.set_worktree_groups(&repo, groups)? },
                Request::GitStatus { worktree } => Response::GitStatus { status: ws.status(&worktree)? },
                Request::GitDiff { worktree, file, committed: true, .. } => Response::Text { text: ws.diff_committed(&worktree, &file)? },
                Request::GitDiff { worktree, file, staged, .. } => Response::Text { text: ws.diff(&worktree, &file, staged)? },
                Request::GitCompare { worktree } => Response::GitCompare { compare: ws.compare(&worktree)? },
                Request::GitStage { worktree, files } => {
                    ws.stage(&worktree, &files)?;
                    Response::Ok
                }
                Request::GitUnstage { worktree, files } => {
                    ws.unstage(&worktree, &files)?;
                    Response::Ok
                }
                Request::GitDiscard { worktree, files } => {
                    ws.discard(&worktree, &files)?;
                    Response::Ok
                }
                Request::GitCommit { worktree, message, all } => Response::Text { text: ws.commit(&worktree, &message, all)? },
                Request::GitPush { worktree } => Response::Text { text: ws.push(&worktree)? },
                Request::ListBranches { repo } => Response::Branches { branches: ws.branches(&repo)? },
                Request::ListDir { worktree, dir } => Response::Dir { entries: ws.list_dir(&worktree, &dir)? },
                Request::ReadFile { worktree, file } => Response::File { file: ws.read_file(&worktree, &file)? },
                Request::ReadFileBytes { worktree, file, offset, len } => {
                    use base64::Engine;
                    let (data, size, modified) = ws.read_file_bytes(&worktree, &file, offset, len)?;
                    Response::FileBytes { bytes: FileBytes { data: base64::engine::general_purpose::STANDARD.encode(data), offset, size, modified } }
                }
                Request::WriteFile { worktree, file, text, expect_modified } => {
                    Response::File { file: ws.write_file(&worktree, &file, &text, expect_modified)? }
                }
                Request::SearchText { worktree, query, case_sensitive } => {
                    let (hits, truncated) = ws.search(&worktree, &query, case_sensitive)?;
                    Response::SearchHits { hits, truncated }
                }
                Request::ListFiles { worktree } => {
                    let (files, truncated) = ws.list_files(&worktree)?;
                    Response::FileList { files, truncated }
                }
                Request::GitLineCounts { worktree } => Response::LineCounts { counts: ws.line_counts(&worktree)? },
                Request::RemoveRepo { repo } => {
                    ws.remove_repo(&repo)?;
                    Response::Ok
                }
                Request::SetGroups { groups } => Response::Groups { groups: ws.set_groups(groups)? },
                Request::ListWorktrees { repo } => Response::Worktrees { worktrees: ws.worktrees(repo.as_deref())? },
                Request::CreateWorktree { repo, branch, base, name, parent } => {
                    Response::Worktree { worktree: ws.create_worktree(&repo, &branch, base.as_deref(), name.as_deref(), parent.as_deref())? }
                }
                Request::RemoveWorktree { repo, path, force, delete_branch, force_branch } => Response::Text {
                    text: ws.remove_worktree(&repo, std::path::Path::new(&path), force, delete_branch, force_branch)?,
                },
                _ => unreachable!("저장소 요청만 온다"),
            })
        })
        .await
        .map_err(|e| ErrorBody { code: ErrorCode::Internal, message: e.to_string() })?
        .map_err(|e| ErrorBody {
            code: match e {
                WorkspaceError::UnknownRepo(_) => ErrorCode::NotFound,
                WorkspaceError::Invalid(_) => ErrorCode::InvalidRequest,
                WorkspaceError::Conflict(_) => ErrorCode::Conflict,
                WorkspaceError::Io(_) => ErrorCode::Internal,
                WorkspaceError::Vcs(_) => ErrorCode::Vcs,
            },
            message: e.to_string(),
        })?;
        if changes {
            let _ = self.manager.events.send(Event::WorkspaceChanged);
        }
        // 지운 워크트리의 배치도 지운다
        if let Some(path) = removed_worktree {
            self.layouts.remove_workspace(&self.manager, &path);
        }
        if let Some(worktree) = git_changed {
            let _ = self.manager.events.send(Event::GitChanged { worktree });
        }
        Ok(result)
    }
}

fn request_kind(r: &Request) -> &'static str {
    match r {
        Request::Hello { .. } => "hello",
        Request::Status => "status",
        Request::CreateSession(_) => "create_session",
        Request::ListSessions => "list_sessions",
        Request::ListTransfers => "list_transfers",
        Request::SendFiles { .. } => "send_files",
        Request::ControlTransfer { .. } => "control_transfer",
        Request::BrowseFolder { .. } => "browse_folder",
        Request::Attach { .. } => "attach",
        Request::Detach { .. } => "detach",
        Request::Resize { .. } => "resize",
        Request::SendText { .. } => "send_text",
        Request::SendKeys { .. } => "send_keys",
        Request::ReadScreen { .. } => "read_screen",
        Request::SetLabels { .. } => "set_labels",
        Request::SetWatching { .. } => "set_watching",
        Request::ReportAgent { .. } => "report_agent",
        Request::Kill { .. } => "kill",
        Request::Remove { .. } => "remove",
        Request::Shutdown => "shutdown",
        Request::Restart => "restart",
        Request::ListRepos => "list_repos",
        Request::ListGroups => "list_groups",
        Request::SetGroups { .. } => "set_groups",
        Request::AddRepo { .. } => "add_repo",
        Request::AddRepos { .. } => "add_repos",
        Request::UpdateWorktree { .. } => "update_worktree",
        Request::SetWorktreeGroups { .. } => "set_worktree_groups",
        Request::GitStatus { .. } => "git_status",
        Request::GitDiff { .. } => "git_diff",
        Request::GitCompare { .. } => "git_compare",
        Request::GitStage { .. } => "git_stage",
        Request::GitUnstage { .. } => "git_unstage",
        Request::GitDiscard { .. } => "git_discard",
        Request::GitCommit { .. } => "git_commit",
        Request::GitPush { .. } => "git_push",
        Request::ListBranches { .. } => "list_branches",
        Request::RepoIcon { .. } => "repo_icon",
        Request::ListDir { .. } => "list_dir",
        Request::ReadFile { .. } => "read_file",
        Request::ReadFileBytes { .. } => "read_file_bytes",
        Request::WriteFile { .. } => "write_file",
        Request::SearchText { .. } => "search_text",
        Request::ListFiles { .. } => "list_files",
        Request::GitLineCounts { .. } => "git_line_counts",
        Request::RemoveRepo { .. } => "remove_repo",
        Request::ListWorktrees { .. } => "list_worktrees",
        Request::CreateWorktree { .. } => "create_worktree",
        Request::RemoveWorktree { .. } => "remove_worktree",
        Request::Ticket { .. } => "ticket",
        Request::GetLayout { .. } => "get_layout",
        Request::Layout { .. } => "layout",
        Request::LayoutBatch { .. } => "layout_batch",
        Request::SetTerminalColors { .. } => "set_terminal_colors",
        Request::GetTerminalColors => "get_terminal_colors",
        Request::FindCommands { .. } => "find_commands",
        Request::ResolvePath { .. } => "resolve_path",
        Request::SavePasteImage { .. } => "save_paste_image",
        Request::SavePasteFile { .. } => "save_paste_file",
        Request::RunningAgents { .. } => "running_agents",
        Request::ListProcesses => "list_processes",
        Request::StopProcess { .. } => "stop_process",
        Request::Tmux { .. } => "tmux",
        Request::AgentImages { .. } => "agent_images",
        Request::AgentImage { .. } => "agent_image",
        Request::AgentChat { .. } => "agent_chat",
        Request::ReportAgentUsage { .. } => "report_agent_usage",
        Request::ClaudeModels => "claude_models",
        Request::ClaudeProfileModels { .. } => "claude_profile_models",
        Request::AgentSessions { .. } => "agent_sessions",
        Request::ClaudeCommands { .. } => "claude_commands",
        Request::ChatSend { .. } => "chat_send",
        Request::ChatAnswer { .. } => "chat_answer",
        Request::ChatControl { .. } => "chat_control",
        Request::GetChatDraft { .. } => "get_chat_draft",
        Request::SetChatDraft { .. } => "set_chat_draft",
        Request::Exec { .. } => "exec",
        Request::ScanOrca => "scan_orca",
        Request::GetRemote => "get_remote",
        Request::SetRemote { .. } => "set_remote",
        Request::PairRemote { .. } => "pair_remote",
        Request::RemoveRemoteDevice { .. } => "remove_remote_device",
        Request::RotateRemoteToken => "rotate_remote_token",
        Request::TailnetHosts { .. } => "tailnet_hosts",
        Request::WakeHost { .. } => "wake_host",
        Request::UpdateApp => "update_app",
        Request::GetAppUpdate => "get_app_update",
        Request::AppHere { .. } => "app_here",
        Request::AppUpdateProgress { .. } => "app_update_progress",
        Request::OpenScreen => "open_screen",
        Request::GetScreen => "get_screen",
        Request::SetScreen { .. } => "set_screen",
        Request::GetScreenLock => "get_screen_lock",
        Request::SetScreenLock { .. } => "set_screen_lock",
        Request::GetVirtualScreen => "get_virtual_screen",
        Request::SetVirtualScreen { .. } => "set_virtual_screen",
        Request::ScreenAccess { .. } => "screen_access",
        Request::KickScreen { .. } => "kick_screen",
        Request::ScreenHost => "screen_host",
        Request::ScreenListening { .. } => "screen_listening",
        Request::ScreenWatchers { .. } => "screen_watchers",
        Request::ScreenMonitors { .. } => "screen_monitors",
        Request::RemoveScreenMonitors => "remove_screen_monitors",
        Request::GetClipboard => "get_clipboard",
        Request::SetClipboard { .. } => "set_clipboard",
        Request::SetClipboardDevice { .. } => "set_clipboard_device",
        Request::ListClips { .. } => "list_clips",
        Request::CopyClip { .. } => "copy_clip",
        Request::RemoveClips { .. } => "remove_clips",
        Request::PinClip { .. } => "pin_clip",
        Request::FetchClip { .. } => "fetch_clip",
        Request::ClipImage { .. } => "clip_image",
        Request::ClipText { .. } => "clip_text",
        Request::ClipboardHost { .. } => "clipboard_host",
        Request::ClipboardTouched => "clipboard_touched",
        Request::ClipboardCaptured { .. } => "clipboard_captured",
        Request::SyncClips { .. } => "sync_clips",
        Request::StopClaudeSession { .. } => "stop_claude_session",
        Request::BrowserProxy { .. } => "browser_proxy",
        Request::GetAgentSettings => "get_agent_settings",
        Request::SetAgentSettings { .. } => "set_agent_settings",
    }
}

/// 이 컴퓨터 안에서만 받는 요청: 누가 이 컴퓨터를 쓸 수 있는지 정하는 것과 화면 도우미의 것
fn local_only(r: &Request) -> bool {
    matches!(
        r,
        Request::SetRemote { .. }
            | Request::PairRemote { .. }
            | Request::RotateRemoteToken
            | Request::RemoveRemoteDevice { .. }
            | Request::SetScreen { .. }
            | Request::SetScreenLock { .. }
            | Request::SetVirtualScreen { .. }
            | Request::ScreenAccess { ask: Some(_) }
            | Request::KickScreen { .. }
            | Request::ScreenHost
            | Request::ScreenListening { .. }
            | Request::ScreenWatchers { .. }
            | Request::ScreenMonitors { .. }
            | Request::RemoveScreenMonitors
            | Request::ClipboardHost { .. }
            | Request::ClipboardTouched
            | Request::ClipboardCaptured { .. }
            | Request::AppHere { .. }
            | Request::AppUpdateProgress { .. }
    )
}

/// 오래 걸릴 수 있고 다른 요청과 순서가 상관없는 요청 (git, 파일, 셸에 묻기, Orca 읽기, 대화 기록 그림, 프로세스 · 포트 읽기)
fn is_slow(r: &Request) -> bool {
    matches!(
        r,
        Request::GitStatus { .. }
            | Request::GitDiff { .. }
            | Request::GitCompare { .. }
            | Request::ListBranches { .. }
            | Request::ListDir { .. }
            | Request::ReadFile { .. }
            | Request::ReadFileBytes { .. }
            | Request::WriteFile { .. }
            | Request::SearchText { .. }
            | Request::ListFiles { .. }
            | Request::GitLineCounts { .. }
            | Request::ListWorktrees { .. }
            | Request::ListRepos
            | Request::RepoIcon { .. }
            | Request::FindCommands { .. }
            | Request::ResolvePath { .. }
            | Request::SavePasteImage { .. }
            | Request::SavePasteFile { .. }
            | Request::RunningAgents { .. }
            | Request::ListProcesses
            | Request::Exec { .. }
            | Request::StopProcess { .. }
            | Request::ScanOrca
            | Request::TailnetHosts { .. }
            | Request::WakeHost { .. }
            | Request::OpenScreen
            | Request::RemoveScreenMonitors
            | Request::ListTransfers
            | Request::SendFiles { .. }
            | Request::ControlTransfer { .. }
            | Request::BrowseFolder { .. }
            | Request::ListClips { .. }
            | Request::CopyClip { .. }
            | Request::RemoveClips { .. }
            | Request::PinClip { .. }
            | Request::FetchClip { .. }
            | Request::ClipImage { .. }
            | Request::ClipText { .. }
            | Request::ClipboardCaptured { .. }
            | Request::SyncClips { .. }
            | Request::GetScreenLock
            | Request::SetScreenLock { .. }
            | Request::GetVirtualScreen
            | Request::SetVirtualScreen { .. }
            | Request::ScreenAccess { .. }
            | Request::AgentImages { .. }
            | Request::AgentImage { .. }
            | Request::AgentChat { .. }
            | Request::ClaudeModels
            | Request::ClaudeProfileModels { .. }
            | Request::AgentSessions { .. }
            | Request::ClaudeCommands { .. }
            | Request::ChatSend { .. }
            | Request::ChatAnswer { .. }
            | Request::ChatControl { .. }
    )
}

/// 오래 걸릴 수 있지만 보낸 차례대로 해야 하는 요청 (stage → commit → push 등). 읽기 루프 밖에서 돌리되
/// 열쇠가 같은 것끼리는 한 번에 하나씩 한다. 키 입력 · 붙기는 이것을 기다리지 않는다
fn queue_key(r: &Request) -> Option<String> {
    Some(match r {
        Request::GitStage { worktree, .. }
        | Request::GitUnstage { worktree, .. }
        | Request::GitDiscard { worktree, .. }
        | Request::GitCommit { worktree, .. }
        | Request::GitPush { worktree } => format!("git:{worktree}"),
        Request::CreateWorktree { repo, .. } | Request::RemoveWorktree { repo, .. } => format!("repo:{repo}"),
        Request::AddRepo { .. } | Request::AddRepos { .. } => "repos".into(),
        Request::Ticket { .. } => "ticket".into(),
        Request::SendKeys { session, .. } => format!("keys:{}", session.0),
        _ => return None,
    })
}

/// 포트를 붙일 워크트리 경로: 등록한 저장소의 워크트리 전부와 세션 꼬리표의 워크트리 (git 을 부르므로 블로킹 스레드에서)
fn all_worktrees(ws: &Workspace, roots: &[crate::procs::SessionRoot]) -> Vec<String> {
    let mut out: Vec<String> = ws.repos().iter().flat_map(|r| ws.worktrees(Some(&r.id)).unwrap_or_default()).map(|w| w.path).collect();
    out.extend(roots.iter().filter_map(|r| r.worktree.clone()));
    out.sort();
    out.dedup();
    out
}

/// 붙여넣은 그림을 쓸 폴더. 하루 지난 것은 지운다 (claude 는 보낼 때 읽으므로 오래 둘 필요가 없다)
const PASTE_KEEP: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

fn save_paste_image(data: &str, ext: &str) -> Result<std::path::PathBuf, String> {
    use base64::Engine as _;
    let ext = ext.to_ascii_lowercase();
    if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "tiff" | "heic") {
        return Err(format!("그림 형식이 아니에요: {ext}"));
    }
    let bytes = base64::engine::general_purpose::STANDARD.decode(data.trim()).map_err(|e| format!("base64 를 풀지 못했어요: {e}"))?;
    let dir = paste_dir_ready()?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let path = dir.join(format!("paste-{}-{:03}.{ext}", now.as_secs(), now.subsec_millis()));
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    Ok(path)
}

/// 붙인 파일(그림 말고 문서 등)을 임시 폴더에 쓴다. 이름은 마지막 조각만 쓰고 경로 글자를 걸러 낸다.
/// 앞을 `file-` 로 두어 그림 붙여넣기 추적(`images::pasted_paths`)이 이것을 그림으로 세지 않게 한다
fn save_paste_file(data: &str, name: &str) -> Result<std::path::PathBuf, String> {
    use base64::Engine as _;
    const MAX: usize = 32 * 1024 * 1024;
    let bytes = base64::engine::general_purpose::STANDARD.decode(data.trim()).map_err(|e| format!("base64 를 풀지 못했어요: {e}"))?;
    if bytes.len() > MAX {
        return Err("파일이 너무 커요 (32MB 까지)".into());
    }
    let raw = name.rsplit(['/', '\\']).next().unwrap_or("");
    let safe: String = raw.chars().filter(|c| !c.is_control() && *c != '/' && *c != '\\').take(80).collect();
    let safe = safe.trim().trim_start_matches('.').trim();
    let safe = if safe.is_empty() { "file" } else { safe };
    let dir = paste_dir_ready()?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let path = dir.join(format!("file-{}-{safe}", now.as_nanos()));
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    Ok(path)
}

/// 붙인 파일을 두는 폴더를 만들고 하루 지난 것을 지운다
fn paste_dir_ready() -> Result<std::path::PathBuf, String> {
    let dir = crate::images::paste_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for e in entries.flatten() {
            let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > PASTE_KEEP);
            if old {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    Ok(dir)
}

/// `~` 를 홈 폴더로 풀고, 상대 경로는 기준 폴더마다 붙여 보아 처음 있는 경로와 폴더인지를 돌려준다.
/// 돌려주는 경로는 심볼릭 링크를 푼 실제 경로다 (macOS `/tmp` 는 `/private/tmp` 라 워크트리 경로와 맞추려면 풀어야 한다)
fn resolve_path(path: &str, bases: &[String]) -> Option<(std::path::PathBuf, bool)> {
    use std::path::{Component, Path, PathBuf};
    let path = path.trim();
    if path.is_empty() || path.len() > 4096 {
        return None;
    }
    let home = thuminal_protocol::paths::user_home();
    let expanded = match (path.strip_prefix('~'), &home) {
        (Some(""), Some(h)) => h.clone(),
        (Some(rest), Some(h)) if rest.starts_with('/') => h.join(rest.trim_start_matches('/')),
        _ => PathBuf::from(path),
    };
    let candidates: Vec<PathBuf> = if expanded.is_absolute() {
        vec![expanded]
    } else {
        bases.iter().map(Path::new).filter(|b| b.is_absolute()).map(|b| b.join(&expanded)).collect()
    };
    candidates.into_iter().find_map(|c| {
        let mut clean = PathBuf::new();
        for part in c.components() {
            match part {
                Component::ParentDir => {
                    clean.pop();
                }
                Component::CurDir => {}
                other => clean.push(other),
            }
        }
        let meta = std::fs::metadata(&clean).ok()?;
        Some((dunce::canonicalize(&clean).unwrap_or(clean), meta.is_dir()))
    })
}

fn err_frame(id: u64, code: ErrorCode, message: String) -> Frame {
    Frame::json(&ServerMessage::Response { id, result: ResponseResult::Err(ErrorBody { code, message }) })
}

/// 프레임 하나를 읽는다. 연결이 깨끗하게 끝나면 None.
pub async fn read_frame<R: AsyncReadExt + Unpin>(rd: &mut R) -> std::io::Result<Option<Frame>> {
    let mut header = [0u8; 4];
    match rd.read_exact(&mut header).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let n = Frame::body_len(header).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let mut body = vec![0u8; n];
    rd.read_exact(&mut body).await?;
    Frame::decode(&body).map(Some).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

#[cfg(test)]
mod tests {
    use super::resolve_path;

    #[test]
    fn save_paste_image_writes_file() {
        let p = super::save_paste_image("iVBORw0KGgo=", "PNG").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"\x89PNG\r\n\x1a\n");
        assert!(p.extension().is_some_and(|e| e == "png"));
        std::fs::remove_file(p).unwrap();
        assert!(super::save_paste_image("AAAA", "sh").is_err());
    }

    #[test]
    fn save_paste_file_writes_file_with_safe_name() {
        let p = super::save_paste_file("aGVsbG8=", "../../보고서/노트.txt").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "hello");
        // 경로 글자는 버리고 파일 이름만 남긴다. 그림 추적이 세지 않게 `file-` 로 시작한다
        assert!(p.file_name().unwrap().to_string_lossy().ends_with("-노트.txt"));
        assert!(p.starts_with(crate::images::paste_dir()));
        std::fs::remove_file(p).unwrap();
    }

    #[test]
    fn resolve_path_tries_bases_and_folds_dots() {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        std::fs::create_dir_all(root.join("a/src")).unwrap();
        std::fs::write(root.join("a/src/main.rs"), "fn main() {}").unwrap();
        let bases = vec!["/nope".to_string(), root.join("a").to_string_lossy().into_owned()];
        let (p, is_dir) = resolve_path("src/main.rs", &bases).unwrap();
        assert_eq!((p, is_dir), (root.join("a/src/main.rs"), false));
        assert_eq!(resolve_path("./src/../src", &bases).unwrap(), (root.join("a/src"), true));
        let abs = root.join("a/src/main.rs").to_string_lossy().into_owned();
        assert!(resolve_path(&abs, &[]).is_some());
        assert!(resolve_path("src/none.rs", &bases).is_none());
        assert!(resolve_path("relative.rs", &["not-absolute".into()]).is_none());
    }
}
