//! 볼 컴퓨터의 데몬에 붙어 화면 도우미로 들어갈 표를 받는다. PC 의 창과 안드로이드 앱이 같이 쓴다.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use thuminal_client::{Client, ClientError};
use thuminal_protocol::{Request, Response, SCREEN_PROTOCOL_MINOR};

/// 화면 도우미로 들어갈 표
#[derive(Debug, Clone)]
pub struct Offer {
    pub addr: SocketAddr,
    pub fingerprint: String,
    pub ticket: String,
}

/// 연결하지 못했다. 글은 화면에 그대로 보인다
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failed {
    /// 잠시 뒤 다시 해 볼 만하다
    Later(String),
    /// 다시 해도 같다. 사용자가 무언가 해야 한다
    Never(String),
}

/// 까닭은 로그에 남기고 화면에는 할 일을 보인다
pub fn later(event: &str, e: &dyn std::fmt::Display, text: &str) -> Failed {
    tracing::warn!(event, error = %e);
    Failed::Later(text.into())
}

/// `base` 는 원격 접속 주소, `token` 은 예전 접속 토큰(없으면 빈 글), `who` 는 데몬 기록에 남는 이름이다
pub async fn offer(base: &str, token: &str, who: &str) -> Result<Offer, Failed> {
    let ip = resolve(base).await.map_err(Failed::Later)?;
    let connecting = tokio::time::timeout(Duration::from_secs(10), Client::connect_ws(base, token, who));
    let client = match connecting.await {
        Ok(Ok(c)) => c,
        Ok(Err(e @ (ClientError::Unauthorized | ClientError::VersionMismatch(_)))) => return Err(Failed::Never(e.to_string())),
        Ok(Err(e)) => return Err(later("screen_connect_failed", &e, "컴퓨터가 켜져 있고 Tailscale에 연결돼 있는지 확인해 주세요")),
        Err(_) => return Err(Failed::Later("그 컴퓨터가 응답하지 않아요".into())),
    };
    if client.hello().is_none_or(|(_, _, minor)| minor < SCREEN_PROTOCOL_MINOR) {
        return Err(Failed::Never("그 컴퓨터의 thuminal이 이전 버전이라 원격 제어를 쓸 수 없어요. 그 컴퓨터에서 업데이트해 주세요".into()));
    }
    match client.request(Request::OpenScreen).await {
        Ok(Response::ScreenOffer { port, fingerprint, ticket }) => Ok(Offer { addr: SocketAddr::new(ip, port), fingerprint, ticket }),
        Ok(r) => Err(Failed::Never(ClientError::Unexpected(Box::new(r)).to_string())),
        Err(ClientError::Daemon(_, message)) => Err(Failed::Never(message)),
        Err(e) => Err(later("screen_offer_failed", &e, "연결이 끊겼어요")),
    }
}

/// 원격 접속 주소의 IP. 화면은 같은 IP 의 다른 포트로 온다
async fn resolve(base: &str) -> Result<IpAddr, String> {
    let (host, port) = host_port(base).ok_or_else(|| format!("주소가 올바르지 않아요: {base}"))?;
    let mut found = tokio::net::lookup_host((host, port)).await.map_err(|e| format!("{host} 주소를 찾지 못했어요: {e}"))?;
    found.next().map(|a| a.ip()).ok_or_else(|| format!("{host} 주소를 찾지 못했어요"))
}

fn host_port(base: &str) -> Option<(&str, u16)> {
    let (default, rest) = match base.split_once("://") {
        Some(("https", rest)) => (443, rest),
        Some((_, rest)) => (80, rest),
        None => (80, base),
    };
    let authority = rest.split(['/', '?', '#']).next()?;
    let (host, port) = match authority.rsplit_once(':') {
        // `[fd7a::1]` 처럼 포트가 없는 IPv6
        Some((_, tail)) if tail.ends_with(']') => (authority, default),
        Some((host, port)) => (host, port.parse().ok()?),
        None => (authority, default),
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    (!host.is_empty()).then_some((host, port))
}

#[cfg(test)]
mod tests {
    use super::host_port;

    #[test]
    fn reads_the_host_out_of_an_address() {
        for (base, want) in [
            ("http://100.80.1.2:6780", Some(("100.80.1.2", 6780))),
            ("100.80.1.2:6780", Some(("100.80.1.2", 6780))),
            ("http://[fd7a:115c::1]:6780/", Some(("fd7a:115c::1", 6780))),
            ("http://[fd7a:115c::1]", Some(("fd7a:115c::1", 80))),
            ("https://box.tail1.ts.net/x", Some(("box.tail1.ts.net", 443))),
            ("http://:80", None),
            ("http://a:b", None),
        ] {
            assert_eq!(host_port(base), want, "{base}");
        }
    }
}
