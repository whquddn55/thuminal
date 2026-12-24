//! 같은 계정의 다른 데몬과 기록을 맞춘다.
//!
//! 데몬마다 상대에게 연결 하나를 열어 두고([`Link`]: 끊기면 다시 붙는다) **당기기만 한다**. 상대가 `ClipboardChanged` 를
//! 보내면 없는 것만 달라고 한다. 두 컴퓨터가 서로 당기므로 어느 쪽에서 복사해도 바로 간다. 처음 붙을 때도 같은 요청이라
//! 꺼져 있던 컴퓨터는 켜지면 그동안의 것을 받는다. 묻는 요청에 자기가 아는 기기 목록을 실어 켜기 · 끄기도 함께 퍼진다.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use thuminal_client::Client;
use thuminal_client::link::Link;
use thuminal_protocol::{CLIPBOARD_PEER, CLIPBOARD_PROTOCOL_MINOR, Event, PROTOCOL_MAJOR, Request, Response, TailnetHost, TailnetHostState};
use tokio::sync::broadcast::error::RecvError;
use tracing::{info, warn};

use super::{Clipboard, Peer};
use crate::server::Server;

/// 맞추기 요청 하나를 기다리는 시간
const ASK: Duration = Duration::from_secs(30);
const RETRY: Duration = Duration::from_secs(2);

/// 버려지면 멈추는 작업
struct Task(tokio::task::JoinHandle<()>);

impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// 이 컴퓨터의 데몬이 클립보드를 아는지
pub fn speaks(h: &TailnetHost) -> bool {
    h.protocol.is_some_and(|(major, minor)| major == PROTOCOL_MAJOR && minor >= CLIPBOARD_PROTOCOL_MINOR)
}

/// 데몬이 도는 동안 도우미 · 연결 · 받기 · 정리를 돌본다
pub async fn watch(server: Arc<Server>) {
    let clip = server.clipboard.clone();
    if clip.store.is_err() {
        return;
    }
    let _helper = Task(tokio::spawn(clip.clone().keep_helper()));
    let _fetch = Task(tokio::spawn(clip.clone().fetch_loop()));
    let mut events = server.manager.events.subscribe();
    let mut on = clip.on.subscribe();
    let mut links: HashMap<String, (String, Task)> = HashMap::new();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut looked = tokio::time::Instant::now();
    let mut n = 0u64;
    clip.state.lock().unwrap().dirty = true;
    loop {
        let wanted: Vec<TailnetHost> = if clip.on() { server.remote.tailnet.hosts().into_iter().filter(|h| h.state == TailnetHostState::Ready && speaks(h)).collect() } else { Vec::new() };
        let before = links.len();
        links.retain(|node, (address, task)| !task.0.is_finished() && wanted.iter().any(|h| h.node == *node && h.address == *address));
        let mut changed = links.len() != before;
        {
            let mut s = clip.state.lock().unwrap();
            s.peers.retain(|node, _| links.contains_key(node));
            for h in wanted {
                if links.contains_key(&h.node) {
                    continue;
                }
                s.peers.insert(h.node.clone(), Peer { address: h.address.clone(), device: String::new(), connected: false });
                links.insert(h.node.clone(), (h.address.clone(), Task(tokio::spawn(follow(clip.clone(), h.node, h.address)))));
                changed = true;
            }
        }
        if changed {
            clip.changed(false);
        }
        // 연결을 다시 맞출 일이 생길 때까지
        loop {
            tokio::select! {
                e = events.recv() => match e {
                    Ok(Event::TailnetHostsChanged) | Err(RecvError::Lagged(_)) => break,
                    Ok(Event::WorkspaceChanged) => {
                        let (c, ws) = (clip.clone(), server.workspace.clone());
                        tokio::task::spawn_blocking(move || c.named(&ws.computer_name()));
                    }
                    Ok(_) => {}
                    Err(RecvError::Closed) => return,
                },
                r = on.changed() => {
                    if r.is_err() {
                        return;
                    }
                    break;
                }
                _ = clip.look.notified() => {
                    if looked.elapsed() > Duration::from_secs(5) {
                        looked = tokio::time::Instant::now();
                        let server = server.clone();
                        tokio::spawn(async move { crate::tailnet::poll(&server, true).await });
                    }
                }
                _ = tick.tick() => {
                    n += 1;
                    if n.is_multiple_of(3600) {
                        clip.state.lock().unwrap().dirty = true;
                    }
                    let c = clip.clone();
                    let _ = tokio::task::spawn_blocking(move || c.tick()).await;
                }
            }
        }
    }
}

/// 상대 하나를 따라간다
async fn follow(clip: Arc<Clipboard>, node: String, address: String) {
    let base = format!("http://{address}");
    let link = Link::spawn(move || {
        let base = base.clone();
        async move { Client::connect_ws(&base, "", CLIPBOARD_PEER).await }
    });
    let mut status = link.status();
    let mut devices = clip.devices.subscribe();
    loop {
        let client = loop {
            if let Some(c) = link.client() {
                break c;
            }
            if status.changed().await.is_err() {
                return;
            }
        };
        let mut events = client.events();
        let mut head = None;
        // 맞추기 전에 알린다. 맞추면서 알게 된 내용을 바로 이 컴퓨터에서 받는다
        clip.linked(&node, true);
        let mut wait = RETRY;
        while !client.is_closed() {
            // 이 뒤에 바뀐 것은 다음 번에 묻는다
            devices.borrow_and_update();
            if let Err(e) = pull(&clip, &client, &node).await {
                warn!(event = "clipboard_sync_failed", %address, error = %e);
                tokio::time::sleep(wait).await;
                wait = (wait * 2).min(RETRY * 30);
                continue;
            }
            wait = RETRY;
            loop {
                tokio::select! {
                    _ = client.closed() => break,
                    r = devices.changed() => {
                        if r.is_err() {
                            return;
                        }
                        break;
                    }
                    e = events.recv() => match e {
                        Ok(Event::ClipboardChanged { head: h }) if head != Some(h) => {
                            head = Some(h);
                            break;
                        }
                        Ok(_) => {}
                        Err(RecvError::Lagged(_)) => break,
                        Err(RecvError::Closed) => break,
                    },
                }
            }
            while let Ok(e) = events.try_recv() {
                if let Event::ClipboardChanged { head: h } = e {
                    head = Some(h);
                }
            }
        }
        clip.linked(&node, false);
    }
}

async fn pull(clip: &Arc<Clipboard>, client: &Client, node: &str) -> Result<(), String> {
    loop {
        let c = clip.clone();
        let ask = tokio::task::spawn_blocking(move || -> Result<Request, String> {
            let store = c.store()?;
            Ok(Request::SyncClips { me: store.me.clone(), devices: store.devices()?, have: store.have()? })
        });
        let ask = ask.await.map_err(|e| e.to_string())??;
        let sync = match tokio::time::timeout(ASK, client.request(ask)).await {
            Ok(Ok(Response::ClipSync { sync })) => sync,
            Ok(Ok(_)) => return Err("모르는 답이 왔어요".into()),
            Ok(Err(e)) => return Err(e.to_string()),
            Err(_) => return Err("답이 오지 않아요".into()),
        };
        let more = sync.more;
        let (c, node) = (clip.clone(), node.to_string());
        tokio::task::spawn_blocking(move || c.receive(&node, &sync)).await.map_err(|e| e.to_string())??;
        if !more {
            return Ok(());
        }
    }
}

impl Clipboard {
    fn linked(&self, node: &str, connected: bool) {
        let mut s = self.state.lock().unwrap();
        let Some(p) = s.peers.get_mut(node) else { return };
        if std::mem::replace(&mut p.connected, connected) == connected {
            return;
        }
        info!(event = "clipboard_peer", address = %p.address, connected);
        drop(s);
        if connected {
            // 그 컴퓨터에만 있던 것을 이제 받을 수 있다
            self.jobs.retry();
        }
        self.changed(false);
    }

    /// 내용을 받을 수 있는 주소들. 만든 컴퓨터가 먼저다
    pub(super) fn holders(&self, origin: &str) -> Vec<String> {
        let s = self.state.lock().unwrap();
        let mut found: Vec<&Peer> = s.peers.values().filter(|p| p.connected).collect();
        found.sort_by_key(|p| p.device != origin);
        found.into_iter().map(|p| p.address.clone()).collect()
    }
}
