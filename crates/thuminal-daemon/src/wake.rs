//! 잠든 컴퓨터를 깨운다 (Wake-on-LAN).
//!
//! 깨우는 신호(매직 패킷)는 같은 공유기 안에서만 닿고, Tailscale 은 잠든 기기에 닿지 못한다. 그래서
//!
//! 1. 컴퓨터마다 제 랜카드(MAC 주소와 네트워크)를 `/api/hello` 에 싣고, 서로 본 것을 `wake.json` 에 적어 둔다.
//! 2. 깨워 달라면 이 컴퓨터가 신호를 뿌리고, 켜져 있는 다른 컴퓨터들에게도 뿌려 달라고 한다 (`/api/wake`).
//!
//! 신호가 닿았는지는 알 수 없다. 같은 네트워크에 켜진 컴퓨터가 있었는지만 알려 준다.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thuminal_tailnet::is_tailnet;
use tracing::{info, warn};

/// 신호를 받는 포트. 랜카드는 포트를 보지 않지만 9(discard)가 관례다
const PORT: u16 = 9;
/// 신호는 답이 없어 몇 번 되풀이한다
const REPEAT: usize = 3;
/// 한 번에 깨울 수 있는 랜카드 수
const MAX_MACS: usize = 16;

pub type Mac = [u8; 6];

/// 진짜 주소 대신 온 값. macOS 27.3 은 앱에 모든 랜카드의 주소를 이것으로 준다
const HIDDEN: Mac = [2, 0, 0, 0, 0, 0];

/// 실물 랜카드 하나
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Card {
    /// `aa:bb:cc:dd:ee:ff`
    pub mac: String,
    pub ip: Ipv4Addr,
    pub prefix: u8,
}

impl Card {
    fn mask(&self) -> u32 {
        u32::MAX.checked_shl(32 - u32::from(self.prefix.min(32))).unwrap_or(0)
    }

    fn broadcast(&self) -> Ipv4Addr {
        Ipv4Addr::from(u32::from(self.ip) | !self.mask())
    }

    /// 주소로 보아 같은 네트워크인지. 집마다 같은 사설 주소를 쓰므로 확실하지는 않다
    pub fn near(&self, other: &Card) -> bool {
        self.prefix == other.prefix && u32::from(self.ip) & self.mask() == u32::from(other.ip) & other.mask()
    }
}

/// 이 컴퓨터의 실물 랜카드. 가상 카드(도커 · VPN · Tailscale)는 뺀다
pub fn cards() -> Vec<Card> {
    let mut v: Vec<Card> = netdev::get_interfaces()
        .into_iter()
        .filter(|i| i.is_physical())
        .filter_map(|i| {
            let mac = Some(i.mac_addr?.octets()).filter(|m| *m != HIDDEN).or_else(|| hidden(&i.name))?;
            let net = i.ipv4.iter().find(|n| !n.addr().is_link_local() && !is_tailnet(&IpAddr::V4(n.addr())))?;
            (mac != [0; 6]).then(|| Card { mac: show(&mac), ip: net.addr(), prefix: net.prefix_len() })
        })
        .collect();
    v.sort_by(|a, b| a.mac.cmp(&b.mac));
    v
}

/// macOS 가 감춘 랜카드 주소. 시스템 설정과 같은 값을 주는 `networksetup` 에 묻는다. 주소를 물을 때마다 부르므로 답을 외워 둔다
#[cfg(target_os = "macos")]
fn hidden(card: &str) -> Option<Mac> {
    static KNOWN: Mutex<BTreeMap<String, Mac>> = Mutex::new(BTreeMap::new());
    let mut known = KNOWN.lock().unwrap();
    if let Some(mac) = known.get(card) {
        return Some(*mac);
    }
    let out = std::process::Command::new("/usr/sbin/networksetup").args(["-getmacaddress", card]).output().ok()?;
    let mac = find(&String::from_utf8_lossy(&out.stdout))?;
    known.insert(card.into(), mac);
    Some(mac)
}

#[cfg(not(target_os = "macos"))]
fn hidden(_: &str) -> Option<Mac> {
    None
}

/// `Ethernet Address: aa:bb:cc:dd:ee:ff (Device: en0)` 에서 주소만
#[cfg(any(target_os = "macos", test))]
fn find(text: &str) -> Option<Mac> {
    text.split_whitespace().find_map(parse)
}

fn show(mac: &Mac) -> String {
    mac.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":")
}

pub fn parse(mac: &str) -> Option<Mac> {
    let mut out = [0; 6];
    let mut parts = mac.split(':');
    for b in &mut out {
        *b = parts.next().filter(|p| p.len() == 2 && p.bytes().all(|c| c.is_ascii_hexdigit())).and_then(|p| u8::from_str_radix(p, 16).ok())?;
    }
    // 첫 바이트의 맨 끝 비트가 1 이면 한 기기가 아니라 여럿을 뜻하는 주소다
    (parts.next().is_none() && out != [0; 6] && out != HIDDEN && out[0] & 1 == 0).then_some(out)
}

/// 매직 패킷: 0xff 여섯 개 뒤에 MAC 주소 열여섯 번
fn packet(mac: &Mac) -> [u8; 102] {
    let mut p = [0xff; 102];
    for chunk in p[6..].chunks_exact_mut(6) {
        chunk.copy_from_slice(mac);
    }
    p
}

/// 이 컴퓨터의 랜카드마다 그 네트워크 전체에 신호를 뿌린다. 보낸 랜카드들을 돌려준다
pub async fn send(macs: &[Mac]) -> Vec<Card> {
    let cards = tokio::task::spawn_blocking(cards).await.unwrap_or_default();
    let sent = futures_util::future::join_all(cards.into_iter().map(|card| async move {
        match send_from(&card, SocketAddr::from((card.broadcast(), PORT)), macs).await {
            Ok(()) => Some(card),
            Err(e) => {
                warn!(event = "wake_send_failed", error = %e);
                None
            }
        }
    }))
    .await;
    let sent: Vec<Card> = sent.into_iter().flatten().collect();
    info!(event = "wake_sent", targets = macs.len().min(MAX_MACS), cards = sent.len());
    sent
}

async fn send_from(card: &Card, to: SocketAddr, macs: &[Mac]) -> std::io::Result<()> {
    // 카드 주소에 묶어야 그 카드로 나간다 (안 그러면 기본 경로 카드로만 나간다)
    let socket = tokio::net::UdpSocket::bind((card.ip, 0)).await?;
    socket.set_broadcast(true)?;
    for i in 0..REPEAT {
        if i > 0 {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        for mac in macs.iter().take(MAX_MACS) {
            socket.send_to(&packet(mac), to).await?;
        }
    }
    Ok(())
}

/// 다른 컴퓨터들의 랜카드 (Tailscale 기기 id → 마지막으로 본 랜카드). 잠든 뒤에는 물을 수 없어 적어 둔다
pub struct Book {
    file: PathBuf,
    cards: Mutex<BTreeMap<String, Vec<Card>>>,
}

impl Book {
    pub fn load(home: &Path) -> Self {
        let file = home.join("wake.json");
        let cards = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Self { file, cards: Mutex::new(cards) }
    }

    pub fn get(&self, node: &str) -> Vec<Card> {
        self.cards.lock().unwrap().get(node).cloned().unwrap_or_default()
    }

    /// 랜선을 뽑아 둔 때처럼 하나도 없으면 지난 것을 그대로 둔다
    pub fn learn(&self, node: &str, cards: Vec<Card>) {
        let cards: Vec<Card> = cards.into_iter().filter(|c| parse(&c.mac).is_some()).take(MAX_MACS).collect();
        let mut all = self.cards.lock().unwrap();
        if cards.is_empty() || all.get(node) == Some(&cards) {
            return;
        }
        all.insert(node.into(), cards);
        let tmp = self.file.with_extension("json.tmp");
        let saved = serde_json::to_vec_pretty(&*all).map_err(std::io::Error::other).and_then(|b| std::fs::write(&tmp, b)).and_then(|()| {
            crate::sys::set_mode(&tmp, 0o600)?;
            std::fs::rename(&tmp, &self.file)
        });
        if let Err(e) = saved {
            warn!(event = "wake_save_failed", error = %e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(ip: &str, prefix: u8) -> Card {
        Card { mac: "02:00:00:00:00:01".into(), ip: ip.parse().unwrap(), prefix }
    }

    #[test]
    fn networks() {
        assert_eq!(card("192.168.0.12", 24).broadcast(), Ipv4Addr::new(192, 168, 0, 255));
        assert_eq!(card("10.1.2.3", 20).broadcast(), Ipv4Addr::new(10, 1, 15, 255));
        assert_eq!(card("10.1.2.3", 32).broadcast(), Ipv4Addr::new(10, 1, 2, 3));
        assert_eq!(card("10.1.2.3", 0).broadcast(), Ipv4Addr::BROADCAST);
        assert!(card("192.168.0.12", 24).near(&card("192.168.0.200", 24)));
        assert!(!card("192.168.0.12", 24).near(&card("192.168.1.12", 24)));
    }

    #[test]
    fn mac_text() {
        assert_eq!(parse("3c:22:fb:00:0a:ff"), Some([0x3c, 0x22, 0xfb, 0, 0x0a, 0xff]));
        assert_eq!(parse(&show(&[0x3c, 0x22, 0xfb, 0, 0x0a, 0xff])).unwrap()[5], 0xff);
        for bad in ["", "3c:22:fb:00:0a", "3c:22:fb:00:0a:ff:01", "3c22fb000aff", "zz:22:fb:00:0a:ff", "00:00:00:00:00:00", "ff:ff:ff:ff:ff:ff", "+1:22:fb:00:0a:ff"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[tokio::test]
    async fn sends_the_magic_packet() {
        let here = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let mac = [0x3c, 0x22, 0xfb, 0, 0x0a, 0xff];
        send_from(&card("127.0.0.1", 8), here.local_addr().unwrap(), &[mac]).await.unwrap();
        let mut buf = [0; 200];
        for _ in 0..REPEAT {
            let (n, _) = tokio::time::timeout(Duration::from_secs(2), here.recv_from(&mut buf)).await.unwrap().unwrap();
            assert_eq!(n, 102);
            assert_eq!(buf[..6], [0xff; 6]);
            assert!(buf[6..102].chunks(6).all(|c| c == mac));
        }
    }

    #[test]
    fn hidden_addresses() {
        assert_eq!(parse("02:00:00:00:00:00"), None, "감춘 주소로는 깨울 수 없다");
        assert_eq!(find("Ethernet Address: fc:b2:14:01:02:03 (Device: en0)\n"), Some([0xfc, 0xb2, 0x14, 1, 2, 3]));
        assert_eq!(find("en9 is not a recognized hardware port or device.\n** Error: The parameters were not valid.\n"), None);
        assert!(cards().iter().all(|c| parse(&c.mac).is_some()));
    }

    #[test]
    fn remembers_cards() {
        let dir = tempfile::tempdir().unwrap();
        let book = Book::load(dir.path());
        book.learn("n1", vec![card("192.168.0.12", 24)]);
        book.learn("n1", vec![]);
        book.learn("n2", vec![Card { mac: "엉터리".into(), ..card("192.168.0.12", 24) }]);
        let again = Book::load(dir.path());
        assert_eq!(again.get("n1"), vec![card("192.168.0.12", 24)]);
        assert!(again.get("n2").is_empty());
    }
}
