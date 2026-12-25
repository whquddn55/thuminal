//! Tailscale 로 들어오는 연결을 Windows 방화벽이 받아 주나. 읽기만 한다 (규칙은 관리자 승인을 받아 thuminal-screen-service 가 넣는다).
//!
//! 보통은 Tailscale 이 제 주소로 오는 것을 모두 받는 규칙(`Tailscale-In`)을 넣어 두어 된다. 그래도 처음 문을 여는 프로그램을 보면
//! Windows 가 물을 수 있고, 답할 때까지(그리고 거기서 취소하면) 그 실행 파일을 막는 규칙이 이긴다. 데몬(TCP)과 화면 도우미(UDP)를 다 본다.

use std::net::Ipv4Addr;

use thuminal_screen_core::Result;
use windows::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR};
use windows::Win32::NetworkManagement::IpHelper::{GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH};
use windows::Win32::NetworkManagement::WindowsFirewall::{
    INetFwPolicy2, INetFwRule, NET_FW_ACTION_ALLOW, NET_FW_PROFILE_TYPE2, NET_FW_PROFILE2_DOMAIN, NET_FW_PROFILE2_PRIVATE, NET_FW_PROFILE2_PUBLIC, NET_FW_RULE_DIR_IN, NetFwPolicy2,
};
use windows::Win32::Networking::NetworkListManager::{INetworkListManager, NLM_NETWORK_CATEGORY_DOMAIN_AUTHENTICATED, NLM_NETWORK_CATEGORY_PRIVATE, NetworkListManager};
use windows::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, IDispatch};
use windows::Win32::System::Ole::IEnumVARIANT;
use windows::Win32::System::Variant::VARIANT;
use windows::core::{GUID, Interface};

use crate::system::{com, failed};

const ANY: i32 = 256;
const TCP: i32 = 6;
const UDP: i32 = 17;

/// 켜져 있는, 들어오는 쪽 규칙 하나
#[derive(Debug, Clone, Default)]
struct Rule {
    allow: bool,
    protocol: i32,
    profiles: i32,
    program: String,
    service: String,
    local: String,
    ports: String,
    remote: String,
}

/// 이 프로그램과 옆의 데몬이 Tailscale 주소에서 여는 문에 다른 컴퓨터가 닿나. Tailscale 이 꺼져 있으면 모른다(`None`)
pub fn lets_tailscale_in() -> Result<Option<bool>> {
    com();
    let Some((address, network)) = tailscale() else { return Ok(None) };
    let me = std::env::current_exe().unwrap_or_default();
    let daemon = me.with_file_name("thuminald.exe");
    // SAFETY: COM 은 위에서 준비했고, 받은 개체는 이 함수 안에서만 쓴다
    unsafe {
        let policy: INetFwPolicy2 = CoCreateInstance(&NetFwPolicy2, None, CLSCTX_ALL).map_err(failed("방화벽을 읽지 못했다"))?;
        // 어댑터의 네트워크 종류를 모르면 지금 쓰는 종류를 모두 본다
        let profiles = profile(network).map_or_else(|| policy.CurrentProfileTypes().unwrap_or(0), |p| p.0);
        for p in [NET_FW_PROFILE2_DOMAIN, NET_FW_PROFILE2_PRIVATE, NET_FW_PROFILE2_PUBLIC].into_iter().filter(|p| profiles & p.0 != 0) {
            if !policy.get_FirewallEnabled(p).map_err(failed("방화벽이 켜졌는지 읽지 못했다"))?.as_bool() {
                return Ok(Some(true));
            }
            if policy.get_BlockAllInboundTraffic(p).is_ok_and(|b| b.as_bool()) {
                return Ok(Some(false));
            }
        }
        let rules = rules(&policy).map_err(failed("방화벽 규칙을 읽지 못했다"))?;
        let open = |program: &std::path::Path, protocol| judge(&rules, address, profiles, &program.display().to_string(), protocol);
        Ok(Some(open(&me, UDP) && (!daemon.is_file() || open(&daemon, TCP))))
    }
}

/// 막는 규칙이 받는 규칙을 이긴다. 맞는 규칙이 없으면 막는다
fn judge(rules: &[Rule], address: Ipv4Addr, profiles: i32, program: &str, protocol: i32) -> bool {
    let whole = |s: &str| s.is_empty() || s == "*";
    let here = |s: &str| {
        whole(s)
            || s.split(',').any(|one| {
                let (first, rest) = one.trim().split_once(['/', '-']).unwrap_or((one.trim(), ""));
                first.parse() == Ok(address) && (matches!(rest, "" | "32" | "255.255.255.255") || rest.parse() == Ok(address))
            })
    };
    let mut fits = rules
        .iter()
        .filter(|r| r.profiles & profiles != 0 && (r.protocol == ANY || r.protocol == protocol) && r.service.is_empty())
        .filter(|r| r.program.is_empty() || r.program.eq_ignore_ascii_case(program))
        .filter(|r| here(&r.local))
        .peekable();
    if fits.peek().is_none() {
        return false;
    }
    let fits: Vec<_> = fits.collect();
    // 막는 쪽은 일부 포트 · 상대만 막는 것도 우리 것일 수 있다고 본다. 받는 쪽은 모두 받는 것만 센다
    !fits.iter().any(|r| !r.allow && !r.program.is_empty()) && fits.iter().any(|r| r.allow && whole(&r.ports) && whole(&r.remote))
}

/// # Safety
/// COM 이 준비된 스레드에서 부른다
unsafe fn rules(policy: &INetFwPolicy2) -> windows::core::Result<Vec<Rule>> {
    let mut out = Vec::new();
    // SAFETY: 받은 개체를 이 고리 안에서만 쓰고, 자리 하나에 하나씩만 받는다
    unsafe {
        let all: IEnumVARIANT = policy.Rules()?._NewEnum()?.cast()?;
        loop {
            let (mut slot, mut got) = ([VARIANT::default()], 0);
            if all.Next(&mut slot, &mut got).is_err() || got == 0 {
                return Ok(out);
            }
            let Ok(rule) = IDispatch::try_from(&slot[0]).and_then(|d| d.cast::<INetFwRule>()) else { continue };
            if !rule.Enabled().is_ok_and(|e| e.as_bool()) || rule.Direction() != Ok(NET_FW_RULE_DIR_IN) {
                continue;
            }
            let text = |b: windows::core::Result<windows::core::BSTR>| b.map(|b| b.to_string()).unwrap_or_default();
            out.push(Rule {
                allow: rule.Action() == Ok(NET_FW_ACTION_ALLOW),
                protocol: rule.Protocol().unwrap_or(ANY),
                profiles: rule.Profiles().unwrap_or(0),
                program: text(rule.ApplicationName()),
                service: text(rule.ServiceName()),
                local: text(rule.LocalAddresses()),
                ports: text(rule.LocalPorts()),
                remote: text(rule.RemoteAddresses()),
            });
        }
    }
}

/// Tailscale 어댑터의 주소(100.64.0.0/10)와 네트워크 id
fn tailscale() -> Option<(Ipv4Addr, GUID)> {
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size = 16 * 1024u32;
    // 구조체의 정렬(8)에 맞춘다
    let mut buf: Vec<u64> = Vec::new();
    for _ in 0..3 {
        buf.resize(size.div_ceil(8) as usize, 0);
        let first = buf.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // SAFETY: 버퍼의 크기를 그대로 알린다
        match windows::Win32::Foundation::WIN32_ERROR(unsafe { GetAdaptersAddresses(u32::from(AF_INET.0), flags, None, Some(first), &mut size) }) {
            NO_ERROR => {
                let mut at = first.cast_const();
                // SAFETY: Windows 가 버퍼 안에 이어 둔 목록이고, 버퍼는 이 함수가 끝날 때까지 산다
                while let Some(a) = unsafe { at.as_ref() } {
                    let mut unicast = a.FirstUnicastAddress.cast_const();
                    while let Some(u) = unsafe { unicast.as_ref() } {
                        // SAFETY: AF_INET 만 달라고 했다
                        if let Some(s) = unsafe { u.Address.lpSockaddr.cast::<SOCKADDR_IN>().as_ref() } {
                            // SAFETY: 네 바이트의 어느 모양으로 읽어도 된다
                            let ip = Ipv4Addr::from(unsafe { s.sin_addr.S_un.S_addr }.to_ne_bytes());
                            if ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64 {
                                return Some((ip, a.NetworkGuid));
                            }
                        }
                        unicast = u.Next;
                    }
                    at = a.Next;
                }
                return None;
            }
            ERROR_BUFFER_OVERFLOW => {}
            _ => return None,
        }
    }
    None
}

fn profile(network: GUID) -> Option<NET_FW_PROFILE_TYPE2> {
    // SAFETY: COM 은 부르는 쪽이 준비했다
    let category = unsafe {
        let list: INetworkListManager = CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL).ok()?;
        list.GetNetwork(network).ok()?.GetCategory().ok()?
    };
    Some(match category {
        NLM_NETWORK_CATEGORY_PRIVATE => NET_FW_PROFILE2_PRIVATE,
        NLM_NETWORK_CATEGORY_DOMAIN_AUTHENTICATED => NET_FW_PROFILE2_DOMAIN,
        _ => NET_FW_PROFILE2_PUBLIC,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: Ipv4Addr = Ipv4Addr::new(100, 80, 1, 2);
    const PRIVATE: i32 = 2;

    fn tailscale_in() -> Rule {
        Rule { allow: true, protocol: ANY, profiles: 3, local: "100.80.1.2/255.255.255.255".into(), remote: "*".into(), ..Default::default() }
    }

    #[test]
    fn the_rule_tailscale_adds_is_enough() {
        let judge = |rules: &[Rule]| judge(rules, ME, PRIVATE, r"C:\a\thuminal-screen.exe", UDP);
        assert!(judge(&[tailscale_in()]));
        assert!(!judge(&[]), "규칙이 없으면 Windows 가 묻는다");
        assert!(!judge(&[Rule { profiles: 4, ..tailscale_in() }]), "공용 네트워크에만 듣는 규칙");
        assert!(!judge(&[Rule { local: "100.80.9.9".into(), ..tailscale_in() }]), "다른 주소의 규칙");
        assert!(!judge(&[Rule { protocol: TCP, ..tailscale_in() }]), "TCP 만 받는 규칙");
        assert!(!judge(&[Rule { program: r"C:\b.exe".into(), ..tailscale_in() }]), "다른 프로그램의 규칙");
        // 처음 물을 때 취소하면 남는 규칙
        let refused = Rule { allow: false, protocol: UDP, profiles: 7, program: r"c:\A\Thuminal-Screen.exe".into(), ..Default::default() };
        assert!(!judge(&[tailscale_in(), refused.clone()]));
        assert!(judge(&[Rule { allow: true, ..refused }]));
    }

    #[test]
    fn reads_this_computer() {
        println!("Tailscale 로 들어올 수 있나: {:?}", lets_tailscale_in().unwrap());
        com();
        // SAFETY: 위에서 COM 을 준비했다
        let all = unsafe { rules(&CoCreateInstance(&NetFwPolicy2, None, CLSCTX_ALL).unwrap()) }.unwrap();
        println!("들어오는 규칙 {}개", all.len());
        assert!(!all.is_empty(), "Windows 에는 늘 규칙이 있다");
    }
}
