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
use tracing::{info, warn};

use crate::adapters;

/// 데몬이 들이라고 한 상대
pub struct Admit {
    pub ticket: String,
    pub from: IpAddr,
    pub listen: IpAddr,
    pub name: String,
}

#[tokio::main]
pub async fn run(paths: Paths) -> Result<(), String> {
    let client = Client::connect(&paths, "screen").await.map_err(|e| e.to_string())?;
    let host = Host::new(Parts {
        screen: adapters::screen(),
        input: adapters::input(),
        codecs: adapters::codecs(),
        audio: adapters::audio().map(|a| (a, Arc::new(Opus) as _)),
        secure_attention: adapters::SECURE_ATTENTION,
        folders: Arc::new(adapters::folder),
    });
    let identity = Identity::generate().map_err(|e| e.to_string())?;
    // 데몬과 같은 권한이라 데몬이 본 것으로 충분하다
    serve(client, host, identity, async |_| Ok(()), asked_to_end()).await
}

/// 데몬이 주는 표를 받고 문을 연다. `vet` 이 거절한 상대는 까닭을 돌려준다. 데몬이 꺼지거나 `ended` 가 끝나면 모두 닫고 돌아온다
pub async fn serve(client: Client, host: Arc<Host>, identity: Identity, vet: impl AsyncFn(&mut Admit) -> Result<(), String>, ended: impl Future<Output = ()>) -> Result<(), String> {
    // 자기를 알리기 전에 듣기 시작해야 첫 표를 놓치지 않는다
    let mut events = client.events();
    client.request(Request::ScreenHost).await.map_err(|e| e.to_string())?;
    info!(event = "screen_host_ready");

    let mut doors: HashMap<IpAddr, u16> = HashMap::new();
    let mut watchers = host.watchers();
    tokio::pin!(ended);
    let mut check = tokio::time::interval(Duration::from_secs(1));
    let mut extra = 0;
    loop {
        tokio::select! {
            _ = client.closed() => break,
            _ = &mut ended => break,
            // 보는 쪽은 저절로 다시 붙고, 데몬은 그때 새 도우미를 띄운다
            _ = check.tick() => {
                let now = host.extra_monitors();
                if now != extra {
                    extra = now;
                    let _ = client.request(Request::ScreenMonitors { count: now as u32 }).await;
                }
                // 더한 모니터는 이 프로세스가 끝나면 사라진다
                if adapters::stale(now > 0 || !watchers.borrow().is_empty()) {
                    info!(event = "screen_host_restart");
                    break;
                }
            }
            changed = watchers.changed() => {
                if changed.is_err() {
                    break;
                }
                let now = watchers.borrow_and_update().iter().map(|w| ScreenWatcher { id: w.id, name: w.name.clone() }).collect();
                let _ = client.request(Request::ScreenWatchers { watchers: now }).await;
            }
            event = events.recv() => match event {
                Ok(Event::ScreenAdmit { ticket, from, listen, name }) => {
                    let mut admit = Admit { ticket, from, listen, name };
                    if let Err(why) = vet(&mut admit).await {
                        warn!(event = "screen_admit_refused", %from, %listen, why);
                        let _ = client.request(Request::ScreenListening { ticket: admit.ticket, port: 0, fingerprint: String::new(), error: Some(why) }).await;
                        continue;
                    }
                    let Admit { ticket, from, listen, name } = admit;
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
                Ok(Event::ScreenRemoveMonitors) => host.remove_extra_monitors(),
                Ok(Event::ScreenQuit) => break,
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
