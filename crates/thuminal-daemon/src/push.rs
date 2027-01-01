//! 폰 알림 (FCM): 안드로이드 앱이 잠들어 있어도 에이전트가 묻거나 일을 마치면 알린다.
//!
//! - 폰 앱이 FCM 등록 토큰을 `/api/push` 로 맡긴다 (`push.json`). 데몬은 세션 변화를 보고 데스크톱 앱 알림과 같은 때
//!   (`packages/ui/src/notifications.ts` `noticeFor`) FCM HTTP v1 으로 데이터 메시지를 보낸다. 알림은 폰 앱이 그린다.
//! - 보내는 키는 FCM 보내기 권한만 있는 Firebase 서비스 계정 키다. 릴리스 빌드가 `THUMINAL_FCM_KEY`(CI secret
//!   `FCM_SERVICE_ACCOUNT`)를 데몬에 넣는다. 공개 릴리스에서 꺼낼 수 있지만 할 수 있는 일은 FCM 보내기뿐이고, 보낼 폰 토큰은
//!   데몬 · 폰에만 있다. 데몬 폴더에 `fcm-service-account.json` 이 있으면 그것을 먼저 쓴다 (개발 빌드). 둘 다 없으면 보내지 않는다.
//! - 2분 안에 이 컴퓨터 앞(웹 화면 밖의 데스크톱 앱 · CLI)에서 입력이 있었으면 보내지 않는다. 그때는 데스크톱 앱이 알린다.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use thuminal_protocol::layout::{FLOATING_WORKSPACE, OTHER_WORKSPACE, WorkspaceLayout};
use thuminal_protocol::{AgentState, Event, RepoInfo, SessionId, SessionInfo, SessionState, WorktreeInfo};
use tracing::{info, warn};

use crate::server::Server;
use crate::session::now_ms;
use crate::teams::leader_of;

/// 이 컴퓨터 앞에서 입력한 지 이만큼 안 됐으면 폰에 보내지 않는다
const DESK_QUIET_MS: u64 = 120_000;
/// 막 뜬 팀원을 대기로 보는 시간. 이 안에 보고가 없으면 팀원이 아니거나 멈춘 것으로 본다
const FRESH_TEAMMATE_MS: u64 = 120_000;
/// 같은 팀 완료를 두 번 알리지 않는 시간 (데스크톱 `TEAM_DONE_COALESCE_MS` 와 같다)
const TEAM_DONE_COALESCE_MS: u64 = 10_000;
/// 클립보드 신호를 폰이 가져갈 때까지 다음 신호를 미루는 시간. 가져가지 않으면 두 배씩 늘린다. 신호를 받은 폰은 그때 가장 최근
/// 것을 읽으므로 하나만 가 있으면 되고, 폰이 꺼진 동안 쌓이면 FCM 이 에이전트 알림까지 버린다 (기기마다 100건)
const CLIP_GAP: Duration = Duration::from_secs(15);
const CLIP_GAP_MAX: Duration = Duration::from_secs(300);
/// 빌드에 넣은 서비스 계정 키 (JSON)
const BUILT_IN_KEY: Option<&str> = option_env!("THUMINAL_FCM_KEY");
const SCOPE: &str = "https://www.googleapis.com/auth/firebase.messaging";
/// 웹 화면(폰 · 브라우저)이 hello 에 쓰는 이름. 이 연결의 입력은 "컴퓨터 앞" 으로 치지 않는다
const WEB_CLIENT: &str = "web";

/// 알림을 받는 폰 하나
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Phone {
    /// FCM 등록 토큰
    token: String,
    /// 폰 앱이 이 컴퓨터를 부르는 열쇠 (접속 주소의 origin). 알림에 그대로 돌려줘 폰이 어느 컴퓨터인지 안다
    #[serde(default)]
    host: String,
    #[serde(default)]
    added_at: u64,
    /// 클립보드 신호도 받는다. 그것을 모르는 옛 앱은 빈 알림을 띄우므로 앱이 받겠다고 할 때만 보낸다
    #[serde(default)]
    clip: bool,
    /// 보낸 파일 신호를 받는 폰이면 그 Tailscale 기기 id
    #[serde(default)]
    node: String,
}

#[derive(Deserialize)]
struct ServiceAccount {
    project_id: String,
    client_email: String,
    private_key: String,
    #[serde(default = "default_token_uri")]
    token_uri: String,
}

fn default_token_uri() -> String {
    "https://oauth2.googleapis.com/token".into()
}

/// 폰에 띄울 알림 한 건 (데스크톱 `Notice` 와 같다)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub kind: &'static str,
    pub subtitle: String,
    pub body: String,
}

pub struct Push {
    file: PathBuf,
    key_file: PathBuf,
    phones: Mutex<Vec<Phone>>,
    /// OAuth 접근 토큰과 끝나는 때 (초)
    access: tokio::sync::Mutex<Option<(String, u64)>>,
    /// 웹 화면 밖 연결에서 마지막으로 입력한 때 (ms)
    desk_input_at: AtomicU64,
    /// 연결마다 그 화면이 지금 보고 있는 세션들 (`SetWatching`). 이 세션은 폰으로 보내지 않는다
    watching: Mutex<HashMap<u64, HashSet<SessionId>>>,
    http: OnceLock<reqwest::Client>,
}

impl Push {
    pub fn load(home: &Path) -> Arc<Self> {
        let file = home.join("push.json");
        let phones = std::fs::read(&file)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Arc::new(Self {
            file,
            key_file: home.join("fcm-service-account.json"),
            phones: Mutex::new(phones),
            access: Default::default(),
            desk_input_at: AtomicU64::new(0),
            watching: Mutex::new(HashMap::new()),
            http: OnceLock::new(),
        })
    }

    /// 서비스 계정 키가 있어 보낼 수 있는지
    pub fn configured(&self) -> bool {
        self.account().is_some()
    }

    fn account(&self) -> Option<ServiceAccount> {
        match std::fs::read(&self.key_file) {
            Ok(b) => serde_json::from_slice(&b).ok(),
            Err(_) => serde_json::from_str(BUILT_IN_KEY?).ok(),
        }
    }

    /// 폰을 등록하거나(`on`) 뺀다. 같은 토큰이면 열쇠만 바꾼다
    pub fn register(&self, token: &str, host: &str, on: bool, clip: bool, node: &str) {
        let mut phones = self.phones.lock().unwrap();
        phones.retain(|p| p.token != token);
        if on {
            phones.push(Phone {
                token: token.into(),
                host: host.into(),
                added_at: now_ms(),
                clip,
                node: node.into(),
            });
        }
        self.save(&phones);
        info!(event = "push_registered", on, clip, phones = phones.len());
    }

    fn save(&self, phones: &[Phone]) {
        if let Ok(b) = serde_json::to_vec_pretty(phones)
            && let Err(e) = std::fs::write(&self.file, b)
        {
            warn!(event = "push_save_failed", error = %e);
        }
    }

    /// 연결이 세션에 입력했다. 웹 화면이 아니면 사용자가 컴퓨터 앞에 있다고 본다
    pub fn note_input(&self, client: &str) {
        if client != WEB_CLIENT {
            self.desk_input_at.store(now_ms(), Ordering::Relaxed);
        }
    }

    /// 이 연결의 화면이 지금 보고 있는 세션들을 바꾼다. 빈 목록이면 지운다. 방금 보기 시작했거나 그만 본 세션을 돌려준다
    pub fn set_watching(&self, conn: u64, sessions: Vec<SessionId>) -> Vec<SessionId> {
        let sessions: HashSet<SessionId> = sessions.into_iter().collect();
        let mut all = self.watching.lock().unwrap();
        let old = all.remove(&conn).unwrap_or_default();
        let changed = old.symmetric_difference(&sessions).copied().collect();
        if !sessions.is_empty() {
            all.insert(conn, sessions);
        }
        changed
    }

    /// 연결이 끝났다. 그 연결이 보고 있다고 알린 세션을 빼고 돌려준다
    pub fn clear_watching(&self, conn: u64) -> Vec<SessionId> {
        self.set_watching(conn, Vec::new())
    }

    /// 어느 연결이든 이 세션을 보고 있으면 폰 알림을 보내지 않는다 (데스크톱 화면이 띄운 알림과 겹치지 않게)
    fn is_watched(&self, session: SessionId) -> bool {
        self.watching.lock().unwrap().values().any(|s| s.contains(&session))
    }

    fn client(&self) -> &reqwest::Client {
        self.http.get_or_init(|| {
            // reqwest 는 rustls 암호 구현을 고르지 않고 받는다 (aws-lc 는 Windows 빌드에 cmake · nasm 이 든다)
            let _ = rustls::crypto::ring::default_provider().install_default();
            reqwest::Client::builder()
                .timeout(Duration::from_secs(15))
                .build()
                .unwrap_or_default()
        })
    }

    /// 등록한 폰마다 보낸다
    async fn send_all(&self, session: SessionId, computer: &str, title: &str, n: &Notice) {
        let phones = self.phones.lock().unwrap().clone();
        let message = |p: &Phone| {
            serde_json::json!({
                "message": {
                    "token": p.token,
                    "data": {
                        "host": p.host,
                        "computer": computer,
                        "session": session.to_string(),
                        "kind": n.kind,
                        "title": title,
                        "subtitle": n.subtitle,
                        "body": n.body,
                    },
                    "android": { "priority": "high", "ttl": "3600s" },
                }
            })
        };
        self.post(&phones, n.kind, message).await;
    }

    /// 클립보드에 새것이 있다고 알린다. 내용은 싣지 않는다. 보낸 폰의 수를 돌려준다.
    /// 알림을 띄우지 않는 메시지를 높은 우선순위로 자주 보내면 안드로이드가 이 앱의 알림까지 늦춘다. 보통으로 보내면 폰이 깊이 잠든
    /// 동안에는 오지 않고 깨울 때 온다
    async fn send_clip(&self, sender: Option<String>) -> usize {
        let phones: Vec<Phone> = self.phones.lock().unwrap().iter().filter(|p| p.clip && Some(&p.token) != sender.as_ref()).cloned().collect();
        self.post(&phones, "clip", clip_message).await
    }

    /// 그 폰에 보낸 파일이 있다고 알린다 (transfer). 파일 이름은 싣지 않고, 폰이 Tailscale 로 와서 묻는다
    pub async fn send_files(&self, node: &str) {
        let phones: Vec<Phone> = self.phones.lock().unwrap().iter().filter(|p| !p.node.is_empty() && p.node == node).cloned().collect();
        self.post(&phones, "files", files_message).await;
    }

    /// 폰마다 하나씩 보낸다. 앱을 지운 폰은 목록에서 뺀다. 보낸 수를 돌려준다
    async fn post(&self, phones: &[Phone], kind: &str, message: impl Fn(&Phone) -> serde_json::Value) -> usize {
        if phones.is_empty() {
            return 0;
        }
        let Some(sa) = self.account() else { return 0 };
        let access = match self.access_token(&sa).await {
            Ok(t) => t,
            Err(e) => {
                warn!(event = "push_auth_failed", error = %e);
                return 0;
            }
        };
        let url = format!(
            "https://fcm.googleapis.com/v1/projects/{}/messages:send",
            sa.project_id
        );
        let mut sent = 0;
        for p in phones {
            let msg = message(p);
            let res = self
                .client()
                .post(&url)
                .bearer_auth(&access)
                .json(&msg)
                .send()
                .await;
            match res {
                Ok(r) if r.status().is_success() => {
                    sent += 1;
                    info!(event = "push_sent", kind)
                }
                Ok(r) => {
                    let status = r.status();
                    let text = r.text().await.unwrap_or_default();
                    warn!(event = "push_failed", %status, body = %text);
                    // 앱을 지웠거나 토큰이 바뀌었다
                    if status == reqwest::StatusCode::NOT_FOUND
                        || text.contains("UNREGISTERED")
                        || text.contains("not a valid FCM registration token")
                    {
                        self.register(&p.token, "", false, false, "");
                    }
                }
                Err(e) => warn!(event = "push_failed", error = %e),
            }
        }
        sent
    }

    /// 서비스 계정으로 서명한 JWT 를 OAuth 접근 토큰으로 바꾼다 (한 시간 쓴다)
    async fn access_token(&self, sa: &ServiceAccount) -> Result<String, String> {
        let mut cache = self.access.lock().await;
        let now = now_ms() / 1000;
        if let Some((t, exp)) = &*cache
            && now + 60 < *exp
        {
            return Ok(t.clone());
        }
        let jwt = sign_jwt(sa, now)?;
        let body = format!(
            "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion={jwt}"
        );
        let r = self
            .client()
            .post(&sa.token_uri)
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .body(body)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = r.status();
        let v: serde_json::Value = r.json().await.map_err(|e| e.to_string())?;
        let Some(token) = v["access_token"].as_str() else {
            return Err(format!("{status} {v}"));
        };
        let exp = now + v["expires_in"].as_u64().unwrap_or(3600);
        *cache = Some((token.to_string(), exp));
        Ok(token.to_string())
    }
}

fn clip_message(p: &Phone) -> serde_json::Value {
    serde_json::json!({
        "message": {
            "token": p.token,
            "data": { "host": p.host, "kind": "clip" },
            "android": { "priority": "normal", "ttl": "3600s" },
        }
    })
}

/// 받자마자 알림을 띄우므로 높은 우선순위로 보낸다. 그래야 잠든 폰도 바로 받기 시작한다
fn files_message(p: &Phone) -> serde_json::Value {
    serde_json::json!({
        "message": {
            "token": p.token,
            "data": { "host": p.host, "kind": "files" },
            "android": { "priority": "high", "ttl": "86400s" },
        }
    })
}

/// 이 컴퓨터에서 복사할 때마다 폰에 신호를 보낸다 (clipboard/phone.rs)
pub async fn watch_clips(server: Arc<Server>) {
    let (push, phones) = (&server.remote.push, &server.clipboard.phones);
    let mut gap = CLIP_GAP;
    loop {
        phones.copied.notified().await;
        if push.send_clip(phones.sender()).await == 0 {
            continue;
        }
        gap = match tokio::time::timeout(gap, phones.fetched.notified()).await {
            Ok(()) => CLIP_GAP,
            Err(_) => (gap * 2).min(CLIP_GAP_MAX),
        };
    }
}

fn sign_jwt(sa: &ServiceAccount, now: u64) -> Result<String, String> {
    let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","typ":"JWT"}"#);
    let claims = serde_json::json!({ "iss": sa.client_email, "scope": SCOPE, "aud": sa.token_uri, "iat": now, "exp": now + 3600 });
    let input = format!("{header}.{}", URL_SAFE_NO_PAD.encode(claims.to_string()));
    let der = pem_body(&sa.private_key)?;
    let key = ring::signature::RsaKeyPair::from_pkcs8(&der)
        .map_err(|e| format!("서비스 계정 키를 읽지 못했어요: {e}"))?;
    let mut sig = vec![0; key.public().modulus_len()];
    key.sign(
        &ring::signature::RSA_PKCS1_SHA256,
        &ring::rand::SystemRandom::new(),
        input.as_bytes(),
        &mut sig,
    )
    .map_err(|e| e.to_string())?;
    Ok(format!("{input}.{}", URL_SAFE_NO_PAD.encode(sig)))
}

/// PEM 의 `-----BEGIN …-----` 줄 사이 base64 를 푼다
fn pem_body(pem: &str) -> Result<Vec<u8>, String> {
    let b64: String = pem
        .lines()
        .filter(|l| !l.starts_with("-----"))
        .collect::<Vec<_>>()
        .concat();
    STANDARD
        .decode(b64.trim())
        .map_err(|e| format!("서비스 계정 키를 읽지 못했어요: {e}"))
}

fn clip(s: &str, n: usize) -> String {
    if s.chars().count() > n {
        format!("{}…", s.chars().take(n - 1).collect::<String>())
    } else {
        s.to_string()
    }
}

/// 팀원이 아직 일을 끝내지 않았는지 (데스크톱 `teammatePending` 과 같다).
/// 작업 중 · 권한 대기, 백그라운드 서브에이전트가 남은 idle, 막 떠서 아직 턴을 끝내지 않은 팀원은 대기다.
/// 세션이 끝났거나, 사용자가 멈춘 팀원, 오류로 끝난 팀원은 아니다
fn teammate_pending(s: &SessionInfo, now: u64) -> bool {
    if matches!(s.state, SessionState::Exited { .. }) {
        return false;
    }
    let fresh = now.saturating_sub(s.created_at) < FRESH_TEAMMATE_MS;
    let Some(a) = &s.agent else {
        return fresh;
    };
    match a.state {
        AgentState::Working | AgentState::NeedsAttention => true,
        AgentState::Idle => {
            if a.waits_for_agents() {
                true
            } else if a.interrupted {
                false
            } else {
                a.turn_ended_at.is_none() && fresh
            }
        }
        AgentState::Failed => false,
    }
}

fn teammates_pending(teammates: &[SessionInfo], now: u64) -> bool {
    teammates.iter().any(|s| teammate_pending(s, now))
}

/// 세션 정보가 prev → next 로 바뀌었을 때 띄울 알림 (데스크톱 `noticeFor` 와 같은 규칙).
/// `teammates` 는 `next` 가 리더일 때 그 팀원들, `last_done_at` 은 이 세션의 마지막 완료 알림을 보낸 때다
pub fn notice_for(
    prev: Option<&SessionInfo>,
    next: &SessionInfo,
    teammates: &[SessionInfo],
    last_done_at: Option<u64>,
    now: u64,
) -> Option<Notice> {
    if next.labels.contains_key("team.leader") {
        return None;
    }
    if let Some(a) = &next.agent {
        let p = prev.and_then(|p| p.agent.as_ref());
        let name = &a.kind;
        // 일하던 것이 끝났을 때만 알린다. 껐다 켠 대화는 쉬던 채로 지난 턴이 되살아나므로 새로 끝난 것이 아니다
        let was_busy = p.is_some_and(|p| matches!(p.state, AgentState::Working | AgentState::NeedsAttention));
        let ended = was_busy && a.turn_ended_at.is_some() && a.turn_ended_at != p.and_then(|p| p.turn_ended_at);
        if a.state == AgentState::NeedsAttention
            && p.map(|p| p.state) != Some(AgentState::NeedsAttention)
        {
            let what = match &a.tool_name {
                Some(t) => format!("{t} 도구를 써도 되는지 물어요"),
                None => "입력을 기다려요".into(),
            };
            let body = match &a.prompt {
                Some(pr) if !pr.is_empty() => format!("{what} · {pr}"),
                _ => what,
            };
            return Some(Notice {
                kind: "attention",
                subtitle: format!("{name}가 묻고 있어요"),
                body: clip(&body, 180),
            });
        }
        let said = || {
            clip(
                a.last_assistant_message
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .or(a.prompt.as_deref())
                    .unwrap_or(""),
                180,
            )
        };
        if a.state == AgentState::Failed && ended {
            return Some(Notice {
                kind: "attention",
                subtitle: format!("{name} 턴이 오류로 끝났어요"),
                body: said(),
            });
        }
        // 사용자가 멈춘 턴, 백그라운드 서브에이전트를 기다리며 끝낸 턴은 알리지 않는다.
        // 개발 서버처럼 명령만 돌고 있으면 답은 끝난 것이라 알린다
        if a.state == AgentState::Idle && !a.interrupted && !a.waits_for_agents() && ended {
            if !teammates.is_empty() {
                // 팀원이 아직 일하는 중이면 리더의 중간 턴이다
                if teammates_pending(teammates, now) {
                    return None;
                }
                // 같은 완료를 잇달아 알리지 않는다 (팀원 idle 알림이 만든 중복 턴)
                if last_done_at.is_some_and(|t| now.saturating_sub(t) < TEAM_DONE_COALESCE_MS) {
                    return None;
                }
            }
            return Some(Notice {
                kind: "done",
                subtitle: format!("{name}가 일을 마쳤어요{}", if a.background.is_empty() { "" } else { " · 백그라운드 명령 실행 중" }),
                body: said(),
            });
        }
    }
    if let Some(p) = prev
        && next.bell_at > p.bell_at
    {
        return Some(Notice {
            kind: "bell",
            subtitle: "벨이 울렸어요".into(),
            body: clip(&next.title, 180),
        });
    }
    None
}

/// 세션이 든 워크스페이스와 탭 이름
pub fn place_of(
    layouts: &[WorkspaceLayout],
    session: SessionId,
) -> Option<(String, Option<String>)> {
    for l in layouts {
        for t in &l.tabs {
            if thuminal_layout::tree::panes(&t.root)
                .iter()
                .any(|p| p.session() == Some(session))
            {
                return Some((l.workspace.clone(), t.title.clone()));
            }
        }
    }
    None
}

/// 워크스페이스 이름표: 프로젝트와 워크트리
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    /// 등록한 프로젝트의 워크트리가 아니면 없다
    pub project: Option<String>,
    pub worktree: String,
}

impl Place {
    /// 한 줄 이름 (데스크톱 알림 제목과 같다). 기본 워크트리는 프로젝트마다 `main` 이라 프로젝트를 앞에 붙여야 가려진다
    pub fn title(&self) -> String {
        match &self.project {
            Some(p) => format!("{p} · {}", self.worktree),
            None => self.worktree.clone(),
        }
    }
}

/// 워크스페이스의 이름표. 워크트리 목록은 프로젝트마다 git 을 띄우므로 부르는 쪽이 한 번 읽어 준다
pub fn place_name(worktrees: &[WorktreeInfo], repos: &[RepoInfo], ws: &str) -> Place {
    let alone = |name: &str| Place { project: None, worktree: name.into() };
    if ws == FLOATING_WORKSPACE {
        return alone("플로팅 터미널");
    }
    if ws == OTHER_WORKSPACE {
        return alone("워크트리 밖 터미널");
    }
    let base = Path::new(ws).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| ws.to_string());
    let Some(w) = worktrees.iter().find(|w| w.path == ws) else {
        return alone(&base);
    };
    Place {
        project: repos.iter().find(|r| r.id == w.repo).map(|r| r.name.clone()),
        worktree: w.name.clone().or_else(|| w.branch.clone()).unwrap_or(base),
    }
}

/// 아직 아무 화면에서도 보지 않은 답이 있는지. 서브에이전트를 기다리며 끝낸 중간 답은 세지 않는다
pub fn unread(s: &SessionInfo) -> bool {
    s.agent.as_ref().is_some_and(|a| !a.interrupted && !a.waits_for_agents() && a.turn_ended_at.is_some_and(|t| t > s.seen_at))
}

/// 세션 상태 한 낱말 (사이드바 `agentStatus` · `statusOf` 와 같은 이름)
/// - `agents`: 답은 끝났지만 백그라운드 서브에이전트가 일하는 중이다. 끝나면 저절로 이어서 일한다
/// - `background`: 답을 마쳤고 백그라운드 명령(개발 서버 등)만 돌고 있다
pub fn status_of(s: &SessionInfo) -> &'static str {
    if let Some(a) = &s.agent {
        return match a.state {
            AgentState::NeedsAttention => "attention",
            AgentState::Working => "working",
            AgentState::Failed => "error",
            _ if a.interrupted => "interrupted",
            _ if a.waits_for_agents() => "agents",
            _ if !a.background.is_empty() => "background",
            _ if a.turn_ended_at.is_some() => "done",
            _ => "ready",
        };
    }
    match s.state {
        SessionState::Running => "active",
        _ => "exited",
    }
}

/// 세션 변화를 지켜보다 폰에 알린다
pub async fn watch(server: Arc<Server>) {
    let push = server.remote.push.clone();
    let mut events = server.manager.events.subscribe();
    let mut prev: HashMap<SessionId, SessionInfo> = server
        .manager
        .list()
        .into_iter()
        .map(|s| (s.id, s))
        .collect();
    // 이 리더 세션의 마지막 완료 알림을 보낸 때 (ms)
    let mut team_done: HashMap<SessionId, u64> = HashMap::new();
    loop {
        let event = match events.recv().await {
            Ok(e) => e,
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            Err(_) => return,
        };
        let (session, notice, team_leader) = match event {
            Event::SessionCreated { session } => {
                prev.insert(session.id, session);
                continue;
            }
            Event::SessionUpdated { session } => {
                let mates: Vec<SessionInfo> = prev.values().filter(|m| leader_of(m) == Some(session.id)).cloned().collect();
                let n = notice_for(prev.get(&session.id), &session, &mates, team_done.get(&session.id).copied(), now_ms());
                let leader = !mates.is_empty();
                let id = session.id;
                prev.insert(id, session);
                match n {
                    Some(n) => (id, n, leader),
                    None => continue,
                }
            }
            Event::SessionRemoved { session } => {
                prev.remove(&session);
                team_done.remove(&session);
                continue;
            }
            Event::SessionNotification {
                session,
                title,
                body,
            } => (
                session,
                Notice {
                    kind: "bell",
                    subtitle: if title.is_empty() {
                        "터미널 알림".into()
                    } else {
                        title
                    },
                    body: clip(&body, 180),
                },
                false,
            ),
            _ => continue,
        };
        // 보고 있는 사이에 끝난 답은 다른 화면에서도 읽은 것이다
        if push.is_watched(session) {
            server.manager.mark_seen([session]);
        }
        if push.phones.lock().unwrap().is_empty()
            || now_ms().saturating_sub(push.desk_input_at.load(Ordering::Relaxed)) < DESK_QUIET_MS
            || push.is_watched(session)
        {
            continue;
        }
        // 칸에 없는 세션(에이전트 팀원 등)은 데스크톱처럼 알리지 않는다
        let Some((ws, _)) = place_of(&server.layouts.get(None), session) else {
            continue;
        };
        // 실제로 보낸 팀 완료만 기억한다 (폰이 없거나 컴퓨터 앞이면 다음 턴에 다시 알린다)
        if team_leader && notice.kind == "done" {
            team_done.insert(session, now_ms());
        }
        let server = server.clone();
        let push = push.clone();
        tokio::spawn(async move {
            // 워크트리 이름은 git 을 읽는다
            let s = server.clone();
            let (computer, title) = tokio::task::spawn_blocking(move || {
                let worktrees = s.workspace.worktrees(None).unwrap_or_default();
                (s.workspace.computer_name(), place_name(&worktrees, &s.workspace.repos(), &ws).title())
            })
            .await
            .unwrap_or_default();
            push.send_all(session, &computer, &title, &notice).await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use thuminal_protocol::AgentInfo;

    fn session(agent: Option<AgentInfo>) -> SessionInfo {
        session_at(agent, 0, &[], false)
    }

    fn session_at(agent: Option<AgentInfo>, created_at: u64, labels: &[(&str, &str)], exited: bool) -> SessionInfo {
        let labels: serde_json::Map<String, serde_json::Value> =
            labels.iter().map(|(k, v)| ((*k).into(), serde_json::Value::String((*v).into()))).collect();
        serde_json::from_value(serde_json::json!({
            "id": 1, "title": "t", "cwd": "/", "command": [], "cols": 80, "rows": 24, "pid": null,
            "state": if exited { serde_json::json!({"state": "exited", "code": 0}) } else { serde_json::json!({"state": "running"}) },
            "created_at": created_at, "last_output_at": 0, "attached": 0,
            "agent": agent, "labels": labels,
        }))
        .unwrap()
    }

    fn agent(state: AgentState, ended: Option<u64>) -> AgentInfo {
        agent_full(state, ended, 0, false)
    }

    fn agent_full(state: AgentState, ended: Option<u64>, background_tasks: u32, interrupted: bool) -> AgentInfo {
        let background: Vec<_> = (0..background_tasks).map(|n| serde_json::json!({ "id": format!("a{n}"), "kind": "agent" })).collect();
        serde_json::from_value(serde_json::json!({
            "kind": "claude", "session_id": null, "transcript": null, "state": state, "updated_at": 0,
            "turn_ended_at": ended, "last_assistant_message": "다 했어요",
            "background_tasks": background_tasks, "background": background, "interrupted": interrupted,
        }))
        .unwrap()
    }

    /// 답을 마쳤고 백그라운드 명령(개발 서버)만 돈다
    fn with_server(mut a: AgentInfo) -> AgentInfo {
        a.background.push(thuminal_protocol::BackgroundTask { id: "b1".into(), kind: thuminal_protocol::BackgroundKind::Shell, label: Some("개발 서버".into()) });
        a
    }

    /// 팀이 아닌 세션의 알림 (팀원 없음)
    fn notice(prev: Option<&SessionInfo>, next: &SessionInfo) -> Option<Notice> {
        notice_for(prev, next, &[], None, 10_000)
    }

    #[test]
    fn places_carry_the_project_name() {
        let repos: Vec<RepoInfo> = serde_json::from_value(serde_json::json!([{ "id": "r1", "name": "shop-api", "path": "/w/shop-api" }])).unwrap();
        let worktrees: Vec<WorktreeInfo> = serde_json::from_value(serde_json::json!([
            { "repo": "r1", "path": "/w/shop-api", "branch": "main", "head": "", "is_main": true, "name": null, "pinned": false },
            { "repo": "r1", "path": "/w/shop-api-login", "branch": "fix/login", "head": "", "is_main": false, "name": "로그인", "pinned": false },
        ]))
        .unwrap();
        let title = |ws: &str| place_name(&worktrees, &repos, ws).title();
        assert_eq!(title("/w/shop-api"), "shop-api · main");
        assert_eq!(title("/w/shop-api-login"), "shop-api · 로그인");
        // 지워진 워크트리는 폴더 이름만
        assert_eq!(title("/w/gone"), "gone");
        assert_eq!(title(FLOATING_WORKSPACE), "플로팅 터미널");
    }

    #[test]
    fn notices() {
        let working = session(Some(agent(AgentState::Working, None)));
        let done = session(Some(agent(AgentState::Idle, Some(5))));
        let n = notice(Some(&working), &done).unwrap();
        assert_eq!((n.kind, n.body.as_str()), ("done", "다 했어요"));
        // 같은 턴 끝을 두 번 알리지 않는다
        assert_eq!(notice(Some(&done), &done), None);
        let ask = session(Some(agent(AgentState::NeedsAttention, None)));
        assert_eq!(notice(Some(&working), &ask).unwrap().kind, "attention");
        assert_eq!(notice(Some(&ask), &ask), None);
        // 막 뜬 에이전트(턴 끝 없음)는 알리지 않는다
        assert_eq!(notice(None, &session(Some(agent(AgentState::Idle, None)))), None);
        // 껐다 켜서 지난 턴이 되살아난 것은 새로 끝난 것이 아니다
        assert_eq!(notice(Some(&session(None)), &done), None);
        assert_eq!(notice(Some(&session(Some(agent(AgentState::Idle, None)))), &done), None);
        assert_eq!(notice(Some(&session(None)), &session(Some(agent(AgentState::Failed, Some(5))))), None);
    }

    /// 서브에이전트가 남으면 아직 일하는 중이고, 개발 서버 같은 명령만 남으면 답은 끝난 것이다
    #[test]
    fn background_agents_wait_but_commands_do_not() {
        let working = session(Some(agent(AgentState::Working, None)));
        let agents = session(Some(agent_full(AgentState::Idle, Some(5), 1, false)));
        assert_eq!((status_of(&agents), unread(&agents)), ("agents", false));
        assert_eq!(notice(Some(&working), &agents), None);
        let server = session(Some(with_server(agent(AgentState::Idle, Some(5)))));
        assert_eq!((status_of(&server), unread(&server)), ("background", true));
        let n = notice(Some(&working), &server).unwrap();
        assert_eq!((n.kind, n.subtitle.as_str()), ("done", "claude가 일을 마쳤어요 · 백그라운드 명령 실행 중"));
        let both = session(Some(with_server(agent_full(AgentState::Idle, Some(5), 1, false))));
        assert_eq!(status_of(&both), "agents");
        assert_eq!(status_of(&session(Some(with_server(agent(AgentState::Working, None))))), "working");
    }

    #[test]
    fn team_leader_waits_for_teammates_and_skips_the_duplicate() {
        let now = 1_000_000u64;
        let leader_working = session(Some(agent(AgentState::Working, None)));
        let leader_done = session(Some(agent(AgentState::Idle, Some(5))));
        let mate = |state, ended, created_at, background_tasks| {
            session_at(Some(agent_full(state, ended, background_tasks, false)), created_at, &[("team.leader", "1")], false)
        };
        // 팀원이 일하는 중이면 리더의 중간 턴은 알리지 않는다
        let working = mate(AgentState::Working, None, now - 10_000, 0);
        assert_eq!(notice_for(Some(&leader_working), &leader_done, &[working.clone()], None, now), None);
        // 팀원이 끝났으면 알린다
        let idle = mate(AgentState::Idle, Some(4), now - 10_000, 0);
        let n = notice_for(Some(&leader_working), &leader_done, &[idle.clone()], None, now).unwrap();
        assert_eq!((n.kind, n.body.as_str()), ("done", "다 했어요"));
        // 같은 완료를 10초 안에 두 번 알리지 않는다
        assert_eq!(notice_for(Some(&leader_working), &leader_done, &[idle.clone()], Some(now - 3_000), now), None);
        assert!(notice_for(Some(&leader_working), &leader_done, &[idle], Some(now - 20_000), now).is_some());
        // 막 뜬 팀원(턴 끝 없음)은 대기, 오래된 팀원이 턴 끝 없이 idle 이면 아니다
        let fresh = mate(AgentState::Idle, None, now - 5_000, 0);
        assert_eq!(notice_for(Some(&leader_working), &leader_done, &[fresh], None, now), None);
        let stale = mate(AgentState::Idle, None, now - 300_000, 0);
        assert!(notice_for(Some(&leader_working), &leader_done, &[stale], None, now).is_some());
        // 백그라운드 서브에이전트가 남은 idle 은 대기, 개발 서버만 돌면 아니다
        let background = mate(AgentState::Idle, Some(4), now - 10_000, 2);
        assert_eq!(notice_for(Some(&leader_working), &leader_done, &[background], None, now), None);
        let mut server = mate(AgentState::Idle, Some(4), now - 10_000, 0);
        server.agent = server.agent.map(with_server);
        assert!(notice_for(Some(&leader_working), &leader_done, &[server], None, now).is_some());
        // 끝난 팀원은 대기가 아니다
        let gone = session_at(Some(agent(AgentState::Idle, Some(4))), now - 10_000, &[("team.leader", "1")], true);
        assert!(notice_for(Some(&leader_working), &leader_done, &[gone], None, now).is_some());
        // 리더가 묻는 것은 팀원이 일하는 중이어도 알린다
        let ask = session(Some(agent(AgentState::NeedsAttention, None)));
        let working = mate(AgentState::Working, None, now - 10_000, 0);
        assert_eq!(notice_for(Some(&leader_working), &ask, &[working], None, now).unwrap().kind, "attention");
    }

    #[test]
    fn unread_until_any_screen_sees_it() {
        let mut s = session(Some(agent(AgentState::Idle, Some(100))));
        assert!(unread(&s));
        s.seen_at = 100;
        assert!(!unread(&s));
        s.agent.as_mut().unwrap().turn_ended_at = Some(101);
        assert!(unread(&s));
        // 사용자가 멈춘 것은 읽을 답이 아니다
        s.agent.as_mut().unwrap().interrupted = true;
        assert!(!unread(&s));
    }

    /// 데몬을 다시 시작해 대화를 이어 붙이기만 한 것은 일한 것이 아니다
    #[test]
    fn last_worked_ignores_resume() {
        let mut s = session(Some(agent(AgentState::Idle, None)));
        s.worked_at = 50;
        s.agent.as_mut().unwrap().updated_at = 900;
        assert_eq!(s.last_worked(), 50);
        s.agent.as_mut().unwrap().prompt = Some("고쳐 줘".into());
        assert_eq!(s.last_worked(), 900);
    }

    #[test]
    fn watching_sessions_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let push = Push::load(dir.path());
        assert_eq!(push.set_watching(1, vec![SessionId(5), SessionId(7)]).len(), 2);
        // 그대로 보고 있는 것은 돌려주지 않는다
        assert_eq!(push.set_watching(1, vec![SessionId(5), SessionId(7)]), vec![]);
        push.set_watching(2, vec![SessionId(7)]);
        assert!(push.is_watched(SessionId(5)));
        assert!(push.is_watched(SessionId(7)));
        assert!(!push.is_watched(SessionId(6)));
        push.clear_watching(1);
        assert!(!push.is_watched(SessionId(5)));
        assert!(push.is_watched(SessionId(7)));
        push.set_watching(2, Vec::new());
        assert!(!push.is_watched(SessionId(7)));
    }

    #[test]
    fn clip_signals_carry_no_content_and_skip_old_apps() {
        let dir = tempfile::tempdir().unwrap();
        let push = Push::load(dir.path());
        push.register("old", "http://a", true, false, "");
        push.register("new", "http://a", true, true, "");
        // 다시 떠도 남는다. 옛 파일에는 없는 값이라 끈 것으로 읽는다
        let again = Push::load(dir.path());
        let phones = again.phones.lock().unwrap().clone();
        assert_eq!(phones.iter().map(|p| p.clip).collect::<Vec<_>>(), [false, true]);
        assert!(!serde_json::from_str::<Phone>(r#"{"token":"t"}"#).unwrap().clip);
        assert_eq!(clip_message(&phones[1])["message"]["data"], serde_json::json!({ "host": "http://a", "kind": "clip" }));
    }

    #[test]
    fn pem() {
        let pem = "-----BEGIN PRIVATE KEY-----\nAAEC\nAw==\n-----END PRIVATE KEY-----\n";
        assert_eq!(pem_body(pem).unwrap(), vec![0, 1, 2, 3]);
    }
}
