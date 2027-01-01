//! 원격 접속: 폰이나 다른 컴퓨터의 브라우저가 Tailscale 로 이 데몬에 붙는다 (Orca 의 웹 클라이언트·모바일 짝짓기와 같은 자리).
//!
//! HTTP 서버 하나가 웹 화면 파일과 웹소켓(`/ws`)을 같이 낸다. 웹소켓 메시지 하나는 프레임 하나(길이 머리를 뗀 종류 + 내용)다.
//! 데몬 안에서 파이프로 이어 유닉스 소켓 연결과 똑같이 처리한다 ([`Server::serve_stream`]).
//!
//! - 웹소켓과 `/api/*` 는 [`Remote::authorize`] 를 지나야 연다. 화면 파일은 그냥 낸다.
//!   1. `Origin` 이 있으면 이 주소와 같아야 한다 (다른 웹 페이지가 사용자 브라우저로 붙는 것을 막는다).
//!   2. 상대 주소가 같은 Tailscale 계정의 기기면 토큰 없이 연다 (tailnet.rs). 이때는 요청이 다른 웹 페이지에서 오지 않았다는
//!      표시가 하나 있어야 한다: 우리 클라이언트만 붙이는 머리([`CLIENT_HEADER`]), 같은 `Origin`, 또는 `/api/check` 가 준 표.
//!      `<img>` 로 부르는 요청에는 `Origin` 이 없어 1 만으로는 가르지 못한다. `Host` 가 이 컴퓨터 이름이 아니어도 열지 않는다
//!      (DNS 를 바꿔 이 주소를 가리키게 한 페이지).
//!   3. 아니면 토큰을 본다 (deprecated. 같은 계정이 아니거나 이 컴퓨터 안에서 붙는 옛 길).
//! - 토큰은 컴퓨터마다 하나다 (`remote.json` 의 `token`, 0600). [토큰 바꾸기]를 하면 새 토큰이 되고 붙어 있던 연결은 모두
//!   끊긴다. 예전(기기마다 토큰을 주던 때)에 등록한 기기 토큰도 토큰을 바꾸기 전까지는 받는다.
//! - 기본은 Tailscale 주소(100.64.0.0/10, fd7a:115c:a1e0::/48)와 127.0.0.1 에서만 받는다. Tailscale 이 길을 암호화하므로
//!   따로 TLS 를 두지 않는다. LAN 을 허용하면 모든 주소(0.0.0.0)에서 받는데, 그때는 같은 망에서 내용이 그대로 보인다.
//! - Tailscale 이 나중에 켜지거나 주소가 바뀌어도 15초마다 다시 보고 받는 주소를 맞춘다.

use std::collections::{BTreeSet, HashMap};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::connect_info::{ConnectInfo, Connected};
use axum::extract::{FromRequestParts, Path as UrlPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header, request};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::serve::IncomingStream;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use thuminal_protocol::frame::MAX_FRAME;
use thuminal_protocol::{RemoteDevice, RemoteStatus, WorktreeInfo};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};
use tracing::{info, warn};

use crate::clipboard::FromPhone;
use crate::screen::RemotePeer;
use crate::server::Server;
use crate::session::now_ms;
use crate::tailnet::{Directory, Tailnet};

/// 원격 접속 기본 포트
pub use thuminal_tailnet::DEFAULT_PORT;
use thuminal_tailnet::is_tailnet;
/// 웹소켓 메시지 하나를 이만큼 보내지 못하면 연결이 끊긴 것으로 친다 (느린 망에서 큰 저장본을 보내는 시간보다 넉넉히)
const SEND_STALL: Duration = Duration::from_secs(60);

/// thuminal 클라이언트가 붙이는 머리. 웹 페이지는 다른 주소로 보내는 요청에 이런 머리를 마음대로 붙이지 못한다
pub const CLIENT_HEADER: &str = thuminal_protocol::CLIENT_HEADER;
/// 클립보드를 준 폰의 FCM 토큰. 그 폰에는 신호를 되돌려 보내지 않는다
const PHONE_HEADER: &str = "x-thuminal-phone";
/// 같은 Tailscale 계정 기기로 붙은 연결의 기기 id 앞부분 (뒤는 Tailscale 기기 id)
const NODE: &str = "node:";
/// 공용 토큰으로 붙은 연결의 기기 id (예전 기기 토큰은 그 기기 id 를 쓴다)
const SHARED: &str = "shared";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Stored {
    #[serde(default)]
    enabled: bool,
    #[serde(default = "default_port")]
    port: u16,
    #[serde(default)]
    lan: bool,
    /// 이 컴퓨터의 접속 토큰. 비어 있으면 데몬이 뜰 때 만든다
    #[serde(default)]
    token: String,
    /// 공용 토큰으로 마지막으로 붙은 때 (ms)
    #[serde(default)]
    last_seen: u64,
    /// 이 데몬의 기기 id (다른 컴퓨터가 같은 컴퓨터인지 알아본다). 비어 있으면 데몬이 뜰 때 만든다
    #[serde(default)]
    device: String,
    /// 원격 접속을 켤지 사용자가 정했다
    #[serde(default)]
    decided: bool,
    /// 원격 제어를 허용하지 않는다. 같은 계정 기기는 이미 터미널을 쓸 수 있어 처음엔 허용한다
    #[serde(default)]
    screen_off: bool,
    /// 예전에 기기마다 만든 토큰. 토큰을 바꿀 때 함께 지운다
    #[serde(default)]
    devices: Vec<StoredDevice>,
}

fn default_port() -> u16 {
    DEFAULT_PORT
}

impl Default for Stored {
    fn default() -> Self {
        Self { enabled: false, port: DEFAULT_PORT, lan: false, token: String::new(), last_seen: 0, device: String::new(), decided: false, screen_off: false, devices: Vec::new() }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredDevice {
    id: String,
    name: String,
    token: String,
    created_at: u64,
    #[serde(default)]
    last_seen: u64,
}

/// 웹 화면이 쓰는 설치 글꼴 (WebKit·폰에는 사용자 글꼴이 없다)
struct Fonts {
    db: fontdb::Database,
    /// 면 열쇠([`face_key`]) → 면. 열쇠가 주소에 들어가므로 데몬이 다시 떠도 같은 파일이면 브라우저 캐시를 그대로 쓴다
    faces: HashMap<String, fontdb::ID>,
    /// gzip 으로 줄인 면 내용 (한 번 줄여 두고 다시 쓴다)
    gzipped: HashMap<String, Arc<Vec<u8>>>,
}

/// 글꼴 면 하나를 가리키는 열쇠. 파일 경로 · 면 번호 · 크기 · 고친 때로 만들어 파일이 바뀌면 열쇠도 바뀐다
fn face_key(face: &fontdb::FaceInfo) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    match &face.source {
        fontdb::Source::File(path) | fontdb::Source::SharedFile(path, _) => {
            path.hash(&mut h);
            if let Ok(meta) = std::fs::metadata(path) {
                meta.len().hash(&mut h);
                meta.modified().ok().hash(&mut h);
            }
        }
        fontdb::Source::Binary(_) => format!("{:?}", face.id).hash(&mut h),
    }
    face.index.hash(&mut h);
    format!("{:016x}", h.finish())
}

/// gzip 으로 줄인다 (글꼴 · 웹 화면 파일. 폰은 Tailscale 너머라 받는 양이 시작 시간을 정한다)
fn gzip(bytes: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut enc = flate2::write::GzEncoder::new(Vec::with_capacity(bytes.len() / 2), flate2::Compression::default());
    let _ = enc.write_all(bytes);
    enc.finish().unwrap_or_default()
}

/// 받는 쪽이 gzip 을 받는지
fn accepts_gzip(headers: &HeaderMap) -> bool {
    headers.get(header::ACCEPT_ENCODING).and_then(|v| v.to_str().ok()).is_some_and(|v| v.split(',').any(|e| e.trim().starts_with("gzip")))
}

pub struct Remote {
    file: PathBuf,
    /// 웹 화면 파일 폴더 (`apps/web/dist` 빌드 결과, 앱 번들 `Resources/web`)
    web_root: Option<PathBuf>,
    state: Mutex<Stored>,
    listeners: Mutex<HashMap<SocketAddr, tokio::task::JoinHandle<()>>>,
    error: Mutex<Option<String>>,
    /// 기기마다 붙어 있는 연결: 연결 번호 → 끊기 신호
    live: Mutex<HashMap<String, HashMap<u64, oneshot::Sender<()>>>>,
    next_conn: AtomicU64,
    /// 받는 주소를 다시 맞춰 달라는 요청 (맞춘 뒤 답한다). [`watch`] 가 받는다
    reconcile_tx: mpsc::UnboundedSender<oneshot::Sender<()>>,
    reconcile_rx: Mutex<Option<mpsc::UnboundedReceiver<oneshot::Sender<()>>>>,
    fonts: Mutex<Option<Fonts>>,
    /// 원격 기기용 브라우저 칸 대리 (browser_proxy.rs)
    proxies: crate::browser_proxy::Proxies,
    /// 폰 알림 (push.rs)
    pub push: Arc<crate::push::Push>,
    /// 같은 Tailscale 계정의 기기들
    pub tailnet: Directory,
    /// 웹 화면이 `<img>` · 글꼴 주소에 싣는 표. 같은 계정 기기일 때만 통하고 데몬이 다시 뜨면 바뀐다
    web_ticket: String,
}

/// 받은 연결의 양쪽 주소
#[derive(Debug, Clone, Copy)]
struct Peer {
    from: SocketAddr,
    to: Option<SocketAddr>,
}

impl Connected<IncomingStream<'_, tokio::net::TcpListener>> for Peer {
    fn connect_info(stream: IncomingStream<'_, tokio::net::TcpListener>) -> Self {
        Self { from: *stream.remote_addr(), to: stream.io().local_addr().ok() }
    }
}

/// 원격 접속을 열어 준 상대
pub(crate) struct Caller {
    /// 연결을 묶는 기기 id
    device: String,
    /// 같은 Tailscale 계정이라 열었다 (토큰이 아니라)
    account: bool,
}

impl Caller {
    /// 같은 계정 기기면 그 Tailscale 기기 id
    pub(crate) fn node(&self) -> Option<&str> {
        self.device.strip_prefix(NODE).filter(|_| self.account)
    }
}

impl FromRequestParts<Arc<Server>> for Caller {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut request::Parts, server: &Arc<Server>) -> Result<Self, Response> {
        let peer = parts.extensions.get::<ConnectInfo<Peer>>().map(|c| c.0);
        let token = Query::<TokenQuery>::try_from_uri(&parts.uri).map(|q| q.0.token).unwrap_or_default();
        server.remote.authorize(peer, &parts.headers, &token).await.ok_or_else(unauthorized)
    }
}

impl RemotePeer {
    /// 같은 계정 기기면 그 Tailscale 기기 id
    pub fn node(&self) -> Option<&str> {
        self.device.strip_prefix(NODE)
    }
}

impl Remote {
    pub fn load(home: &Path, web_root: Option<PathBuf>, tailnet: Option<Arc<dyn Tailnet>>) -> Arc<Self> {
        let file = home.join("remote.json");
        let mut state: Stored = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let fresh = state.token.is_empty() || state.device.is_empty();
        if state.token.is_empty() {
            state.token = random_hex(24);
        }
        if state.device.is_empty() {
            state.device = random_hex(8);
        }
        let (reconcile_tx, rx) = mpsc::unbounded_channel();
        let me = Arc::new(Self {
            file,
            web_root,
            state: Mutex::new(state),
            listeners: Default::default(),
            error: Default::default(),
            live: Default::default(),
            next_conn: AtomicU64::new(1),
            reconcile_tx,
            reconcile_rx: Mutex::new(Some(rx)),
            fonts: Mutex::new(None),
            proxies: Default::default(),
            push: crate::push::Push::load(home),
            tailnet: Directory::new(tailnet, crate::wake::Book::load(home)),
            web_ticket: random_hex(24),
        });
        if fresh {
            me.save(&me.state.lock().unwrap());
        }
        me
    }

    /// 폰 · 다른 컴퓨터가 열 접속 주소들 (Tailscale 주소, LAN 을 허용하면 그 주소도)
    fn share_urls(st: &Stored) -> Vec<String> {
        let mut hosts: Vec<IpAddr> = tailnet_addrs();
        if st.lan {
            hosts.extend(lan_addrs());
        }
        hosts.iter().map(|h| format!("{}/#token={}", base_url(*h, st.port), st.token)).collect()
    }

    fn save(&self, st: &Stored) {
        let Ok(bytes) = serde_json::to_vec_pretty(st) else { return };
        let tmp = self.file.with_extension("json.tmp");
        if std::fs::write(&tmp, bytes).is_ok() {
            let _ = crate::sys::set_mode(&tmp, 0o600);
            let _ = std::fs::rename(&tmp, &self.file);
        }
    }

    pub fn status(&self) -> RemoteStatus {
        let st = self.state.lock().unwrap().clone();
        let live = self.live.lock().unwrap();
        let mut listening: Vec<String> = self.listeners.lock().unwrap().keys().map(|a| a.to_string()).collect();
        listening.sort();
        RemoteStatus {
            enabled: st.enabled,
            port: st.port,
            lan: st.lan,
            listening,
            tailnet: tailnet_addrs().iter().map(|a| a.to_string()).collect(),
            error: self.error.lock().unwrap().clone(),
            web: self.web_root.as_ref().is_some_and(|r| r.join("index.html").is_file()),
            apk: self.web_root.as_ref().is_some_and(|r| r.join("download/thuminal.apk").is_file()),
            urls: Self::share_urls(&st),
            connected: live.iter().filter(|(d, _)| *d == SHARED || d.starts_with(NODE)).map(|(_, c)| c.len() as u32).sum(),
            last_seen: st.last_seen,
            decided: st.decided || st.enabled,
            tailnet_error: self.tailnet.error(),
            devices: st
                .devices
                .iter()
                .map(|d| RemoteDevice {
                    id: d.id.clone(),
                    name: d.name.clone(),
                    created_at: d.created_at,
                    last_seen: d.last_seen,
                    connected: live.get(&d.id).map_or(0, |c| c.len() as u32),
                })
                .collect(),
        }
    }

    /// 설정을 바꾸고 받는 주소를 다시 맞춘다
    pub async fn set(&self, enabled: Option<bool>, port: Option<u16>, lan: Option<bool>) -> Result<RemoteStatus, String> {
        if port == Some(0) {
            return Err("포트는 1 이상이어야 해요".into());
        }
        {
            let mut st = self.state.lock().unwrap();
            if let Some(v) = enabled {
                st.enabled = v;
                st.decided = true;
            }
            if let Some(v) = port {
                st.port = v;
            }
            if let Some(v) = lan {
                st.lan = v;
            }
            self.save(&st);
        }
        if enabled == Some(false) {
            self.kick_all();
            self.proxies.close_all();
        }
        self.reconcile().await;
        Ok(self.status())
    }

    pub fn screen_allowed(&self) -> bool {
        !self.state.lock().unwrap().screen_off
    }

    pub fn allow_screen(&self, allowed: bool) {
        let mut st = self.state.lock().unwrap();
        st.screen_off = !allowed;
        self.save(&st);
    }

    /// 연결을 묶는 기기 id 로 사람이 알아볼 이름을 찾는다
    pub fn device_name(&self, device: &str) -> String {
        let node = device.strip_prefix(NODE);
        if let Some(h) = self.tailnet.hosts().into_iter().find(|h| Some(h.node.as_str()) == node) {
            return h.name;
        }
        self.state.lock().unwrap().devices.iter().find(|d| d.id == device).map_or_else(|| "다른 기기".into(), |d| d.name.clone())
    }

    /// 접속 주소들을 돌려준다. 꺼져 있으면 켠다 (토큰은 하나라 기기를 새로 만들지 않는다. 옛 앱 · CLI 의 [기기 등록] 자리)
    pub async fn pair(&self, _name: &str) -> (RemoteDevice, Vec<String>) {
        {
            let mut st = self.state.lock().unwrap();
            if !st.enabled {
                st.enabled = true;
                st.decided = true;
                self.save(&st);
            }
        }
        self.reconcile().await;
        let st = self.state.lock().unwrap().clone();
        let info = RemoteDevice { id: SHARED.into(), name: "이 컴퓨터 접속 주소".into(), created_at: 0, last_seen: st.last_seen, connected: 0 };
        (info, Self::share_urls(&st))
    }

    /// 토큰을 새로 만든다. 예전 기기 토큰도 지우고, 붙어 있던 연결은 모두 끊는다
    pub fn rotate_token(&self) -> RemoteStatus {
        {
            let mut st = self.state.lock().unwrap();
            st.token = random_hex(24);
            st.last_seen = 0;
            st.devices.clear();
            self.save(&st);
        }
        self.kick_all();
        info!(event = "remote_token_rotated");
        self.status()
    }

    pub fn remove_device(&self, id: &str) -> Result<RemoteStatus, String> {
        {
            let mut st = self.state.lock().unwrap();
            let before = st.devices.len();
            st.devices.retain(|d| d.id != id);
            if st.devices.len() == before {
                return Err(format!("등록한 기기가 아니에요: {id}"));
            }
            self.save(&st);
        }
        if let Some(conns) = self.live.lock().unwrap().remove(id) {
            for (_, kick) in conns {
                let _ = kick.send(());
            }
        }
        info!(event = "remote_device_removed", device = %id);
        Ok(self.status())
    }

    /// 브라우저 칸 주소의 대리 포트와 그 표 (원격 기기가 이 컴퓨터의 `localhost` 개발 서버를 보게). 대리할 주소가 아니거나
    /// 원격 접속이 꺼져 있으면 None
    pub fn browser_proxy(self: &Arc<Self>, url: &str) -> Option<(u16, String)> {
        let target = crate::browser_proxy::local_target(url)?;
        let ips: BTreeSet<IpAddr> = self.wanted().into_iter().map(|a| a.ip()).collect();
        let port = self.state.lock().unwrap().port;
        self.proxies.ensure(self, target, ips, port)
    }

    /// 이 요청을 열어 줄지 (모듈 설명의 1 → 2 → 3). 거절이면 None
    async fn authorize(&self, peer: Option<Peer>, headers: &HeaderMap, token: &str) -> Option<Caller> {
        let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or_default();
        let same_origin = match headers.get(header::ORIGIN) {
            None => false,
            Some(o) if o.to_str().is_ok_and(|o| origin_matches(o, host)) => true,
            Some(o) => {
                warn!(event = "remote_origin_rejected", origin = ?o, host);
                return None;
            }
        };
        let ours = same_origin || headers.contains_key(CLIENT_HEADER) || same(self.web_ticket.as_bytes(), token.as_bytes());
        // LAN 을 켜면 모든 주소에서 받는다. Tailscale 주소로 들어온 것만 상대 주소를 믿는다
        // (루프백은 상대도 루프백이라 실제 tailnet 목록에 없다. 시험이 쓴다)
        if ours
            && let Some(p) = peer
            && p.to.is_some_and(|to| is_tailnet(&to.ip().to_canonical()) || to.ip().is_loopback())
            && self.names_me(host)
            && let Some(node) = self.tailnet.identify(p.from.ip()).await
        {
            return Some(Caller { device: format!("{NODE}{}", node.id), account: true });
        }
        self.device_for(token).map(|device| Caller { device, account: false })
    }

    /// `Host` 가 이 컴퓨터를 부르는 이름인지: IP 주소 · localhost · Tailscale 이름
    fn names_me(&self, host: &str) -> bool {
        let name = host_name(host);
        name.parse::<IpAddr>().is_ok() || name.eq_ignore_ascii_case("localhost") || self.tailnet.is_my_name(name)
    }

    /// 토큰에 맞는 기기 id
    pub(crate) fn device_for(&self, token: &str) -> Option<String> {
        let st = self.state.lock().unwrap();
        if !st.token.is_empty() && same(st.token.as_bytes(), token.as_bytes()) {
            return Some(SHARED.into());
        }
        st.devices.iter().find(|d| same(d.token.as_bytes(), token.as_bytes())).map(|d| d.id.clone())
    }

    fn join(&self, device: &str) -> (u64, oneshot::Receiver<()>) {
        let n = self.next_conn.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.live.lock().unwrap().entry(device.to_string()).or_default().insert(n, tx);
        self.touch(device);
        (n, rx)
    }

    fn leave(&self, device: &str, n: u64) {
        let mut live = self.live.lock().unwrap();
        if let Some(c) = live.get_mut(device) {
            c.remove(&n);
            if c.is_empty() {
                live.remove(device);
            }
        }
        drop(live);
        self.touch(device);
    }

    fn touch(&self, device: &str) {
        let mut st = self.state.lock().unwrap();
        if device == SHARED || device.starts_with(NODE) {
            st.last_seen = now_ms();
            let snapshot = st.clone();
            self.save(&snapshot);
        } else if let Some(d) = st.devices.iter_mut().find(|d| d.id == device) {
            d.last_seen = now_ms();
            let snapshot = st.clone();
            self.save(&snapshot);
        }
    }

    fn kick_all(&self) {
        for (_, conns) in self.live.lock().unwrap().drain() {
            for (_, kick) in conns {
                let _ = kick.send(());
            }
        }
    }

    async fn reconcile(&self) {
        let (tx, rx) = oneshot::channel();
        if self.reconcile_tx.send(tx).is_ok() {
            let _ = tokio::time::timeout(Duration::from_secs(5), rx).await;
        }
    }

    /// 받아야 할 주소들
    fn wanted(&self) -> BTreeSet<SocketAddr> {
        let st = self.state.lock().unwrap();
        if !st.enabled {
            return BTreeSet::new();
        }
        if st.lan {
            return [SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), st.port)].into();
        }
        let mut out: BTreeSet<SocketAddr> = [SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), st.port)].into();
        out.extend(tailnet_addrs().into_iter().map(|ip| SocketAddr::new(ip, st.port)));
        out
    }

    fn apply(&self, server: &Arc<Server>) {
        let want = self.wanted();
        let mut listeners = self.listeners.lock().unwrap();
        listeners.retain(|addr, task| {
            let keep = want.contains(addr) && !task.is_finished();
            if !keep {
                task.abort();
                info!(event = "remote_unlisten", %addr);
            }
            keep
        });
        let mut errors = Vec::new();
        for addr in want {
            if listeners.contains_key(&addr) {
                continue;
            }
            match bind(addr) {
                Ok(l) => {
                    info!(event = "remote_listen", %addr);
                    let app = router(server.clone()).into_make_service_with_connect_info::<Peer>();
                    listeners.insert(
                        addr,
                        tokio::spawn(async move {
                            if let Err(e) = axum::serve(l, app).await {
                                warn!(event = "remote_serve_failed", %addr, error = %e);
                            }
                        }),
                    );
                }
                Err(e) => errors.push(format!("수신 대기하지 못했어요 ({addr}): {e}")),
            }
        }
        *self.error.lock().unwrap() = (!errors.is_empty()).then(|| errors.join("\n"));
    }

    fn font_faces(&self, family: &str) -> Vec<serde_json::Value> {
        let mut slot = self.fonts.lock().unwrap();
        let f = slot.get_or_insert_with(|| {
            let mut db = fontdb::Database::new();
            db.load_system_fonts();
            Fonts { db, faces: HashMap::new(), gzipped: HashMap::new() }
        });
        let found: Vec<_> = f
            .db
            .faces()
            .filter(|face| face.families.iter().any(|(name, _)| name.eq_ignore_ascii_case(family)))
            .map(|face| (face_key(face), face.id, face.weight.0, face.style != fontdb::Style::Normal))
            .collect();
        found
            .into_iter()
            .map(|(key, id, weight, italic)| {
                f.faces.insert(key.clone(), id);
                serde_json::json!({ "id": key, "weight": weight, "italic": italic })
            })
            .collect()
    }

    /// 면 내용. gzip 이면 줄인 것을 (처음 한 번 줄여 둔다)
    fn font_data(&self, key: &str, gzip_ok: bool) -> Option<Arc<Vec<u8>>> {
        let mut slot = self.fonts.lock().unwrap();
        let f = slot.as_mut()?;
        if gzip_ok && let Some(z) = f.gzipped.get(key) {
            return Some(z.clone());
        }
        let face = *f.faces.get(key)?;
        let data = f.db.with_face_data(face, |data, _| data.to_vec())?;
        if !gzip_ok {
            return Some(Arc::new(data));
        }
        let z = Arc::new(gzip(&data));
        f.gzipped.insert(key.to_string(), z.clone());
        Some(z)
    }
}

/// 처음에 받는 주소를 맞추고, 그 뒤로 15초마다(또는 설정이 바뀌면 바로) 다시 맞춘다
pub async fn watch(server: Arc<Server>) {
    let Some(mut rx) = server.remote.reconcile_rx.lock().unwrap().take() else { return };
    server.remote.apply(&server);
    let mut tick = tokio::time::interval(Duration::from_secs(15));
    loop {
        tokio::select! {
            r = rx.recv() => {
                let Some(done) = r else { return };
                server.remote.apply(&server);
                let _ = done.send(());
            }
            _ = tick.tick() => server.remote.apply(&server),
        }
    }
}

fn bind(addr: SocketAddr) -> std::io::Result<tokio::net::TcpListener> {
    let l = std::net::TcpListener::bind(addr)?;
    l.set_nonblocking(true)?;
    tokio::net::TcpListener::from_std(l)
}

fn base_url(ip: IpAddr, port: u16) -> String {
    match ip {
        IpAddr::V4(v4) => format!("http://{v4}:{port}"),
        IpAddr::V6(v6) => format!("http://[{v6}]:{port}"),
    }
}

/// `Host` 머리에서 포트를 뗀 이름 (`[fd7a::1]:6780` → `fd7a::1`)
fn host_name(host: &str) -> &str {
    match host.strip_prefix('[') {
        Some(r) => r.split(']').next().unwrap_or_default(),
        None => host.rsplit_once(':').map_or(host, |(h, _)| h),
    }
}

/// `Origin` 이 이 요청을 받은 주소와 같은지 (포트까지). 스킴은 보지 않는다 (앞에 TLS 를 두고 쓸 수 있다)
fn origin_matches(origin: &str, host: &str) -> bool {
    !host.is_empty() && origin.split_once("://").is_some_and(|(_, o)| o.eq_ignore_ascii_case(host))
}

fn router(server: Arc<Server>) -> Router {
    Router::new()
        .route("/ws", get(ws))
        .route("/api/check", get(check))
        .route("/api/hello", get(hello))
        .route("/api/peers", get(peers))
        .route("/api/wake", axum::routing::post(wake))
        .route("/api/fonts", get(fonts))
        .route("/api/font/{id}", get(font))
        .route("/api/file", get(worktree_file))
        .route("/api/clip", get(newest_clip).post(clip_from_phone))
        .route("/api/clip/{hash}", get(clip))
        .merge(crate::transfer::wire::routes())
        .route("/api/push", axum::routing::post(push_register))
        .route("/api/summary", get(summary))
        .route("/api/name", axum::routing::post(rename_computer))
        .route("/api/seen", axum::routing::post(seen))
        .fallback(get(static_file))
        .with_state(server)
}

#[derive(Deserialize)]
struct TokenQuery {
    #[serde(default)]
    token: String,
}

pub(crate) fn unauthorized() -> Response {
    (StatusCode::UNAUTHORIZED, "이 기기를 확인하지 못했어요. 두 기기가 같은 Tailscale 계정으로 로그인돼 있는지 확인해 주세요").into_response()
}

/// 브라우저 웹소켓은 거절된 까닭(401)을 알려 주지 않는다. 붙기 전에 열어 주는지 여기서 본다.
/// 같은 계정이라 열었으면 웹 화면이 토큰 자리에 쓸 표를 준다
async fn check(State(server): State<Arc<Server>>, caller: Caller) -> Response {
    if caller.account {
        return ([(header::CACHE_CONTROL, "no-store")], axum::Json(serde_json::json!({ "ticket": server.remote.web_ticket }))).into_response();
    }
    StatusCode::NO_CONTENT.into_response()
}

/// 다른 컴퓨터가 여기서 thuminal 이 도는지 묻는다 (tailnet.rs). 확인하지 못한 상대에게도 thuminal 인 것은 알려
/// "계정이 다르다"와 "thuminal 이 없다"를 가르게 한다
async fn hello(State(server): State<Arc<Server>>, caller: Result<Caller, Response>) -> Response {
    if caller.is_err() {
        return (StatusCode::FORBIDDEN, axum::Json(serde_json::json!({ "app": "thuminal" }))).into_response();
    }
    let device = server.remote.state.lock().unwrap().device.clone();
    let cards = tokio::task::spawn_blocking(crate::wake::cards).await.unwrap_or_default();
    axum::Json(serde_json::json!({
        "app": "thuminal",
        "cards": cards,
        "device": device,
        "name": server.workspace.computer_name(),
        "os": std::env::consts::OS,
        "version": env!("CARGO_PKG_VERSION"),
        "protocol": [thuminal_protocol::PROTOCOL_MAJOR, thuminal_protocol::PROTOCOL_MINOR],
    }))
    .into_response()
}

#[derive(Deserialize)]
struct WakeBody {
    macs: Vec<String>,
}

/// 같은 계정의 다른 컴퓨터가 잠든 컴퓨터를 대신 깨워 달라고 한다. 보내는 것은 정해진 깨우기 신호뿐이다
async fn wake(caller: Caller, axum::Json(b): axum::Json<WakeBody>) -> Response {
    if !caller.account {
        return unauthorized();
    }
    let macs: Vec<_> = b.macs.iter().filter_map(|m| crate::wake::parse(m)).collect();
    if macs.is_empty() {
        return StatusCode::BAD_REQUEST.into_response();
    }
    axum::Json(serde_json::json!({ "cards": crate::wake::send(&macs).await.len() })).into_response()
}

/// 폰 앱이 같은 계정의 다른 컴퓨터들을 받아 목록에 넣는다
async fn peers(State(server): State<Arc<Server>>, _: Caller) -> Response {
    axum::Json(serde_json::json!({ "hosts": server.remote.tailnet.hosts() })).into_response()
}

async fn ws(State(server): State<Arc<Server>>, ConnectInfo(peer): ConnectInfo<Peer>, Caller { device, account }: Caller, upgrade: WebSocketUpgrade) -> Response {
    let peer = RemotePeer { device, account, from: Some(peer.from.ip()), to: peer.to.map(|a| a.ip()) };
    upgrade.max_message_size(MAX_FRAME).max_frame_size(MAX_FRAME).on_upgrade(move |socket| bridge(server, socket, peer))
}

/// 웹소켓 하나를 데몬 연결 하나로 잇는다
async fn bridge(server: Arc<Server>, socket: WebSocket, peer: RemotePeer) {
    let device = peer.device.clone();
    let (n, mut kicked) = server.remote.join(&device);
    info!(event = "remote_connected", device = %device, conn = n);
    let (near, far) = tokio::io::duplex(1 << 20);
    let (frd, fwr) = tokio::io::split(far);
    let serving = tokio::spawn(server.clone().serve_stream(frd, fwr, Some(peer)));
    let (mut nrd, mut nwr) = tokio::io::split(near);

    // 데몬이 쓴 프레임을 하나씩 떼어 웹소켓 메시지로 보낸다
    let (ftx, mut frx) = mpsc::channel::<Vec<u8>>(256);
    let reader = tokio::spawn(async move {
        loop {
            let mut len = [0u8; 4];
            if nrd.read_exact(&mut len).await.is_err() {
                break;
            }
            let mut body = vec![0u8; u32::from_be_bytes(len) as usize];
            if nrd.read_exact(&mut body).await.is_err() || ftx.send(body).await.is_err() {
                break;
            }
        }
    });

    let (mut sink, mut stream) = socket.split();
    // 폰 브라우저·통신사 망은 조용한 연결을 끊는다. 25초마다 핑을 보낸다
    let mut ping = tokio::time::interval(Duration::from_secs(25));
    // 폰이 백그라운드에 가거나 망이 끊기면 상대가 받지 않아 보내기가 멈춘다. 그대로 두면 끊긴 줄 모르는 동안
    // (몇 분) 이 연결이 세션에 붙은 채 출력을 계속 쌓는다. 한동안 보내지 못하면 끊긴 것으로 친다
    let stalled = |r: Result<Result<(), axum::Error>, tokio::time::error::Elapsed>| !matches!(r, Ok(Ok(())));
    loop {
        tokio::select! {
            f = frx.recv() => match f {
                Some(body) => if stalled(tokio::time::timeout(SEND_STALL, sink.send(Message::Binary(body.into()))).await) { break },
                None => break,
            },
            m = stream.next() => match m {
                Some(Ok(Message::Binary(b))) => {
                    if b.is_empty() || b.len() > MAX_FRAME {
                        break;
                    }
                    if nwr.write_all(&(b.len() as u32).to_be_bytes()).await.is_err() || nwr.write_all(&b).await.is_err() {
                        break;
                    }
                }
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                Some(Ok(_)) => {}
            },
            _ = ping.tick() => if stalled(tokio::time::timeout(SEND_STALL, sink.send(Message::Ping(Vec::new().into()))).await) { break },
            _ = &mut kicked => {
                let _ = tokio::time::timeout(SEND_STALL, sink.send(Message::Close(None))).await;
                break;
            }
        }
    }
    reader.abort();
    drop(nwr);
    let _ = serving.await;
    server.remote.leave(&device, n);
    info!(event = "remote_disconnected", device = %device, conn = n);
}

#[derive(Deserialize)]
struct PushBody {
    /// FCM 등록 토큰
    fcm: String,
    /// 폰 앱이 이 컴퓨터를 부르는 열쇠 (알림에 돌려준다)
    #[serde(default)]
    host: String,
    #[serde(default = "yes")]
    on: bool,
    /// 클립보드 신호도 받는다
    #[serde(default)]
    clip: bool,
    /// 보낸 파일이 있다는 신호도 받는다
    #[serde(default)]
    files: bool,
}

fn yes() -> bool {
    true
}

/// 폰 앱이 알림 받을 FCM 토큰을 맡긴다 (push.rs). 이 컴퓨터가 보낼 수 있는지(서비스 계정 키가 있는지)와, 클립보드 신호를
/// 보낼지 돌려준다. 옛 데몬은 `clip` 을 돌려주지 않아 앱이 나중에 다시 맡긴다
async fn push_register(State(server): State<Arc<Server>>, caller: Caller, axum::Json(b): axum::Json<PushBody>) -> Response {
    if b.fcm.is_empty() || b.fcm.len() > 4096 {
        return (StatusCode::BAD_REQUEST, "토큰이 비었어요").into_response();
    }
    let clip = b.clip && caller.account;
    let node = caller.node().filter(|_| b.files).unwrap_or_default();
    server.remote.push.register(&b.fcm, &b.host, b.on, clip, node);
    axum::Json(serde_json::json!({ "push": server.remote.push.configured(), "clip": clip, "files": !node.is_empty() })).into_response()
}

#[derive(Deserialize)]
struct NameBody {
    name: String,
}

/// 폰 앱이 이 컴퓨터 이름(기본 워크스페이스 이름)을 바꾼다. 붙어 있는 화면에는 워크스페이스 바뀜으로 알린다
async fn rename_computer(State(server): State<Arc<Server>>, _: Caller, axum::Json(b): axum::Json<NameBody>) -> Response {
    let s = server.clone();
    match tokio::task::spawn_blocking(move || s.workspace.set_computer_name(&b.name)).await {
        Ok(Ok(_)) => {
            let _ = server.manager.events.send(thuminal_protocol::Event::WorkspaceChanged);
            axum::Json(serde_json::json!({ "name": server.workspace.computer_name() })).into_response()
        }
        Ok(Err(e)) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
struct SeenBody {
    sessions: Vec<thuminal_protocol::SessionId>,
}

/// 폰 앱 첫 화면이 새 결과를 열지 않고 읽은 것으로 한다
async fn seen(State(server): State<Arc<Server>>, _: Caller, axum::Json(b): axum::Json<SeenBody>) -> Response {
    server.manager.mark_seen(b.sessions);
    StatusCode::NO_CONTENT.into_response()
}

/// 요약이 주는 최근 워크트리 수
const SUMMARY_RECENT: usize = 30;

/// 폰 앱 컴퓨터 목록이 보는 요약: 칸에 있는 세션마다 워크스페이스 · 상태 · 마지막 말
async fn summary(State(server): State<Arc<Server>>, _: Caller) -> Response {
    let s = server.clone();
    let body = tokio::task::spawn_blocking(move || {
        use crate::push::{Place, place_name, place_of, status_of, unread};
        let layouts = s.layouts.get(None);
        // 폰 앱이 5초마다 묻는다. 워크트리 목록은 git 을 띄우므로 세션마다가 아니라 한 번만 읽는다
        let worktrees = s.workspace.worktrees(None).unwrap_or_default();
        let repos = s.workspace.repos();
        let mut places: HashMap<String, Place> = HashMap::new();
        // 워크트리마다 마지막으로 일한 때: 커밋 · 브랜치 옮기기와 그 안 세션의 일 가운데 늦은 것
        let mut worked: HashMap<String, u64> = worktrees.iter().map(|w| (w.path.clone(), w.changed_at)).collect();
        let sessions: Vec<serde_json::Value> = s
            .manager
            .list()
            .into_iter()
            .filter_map(|x| {
                let (ws, tab) = place_of(&layouts, x.id)?;
                let place = places.entry(ws.clone()).or_insert_with(|| place_name(&worktrees, &repos, &ws)).clone();
                if let Some(at) = worked.get_mut(&ws) {
                    *at = x.last_worked().max(*at);
                }
                let a = x.agent.as_ref();
                Some(serde_json::json!({
                    "id": x.id,
                    "title": tab.unwrap_or_else(|| x.title.clone()),
                    "workspace": ws,
                    // 옛 앱은 이것을 줄 제목으로 쓴다
                    "workspace_title": place.title(),
                    "project": place.project,
                    "worktree": place.worktree,
                    // 탭 이름과 따로 준다: claude 가 정한 주제는 터미널 제목에 있다
                    "topic": x.title,
                    "prompt": a.and_then(|a| a.prompt.clone().or_else(|| x.last_prompt.clone())).map(|m| m.chars().take(160).collect::<String>()),
                    "tool_name": a.and_then(|a| a.tool_name.clone()),
                    "background_tasks": a.map(|a| a.background_tasks).unwrap_or(0),
                    "background": a.map(|a| a.background.clone()).unwrap_or_default(),
                    // 옛 앱은 `background` 를 "작업 중" 묶음에 두므로 서브에이전트를 기다리는 것만 그렇게 알린다.
                    // 백그라운드 명령만 도는 것은 끝난 답이고, 새 앱은 위 `background` 로 가른다
                    "status": match status_of(&x) {
                        "agents" => "background",
                        "background" => "done",
                        s => s,
                    },
                    "unread": unread(&x),
                    "agent": a.map(|a| a.kind.clone()),
                    "message": a.and_then(|a| a.last_assistant_message.clone().or(a.prompt.clone())).map(|m| m.chars().take(160).collect::<String>()),
                    "updated_at": a.map(|a| a.updated_at).unwrap_or(x.last_output_at),
                }))
            })
            .collect();
        // 최근에 일한 워크트리 차례 (터미널이 없는 것도). 폰 첫 화면이 "최근 프로젝트"로 보인다
        let mut recent: Vec<(u64, &WorktreeInfo)> = worktrees.iter().map(|w| (worked[&w.path], w)).filter(|(at, _)| *at > 0).collect();
        recent.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
        let recent: Vec<serde_json::Value> = recent
            .into_iter()
            .take(SUMMARY_RECENT)
            .map(|(at, w)| {
                let place = place_name(&worktrees, &repos, &w.path);
                serde_json::json!({ "workspace": w.path, "project": place.project, "worktree": place.worktree, "at": at })
            })
            .collect();
        serde_json::json!({
            "version": env!("CARGO_PKG_VERSION"),
            "name": s.workspace.computer_name(),
            "push": s.remote.push.configured(),
            "sessions": sessions,
            "projects": repos.len(),
            "recent": recent,
        })
    })
    .await
    .unwrap_or_default();
    axum::Json(body).into_response()
}

#[derive(Deserialize)]
struct FontsQuery {
    #[serde(default)]
    family: String,
}

async fn fonts(State(server): State<Arc<Server>>, _: Caller, Query(q): Query<FontsQuery>) -> Response {
    let remote = server.remote.clone();
    match tokio::task::spawn_blocking(move || remote.font_faces(&q.family)).await {
        Ok(faces) => axum::Json(faces).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn font(State(server): State<Arc<Server>>, _: Caller, UrlPath(key): UrlPath<String>, headers: HeaderMap) -> Response {
    let remote = server.remote.clone();
    let gzip_ok = accepts_gzip(&headers);
    match tokio::task::spawn_blocking(move || remote.font_data(&key, gzip_ok)).await {
        Ok(Some(bytes)) => {
            let mut res = Vec::clone(&bytes).into_response();
            let h = res.headers_mut();
            h.insert(header::CONTENT_TYPE, HeaderValue::from_static("font/ttf"));
            // 열쇠가 파일 내용을 따라 바뀌므로 오래 둬도 된다
            h.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=31536000, immutable"));
            h.insert(header::VARY, HeaderValue::from_static("accept-encoding"));
            if gzip_ok {
                h.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
            }
            res
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

#[derive(Deserialize)]
struct FileQuery {
    worktree: String,
    file: String,
}

/// Range 없이 받을 때 한 번에 내는 최대 크기 (그림). 영상 플레이어는 늘 Range 로 받는다
const WHOLE_FILE_MAX: u64 = 64 * 1024 * 1024;

/// 워크트리 안 파일 내용 (웹 화면의 그림 · 영상 · 소리). `Range` 를 받으면 그 구간만 206 으로 낸다.
/// 경로 검사는 데몬 요청 `read_file_bytes` 와 같다 (워크트리 밖은 거절)
async fn worktree_file(State(server): State<Arc<Server>>, _: Caller, Query(q): Query<FileQuery>, headers: HeaderMap) -> Response {
    let ws = server.workspace.clone();
    ranged(&headers, move || {
        let (_, size, _) = ws.read_file_bytes(&q.worktree, &q.file, 0, 0).map_err(|e| e.to_string())?;
        let kind = thuminal_protocol::media::content_type(&q.file);
        Ok((kind, size, move |at, len| ws.read_file_bytes(&q.worktree, &q.file, at, len).map(|r| r.0).map_err(|e| e.to_string())))
    })
    .await
}

/// 클립보드 기록의 내용 하나 (clipboard/fetch.rs 가 받는다). 같은 계정 기기에만 준다
async fn clip(State(server): State<Arc<Server>>, caller: Caller, UrlPath(hash): UrlPath<String>, headers: HeaderMap) -> Response {
    if !caller.account {
        return unauthorized();
    }
    ranged(&headers, move || {
        use std::io::{Read, Seek, SeekFrom};
        let path = server.clipboard.blob(&hash).ok_or("남아 있지 않은 내용이에요")?;
        let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let size = file.metadata().map_err(|e| e.to_string())?.len();
        let read = move |at, len: u64| {
            let mut out = Vec::new();
            file.seek(SeekFrom::Start(at)).and_then(|_| (&mut file).take(len).read_to_end(&mut out)).map_err(|e| e.to_string())?;
            Ok(out)
        };
        Ok(("application/octet-stream", size, read))
    })
    .await
}

/// 폰이 클립보드에 넣을 가장 최근 것 (clipboard/phone.rs). 같은 계정 기기에만 준다
async fn newest_clip(State(server): State<Arc<Server>>, caller: Caller) -> Response {
    if !caller.account {
        return unauthorized();
    }
    let body = tokio::task::spawn_blocking(move || server.clipboard.newest_for_phone()).await.unwrap_or_default();
    ([(header::CACHE_CONTROL, "no-store")], axum::Json(body)).into_response()
}

#[derive(Deserialize)]
struct PhoneClip {
    /// 폰 이름
    #[serde(default)]
    name: String,
    /// 파일이면 `[["이름", 크기], …]` JSON. 본문은 그 차례로 이어 붙인 내용이다. 없으면 본문이 글이다
    files: Option<String>,
}

/// 폰이 복사한 것을 준다. 공유가 꺼져 있으면 409 라 폰이 다른 컴퓨터에 준다
async fn clip_from_phone(State(server): State<Arc<Server>>, caller: Caller, Query(q): Query<PhoneClip>, headers: HeaderMap, body: axum::body::Body) -> Response {
    if !caller.account {
        return unauthorized();
    }
    let clip = &server.clipboard;
    if let Err(e) = clip.open_to_phones() {
        return (StatusCode::CONFLICT, e).into_response();
    }
    let dir = match clip.inbox() {
        Ok(d) => d,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e).into_response(),
    };
    let sender = headers.get(PHONE_HEADER).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
    let done = match receive_clip(&dir, q.files.as_deref(), body, clip.phone_max()).await {
        Ok(what) => {
            let clip = clip.clone();
            tokio::task::spawn_blocking(move || clip.from_phone(what, &q.name, &sender)).await.unwrap_or_else(|e| Err(e.to_string()))
        }
        Err(e) => Err(e),
    };
    let _ = std::fs::remove_dir_all(&dir);
    match done {
        Ok(key) => axum::Json(serde_json::json!({ "key": key })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e).into_response(),
    }
}

/// 본문을 `dir` 에 받는다. 이름은 폰의 다른 앱이 지은 것이라 걸러 쓰고, 이름이 겹쳐도 되게 하나씩 다른 폴더에 둔다
async fn receive_clip(dir: &Path, files: Option<&str>, body: axum::body::Body, max: u64) -> Result<FromPhone, String> {
    use std::io::Write;
    const TOO_BIG: &str = "너무 커서 보내지 못했어요";
    let broken = |e: &dyn std::fmt::Display| format!("내용을 다 받지 못했어요: {e}");
    let mut body = body.into_data_stream();
    let Some(files) = files else {
        let mut text = Vec::new();
        while let Some(chunk) = body.next().await {
            text.extend_from_slice(&chunk.map_err(|e| broken(&e))?);
            if text.len() as u64 > max {
                return Err(TOO_BIG.into());
            }
        }
        return String::from_utf8(text).map(FromPhone::Text).map_err(|e| broken(&e));
    };
    let files: Vec<(String, u64)> = serde_json::from_str(files).map_err(|e| broken(&e))?;
    if files.is_empty() || files.len() > 1000 {
        return Err("한 번에 보낼 수 있는 파일은 1000개까지예요".into());
    }
    if files.iter().try_fold(0u64, |a, f| a.checked_add(f.1)).is_none_or(|n| n > max) {
        return Err(TOO_BIG.into());
    }
    let mut paths = Vec::new();
    let mut rest = axum::body::Bytes::new();
    for (i, (name, size)) in files.into_iter().enumerate() {
        let at = dir.join(i.to_string());
        std::fs::create_dir(&at).map_err(|e| broken(&e))?;
        let path = at.join(thuminal_protocol::filename::safe_file_name(&name, cfg!(windows)));
        let mut out = std::fs::File::create(&path).map_err(|e| broken(&e))?;
        let mut left = size;
        while left > 0 {
            if rest.is_empty() {
                rest = body.next().await.ok_or_else(|| broken(&"중간에 끊겼어요"))?.map_err(|e| broken(&e))?;
            }
            let part = rest.split_to(rest.len().min(left.min(usize::MAX as u64) as usize));
            out.write_all(&part).map_err(|e| broken(&e))?;
            left -= part.len() as u64;
        }
        paths.push(path);
    }
    Ok(FromPhone::Files(paths))
}

/// 내용을 낸다. `Range` 를 받으면 그 구간만(최대 `MAX_READ_BYTES`) 206 으로 낸다.
/// `open` 은 블로킹 스레드에서 불려 (형식, 크기, 읽는 길)을 준다. 열지 못하면 404
async fn ranged<R>(headers: &HeaderMap, open: impl FnOnce() -> Result<(&'static str, u64, R), String> + Send + 'static) -> Response
where
    R: FnMut(u64, u64) -> Result<Vec<u8>, String>,
{
    let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok()).map(str::to_string);
    let res = tokio::task::spawn_blocking(move || -> Result<Response, String> {
        let (kind, size, mut read) = open()?;
        let (start, end, partial) = match range {
            Some(r) => match thuminal_protocol::media::parse_range(&r, size) {
                Some((a, b)) => (a, b.min(a + thuminal_workspace::MAX_READ_BYTES - 1), true),
                None => {
                    return Ok((StatusCode::RANGE_NOT_SATISFIABLE, [(header::CONTENT_RANGE, format!("bytes */{size}"))]).into_response());
                }
            },
            None if size > WHOLE_FILE_MAX => return Ok((StatusCode::PAYLOAD_TOO_LARGE, "파일이 커서 Range 로 나눠 받아야 해요").into_response()),
            None => (0, size.saturating_sub(1), false),
        };
        let mut body = Vec::with_capacity((end + 1 - start) as usize);
        while size > 0 && (body.len() as u64) < end + 1 - start {
            let at = start + body.len() as u64;
            let chunk = read(at, end + 1 - at)?;
            if chunk.is_empty() {
                break;
            }
            body.extend_from_slice(&chunk);
        }
        // 파일이 그사이 줄었으면 받은 만큼만 낸다
        let last = start + (body.len() as u64).max(1) - 1;
        let mut res = if partial { (StatusCode::PARTIAL_CONTENT, body).into_response() } else { body.into_response() };
        let h = res.headers_mut();
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
        h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        // SVG 를 문서로 열면 그 안의 스크립트가 이 주소(토큰을 둔 곳)에서 돈다. `<img>` 로 그릴 때는 상관없다
        h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("sandbox"));
        if partial && let Ok(v) = HeaderValue::from_str(&format!("bytes {start}-{last}/{size}")) {
            h.insert(header::CONTENT_RANGE, v);
        }
        Ok(res)
    })
    .await;
    match res {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => (StatusCode::NOT_FOUND, e).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

/// 웹 폴더 안 상대 경로인지. Windows 에서는 `C:/…` 가 절대 경로라 `join` 이 웹 폴더를 버리고 `\` 도 구분자이므로
/// OS 와 상관없이 막는다 (이 파일들은 토큰을 보지 않고 낸다)
fn safe_static_path(rel: &str) -> bool {
    !rel.contains(['\\', ':']) && rel.split('/').all(|c| !c.is_empty() && !c.starts_with('.'))
}

/// 웹 화면 파일. 없는 경로(확장자 없는 것)는 index.html 로 답한다
async fn static_file(State(server): State<Arc<Server>>, uri: Uri, headers: HeaderMap) -> Response {
    let Some(root) = server.remote.web_root.clone() else {
        return (StatusCode::NOT_FOUND, "웹 화면 파일을 찾지 못했어요. apps/web 을 빌드하거나 앱 번들의 Resources/web 을 확인해 주세요").into_response();
    };
    let rel = uri.path().trim_start_matches('/');
    let rel = if rel.is_empty() { "index.html" } else { rel };
    if !safe_static_path(rel) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let mut file = root.join(rel);
    if !file.is_file() {
        if rel.rsplit('/').next().is_some_and(|name| name.contains('.')) {
            return StatusCode::NOT_FOUND.into_response();
        }
        file = root.join("index.html");
    }
    let ext = file.extension().and_then(|e| e.to_str()).unwrap_or("").to_string();
    // 글자로 된 파일과 wasm 은 gzip 으로 줄인다 (그림 · apk 는 이미 줄어 있다)
    let zip = accepts_gzip(&headers) && matches!(ext.as_str(), "html" | "js" | "mjs" | "css" | "json" | "webmanifest" | "wasm" | "svg");
    let read = move || std::fs::read(&file).map(|b| if zip { gzip(&b) } else { b });
    let Ok(Ok(bytes)) = tokio::task::spawn_blocking(read).await else { return StatusCode::NOT_FOUND.into_response() };
    let mut res = bytes.into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type(&ext)));
    h.insert(header::VARY, HeaderValue::from_static("accept-encoding"));
    if zip {
        h.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    }
    // 빌드 결과 assets/ 는 이름에 해시가 들어 있어 오래 둬도 된다. index.html 은 매번 새로 받는다
    let cache = if rel.starts_with("assets/") { "public, max-age=31536000, immutable" } else { "no-cache" };
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    res
}

fn content_type(ext: &str) -> &'static str {
    match ext {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "webmanifest" => "application/json",
        "wasm" => "application/wasm",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "ttf" => "font/ttf",
        "woff2" => "font/woff2",
        "apk" => "application/vnd.android.package-archive",
        _ => "application/octet-stream",
    }
}

/// 길이가 같으면 끝까지 견준다 (토큰 비교 시간으로 앞부분이 새지 않게)
pub(crate) fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// 토큰용 난수 (OS 난수: 유닉스 getrandom · urandom, Windows BCryptGenRandom).
/// 난수를 얻지 못하면 약한 토큰을 내지 않고 멈춘다 (예전에는 /dev/urandom 이 없는 Windows 에서 0 으로만 채운 토큰이 나왔다)
pub(crate) fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).expect("OS 난수를 얻지 못했다");
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

/// 이 컴퓨터의 네트워크 주소들 (루프백·링크 로컬 빼고)
fn interface_addrs() -> Vec<IpAddr> {
    let mut out: Vec<IpAddr> = if_addrs::get_if_addrs().unwrap_or_default().into_iter().map(|i| i.ip()).collect();
    out.retain(|ip| !ip.is_loopback() && !matches!(ip, IpAddr::V6(v6) if (v6.segments()[0] & 0xffc0) == 0xfe80));
    out.sort();
    out.dedup();
    out
}

/// Tailscale 주소들 (IPv4 먼저)
pub fn tailnet_addrs() -> Vec<IpAddr> {
    interface_addrs().into_iter().filter(is_tailnet).collect()
}

/// Tailscale 이 아닌 IPv4 주소들 (LAN 허용일 때 주소 안내에 쓴다)
fn lan_addrs() -> Vec<IpAddr> {
    interface_addrs().into_iter().filter(|ip| ip.is_ipv4() && !is_tailnet(ip)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_path_stays_in_web_root() {
        for ok in ["index.html", "assets/index-abc.js", "download/thuminal.apk"] {
            assert!(safe_static_path(ok), "{ok}");
        }
        for bad in ["", "../x", "a/../../x", "a//b", ".env", "a/.git/config", "C:/Windows/win.ini", "C:x", "..\\..\\x", "a\\b", "\\\\host\\share"] {
            assert!(!safe_static_path(bad), "{bad}");
        }
    }

    #[test]
    fn tailnet_ranges() {
        assert!(is_tailnet(&"100.101.102.103".parse().unwrap()));
        assert!(is_tailnet(&"100.127.0.1".parse().unwrap()));
        assert!(!is_tailnet(&"100.128.0.1".parse().unwrap()));
        assert!(!is_tailnet(&"100.63.0.1".parse().unwrap()));
        assert!(!is_tailnet(&"192.168.0.2".parse().unwrap()));
        assert!(is_tailnet(&"fd7a:115c:a1e0::1".parse().unwrap()));
        assert!(!is_tailnet(&"fd7a:115c:a1e1::1".parse().unwrap()));
    }

    #[test]
    fn token_compare() {
        assert!(same(b"abcd", b"abcd"));
        assert!(!same(b"abcd", b"abce"));
        assert!(!same(b"abcd", b"abc"));
        assert_eq!(random_hex(24).len(), 48);
        assert_ne!(random_hex(8), random_hex(8));
    }

    #[test]
    fn origin_and_host() {
        assert!(origin_matches("http://100.64.0.1:6780", "100.64.0.1:6780"));
        assert!(origin_matches("https://server.tail1.ts.net", "server.tail1.ts.net"));
        assert!(!origin_matches("http://100.64.0.1:6781", "100.64.0.1:6780"), "대리 포트의 개발 서버 페이지는 다른 곳이다");
        assert!(!origin_matches("https://evil.example", "100.64.0.1:6780"));
        assert!(!origin_matches("null", "100.64.0.1:6780"));
        assert!(!origin_matches("http://", ""));
        assert_eq!(host_name("100.64.0.1:6780"), "100.64.0.1");
        assert_eq!(host_name("[fd7a:115c:a1e0::1]:6780"), "fd7a:115c:a1e0::1");
        assert_eq!(host_name("server"), "server");
    }

    #[test]
    fn urls() {
        assert_eq!(base_url("100.1.2.3".parse().unwrap(), 6780), "http://100.1.2.3:6780");
        assert_eq!(base_url("fd7a:115c:a1e0::1".parse().unwrap(), 6780), "http://[fd7a:115c:a1e0::1]:6780");
    }
}
