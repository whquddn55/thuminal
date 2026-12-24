//! 같은 Tailscale 계정의 컴퓨터를 찾고, 원격 접속으로 온 상대가 그 계정의 기기인지 확인한다.
//!
//! 기기 목록 · 주소 · 계정은 모두 `tailscale status --json` 하나로 안다 (`thuminal-tailnet` 의 [`Tailnet`], 어댑터는 [`TailscaleCli`]).
//! Tailscale(WireGuard)이 주소마다 기기 키를 확인하므로, 연결의 상대 주소가 곧 기기 신원이다.
//!
//! - 같은 계정 = 내 `UserID` 와 같고 태그가 없는 다른 기기. 공유받은 기기 · 다른 사용자 기기 · 태그 기기는 아니다.
//! - 상태를 읽지 못하면 모르는 상대로 친다 (잠깐 못 읽은 것은 [`KEEP`] 까지 지난 목록을 쓴다).
//! - 같은 계정 컴퓨터마다 `/api/hello` 를 불러 thuminal 이 도는지 보고 목록([`TailnetHost`])으로 만든다. 앱이 이것을 등록한다.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Deserialize;
use thuminal_protocol::{TailnetHost, TailnetHostState, WAKE_PROTOCOL_MINOR};
pub use thuminal_tailnet::{Node, Path, ReadFuture, Snapshot, TailscaleCli, Tailnet};
use tracing::{debug, info, warn};

use crate::remote::CLIENT_HEADER;
use crate::server::Server;
use crate::wake::{self, Book, Card, Mac};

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
    #[serde(default)]
    cards: Vec<Card>,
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
    /// 잠든 뒤에 깨울 수 있게 적어 둔 랜카드들
    book: Book,
    http: OnceLock<reqwest::Client>,
}

impl Directory {
    pub fn new(source: Option<Arc<dyn Tailnet>>, book: Book) -> Self {
        Self { source, cache: Default::default(), gate: Default::default(), seen: Default::default(), polling: Default::default(), book, http: OnceLock::new() }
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
                wakeable: !self.book.get(&n.id).is_empty(),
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

    /// 잠든 컴퓨터를 깨우는 신호를 이 컴퓨터와 켜져 있는 다른 컴퓨터들이 함께 보낸다.
    /// 그 컴퓨터와 같은 네트워크로 보이는 곳에서 신호를 보낸 컴퓨터 이름들을 돌려준다 (`me` 는 이 컴퓨터 이름)
    pub async fn wake(&self, node: &str, me: String) -> Result<Vec<String>, String> {
        let target = self.book.get(node);
        let macs: Vec<Mac> = target.iter().filter_map(|c| wake::parse(&c.mac)).collect();
        if macs.is_empty() {
            return Err("그 컴퓨터의 랜카드 주소를 아직 몰라요. 두 컴퓨터의 thuminal을 업데이트하고 함께 켜 두면 다음부터 깨울 수 있어요".into());
        }
        let near = |cards: &[Card]| cards.iter().any(|c| target.iter().any(|t| t.near(c)));
        let helpers: Vec<TailnetHost> = self
            .hosts()
            .into_iter()
            .filter(|h| h.node != node && h.state == TailnetHostState::Ready && h.protocol.is_some_and(|(_, minor)| minor >= WAKE_PROTOCOL_MINOR))
            .collect();
        let mine = async {
            let cards = wake::send(&macs).await;
            near(&cards).then_some(me)
        };
        let body = serde_json::json!({ "macs": target.iter().map(|c| &c.mac).collect::<Vec<_>>() });
        let others = futures_util::future::join_all(helpers.into_iter().map(|h| {
            let (body, near) = (&body, &near);
            async move {
                let sent = self.client().post(format!("http://{}/api/wake", h.address)).header(CLIENT_HEADER, "daemon").timeout(WAKE_TIMEOUT).json(body).send().await;
                match sent.and_then(|r| r.error_for_status()) {
                    Ok(_) => near(&self.book.get(&h.node)).then_some(h.name),
                    Err(e) => {
                        warn!(event = "wake_ask_failed", address = %h.address, error = %e);
                        None
                    }
                }
            }
        }));
        let (mine, others) = tokio::join!(mine, others);
        Ok(mine.into_iter().chain(others.into_iter().flatten()).collect())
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
                self.book.learn(&host.node, hello.cards);
                host.wakeable = !self.book.get(&host.node).is_empty();
            }
            return;
        }
        // 부 버전 27 전의 데몬은 /api/hello 를 모른다 (웹 화면 파일이나 404 로 답한다). 토큰 확인 주소로 thuminal 인지 본다
        let old = self.client().get(format!("{base}/api/check")).send().await.is_ok_and(|r| r.status() == reqwest::StatusCode::UNAUTHORIZED);
        host.state = if old { TailnetHostState::Outdated } else { TailnetHostState::Silent };
    }
}

/// 깨우는 신호는 1초 안에 나간다. 이보다 늦으면 그 컴퓨터는 기다리지 않는다
const WAKE_TIMEOUT: Duration = Duration::from_secs(3);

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

    struct Fake(Mutex<Vec<Result<Snapshot, String>>>);

    impl Tailnet for Fake {
        fn read(&self) -> ReadFuture<'_> {
            let mut v = self.0.lock().unwrap();
            let r = if v.len() > 1 { v.remove(0) } else { v[0].clone() };
            Box::pin(async move { r })
        }
    }

    fn book() -> Book {
        Book::load(std::path::Path::new("/없는 폴더"))
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn node(id: &str, name: &str, address: &str) -> Node {
        Node {
            id: id.into(),
            name: name.into(),
            dns: format!("{name}.tail1.ts.net"),
            os: "linux".into(),
            ips: vec![ip(address)],
            user: 7,
            tagged: false,
            online: true,
            path: Path::Unknown,
            port: crate::remote::DEFAULT_PORT,
        }
    }

    #[tokio::test]
    async fn unknown_address_rereads_and_failure_denies() {
        let full = Snapshot { me: node("n1", "server", "100.64.0.1"), peers: vec![node("n2", "mac", "100.64.0.2")] };
        let empty = Snapshot { peers: Vec::new(), ..full.clone() };
        let d = Directory::new(Some(Arc::new(Fake(Mutex::new(vec![Ok(empty), Ok(full)])))), book());
        d.refresh(FRESH).await;
        assert!(d.snapshot().unwrap().find(&ip("100.64.0.2")).is_none());
        tokio::time::sleep(RETRY).await;
        assert_eq!(d.identify(ip("100.64.0.2")).await.unwrap().id, "n2", "모르는 주소면 다시 읽는다");
        assert_eq!(d.identify(ip("::ffff:100.64.0.2")).await.unwrap().id, "n2");
        assert!(d.is_my_name("server") && d.is_my_name("Server.tail1.ts.net.") && !d.is_my_name("evil.example"));

        let d = Directory::new(Some(Arc::new(Fake(Mutex::new(vec![Err("꺼짐".into())])))), book());
        assert!(d.identify(ip("100.64.0.2")).await.is_none(), "읽지 못하면 거절한다");
        assert_eq!(d.error().as_deref(), Some("꺼짐"));
        assert!(Directory::new(None, book()).identify(ip("100.64.0.2")).await.is_none());
    }
}
