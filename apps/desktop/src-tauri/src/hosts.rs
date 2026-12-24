//! 원격 호스트(다른 컴퓨터의 thuminal 데몬) 목록.
//!
//! 같은 Tailscale 계정에서 thuminal 이 도는 컴퓨터는 로컬 데몬이 찾아 주고(`TailnetHosts`) 앱이 저절로 넣는다 ([`Registry::merge`]).
//! 찾지 못하는 컴퓨터는 주소(`http://100.x.y.z:6780`)로 넣는다. 데이터 폴더의 `hosts.json`(0600, 평문 JSON)에 id·이름·주소와
//! 옛 토큰을 남긴다. 호스트마다 [`Link`] 하나가 붙어 있고, 끊기면 스스로 다시 붙는다.
//!
//! 호스트 id 는 화면의 읽은 때 · 최근 목록이 열쇠로 쓴다. 이미 등록한 컴퓨터를 다시 찾으면 id 를 그대로 둔다.
//! 지운 컴퓨터는 [`Ignored`] 에 남겨 저절로 다시 들어오지 않게 한다.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thuminal_client::link::{LinkState, LinkStatus};
use thuminal_protocol::{TailnetHost, TailnetHostState};

/// `hosts.json` 에 남기는 호스트 하나
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostRecord {
    pub id: String,
    pub name: String,
    /// `http://100.x.y.z:6780` (끝 / 없이)
    pub base: String,
    /// 예전에 등록할 때 받은 접속 토큰 (deprecated). 비어 있으면 토큰 없이 붙는다 (같은 Tailscale 계정)
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub added_at: u64,
    /// Tailscale 기기 id. 주소가 바뀌어도 같은 컴퓨터인지 이것으로 안다. 아직 찾은 적이 없으면 비어 있다
    #[serde(default)]
    pub node: String,
    /// 저절로 등록했다
    #[serde(default)]
    pub auto: bool,
}

/// 사용자가 지운 컴퓨터. 저절로 다시 넣지 않는다
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ignored {
    #[serde(default)]
    pub node: String,
    pub base: String,
}

impl Ignored {
    pub fn of(r: &HostRecord) -> Self {
        Self { node: r.node.clone(), base: r.base.clone() }
    }
}

/// `hosts.json` 에 남기는 것 전부
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Registry {
    #[serde(default)]
    pub hosts: Vec<HostRecord>,
    #[serde(default)]
    pub ignored: Vec<Ignored>,
    /// 자동 등록을 껐다
    #[serde(default)]
    pub auto_off: bool,
}

impl Registry {
    /// 찾은 컴퓨터들을 목록에 맞춘다. 새로 넣었거나 주소가 바뀌어 (다시) 붙어야 할 id 와, 남길 것이 바뀌었는지를 돌려준다
    pub fn merge(&mut self, found: &[TailnetHost], now: u64) -> (Vec<String>, bool) {
        let (mut connect, mut changed) = (Vec::new(), false);
        for f in found {
            let base = format!("http://{}", f.address);
            let at = self.hosts.iter().position(|h| h.node == f.node).or_else(|| self.hosts.iter().position(|h| h.node.is_empty() && h.base == base));
            match at {
                Some(i) => {
                    let h = &mut self.hosts[i];
                    if h.node != f.node {
                        h.node = f.node.clone();
                        changed = true;
                    }
                    // Tailscale 주소가 바뀌었다. 거기서 thuminal 을 확인했을 때만 옮긴다 (포트를 바꿔 직접 등록했을 수 있다)
                    if h.base != base && f.state == TailnetHostState::Ready {
                        h.base = base;
                        connect.push(h.id.clone());
                        changed = true;
                    }
                }
                None => {
                    let ignored = self.ignored.iter().any(|i| i.node == f.node || i.base == base);
                    // 같은 주소를 다른 기기 id 로 이미 등록했으면(Tailscale 을 다시 깔았다) 둘로 늘리지 않는다
                    if let Some(h) = self.hosts.iter_mut().find(|h| h.base == base) {
                        h.node = f.node.clone();
                        changed = true;
                    } else if f.state == TailnetHostState::Ready && !ignored && !self.auto_off {
                        let id = new_id();
                        self.hosts.push(HostRecord { id: id.clone(), name: f.name.clone(), base, token: String::new(), added_at: now, node: f.node.clone(), auto: true });
                        connect.push(id);
                        changed = true;
                    }
                }
            }
        }
        (connect, changed)
    }
}

pub fn file(home: &Path) -> PathBuf {
    home.join("hosts.json")
}

pub fn load(file: &Path) -> Registry {
    std::fs::read(file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// 토큰이 들어 있으므로 처음부터 0600 으로 만든 임시 파일에 쓰고 바꿔 끼운다 (Windows 는 사용자 폴더 권한을 물려받는다)
pub fn save(file: &Path, registry: &Registry) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let bytes = serde_json::to_vec_pretty(registry).map_err(std::io::Error::other)?;
    let tmp = file.with_extension("json.tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let mut f = opts.open(&tmp)?;
    f.write_all(&bytes)?;
    f.sync_all()?;
    std::fs::rename(&tmp, file)
}

/// 호스트 id: 8자리 16진수
pub fn new_id() -> String {
    let mut b = [0u8; 4];
    if getrandom::fill(&mut b).is_err() {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos() as u32;
        b = t.to_be_bytes();
    }
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// 화면에 보내는 호스트 하나 (토큰은 싣지 않는다). TS 쪽은 `term-core` 의 `RemoteHost`
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostView {
    pub id: String,
    pub name: String,
    pub address: String,
    /// connecting · connected · disconnected · unauthorized · version_mismatch
    pub state: &'static str,
    pub error: Option<String>,
    pub daemon_version: Option<String>,
    /// [주 판, 부 판]
    pub protocol: Option<[u32; 2]>,
    pub warning: Option<String>,
    pub retry_in_ms: Option<u64>,
    /// Tailscale 기기 id (모르면 빈 글). 찾은 컴퓨터와 짝짓는다
    pub node: String,
    /// 저절로 등록했다
    pub auto: bool,
}

pub fn view(r: &HostRecord, s: &LinkStatus) -> HostView {
    HostView {
        id: r.id.clone(),
        name: r.name.clone(),
        address: r.base.strip_prefix("http://").unwrap_or(&r.base).to_string(),
        state: match s.state {
            LinkState::Connecting => "connecting",
            LinkState::Connected => "connected",
            LinkState::Disconnected => "disconnected",
            LinkState::Unauthorized => "unauthorized",
            LinkState::VersionMismatch => "version_mismatch",
        },
        error: s.error.clone(),
        daemon_version: s.daemon_version.clone(),
        protocol: s.protocol.map(|(a, b)| [a, b]),
        warning: s.warning.clone(),
        retry_in_ms: s.retry_in.map(|d| d.as_millis() as u64),
        node: r.node.clone(),
        auto: r.auto,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_with_owner_only_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let f = file(dir.path());
        assert!(load(&f).hosts.is_empty());
        let r = HostRecord { id: new_id(), name: "작업 맥".into(), base: "http://100.64.0.1:6780".into(), token: "abc".into(), added_at: 1, node: String::new(), auto: false };
        let reg = Registry { hosts: vec![r.clone()], ..Default::default() };
        save(&f, &reg).unwrap();
        save(&f, &reg).unwrap();
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&f).unwrap().permissions()) & 0o777, 0o600);
        let back = load(&f).hosts;
        assert_eq!(back.len(), 1);
        assert_eq!((back[0].name.as_str(), back[0].token.as_str()), ("작업 맥", "abc"));
        assert_eq!(r.id.len(), 8);
    }

    fn found(node: &str, address: &str, state: TailnetHostState) -> TailnetHost {
        TailnetHost { node: node.into(), name: format!("{node} 컴퓨터"), address: address.into(), os: "macos".into(), state, device: String::new(), version: None, protocol: None, wakeable: false }
    }

    #[test]
    fn registers_ready_computers_once() {
        let mut r = Registry::default();
        let ready = found("n1", "100.64.0.1:6780", TailnetHostState::Ready);
        let others = [
            found("n2", "100.64.0.2:6780", TailnetHostState::Outdated),
            found("n3", "100.64.0.3:6780", TailnetHostState::Silent),
            found("n4", "100.64.0.4:6780", TailnetHostState::Offline),
            found("n5", "100.64.0.5:6780", TailnetHostState::Denied),
        ];
        let all: Vec<_> = std::iter::once(ready).chain(others).collect();
        let (connect, changed) = r.merge(&all, 5);
        assert_eq!((r.hosts.len(), connect.len(), changed), (1, 1, true), "thuminal 이 받아 주는 컴퓨터만 넣는다");
        let h = &r.hosts[0];
        assert_eq!((h.id.as_str(), h.name.as_str(), h.base.as_str()), (connect[0].as_str(), "n1 컴퓨터", "http://100.64.0.1:6780"));
        assert!(h.auto && h.token.is_empty());
        assert_eq!(r.merge(&all, 6), (vec![], false), "다시 찾아도 그대로다");
        // 꺼져도 지우지 않는다
        assert_eq!(r.merge(&[found("n1", "100.64.0.1:6780", TailnetHostState::Offline)], 7), (vec![], false));
        assert_eq!(r.hosts.len(), 1);
    }

    #[test]
    fn keeps_id_of_registered_computer() {
        // 버전 0.3.4 까지의 파일
        let mut r: Registry = serde_json::from_str(r#"{"hosts":[{"id":"ef85d4d0","name":"노트북","base":"http://100.64.0.1:6780","token":"abc","added_at":1}]}"#).unwrap();
        let (connect, changed) = r.merge(&[found("n1", "100.64.0.1:6780", TailnetHostState::Outdated)], 5);
        assert_eq!((connect.len(), changed), (0, true), "붙어 있는 연결은 건드리지 않는다");
        assert_eq!((r.hosts.len(), r.hosts[0].id.as_str(), r.hosts[0].node.as_str(), r.hosts[0].token.as_str()), (1, "ef85d4d0", "n1", "abc"));
        assert!(!r.hosts[0].auto);
        // 주소가 바뀌면 따라간다. thuminal 을 확인하기 전에는 두고 본다
        assert_eq!(r.merge(&[found("n1", "100.64.0.9:6780", TailnetHostState::Silent)], 6), (vec![], false));
        assert_eq!(r.merge(&[found("n1", "100.64.0.9:6780", TailnetHostState::Ready)], 7), (vec!["ef85d4d0".into()], true));
        assert_eq!(r.hosts[0].base, "http://100.64.0.9:6780");
        // Tailscale 을 다시 깔아 기기 id 가 바뀌어도 둘로 늘지 않는다
        assert_eq!(r.merge(&[found("n1b", "100.64.0.9:6780", TailnetHostState::Ready)], 8), (vec![], true));
        assert_eq!((r.hosts.len(), r.hosts[0].node.as_str()), (1, "n1b"));
    }

    #[test]
    fn removed_computer_stays_removed() {
        let mut r = Registry::default();
        let seen = [found("n1", "100.64.0.1:6780", TailnetHostState::Ready)];
        r.merge(&seen, 1);
        let gone = r.hosts.remove(0);
        r.ignored.push(Ignored::of(&gone));
        assert_eq!(r.merge(&seen, 2), (vec![], false));
        assert_eq!(r.merge(&[found("n1", "100.64.0.7:6780", TailnetHostState::Ready)], 3), (vec![], false), "주소가 바뀌어도 같은 컴퓨터다");
        r.ignored.clear();
        assert_eq!(r.merge(&seen, 4).0.len(), 1);

        let mut off = Registry { auto_off: true, ..Default::default() };
        assert_eq!(off.merge(&seen, 1), (vec![], false), "자동 등록을 끄면 넣지 않는다");
    }
}
