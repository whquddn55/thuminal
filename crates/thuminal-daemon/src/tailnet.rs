//! 같은 Tailscale 계정의 컴퓨터를 찾고, 원격 접속으로 온 상대가 그 계정의 기기인지 확인한다.
//!
//! 기기 목록 · 주소 · 계정은 모두 `tailscale status --json` 하나로 안다 ([`Tailnet`], 어댑터는 [`TailscaleCli`]).
//! Tailscale(WireGuard)이 주소마다 기기 키를 확인하므로, 연결의 상대 주소가 곧 기기 신원이다.
//!
//! - 같은 계정 = 내 `UserID` 와 같고 태그가 없는 다른 기기. 공유받은 기기 · 다른 사용자 기기 · 태그 기기는 아니다.
//! - 상태를 읽지 못하면 모르는 상대로 친다 (잠깐 못 읽은 것은 [`KEEP`] 까지 지난 목록을 쓴다).
//! - 같은 계정 컴퓨터마다 `/api/hello` 를 불러 thuminal 이 도는지 보고 목록([`TailnetHost`])으로 만든다. 앱이 이것을 등록한다.

use std::collections::HashMap;
use std::future::Future;
use std::net::IpAddr;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Deserialize;
use thuminal_protocol::{TailnetHost, TailnetHostState};
use tracing::{debug, info, warn};

use crate::remote::{CLIENT_HEADER, DEFAULT_PORT};
use crate::server::Server;

/// 이만큼 지난 목록은 신원 확인 전에 다시 읽는다
const FRESH: Duration = Duration::from_secs(60);
/// 다시 읽지 못하면 이만큼까지는 지난 목록을 쓴다
const KEEP: Duration = Duration::from_secs(5 * 60);
/// 모르는 주소가 와도 이보다 자주 읽지는 않는다
const RETRY: Duration = Duration::from_secs(1);
/// thuminal 이 도는 것을 본 컴퓨터를 다시 물어보는 간격
const RECHECK: Duration = Duration::from_secs(60);
/// 목록을 다시 만드는 간격
const POLL: Duration = Duration::from_secs(15);
const PROBE_TIMEOUT: Duration = Duration::from_secs(4);
const CLI_TIMEOUT: Duration = Duration::from_secs(5);

/// tailnet 의 기기 하나
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    /// Tailscale 이 준 바뀌지 않는 기기 id
    pub id: String,
    pub name: String,
    /// MagicDNS 이름 (`thuthi-server.tail1234.ts.net`, 끝 점 없이). 없으면 빈 글
    pub dns: String,
    /// `linux` · `macos` · `windows` · `android` · `ios` (소문자)
    pub os: String,
    pub ips: Vec<IpAddr>,
    pub user: i64,
    pub tagged: bool,
    pub online: bool,
    /// thuminal 원격 접속을 물어볼 포트
    pub port: u16,
}

impl Node {
    fn is_computer(&self) -> bool {
        matches!(self.os.as_str(), "linux" | "macos" | "windows")
    }

    /// 물어볼 주소. IPv4 가 있으면 그것 (화면에 짧게 보인다)
    fn address(&self) -> Option<String> {
        let ip = self.ips.iter().find(|ip| ip.is_ipv4()).or(self.ips.first())?;
        Some(std::net::SocketAddr::new(*ip, self.port).to_string())
    }
}

/// 한때의 tailnet: 나와 다른 기기들
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub me: Node,
    pub peers: Vec<Node>,
}

impl Snapshot {
    /// 같은 계정의 다른 기기들. 내 기기가 태그 기기면 계정이 없으므로 아무도 없다
    pub fn mine(&self) -> impl Iterator<Item = &Node> {
        self.peers.iter().filter(|p| !self.me.tagged && !p.tagged && p.user == self.me.user)
    }

    fn find(&self, ip: &IpAddr) -> Option<&Node> {
        self.mine().find(|p| p.ips.contains(ip))
    }
}

pub type ReadFuture<'a> = Pin<Box<dyn Future<Output = Result<Snapshot, String>> + Send + 'a>>;

/// tailnet 을 읽는 길. 데몬은 이것으로만 Tailscale 을 안다
pub trait Tailnet: Send + Sync + 'static {
    fn read(&self) -> ReadFuture<'_>;
}

// ---- tailscale CLI 어댑터 ----

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawStatus {
    #[serde(default)]
    backend_state: String,
    #[serde(rename = "Self")]
    me: Option<RawNode>,
    #[serde(default)]
    peer: Option<HashMap<String, RawNode>>,
}

#[derive(Deserialize)]
struct RawNode {
    #[serde(rename = "ID", default)]
    id: String,
    #[serde(rename = "HostName", default)]
    host_name: String,
    #[serde(rename = "DNSName", default)]
    dns_name: String,
    #[serde(rename = "OS", default)]
    os: String,
    #[serde(rename = "UserID", default)]
    user: i64,
    #[serde(rename = "TailscaleIPs", default)]
    ips: Option<Vec<IpAddr>>,
    #[serde(rename = "Tags", default)]
    tags: Option<Vec<String>>,
    #[serde(rename = "Online", default)]
    online: bool,
    /// 나에게 기기를 공유받은 사람의 기기
    #[serde(rename = "ShareeNode", default)]
    sharee: bool,
}

impl From<RawNode> for Node {
    fn from(r: RawNode) -> Self {
        let dns = r.dns_name.trim_end_matches('.').to_string();
        let name = if r.host_name.is_empty() { dns.split('.').next().unwrap_or_default().to_string() } else { r.host_name };
        Self {
            id: r.id,
            name,
            dns,
            os: r.os.to_ascii_lowercase(),
            ips: r.ips.unwrap_or_default(),
            user: r.user,
            tagged: r.tags.is_some_and(|t| !t.is_empty()),
            online: r.online,
            port: DEFAULT_PORT,
        }
    }
}

fn parse_status(json: &[u8]) -> Result<Snapshot, String> {
    let raw: RawStatus = serde_json::from_slice(json).map_err(|e| format!("Tailscale 상태를 읽지 못했어요: {e}"))?;
    if raw.backend_state != "Running" {
        return Err("Tailscale이 꺼져 있거나 로그인하지 않았어요".into());
    }
    let me: Node = raw.me.ok_or("Tailscale 상태에 이 컴퓨터가 없어요")?.into();
    if me.user == 0 {
        return Err("Tailscale 계정을 알 수 없어요".into());
    }
    let mut peers: Vec<Node> = raw.peer.unwrap_or_default().into_values().filter(|p| !p.sharee && !p.id.is_empty()).map(Node::from).collect();
    peers.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(Snapshot { me, peers })
}

/// `tailscale status --json` 을 돌려 읽는다
pub struct TailscaleCli;

impl TailscaleCli {
    /// CLI 가 있을 만한 곳. 앱이 띄운 데몬은 `PATH` 가 짧아 설치 자리를 직접 본다
    fn candidates() -> Vec<PathBuf> {
        let mut out = Vec::new();
        if cfg!(windows) {
            let base = std::env::var_os("ProgramFiles").map_or_else(|| PathBuf::from(r"C:\Program Files"), PathBuf::from);
            out.push(base.join("Tailscale").join("tailscale.exe"));
        } else {
            for p in ["/usr/bin/tailscale", "/usr/local/bin/tailscale", "/opt/homebrew/bin/tailscale"] {
                out.push(PathBuf::from(p));
            }
            // App Store 판은 다른 판과 함께 깔리면 `.localized` 폴더에 들어간다
            for app in ["/Applications/Tailscale.app", "/Applications/Tailscale.localized/Tailscale.app"] {
                out.push(PathBuf::from(app).join("Contents/MacOS/Tailscale"));
            }
        }
        out.retain(|p| p.is_file());
        out.push(PathBuf::from("tailscale"));
        out
    }

    async fn run(bin: &PathBuf) -> std::io::Result<std::process::Output> {
        let mut cmd = tokio::process::Command::new(bin);
        // macOS 앱 안의 실행 파일은 이것이 있어야 창 대신 CLI 로 돈다
        cmd.args(["status", "--json"]).env("TAILSCALE_BE_CLI", "1").stdin(std::process::Stdio::null()).kill_on_drop(true);
        // 콘솔 창 없이 (CREATE_NO_WINDOW)
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        tokio::time::timeout(CLI_TIMEOUT, cmd.output()).await.unwrap_or_else(|_| Err(std::io::ErrorKind::TimedOut.into()))
    }
}

impl Tailnet for TailscaleCli {
    fn read(&self) -> ReadFuture<'_> {
        Box::pin(async {
            let mut last = String::from("이 컴퓨터에서 Tailscale을 찾지 못했어요");
            for bin in Self::candidates() {
                match Self::run(&bin).await {
                    // 로그인 전이면 종료 코드가 0 이 아니어도 상태 JSON 은 나온다
                    Ok(out) if !out.stdout.is_empty() => return parse_status(&out.stdout),
                    Ok(out) => last = format!("Tailscale 상태를 읽지 못했어요: {}", String::from_utf8_lossy(&out.stderr).trim()),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => last = format!("Tailscale 상태를 읽지 못했어요: {e}"),
                }
            }
            Err(last)
        })
    }
}

// ---- 신원 확인과 목록 ----

#[derive(Default)]
struct Cache {
    snapshot: Option<Arc<Snapshot>>,
    read_at: Option<Instant>,
    tried_at: Option<Instant>,
    error: Option<String>,
}

/// `/api/hello` 의 답
#[derive(Debug, Default, Deserialize)]
struct Hello {
    #[serde(default)]
    app: String,
    #[serde(default)]
    device: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    protocol: Option<(u32, u32)>,
}

struct Seen {
    host: TailnetHost,
    checked_at: Instant,
}

/// 지난번 읽은 tailnet 과 거기서 찾은 thuminal 컴퓨터들
pub struct Directory {
    source: Option<Arc<dyn Tailnet>>,
    cache: Mutex<Cache>,
    /// 한 번에 하나만 읽는다 (여러 연결이 한꺼번에 와도 CLI 는 한 번)
    gate: tokio::sync::Mutex<()>,
    seen: Mutex<HashMap<String, Seen>>,
    /// 목록은 한 번에 하나만 만든다
    polling: tokio::sync::Mutex<()>,
    http: OnceLock<reqwest::Client>,
}

impl Directory {
    pub fn new(source: Option<Arc<dyn Tailnet>>) -> Self {
        Self { source, cache: Default::default(), gate: Default::default(), seen: Default::default(), polling: Default::default(), http: OnceLock::new() }
    }

    /// 마지막으로 읽지 못한 까닭 (잘 읽었으면 None)
    pub fn error(&self) -> Option<String> {
        self.cache.lock().unwrap().error.clone()
    }

    /// 아직 쓸 수 있는 마지막 tailnet
    pub fn snapshot(&self) -> Option<Arc<Snapshot>> {
        let c = self.cache.lock().unwrap();
        c.snapshot.clone().filter(|_| c.read_at.is_some_and(|t| t.elapsed() < KEEP))
    }

    /// 마지막으로 읽어 본 지 `older_than` 이 지났으면 다시 읽는다
    async fn refresh(&self, older_than: Duration) {
        let Some(source) = &self.source else { return };
        let recent = || self.cache.lock().unwrap().tried_at.is_some_and(|t| t.elapsed() < older_than);
        if recent() {
            return;
        }
        let _one = self.gate.lock().await;
        // 기다리는 동안 다른 쪽이 읽었을 수 있다
        if recent() {
            return;
        }
        let got = source.read().await;
        let mut c = self.cache.lock().unwrap();
        c.tried_at = Some(Instant::now());
        match got {
            Ok(s) => {
                c.snapshot = Some(Arc::new(s));
                c.read_at = c.tried_at;
                c.error = None;
            }
            Err(e) => {
                if c.error.as_deref() != Some(&e) {
                    warn!(event = "tailnet_read_failed", error = %e);
                }
                c.error = Some(e);
            }
        }
    }

    /// 이 주소가 같은 계정의 다른 기기면 그 기기. 모르는 주소면 방금 들어온 기기일 수 있어 한 번 다시 읽어 본다
    pub async fn identify(&self, ip: IpAddr) -> Option<Node> {
        let ip = ip.to_canonical();
        self.refresh(FRESH).await;
        if let Some(n) = self.snapshot().and_then(|s| s.find(&ip).cloned()) {
            return Some(n);
        }
        self.refresh(RETRY).await;
        self.snapshot().and_then(|s| s.find(&ip).cloned())
    }

    /// 이 컴퓨터를 부르는 이름인지 (MagicDNS 이름 전체나 첫 마디)
    pub fn is_my_name(&self, host: &str) -> bool {
        let host = host.trim_end_matches('.');
        self.snapshot().is_some_and(|s| {
            let dns = &s.me.dns;
            !dns.is_empty() && (dns.eq_ignore_ascii_case(host) || dns.split('.').next().is_some_and(|n| n.eq_ignore_ascii_case(host)))
        })
    }

    /// 찾은 컴퓨터들 (이름 차례)
    pub fn hosts(&self) -> Vec<TailnetHost> {
        let mut v: Vec<TailnetHost> = self.seen.lock().unwrap().values().map(|s| s.host.clone()).collect();
        v.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.node.cmp(&b.node)));
        v
    }

    fn client(&self) -> &reqwest::Client {
        self.http.get_or_init(|| {
            // reqwest 는 rustls 암호 구현을 고르지 않고 받는다 (push.rs 와 같다). 상대는 tailnet 안이라 프록시를 거치지 않는다
            let _ = rustls::crypto::ring::default_provider().install_default();
            reqwest::Client::builder().timeout(PROBE_TIMEOUT).no_proxy().build().unwrap_or_default()
        })
    }

    /// tailnet 을 다시 읽고 컴퓨터마다 thuminal 이 도는지 물어본다. 목록이 바뀌었으면 true.
    /// `force` 면 방금 물어본 컴퓨터도 다시 묻는다
    async fn poll(&self, force: bool) -> bool {
        if self.source.is_none() {
            return false;
        }
        let _one = self.polling.lock().await;
        self.refresh(if force { RETRY } else { POLL / 2 }).await;
        // 읽지 못했으면 지난 목록을 그대로 둔다
        let Some(snapshot) = self.snapshot() else { return false };
        let before = self.hosts();
        let nodes: Vec<Node> = snapshot.mine().filter(|n| n.is_computer()).cloned().collect();
        let probes = nodes.iter().map(|n| async move {
            let old = {
                let seen = self.seen.lock().unwrap();
                seen.get(&n.id).map(|s| (s.host.clone(), s.checked_at))
            };
            let address = n.address()?;
            let known = old.as_ref().map(|(h, _)| h.clone());
            // 이름 · 버전은 꺼져 있거나 답이 없어도 마지막으로 본 것을 보인다
            let mut host = TailnetHost {
                node: n.id.clone(),
                name: known.as_ref().map_or_else(|| n.name.clone(), |h| h.name.clone()),
                address,
                os: n.os.clone(),
                state: TailnetHostState::Offline,
                device: known.as_ref().map(|h| h.device.clone()).unwrap_or_default(),
                version: known.as_ref().and_then(|h| h.version.clone()),
                protocol: known.as_ref().and_then(|h| h.protocol),
            };
            if !n.online {
                return Some(Seen { host, checked_at: Instant::now() });
            }
            if let Some((h, at)) = old
                && !force
                && h.state == TailnetHostState::Ready
                && h.address == host.address
                && at.elapsed() < RECHECK
            {
                return Some(Seen { host: h, checked_at: at });
            }
            self.probe(&mut host).await;
            Some(Seen { host, checked_at: Instant::now() })
        });
        let found = futures_util::future::join_all(probes).await;
        *self.seen.lock().unwrap() = found.into_iter().flatten().map(|s| (s.host.node.clone(), s)).collect();
        let after = self.hosts();
        if after != before {
            info!(event = "tailnet_hosts", total = after.len(), ready = after.iter().filter(|h| h.state == TailnetHostState::Ready).count());
        }
        after != before
    }

    async fn probe(&self, host: &mut TailnetHost) {
        let base = format!("http://{}", host.address);
        let res = match self.client().get(format!("{base}/api/hello")).header(CLIENT_HEADER, "daemon").send().await {
            Ok(r) => r,
            Err(e) => {
                debug!(event = "tailnet_probe_failed", address = %host.address, error = %e);
                host.state = TailnetHostState::Silent;
                return;
            }
        };
        let status = res.status();
        let hello: Hello = res.json().await.unwrap_or_default();
        if hello.app == "thuminal" {
            host.state = if status.is_success() { TailnetHostState::Ready } else { TailnetHostState::Denied };
            if status.is_success() {
                if !hello.name.is_empty() {
                    host.name = hello.name;
                }
                host.device = hello.device;
                host.version = Some(hello.version).filter(|v| !v.is_empty());
                host.protocol = hello.protocol;
            }
            return;
        }
        // 부 버전 27 전의 데몬은 /api/hello 를 모른다 (웹 화면 파일이나 404 로 답한다). 토큰 확인 주소로 thuminal 인지 본다
        let old = self.client().get(format!("{base}/api/check")).send().await.is_ok_and(|r| r.status() == reqwest::StatusCode::UNAUTHORIZED);
        host.state = if old { TailnetHostState::Outdated } else { TailnetHostState::Silent };
    }
}

/// 같은 계정 컴퓨터 목록을 [`POLL`] 마다 다시 만들고, 바뀌면 화면에 알린다
pub async fn watch(server: Arc<Server>) {
    let mut tick = tokio::time::interval(POLL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        poll(&server, false).await;
    }
}

pub(crate) async fn poll(server: &Server, force: bool) {
    if server.remote.tailnet.poll(force).await {
        let _ = server.manager.events.send(thuminal_protocol::Event::TailnetHostsChanged);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATUS: &str = r#"{
        "BackendState": "Running",
        "Self": {"ID":"n1","HostName":"server","DNSName":"server.tail1.ts.net.","OS":"linux","UserID":7,"TailscaleIPs":["100.64.0.1","fd7a:115c:a1e0::1"],"Online":true},
        "Peer": {
            "k2": {"ID":"n2","HostName":"내 맥","DNSName":"mac.tail1.ts.net.","OS":"macOS","UserID":7,"TailscaleIPs":["100.64.0.2","fd7a:115c:a1e0::2"],"Online":true},
            "k3": {"ID":"n3","HostName":"남의 맥","DNSName":"other.tail2.ts.net.","OS":"macOS","UserID":8,"TailscaleIPs":["100.64.0.3"],"Online":true},
            "k4": {"ID":"n4","HostName":"ci","DNSName":"ci.tail1.ts.net.","OS":"linux","UserID":7,"Tags":["tag:ci"],"TailscaleIPs":["100.64.0.4"],"Online":true},
            "k5": {"ID":"n5","HostName":"","DNSName":"phone.tail1.ts.net.","OS":"android","UserID":7,"TailscaleIPs":["100.64.0.5"],"Online":false},
            "k6": {"ID":"n6","HostName":"공유받은 사람","OS":"windows","UserID":7,"ShareeNode":true,"TailscaleIPs":["100.64.0.6"],"Online":true}
        }
    }"#;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn same_account_only() {
        let s = parse_status(STATUS.as_bytes()).unwrap();
        assert_eq!(s.me.dns, "server.tail1.ts.net");
        let mine: Vec<&str> = s.mine().map(|n| n.id.as_str()).collect();
        assert_eq!(mine, ["n2", "n5"], "다른 계정 · 태그 기기 · 공유받은 사람의 기기는 뺀다");
        assert_eq!(s.find(&ip("fd7a:115c:a1e0::2")).unwrap().name, "내 맥");
        assert!(s.find(&ip("100.64.0.3")).is_none());
        assert!(s.find(&ip("100.64.0.4")).is_none());
        // 나 자신의 주소는 "다른 기기"가 아니다 (이 컴퓨터의 다른 사용자가 이 주소로 붙을 수 있다)
        assert!(s.find(&ip("100.64.0.1")).is_none());
        assert_eq!(s.peers.iter().find(|p| p.id == "n5").unwrap().name, "phone");
        assert_eq!(s.mine().filter(|n| n.is_computer()).count(), 1, "폰은 컴퓨터 목록에 넣지 않는다");
        assert_eq!(s.peers[0].address().unwrap(), "100.64.0.2:6780");
    }

    #[test]
    fn tagged_self_has_no_account() {
        let s = parse_status(STATUS.replacen(r#""UserID":7,"#, r#""UserID":7,"Tags":["tag:server"],"#, 1).as_bytes()).unwrap();
        assert!(s.me.tagged);
        assert_eq!(s.mine().count(), 0);
    }

    #[test]
    fn not_running_is_an_error() {
        assert!(parse_status(br#"{"BackendState":"NeedsLogin","Self":{"ID":"n1","UserID":0}}"#).is_err());
        assert!(parse_status(br#"{"BackendState":"Running","Self":{"ID":"n1","UserID":0}}"#).is_err());
        assert!(parse_status(b"not json").is_err());
        assert_eq!(parse_status(br#"{"BackendState":"Running","Self":{"ID":"n1","UserID":3},"Peer":null}"#).unwrap().peers.len(), 0);
    }

    struct Fake(Mutex<Vec<Result<Snapshot, String>>>);

    impl Tailnet for Fake {
        fn read(&self) -> ReadFuture<'_> {
            let mut v = self.0.lock().unwrap();
            let r = if v.len() > 1 { v.remove(0) } else { v[0].clone() };
            Box::pin(async move { r })
        }
    }

    #[tokio::test]
    async fn unknown_address_rereads_and_failure_denies() {
        let full = parse_status(STATUS.as_bytes()).unwrap();
        let empty = Snapshot { peers: Vec::new(), ..full.clone() };
        let d = Directory::new(Some(Arc::new(Fake(Mutex::new(vec![Ok(empty), Ok(full)])))));
        d.refresh(FRESH).await;
        assert!(d.snapshot().unwrap().find(&ip("100.64.0.2")).is_none());
        tokio::time::sleep(RETRY).await;
        assert_eq!(d.identify(ip("100.64.0.2")).await.unwrap().id, "n2", "모르는 주소면 다시 읽는다");
        assert_eq!(d.identify(ip("::ffff:100.64.0.2")).await.unwrap().id, "n2");
        assert!(d.is_my_name("server") && d.is_my_name("Server.tail1.ts.net.") && !d.is_my_name("evil.example"));

        let d = Directory::new(Some(Arc::new(Fake(Mutex::new(vec![Err("꺼짐".into())])))));
        assert!(d.identify(ip("100.64.0.2")).await.is_none(), "읽지 못하면 거절한다");
        assert_eq!(d.error().as_deref(), Some("꺼짐"));
        assert!(Directory::new(None).identify(ip("100.64.0.2")).await.is_none());
    }
}
