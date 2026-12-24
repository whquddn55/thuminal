//! 상대 컴퓨터와의 연결. 표를 받아 붙고, 끊기면 다시 붙는다. 창 쪽에는 [`Wake`] 로만 알린다.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use thuminal_client::{Client, ClientError};
use thuminal_protocol::{Request, Response, SCREEN_PROTOCOL_MINOR};
use thuminal_screen_core::viewer::{Ended, Event, Frame, Viewer};
use thuminal_tailnet::{Path, TailscaleCli, Tailnet};
use tokio::sync::{mpsc, oneshot};
use winit::event_loop::EventLoopProxy;

use super::sound::Speaker;
use crate::adapters;

/// 볼 컴퓨터
#[derive(Debug, Clone)]
pub struct Target {
    pub name: String,
    /// 원격 접속 주소 (`http://100.80.1.2:6780`)
    pub base: String,
    /// 예전 접속 토큰. 같은 Tailscale 계정이면 비어 있다
    pub token: String,
}

/// 창 쪽을 깨우는 소식
pub enum Wake {
    Connecting,
    Connected(Arc<Viewer>),
    /// 끊겼거나 붙지 못했다. 잠시 뒤 다시 붙는다
    Retrying(String),
    /// 다시 붙어도 소용없다. 사용자가 [다시 연결] 을 누를 때까지 기다린다
    Stopped(String),
    /// 이 모니터의 새 그림이 [`Frames`] 에 있다
    Frame(u32),
    Screen(Event),
    /// 상대까지 가는 길이 바뀌었다
    Path(Path),
    /// 앱이 [원격 제어] 를 다시 눌렀다. 창을 앞으로 낸다
    Raise,
}

/// 아직 그리지 않은 가장 새 그림 한 장과, 지난번에 꺼낸 뒤로 온 수 · 바이트. 창이 늦으면 옛 그림은 덮인다
pub struct Slot {
    pub frame: Frame,
    pub count: u32,
    pub bytes: usize,
}

/// 모니터마다 한 자리
pub type Frames = Arc<Mutex<HashMap<u32, Slot>>>;

/// 직접 연결이 되기까지 몇 초 걸리기도 한다. 그동안은 자주 본다
const PATH_SOON: Duration = Duration::from_secs(4);
const PATH_LATER: Duration = Duration::from_secs(30);
/// 창을 닫을 때 상대가 알기를 이만큼까지 기다린다
const GOODBYE: Duration = Duration::from_secs(1);

pub struct Link {
    pub frames: Frames,
    retry: mpsc::UnboundedSender<()>,
    ended: std::sync::mpsc::Receiver<()>,
}

impl Link {
    pub fn start(target: Target, wake: EventLoopProxy<Wake>, speaker: Arc<Speaker>) -> std::io::Result<Self> {
        let frames = Frames::default();
        let (retry, retries) = mpsc::unbounded_channel();
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
        let slots = frames.clone();
        let (end, ended) = std::sync::mpsc::channel();
        std::thread::Builder::new().name("link".into()).spawn(move || {
            rt.block_on(keep(target, wake, slots, speaker, retries));
            drop(end);
        })?;
        Ok(Self { frames, retry, ended })
    }

    /// 연결을 닫은 뒤 상대가 그것을 알 때까지 기다린다. 상대가 답이 없으면 오래 붙들지 않는다
    pub fn finish(&self) {
        let _ = self.ended.recv_timeout(GOODBYE);
    }

    pub fn retry(&self) {
        let _ = self.retry.send(());
    }
}

enum Failed {
    /// 잠시 뒤 다시 해 볼 만하다
    Later(String),
    Never(String),
}

/// 까닭은 로그에 남기고 화면에는 할 일을 보인다
fn later(event: &str, e: &dyn std::fmt::Display, text: &str) -> Failed {
    tracing::warn!(event, error = %e);
    Failed::Later(text.into())
}

async fn keep(target: Target, wake: EventLoopProxy<Wake>, frames: Frames, speaker: Arc<Speaker>, mut retries: mpsc::UnboundedReceiver<()>) {
    let mut wait = Duration::from_millis(500);
    loop {
        if wake.send_event(Wake::Connecting).is_err() {
            return;
        }
        let failed = match open(&target, &wake, &frames, &speaker).await {
            Ok((viewer, ip, ended)) => {
                wait = Duration::from_millis(500);
                let closed = viewer.closed();
                let _ = wake.send_event(Wake::Connected(viewer));
                let ended = tokio::select! {
                    e = ended => e,
                    // 끝나지 않는다
                    _ = watch_path(ip, &wake) => return,
                    // 연결된 채로 [다시 연결]을 눌렀다. 그 컴퓨터가 허용을 다시 묻는다
                    Some(()) = retries.recv() => {
                        frames.lock().unwrap().clear();
                        let _ = wake.send_event(Wake::Retrying("그 컴퓨터에 다시 물어보고 있어요".into()));
                        continue;
                    }
                };
                match ended {
                    Ok(None) | Err(_) => return closed.await,
                    Ok(Some(Ended::Kicked)) => Failed::Never(format!("{}에서 원격 제어를 끊었어요", target.name)),
                    Ok(Some(Ended::Refused)) => Failed::Later("연결 허가가 만료됐어요".into()),
                    Ok(Some(Ended::Lost(why))) => {
                        tracing::warn!(event = "screen_lost", why);
                        Failed::Later("연결이 끊겼어요".into())
                    }
                }
            }
            Err(e) => e,
        };
        frames.lock().unwrap().clear();
        while retries.try_recv().is_ok() {}
        match failed {
            Failed::Later(why) => {
                let _ = wake.send_event(Wake::Retrying(why));
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {}
                    _ = retries.recv() => {}
                }
                wait = (wait * 2).min(Duration::from_secs(10));
            }
            Failed::Never(why) => {
                let _ = wake.send_event(Wake::Stopped(why));
                if retries.recv().await.is_none() {
                    return;
                }
            }
        }
    }
}

/// 상대까지 직접 닿는지, 중계를 거치는지 지켜본다
async fn watch_path(ip: IpAddr, wake: &EventLoopProxy<Wake>) {
    // 같은 공유기 안의 주소면 거칠 것이 없다
    if !thuminal_tailnet::is_tailnet(&ip) {
        let _ = wake.send_event(Wake::Path(Path::Direct));
        return std::future::pending().await;
    }
    let mut last = Path::Unknown;
    loop {
        let now = match TailscaleCli.read().await {
            Ok(net) => net.peers.into_iter().find(|p| p.ips.contains(&ip)).map_or(Path::Unknown, |p| p.path),
            Err(e) => {
                tracing::debug!(event = "path_unknown", error = e);
                Path::Unknown
            }
        };
        let wait = if now == Path::Direct { PATH_LATER } else { PATH_SOON };
        if now != last {
            tracing::info!(event = "screen_path", path = ?now);
            last = now.clone();
            let _ = wake.send_event(Wake::Path(now));
        }
        tokio::time::sleep(wait).await;
    }
}

type Opened = (Arc<Viewer>, IpAddr, oneshot::Receiver<Option<Ended>>);

async fn open(target: &Target, wake: &EventLoopProxy<Wake>, frames: &Frames, speaker: &Arc<Speaker>) -> Result<Opened, Failed> {
    let ip = resolve(&target.base).await.map_err(Failed::Later)?;
    let connecting = tokio::time::timeout(Duration::from_secs(10), Client::connect_ws(&target.base, &target.token, "screen-view"));
    let client = match connecting.await {
        Ok(Ok(c)) => c,
        Ok(Err(e @ (ClientError::Unauthorized | ClientError::VersionMismatch(_)))) => return Err(Failed::Never(e.to_string())),
        Ok(Err(e)) => return Err(later("screen_connect_failed", &e, "컴퓨터가 켜져 있고 Tailscale에 연결돼 있는지 확인해 주세요")),
        Err(_) => return Err(Failed::Later("그 컴퓨터가 응답하지 않아요".into())),
    };
    if client.hello().is_none_or(|(_, _, minor)| minor < SCREEN_PROTOCOL_MINOR) {
        return Err(Failed::Never("그 컴퓨터의 thuminal이 이전 버전이라 원격 제어를 쓸 수 없어요. 그 컴퓨터에서 업데이트해 주세요".into()));
    }
    let (port, fingerprint, ticket) = match client.request(Request::OpenScreen).await {
        Ok(Response::ScreenOffer { port, fingerprint, ticket }) => (port, fingerprint, ticket),
        Ok(r) => return Err(Failed::Never(ClientError::Unexpected(Box::new(r)).to_string())),
        Err(ClientError::Daemon(_, message)) => return Err(Failed::Never(message)),
        Err(e) => return Err(later("screen_offer_failed", &e, "연결이 끊겼어요")),
    };

    let (over, ended) = oneshot::channel();
    let over = Mutex::new(Some(over));
    let (wake, frames, speaker) = (wake.clone(), frames.clone(), speaker.clone());
    let on = Arc::new(move |event| match event {
        Event::Frame(f) => {
            let (monitor, bytes) = (f.monitor, f.bytes);
            let mut frames = frames.lock().unwrap();
            // 창이 아직 앞의 것을 꺼내지 않았으면 이미 깨워 둔 것이다
            if let Some(slot) = frames.get_mut(&monitor) {
                *slot = Slot { frame: f, count: slot.count + 1, bytes: slot.bytes + bytes };
            } else {
                frames.insert(monitor, Slot { frame: f, count: 1, bytes });
                let _ = wake.send_event(Wake::Frame(monitor));
            }
        }
        Event::Sound(p) => speaker.push(&p),
        Event::Disconnected(why) => {
            if let Some(over) = over.lock().unwrap().take() {
                let _ = over.send(why);
            }
        }
        event => drop(wake.send_event(Wake::Screen(event))),
    });
    let viewer = Viewer::connect(SocketAddr::new(ip, port), &fingerprint, ticket, adapters::codecs(), on)
        .await
        .map_err(|e| later("screen_quic_failed", &e, "화면 연결을 열지 못했어요. 그 컴퓨터의 방화벽이 막고 있을 수 있어요"))?;
    Ok((Arc::new(viewer), ip, ended))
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
