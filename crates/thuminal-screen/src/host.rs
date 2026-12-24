//! 화면을 내는 도우미. 데몬 소켓에 붙어 `screen_admit` 이 올 때마다 그 주소에 QUIC 문을 열어 둔다.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use thuminal_audio_opus::Opus;
use thuminal_client::Client;
use thuminal_protocol::paths::Paths;
use thuminal_protocol::{Event, Request, ScreenWatcher};
use thuminal_screen_core::host::{Host, Parts};
use thuminal_screen_core::net::Identity;
use tokio::sync::broadcast::error::RecvError;
use tracing::info;

use crate::adapters;

#[tokio::main]
pub async fn run(paths: Paths) -> Result<(), String> {
    let text = |e: &dyn std::fmt::Display| e.to_string();
    let client = Client::connect(&paths, "screen").await.map_err(|e| text(&e))?;
    let host = Host::new(Parts {
        screen: adapters::screen(),
        input: adapters::input(),
        codecs: adapters::codecs(),
        audio: adapters::audio().map(|a| (a, Arc::new(Opus) as _)),
        secure_attention: adapters::SECURE_ATTENTION,
        folders: Arc::new(adapters::folder),
    });
    let identity = Identity::generate().map_err(|e| text(&e))?;
    // 자기를 알리기 전에 듣기 시작해야 첫 표를 놓치지 않는다
    let mut events = client.events();
    client.request(Request::ScreenHost).await.map_err(|e| text(&e))?;
    info!(event = "screen_host_ready");

    let mut doors: HashMap<IpAddr, u16> = HashMap::new();
    let mut watchers = host.watchers();
    let ended = asked_to_end();
    tokio::pin!(ended);
    let mut check = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            _ = client.closed() => break,
            _ = &mut ended => break,
            // 보는 쪽은 저절로 다시 붙고, 데몬은 그때 새 도우미를 띄운다
            _ = check.tick() => if adapters::stale(!watchers.borrow().is_empty()) {
                info!(event = "screen_host_restart");
                break;
            },
            changed = watchers.changed() => {
                if changed.is_err() {
                    break;
                }
                let now = watchers.borrow_and_update().iter().map(|w| ScreenWatcher { id: w.id, name: w.name.clone() }).collect();
                let _ = client.request(Request::ScreenWatchers { watchers: now }).await;
            }
            event = events.recv() => match event {
                Ok(Event::ScreenAdmit { ticket, from, listen, name }) => {
                    host.admit(ticket.clone(), from, name);
                    let opened = match doors.get(&listen) {
                        Some(port) => Ok(*port),
                        None => identity.listen(SocketAddr::new(listen, 0)).and_then(|door| {
                            let port = door.local_addr().map_err(thuminal_screen_core::ScreenError::other)?.port();
                            info!(event = "screen_listening", %listen, port);
                            tokio::spawn(host.clone().serve(door));
                            doors.insert(listen, port);
                            Ok(port)
                        }),
                    };
                    let reply = match opened {
                        Ok(port) => Request::ScreenListening { ticket, port, fingerprint: identity.fingerprint.clone(), error: None },
                        Err(e) => Request::ScreenListening { ticket, port: 0, fingerprint: String::new(), error: Some(format!("화면을 내보낼 포트를 열지 못했어요: {e}")) },
                    };
                    let _ = client.request(reply).await;
                }
                Ok(Event::ScreenKick { id }) => host.kick(id),
                Ok(_) | Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => break,
            }
        }
    }
    host.shut().await;
    Ok(())
}

/// 끝내라는 신호. 맞춘 해상도와 눌린 키를 되돌리고 꺼지려고 받는다
async fn asked_to_end() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut s) = signal(SignalKind::terminate()) {
            s.recv().await;
            return;
        }
    }
    std::future::pending::<()>().await
}
