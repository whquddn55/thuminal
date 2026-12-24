//! 권한 있는 도우미가 들일 상대를 정한다.
//!
//! 도우미에게 표를 주는 데몬은 사용자 권한이다. 이 컴퓨터의 아무 프로그램이나 그 자리에 앉아 자기를 들이게 할 수 있고, 그러면
//! 관리자 승인 창을 스스로 누를 수 있다(UAC 우회). 그래서 데몬이 준 것은 모두 의심하고 OS 와 Tailscale 에 직접 묻는다.
//!
//! 계정도 고정한다. 사용자 권한 프로그램이 Tailscale 을 자기 계정으로 바꿔 로그인하면 자기 기기가 "같은 계정"이 되기 때문이다.
//! 켤 때(관리자 승인) 적어 둔 계정과 다르면 아무도 들이지 않는다.
//!
//! 막지 못하는 것: 같은 계정의 다른 컴퓨터를 거쳐 돌아오는 길. 이 컴퓨터의 프로그램이 그 컴퓨터에서 명령을 돌릴 수 있으면
//! 그 컴퓨터가 이쪽을 보게 할 수 있다. 같은 계정의 기기끼리는 서로 믿는다는 것이 원격 접속의 바탕이다.

use std::net::IpAddr;

use serde::{Deserialize, Serialize};
use thuminal_tailnet::{Snapshot, is_tailnet};

/// Tailscale 계정: 어느 제어 서버의 누구인가
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub control: String,
    pub user: i64,
}

/// 상대가 다른 기기의 Tailscale 주소인가. `own` 은 이 컴퓨터의 주소들이다
pub fn from_outside(from: IpAddr, own: &[IpAddr]) -> Result<(), String> {
    let from = from.to_canonical();
    if from.is_loopback() || from.is_unspecified() || own.iter().any(|ip| ip.to_canonical() == from) {
        return Err("이 컴퓨터에서는 자기 화면에 연결할 수 없어요".into());
    }
    if !is_tailnet(&from) {
        return Err("잠금 화면 제어를 켠 컴퓨터에는 Tailscale로만 연결할 수 있어요".into());
    }
    Ok(())
}

/// 상대가 켤 때 적어 둔 계정의 다른 기기인가
pub fn same_account(from: IpAddr, pinned: &Account, now: &Account, tailnet: &Snapshot) -> Result<(), String> {
    if pinned != now || tailnet.me.user != pinned.user {
        return Err("잠금 화면 제어를 켤 때와 Tailscale 계정이 달라요. 그 컴퓨터의 설정에서 껐다가 다시 켜 주세요".into());
    }
    match tailnet.find(&from.to_canonical()) {
        Some(_) => Ok(()),
        None => Err("같은 Tailscale 계정의 기기만 연결할 수 있어요".into()),
    }
}

/// 문을 열 주소는 이 컴퓨터의 Tailscale 주소여야 한다
pub fn may_listen(at: IpAddr, own: &[IpAddr]) -> Result<(), String> {
    let at = at.to_canonical();
    if is_tailnet(&at) && own.iter().any(|ip| ip.to_canonical() == at) { Ok(()) } else { Err("Tailscale 주소가 아닌 곳에는 화면을 내보내지 않아요".into()) }
}

/// 데몬이 만드는 표의 모양 (16진수 48자)
pub fn is_ticket(ticket: &str) -> bool {
    ticket.len() == 48 && ticket.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// 상대 이름은 화면에만 쓴다. 길이를 자르고 제어 문자를 뺀다
pub fn plain_name(name: &str) -> String {
    name.chars().filter(|c| !c.is_control()).take(64).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use thuminal_tailnet::Node;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn node(id: &str, at: &str, user: i64, tagged: bool) -> Node {
        Node { id: id.into(), name: id.into(), dns: String::new(), os: "windows".into(), ips: vec![ip(at)], user, tagged, online: true, path: Default::default(), port: 6780 }
    }

    fn tailnet() -> Snapshot {
        Snapshot { me: node("me", "100.64.0.1", 7, false), peers: vec![node("mine", "100.64.0.2", 7, false), node("theirs", "100.64.0.3", 8, false), node("tagged", "100.64.0.4", 7, true)] }
    }

    fn account(control: &str, user: i64) -> Account {
        Account { control: control.into(), user }
    }

    #[test]
    fn refuses_this_computer() {
        let own = [ip("100.64.0.1"), ip("192.168.0.5"), ip("fd7a:115c:a1e0::1"), ip("169.254.1.1")];
        for at in ["127.0.0.1", "127.8.8.8", "::1", "::ffff:127.0.0.1", "0.0.0.0", "::", "100.64.0.1", "::ffff:100.64.0.1", "192.168.0.5", "fd7a:115c:a1e0::1"] {
            assert!(from_outside(ip(at), &own).unwrap_err().contains("자기 화면"), "{at}");
        }
        assert!(from_outside(ip("100.64.0.2"), &own).is_ok());
        assert!(from_outside(ip("fd7a:115c:a1e0::2"), &own).is_ok());
    }

    #[test]
    fn refuses_addresses_outside_tailscale() {
        for at in ["192.168.0.9", "8.8.8.8", "2001:db8::1"] {
            assert!(from_outside(ip(at), &[]).unwrap_err().contains("Tailscale"), "{at}");
        }
    }

    #[test]
    fn refuses_other_accounts() {
        let me = account("https://controlplane.tailscale.com", 7);
        let ok = |at| same_account(ip(at), &me, &me, &tailnet());
        assert!(ok("100.64.0.2").is_ok());
        assert!(ok("100.64.0.3").is_err(), "다른 계정");
        assert!(ok("100.64.0.4").is_err(), "태그 기기는 계정이 없다");
        assert!(ok("100.64.0.9").is_err(), "모르는 기기");
        assert!(ok("100.64.0.1").is_err(), "이 컴퓨터");
    }

    #[test]
    fn refuses_everyone_after_switching_accounts() {
        let pinned = account("https://controlplane.tailscale.com", 7);
        // 다른 계정으로 로그인했다
        let mut other = tailnet();
        (other.me.user, other.peers[0].user) = (9, 9);
        assert!(same_account(ip("100.64.0.2"), &pinned, &account(&pinned.control, 9), &other).unwrap_err().contains("계정이 달라요"));
        // 번호까지 흉내 낸 다른 제어 서버
        assert!(same_account(ip("100.64.0.2"), &pinned, &account("https://evil.example", 7), &tailnet()).unwrap_err().contains("계정이 달라요"));
    }

    #[test]
    fn listens_only_on_its_own_tailscale_address() {
        let own = [ip("100.64.0.1"), ip("192.168.0.5"), ip("127.0.0.1")];
        assert!(may_listen(ip("100.64.0.1"), &own).is_ok());
        for at in ["192.168.0.5", "127.0.0.1", "0.0.0.0", "100.64.0.2"] {
            assert!(may_listen(ip(at), &own).is_err(), "{at}");
        }
    }

    #[test]
    fn checks_what_the_daemon_sends() {
        assert!(is_ticket(&"0a".repeat(24)));
        for bad in ["", "abc", &"0A".repeat(24), &"0a".repeat(25), &"../".repeat(16)] {
            assert!(!is_ticket(bad), "{bad}");
        }
        assert_eq!(plain_name("집\r\n 맥\u{1b}[2J"), "집 맥[2J");
        assert_eq!(plain_name(&"가".repeat(500)).chars().count(), 64);
    }
}
