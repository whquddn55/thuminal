//! 이 컴퓨터의 주소들.

use std::net::IpAddr;

use windows::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_SUCCESS};
use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN, SOCKADDR_IN6};

/// 모든 어댑터의 주소. 읽지 못하면 오류이고, 부르는 쪽은 아무도 들이지 않는다
pub fn own_addresses() -> Result<Vec<IpAddr>, String> {
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER | GAA_FLAG_SKIP_FRIENDLY_NAME;
    let mut size = 16 * 1024u32;
    // 재는 사이에 어댑터가 늘 수 있다
    for _ in 0..5 {
        let mut room = vec![0u64; (size as usize).div_ceil(8)];
        let first = room.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // SAFETY: 8바이트로 맞춘 `size` 바이트를 준다
        let done = unsafe { GetAdaptersAddresses(AF_UNSPEC.0.into(), flags, None, Some(first), &mut size) };
        if done == ERROR_BUFFER_OVERFLOW.0 {
            continue;
        }
        if done != ERROR_SUCCESS.0 {
            return Err(format!("이 컴퓨터의 주소를 읽지 못했다 ({done})"));
        }
        // SAFETY: Windows 가 `room` 안에 이어진 목록을 만들었다
        let list = unsafe { read(first) };
        // 적어도 127.0.0.1 은 있다. 비었으면 읽지 못한 것이다
        return if list.is_empty() { Err("이 컴퓨터의 주소를 읽지 못했다".into()) } else { Ok(list) };
    }
    Err("이 컴퓨터의 주소를 읽지 못했다".into())
}

/// # Safety
/// `GetAdaptersAddresses` 가 만든 목록이어야 한다
unsafe fn read(mut adapter: *const IP_ADAPTER_ADDRESSES_LH) -> Vec<IpAddr> {
    let mut out = Vec::new();
    // SAFETY: 목록은 빈 포인터로 끝난다. 주소의 모양은 앞의 종류(family)로 가른다
    unsafe {
        while let Some(a) = adapter.as_ref() {
            let mut at = a.FirstUnicastAddress.cast_const();
            while let Some(u) = at.as_ref() {
                if let Some(s) = u.Address.lpSockaddr.as_ref() {
                    match s.sa_family {
                        AF_INET => out.push(IpAddr::V4((*u.Address.lpSockaddr.cast::<SOCKADDR_IN>()).sin_addr.into())),
                        AF_INET6 => out.push(IpAddr::V6((*u.Address.lpSockaddr.cast::<SOCKADDR_IN6>()).sin6_addr.into())),
                        _ => {}
                    }
                }
                at = u.Next;
            }
            adapter = a.Next;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_every_address_this_computer_uses() {
        let own = own_addresses().unwrap();
        println!("{own:?}");
        assert!(own.contains(&"127.0.0.1".parse().unwrap()));
        // 밖으로 나갈 때 쓰는 주소도 들어 있다 (보내지는 않는다)
        let out = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
        out.connect("192.0.2.1:9").unwrap();
        assert!(own.contains(&out.local_addr().unwrap().ip()));
    }
}
