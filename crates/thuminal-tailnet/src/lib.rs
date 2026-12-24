//! tailnet 의 기기 목록 · 주소 · 계정 읽기. `tailscale status --json` 하나로 모두 안다.
//!
//! 데몬은 이것으로 상대가 같은 계정인지 보고, 원격 제어 창은 직접 연결인지 중계인지 본다.

use std::collections::HashMap;
use std::future::Future;
use std::net::IpAddr;
use std::path::PathBuf;
use std::pin::Pin;
use std::time::Duration;

use serde::Deserialize;

/// 원격 접속 기본 포트. 테스트판은 설치본과 겹치지 않게 따로 쓰고, 테스트판끼리만 서로 찾는다
pub const DEFAULT_PORT: u16 = if option_env!("THUMINAL_EDITION").is_some() { 6790 } else { 6780 };
const CLI_TIMEOUT: Duration = Duration::from_secs(5);

/// Tailscale 이 나눠 준 주소인가
pub fn is_tailnet(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            o[0] == 100 && (o[1] & 0xc0) == 64
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0
        }
    }
}

/// 그 기기까지 가는 길
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Path {
    /// 요즘 주고받은 것이 없다
    #[default]
    Unknown,
    Direct,
    /// 직접 닿지 못해 Tailscale 중계 서버를 거친다. 그 서버의 지역 코드 (`tok`)
    Relay(String),
}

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
    pub path: Path,
    /// thuminal 원격 접속을 물어볼 포트
    pub port: u16,
}

impl Node {
    pub fn is_computer(&self) -> bool {
        matches!(self.os.as_str(), "linux" | "macos" | "windows")
    }

    /// 물어볼 주소. IPv4 가 있으면 그것 (화면에 짧게 보인다)
    pub fn address(&self) -> Option<String> {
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

    pub fn find(&self, ip: &IpAddr) -> Option<&Node> {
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
    #[serde(rename = "Active", default)]
    active: bool,
    /// 직접 닿은 주소. 중계를 거치면 비어 있다
    #[serde(rename = "CurAddr", default)]
    address: String,
    #[serde(rename = "Relay", default)]
    relay: String,
    #[serde(rename = "PeerRelay", default)]
    peer_relay: String,
    /// 나에게 기기를 공유받은 사람의 기기
    #[serde(rename = "ShareeNode", default)]
    sharee: bool,
}

impl From<RawNode> for Node {
    fn from(r: RawNode) -> Self {
        let dns = r.dns_name.trim_end_matches('.').to_string();
        let name = if r.host_name.is_empty() { dns.split('.').next().unwrap_or_default().to_string() } else { r.host_name };
        let path = match (r.active, r.address.is_empty()) {
            (true, false) => Path::Direct,
            // 다른 내 기기를 거치는 것(peer relay)도 직접은 아니다
            (true, true) if !(r.peer_relay.is_empty() && r.relay.is_empty()) => Path::Relay(r.relay),
            _ => Path::Unknown,
        };
        Self {
            id: r.id,
            name,
            dns,
            os: r.os.to_ascii_lowercase(),
            ips: r.ips.unwrap_or_default(),
            user: r.user,
            tagged: r.tags.is_some_and(|t| !t.is_empty()),
            online: r.online,
            path,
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

const STATUS_ARGS: &[&str] = &["status", "--json"];

/// 이 실행 파일만 부른다. 권한 있는 도우미가 쓴다. `PATH` · `ProgramFiles` 같은 환경 변수는 사용자가 바꿀 수 있어 보지 않는다
pub struct TailscaleAt(pub PathBuf);

impl TailscaleAt {
    pub async fn status(&self) -> Result<Snapshot, String> {
        parse_status(&self.run(STATUS_ARGS).await?)
    }

    /// 로그인한 제어 서버의 주소. `status` 에는 없어서 `debug prefs` 를 읽는다. 모양이 바뀌어 읽지 못하면 오류다
    pub async fn control(&self) -> Result<String, String> {
        parse_control(&self.run(&["debug", "prefs"]).await?)
    }

    async fn run(&self, args: &[&str]) -> Result<Vec<u8>, String> {
        match TailscaleCli::run(&self.0, args).await {
            Ok(out) if !out.stdout.is_empty() => Ok(out.stdout),
            Ok(out) => Err(format!("Tailscale 상태를 읽지 못했어요: {}", String::from_utf8_lossy(&out.stderr).trim())),
            Err(e) => Err(format!("Tailscale 상태를 읽지 못했어요: {e}")),
        }
    }
}

fn parse_control(json: &[u8]) -> Result<String, String> {
    #[derive(Deserialize)]
    struct Prefs {
        #[serde(rename = "ControlURL")]
        control: String,
    }
    serde_json::from_slice::<Prefs>(json).map(|p| p.control).map_err(|e| format!("Tailscale 설정을 읽지 못했어요: {e}"))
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

    async fn run(bin: &PathBuf, args: &[&str]) -> std::io::Result<std::process::Output> {
        let mut cmd = tokio::process::Command::new(bin);
        // macOS 앱 안의 실행 파일은 이것이 있어야 창 대신 CLI 로 돈다
        cmd.args(args).env("TAILSCALE_BE_CLI", "1").stdin(std::process::Stdio::null()).kill_on_drop(true);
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
                match Self::run(&bin, STATUS_ARGS).await {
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

#[cfg(test)]
mod tests {
    use super::*;

    const STATUS: &str = r#"{
        "BackendState": "Running",
        "Self": {"ID":"n1","HostName":"server","DNSName":"server.tail1.ts.net.","OS":"linux","UserID":7,"TailscaleIPs":["100.64.0.1","fd7a:115c:a1e0::1"],"Online":true},
        "Peer": {
            "k2": {"ID":"n2","HostName":"내 맥","DNSName":"mac.tail1.ts.net.","OS":"macOS","UserID":7,"TailscaleIPs":["100.64.0.2","fd7a:115c:a1e0::2"],"Online":true,"Active":true,"CurAddr":"192.168.0.9:41641","Relay":"tok"},
            "k3": {"ID":"n3","HostName":"남의 맥","DNSName":"other.tail2.ts.net.","OS":"macOS","UserID":8,"TailscaleIPs":["100.64.0.3"],"Online":true,"Active":true,"CurAddr":"","Relay":"tok"},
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
    fn tells_direct_from_relayed() {
        let s = parse_status(STATUS.as_bytes()).unwrap();
        let path = |id: &str| s.peers.iter().find(|p| p.id == id).unwrap().path.clone();
        assert_eq!((path("n2"), path("n3"), path("n5")), (Path::Direct, Path::Relay("tok".into()), Path::Unknown));
    }

    #[test]
    fn reads_the_control_server() {
        assert_eq!(parse_control(br#"{"ControlURL":"https://controlplane.tailscale.com","WantRunning":true}"#).unwrap(), "https://controlplane.tailscale.com");
        assert!(parse_control(br#"{"WantRunning":true}"#).is_err(), "모르면 모른다고 한다");
        assert!(parse_control(b"").is_err());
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
}
