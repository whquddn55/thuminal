//! 컴퓨터끼리 클립보드 공유. 한 컴퓨터에서 복사한 것을 같은 Tailscale 계정의 다른 컴퓨터에 바로 넣고, 기록을 남긴다.
//!
//! 중앙 서버가 없다. 데몬마다 기록 전체를 들고([`store`]) 서로 없는 것만 당겨 간다([`sync`]). 그림 · 파일 같은 큰 내용은
//! 목록과 따로 뒤에서 받는다([`fetch`]). 클립보드를 읽고 쓰는 일은 데몬 밖 도우미(`thuminal-screen clipboard`)가 한다:
//! X 서버나 다른 프로그램이 멈춰도 데몬은 멈추지 않는다.
//!
//! - **처음에는 꺼져 있다.** 복사한 것에는 비밀번호 · 토큰이 섞일 수 있는데, 켜면 모든 컴퓨터의 디스크에 남기 때문이다.
//!   화면이 한 번 묻는다. 한 컴퓨터에서 켜면 아직 정하지 않은 컴퓨터도 함께 켜지고, 끈 적이 있는 컴퓨터는 그대로 둔다.
//! - **같은 Tailscale 계정으로 확인한 상대하고만** 주고받는다 ([`allowed`]). 옛 토큰으로 붙은 상대에게는 화면에도 보이지 않는다.
//! - 비밀번호 관리자가 비밀로 표시한 것은 도우미가 읽지 않는다. 그래도 "클립보드가 바뀌었다"는 것은 알아, 그보다 먼저
//!   복사한 것이 뒤늦게 와서 덮는 일은 없다.
//!
//! 클립보드에 넣는 규칙 ([`Clipboard::settle`]): 가장 최근 복사이고, 이 컴퓨터의 클립보드가 마지막으로 바뀐 때보다
//! 나중 것이고, 내용이 다 있을 때 넣는다.
//!
//! 되돌아오지 않게 하는 것이 셋이다: 도우미는 자기가 넣은 것을 알리지 않고, 여기서는 내용의 지문이 같으면 무시하고,
//! 다른 데몬은 이미 가진 `(기기, 순번)` 을 다시 받지 않는다.

mod fetch;
mod files;
mod phone;
mod store;
mod sync;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use thuminal_protocol::frame::Frame;
use thuminal_protocol::*;
use tokio::sync::{Notify, broadcast, mpsc, watch as cell};
use tracing::{info, warn};

use crate::screen::RemotePeer;
use crate::screen_helper::ScreenHelper;
use crate::server::Server;
use crate::session::now_ms;
use store::{Copy, KEEP_DAYS, Store, StoreError};

pub use phone::FromPhone;
pub use sync::watch;

/// 기록에 실어 보내는 글의 길이. 넘으면 앞부분만 싣고 전부는 따로 받는다
const TEXT_INLINE: usize = 256 * 1024;
const TEXT_HEAD: usize = 4_000;
/// 목록 한 줄에 보이는 글
const LIST_TEXT: usize = 2_000;
/// 묻지 않고 받는 가장 큰 것
const AUTO_MAX: u64 = 200 * 1024 * 1024;
/// 이보다 큰 PNG 파일은 파일로만 넣는다 (그림으로 넣으려면 도우미가 메모리에 든다)
const PICTURE_MAX: u64 = 50 * 1024 * 1024;
const LIMIT: u64 = 2 * 1024 * 1024 * 1024;
const LIMIT_MIN: u64 = 100 * 1024 * 1024;
/// 디스크 여유가 이보다 적으면 한도를 [`LIMIT_MIN`] 으로 줄인다
const DISK_LOW: u64 = 5 * 1024 * 1024 * 1024;
/// 넣은 직후 같은 크기의 그림이 복사됐다고 오면 되돌아온 것으로 본다 (클립보드를 다시 쓰는 프로그램이 화소를 조금 바꾼다)
const ECHO: u64 = 1_500;
/// [받기]로 받은 것을 한도에서 빼 두는 시간
const FETCH_KEEP: u64 = 24 * 60 * 60 * 1000;
/// 클립보드에 넣느라 펼친 파일을 남겨 두는 시간 (붙여 넣는 중일 수 있다)
const UNPACKED_KEEP: u64 = 60 * 60 * 1000;

type Result<T> = std::result::Result<T, String>;

impl From<StoreError> for String {
    fn from(e: StoreError) -> Self {
        warn!(event = "clipboard_store_failed", error = %e);
        e.to_string()
    }
}

/// 다른 데몬 하나
struct Peer {
    address: String,
    /// 그 데몬의 클립보드 기기 id. 아직 맞춘 적이 없으면 빈 글
    device: String,
    connected: bool,
}

#[derive(Default)]
struct State {
    /// 붙어 있는 도우미의 연결 번호와 보내는 길
    host: Option<(u64, mpsc::UnboundedSender<Frame>)>,
    /// 도우미가 이 컴퓨터에서는 되지 않는다고 했다
    unsupported: bool,
    /// 이 컴퓨터의 클립보드를 다른 프로그램이 마지막으로 바꾼 때 (읽지 않은 것도 든다)
    touched_at: u64,
    /// 지금 클립보드에 있는 것의 지문. 모르면 None
    current: Option<String>,
    /// 다른 프로그램이 바꾸기 전에 있던 것. 읽어 보니 같으면 되돌아온 것이다
    before: Option<String>,
    /// `current` 를 우리가 넣었으면 그때
    put_at: u64,
    /// 펼쳐 둔 기록과 그때
    unpacked: HashMap<u64, u64>,
    notice: Option<String>,
    used: u64,
    /// 한도를 다시 볼 일이 생겼다
    dirty: bool,
    paused: bool,
    peers: HashMap<String, Peer>,
}

pub struct Clipboard {
    /// 도우미 실행 파일 (`thuminal-screen`)
    helper: Option<Arc<dyn ScreenHelper>>,
    home: PathBuf,
    store: std::result::Result<Store, String>,
    events: broadcast::Sender<Event>,
    state: Mutex<State>,
    /// 다른 데몬에 넘겨줄 변화가 생길 때마다 는다. 데몬이 다시 떠도 앞의 값과 겹치지 않게 시각에서 시작한다
    head: AtomicU64,
    /// 이 컴퓨터가 공유하는지 (정한 적이 없으면 None)
    on: cell::Sender<Option<bool>>,
    /// 기기 목록이 바뀔 때마다 는다. 연결마다 다시 맞춰 알린다
    devices: cell::Sender<u64>,
    /// 모르는 컴퓨터가 맞추러 왔다: 목록을 다시 읽는다
    look: Notify,
    jobs: fetch::Jobs,
    pub phones: phone::Phones,
    /// 한 번에 하나씩 넣는다
    putting: Mutex<()>,
}

/// 클립보드 요청인지. 같은 계정으로 확인한 상대와 이 컴퓨터만 할 수 있다
pub(crate) fn is_request(r: &Request) -> bool {
    use Request::*;
    matches!(
        r,
        GetClipboard
            | SetClipboard { .. }
            | SetClipboardDevice { .. }
            | ListClips { .. }
            | CopyClip { .. }
            | RemoveClips { .. }
            | PinClip { .. }
            | FetchClip { .. }
            | ClipImage { .. }
            | ClipText { .. }
            | ClipboardHost { .. }
            | ClipboardTouched
            | ClipboardCaptured { .. }
            | SyncClips { .. }
    )
}

pub(crate) fn is_event(e: &Event) -> bool {
    matches!(e, Event::ClipboardChanged { .. } | Event::ClipProgress { .. } | Event::ClipboardPut { .. })
}

/// 이 상대에게 클립보드를 보여도 되는지
pub(crate) fn allowed(remote: Option<&RemotePeer>) -> bool {
    remote.is_none_or(|p| p.account)
}

/// 이 연결에 이 이벤트를 보내는지. 클립보드 때문에 붙은 연결에는 세션 · 대화 소식까지 보내지 않는다
pub(crate) fn wants(client: &str, remote: Option<&RemotePeer>, e: &Event) -> bool {
    if is_event(e) { allowed(remote) } else { client != CLIPBOARD_PEER && client != CLIPBOARD_HELPER }
}

/// 글을 기록에 남길 모양으로 만든다. 부르는 쪽이 `Store::blobs` 를 잡고 있어야 한다
fn text_content(store: &Store, text: String, html: Option<String>) -> Result<ClipContent> {
    let save = |s: &str| files::save(store, &mut s.as_bytes()).map_err(unsaved);
    let print = files::text_print(&text);
    let html = html.map(|h| save(&h)).transpose()?;
    let long = text.len() > TEXT_INLINE;
    let text_part = long.then(|| save(&text)).transpose()?;
    let text = if long { text.chars().take(TEXT_HEAD).collect() } else { text };
    Ok(ClipContent { kind: ClipKind::Text, print, text, text_part, html, png: None, files: vec![], from: None })
}

fn unsaved(e: std::io::Error) -> String {
    format!("복사한 내용을 저장하지 못했어요: {e}")
}

/// 한도에 맞춰 무엇을 두고 무엇을 받을지
struct Plan {
    used: u64,
    /// 이 컴퓨터에서 지울 것
    drop: Vec<u64>,
    /// 저절로 받을 것. 최근 것부터
    fetch: Vec<Copy>,
}

impl Clipboard {
    pub fn new(home: PathBuf, helper: Option<Arc<dyn ScreenHelper>>, name: String, events: broadcast::Sender<Event>) -> Arc<Self> {
        let store = Store::open(&home).map_err(String::from);
        let me = Self {
            helper,
            home,
            events,
            state: Default::default(),
            head: AtomicU64::new(now_ms()),
            on: cell::channel(store.as_ref().ok().and_then(|s| s.device(&s.me)).and_then(|d| d.on)).0,
            devices: cell::channel(0).0,
            look: Notify::new(),
            jobs: Default::default(),
            phones: Default::default(),
            putting: Default::default(),
            store,
        };
        me.state.lock().unwrap().paused = me.paused_until().is_some_and(|t| t > now_ms());
        me.named(&name);
        Arc::new(me)
    }

    fn store(&self) -> Result<&Store> {
        self.store.as_ref().map_err(Clone::clone)
    }

    fn on(&self) -> bool {
        *self.on.borrow() == Some(true)
    }

    fn active(&self) -> bool {
        self.on() && !self.state.lock().unwrap().paused
    }

    /// 바뀐 것을 화면에 알린다. `shared` 면 다른 데몬도 당겨 간다
    fn changed(&self, shared: bool) {
        let head = if shared { self.head.fetch_add(1, Ordering::Relaxed) + 1 } else { self.head.load(Ordering::Relaxed) };
        let _ = self.events.send(Event::ClipboardChanged { head });
    }

    fn devices_changed(&self) {
        self.devices.send_modify(|n| *n += 1);
        self.changed(true);
    }

    /// 이 컴퓨터의 이름
    fn named(&self, name: &str) {
        let Ok(store) = &self.store else { return };
        let changed = store.change_device(&store.me, |d| (d.name, d.os) = (name.into(), std::env::consts::OS.into()));
        if changed.unwrap_or(false) {
            self.devices_changed();
        }
    }

    /// 기기 목록에서 이 컴퓨터를 켤지 다시 본다. 정한 적이 없고 다른 컴퓨터가 켜져 있으면 함께 켠다
    fn follow(&self) -> Result<()> {
        let store = self.store()?;
        let mut on = store.device(&store.me).and_then(|d| d.on);
        if on.is_none() && store.devices()?.iter().any(|d| d.on == Some(true)) {
            store.change_device(&store.me, |d| d.on = Some(true))?;
            on = Some(true);
            self.devices_changed();
        }
        if self.on.send_if_modified(|v| std::mem::replace(v, on) != on) {
            info!(event = "clipboard_sharing", ?on);
            self.jobs.wake();
        }
        Ok(())
    }

    // ---- 설정과 상태 ----

    /// 잠시 멈춤이 끝나는 때. 다시 켤 때까지면 `u64::MAX`
    fn paused_until(&self) -> Option<u64> {
        self.store.as_ref().ok()?.meta("paused_until")?.parse().ok()
    }

    fn pause(&self, until: u64) -> Result<()> {
        self.store()?.set_meta("paused_until", &until.to_string())?;
        let mut s = self.state.lock().unwrap();
        s.paused = until > now_ms();
        // 멈춘 동안 다른 컴퓨터에서 복사한 것을 뒤늦게 넣지 않는다
        s.touched_at = now_ms();
        Ok(())
    }

    fn limit_set(&self) -> u64 {
        self.store.as_ref().ok().and_then(|s| s.meta("limit")).and_then(|v| v.parse().ok()).unwrap_or(LIMIT)
    }

    fn limit(&self) -> u64 {
        let low = crate::sys::free_space(&self.home).is_some_and(|free| free < DISK_LOW);
        if low { self.limit_set().min(LIMIT_MIN) } else { self.limit_set() }
    }

    fn set(&self, on: Option<bool>, paused: Option<bool>, minutes: Option<u32>, limit: Option<u64>) -> Result<()> {
        let store = self.store()?;
        if let Some(v) = limit {
            store.set_meta("limit", &v.max(LIMIT_MIN).to_string())?;
            self.state.lock().unwrap().dirty = true;
        }
        if let Some(p) = paused {
            self.pause(match (p, minutes) {
                (false, _) => 0,
                (true, Some(m)) => now_ms() + m as u64 * 60_000,
                (true, None) => u64::MAX,
            })?;
        }
        if let Some(on) = on {
            self.set_device(&store.me.clone(), on)?;
        }
        self.changed(false);
        Ok(())
    }

    fn set_device(&self, device: &str, on: bool) -> Result<()> {
        let store = self.store()?;
        if store.device(device).is_none() {
            return Err("모르는 컴퓨터예요".into());
        }
        if store.change_device(device, |d| d.on = Some(on))? {
            self.devices_changed();
        }
        self.follow()
    }

    fn status(&self, server: &Server) -> Result<ClipboardStatus> {
        let store = self.store()?;
        let hosts = server.remote.tailnet.hosts();
        let nodes = store.nodes()?;
        let now = now_ms();
        let paused_until = self.paused_until().filter(|t| *t > now);
        let s = self.state.lock().unwrap();
        let link = |h: Option<&TailnetHost>| match h {
            Some(h) if h.state == TailnetHostState::Outdated || (h.state == TailnetHostState::Ready && !sync::speaks(h)) => ClipLink::Outdated,
            Some(h) if s.peers.get(&h.node).is_some_and(|p| p.connected) => ClipLink::Connected,
            _ => ClipLink::Offline,
        };
        let mut devices: Vec<ClipDeviceStatus> = Vec::new();
        for d in store.devices()? {
            let me = d.id == store.me;
            let (node, seen_at) = nodes.get(&d.id).cloned().unwrap_or_default();
            let host = hosts.iter().find(|h| h.node == node);
            // 다시 만든 데이터 폴더의 옛 id 는 목록에 남기지 않는다
            if !me && host.is_none() && now.saturating_sub(seen_at) > KEEP_DAYS as u64 * 86_400_000 {
                continue;
            }
            devices.push(ClipDeviceStatus { link: if me { ClipLink::Connected } else { link(host) }, id: d.id, name: d.name, os: d.os, me, on: d.on });
        }
        for h in &hosts {
            let known = nodes.values().any(|(n, _)| *n == h.node);
            if !known && matches!(h.state, TailnetHostState::Ready | TailnetHostState::Outdated) {
                devices.push(ClipDeviceStatus { id: String::new(), name: h.name.clone(), os: h.os.clone(), me: false, on: None, link: link(Some(h)) });
            }
        }
        devices.sort_by(|a, b| b.me.cmp(&a.me).then_with(|| a.name.cmp(&b.name)));
        let remote = server.remote.status();
        let offline = match (remote.enabled, remote.tailnet_error) {
            (false, _) => Some("원격 접속이 꺼져 있어 이 컴퓨터에만 남아요".into()),
            (true, Some(e)) => Some(e),
            _ => None,
        };
        Ok(ClipboardStatus {
            available: self.helper.is_some() && !s.unsupported,
            on: *self.on.borrow(),
            paused: paused_until.is_some(),
            paused_until: paused_until.filter(|t| *t != u64::MAX),
            devices,
            used: s.used,
            limit: self.limit(),
            limit_set: self.limit_set(),
            days: KEEP_DAYS,
            count: store.count(),
            notice: s.notice.clone(),
            offline,
        })
    }

    // ---- 기록 ----

    fn auto_max(&self) -> u64 {
        AUTO_MAX.min(self.limit())
    }

    /// 화면에 보일 한 줄
    fn clip(&self, store: &Store, c: Copy, auto_max: u64, names: &HashMap<String, String>) -> Clip {
        let here = store.here(&c);
        let job = self.jobs.get(c.id);
        let size = c.size();
        let coming = !job.stopped && (size <= auto_max || c.wanted_at > 0) && self.on();
        let mut text = c.content.text;
        let cut = text.char_indices().nth(LIST_TEXT).map(|(i, _)| i);
        let truncated = cut.is_some() || c.content.text_part.is_some();
        if let Some(i) = cut {
            text.truncate(i);
        }
        Clip {
            id: c.id,
            kind: c.content.kind,
            text,
            truncated,
            size,
            files: c.content.files.iter().filter(|f| f.blob.is_some()).count() as u32,
            mine: c.origin == store.me && c.content.from.is_none(),
            device_name: c.content.from.or_else(|| names.get(&c.origin).cloned()).unwrap_or_else(|| "다른 컴퓨터".into()),
            device: c.origin,
            at: c.at,
            pinned: c.pinned,
            state: if here { ClipState::Here } else if coming { ClipState::Receiving } else { ClipState::Remote },
            received: if here { 0 } else { job.received },
            error: if here { None } else { job.error },
        }
    }

    fn list(&self, query: &str, pinned: bool, skip: u32, limit: u32) -> Result<Response> {
        let store = self.store()?;
        let limit = if limit == 0 { 50 } else { limit.min(200) };
        let names = store.devices()?.into_iter().map(|d| (d.id, d.name)).collect();
        let mut found = store.list(query.trim(), pinned, skip, limit)?;
        let more = found.len() > limit as usize;
        found.truncate(limit as usize);
        let auto_max = self.auto_max();
        Ok(Response::Clips { clips: found.into_iter().map(|c| self.clip(store, c, auto_max, &names)).collect(), more })
    }

    fn get(&self, id: u64) -> Result<Copy> {
        self.store()?.get(id).ok_or_else(|| "지워진 기록이에요".into())
    }

    /// 다시 복사한다. 새 변화로 남겨 다른 컴퓨터에도 들어간다. 잠시 멈춘 동안에는 이 컴퓨터에만 넣는다
    fn copy_again(&self, id: u64) -> Result<()> {
        let store = self.store()?;
        if !self.on() {
            return Err("클립보드 공유가 꺼져 있어요".into());
        }
        let _hold = store.blobs.read().unwrap();
        let c = self.get(id)?;
        if !store.here(&c) {
            return Err("아직 받지 않은 기록이에요. 먼저 받아 주세요".into());
        }
        let now = now_ms();
        let print = c.content.print.clone();
        let paused = self.state.lock().unwrap().paused;
        if !paused {
            store.add(vec![ClipChange::Copy { content: c.content.clone(), pin: None }], &c.local_paths, now, now)?;
        }
        drop(_hold);
        self.changed(!paused);
        if !paused {
            self.phones.tell(None);
        }
        // 이미 그것이 클립보드에 있어도, 다른 프로그램이 읽지 못하는 상태일 수 있어 다시 넣는다
        let mut s = self.state.lock().unwrap();
        s.touched_at = s.touched_at.min(now - 1);
        if s.current.as_ref() == Some(&print) {
            s.current = None;
        }
        s.dirty = true;
        drop(s);
        if paused { self.put(store, now, c, true) } else { self.settle() }
        Ok(())
    }

    fn remove(&self, ids: &[u64], all: bool) -> Result<()> {
        let store = self.store()?;
        let mut prints = HashSet::new();
        let mut targets = Vec::new();
        for id in ids {
            let print = self.get(*id)?.content.print;
            targets.extend(store.same(&print).iter().map(Copy::key));
            prints.insert(print);
        }
        if all {
            let live = store.live()?;
            let pinned: HashSet<&str> = live.iter().filter(|c| c.pinned).map(|c| c.content.print.as_str()).collect();
            prints.extend(live.iter().map(|c| &c.content.print).filter(|p| !pinned.contains(p.as_str())).cloned());
            targets.extend(store.unpinned()?);
        }
        let mut seen = HashSet::new();
        targets.retain(|t| seen.insert(t.clone()));
        if targets.is_empty() {
            return Ok(());
        }
        let now = now_ms();
        store.add(targets.into_iter().map(|target| ClipChange::Delete { target }).collect(), &[], now, now)?;
        self.erased(&prints);
        self.changed(true);
        Ok(())
    }

    /// 지운 내용을 우리가 이 컴퓨터 클립보드에 넣어 두었으면 거기서도 치우고, 디스크에서도 지운다
    fn erased(&self, prints: &HashSet<String>) {
        {
            let mut s = self.state.lock().unwrap();
            if s.put_at > 0 && s.current.as_ref().is_some_and(|c| prints.contains(c)) {
                s.current = None;
                s.put_at = 0;
                // 그 앞에 복사한 것이 대신 들어가지 않게 한다
                s.touched_at = now_ms();
                if let Some((_, host)) = &s.host {
                    let _ = host.send(Frame::json(&ServerMessage::Event { event: Event::ClipboardPut { put: ClipPut::default() } }));
                }
                s.unpacked.clear();
            }
        }
        self.tidy();
        if let Ok(store) = &self.store {
            store.scrub();
        }
    }

    fn pin(&self, id: u64, pinned: bool) -> Result<()> {
        let store = self.store()?;
        let c = self.get(id)?;
        let targets: Vec<ClipRef> = if pinned { vec![c.key()] } else { store.same(&c.content.print).iter().filter(|c| c.pinned).map(Copy::key).collect() };
        let now = now_ms();
        store.add(targets.into_iter().map(|target| ClipChange::Pin { target, pinned }).collect(), &[], now, now)?;
        self.state.lock().unwrap().dirty = true;
        self.changed(true);
        Ok(())
    }

    fn image(&self, id: u64, thumb: bool) -> Result<Response> {
        let store = self.store()?;
        let c = self.get(id)?;
        // 그림 파일 하나를 복사했으면 그것도 보인다
        let file = || c.content.files.iter().find_map(|f| f.blob.as_ref().map(|b| (b, media::content_type(&f.path)))).filter(|(_, kind)| kind.starts_with("image/"));
        let (blob, kind) = c.content.png.as_ref().map(|b| (b, "image/png")).or_else(file).filter(|(b, _)| b.size <= AUTO_MAX).ok_or("그림이 아니에요")?;
        let path = store.find_blob(&blob.hash).ok_or("아직 받지 않은 그림이에요")?;
        let bytes = std::fs::read(path).map_err(|e| format!("그림을 읽지 못했어요: {e}"))?;
        let (media_type, bytes) = if thumb { crate::images::thumbnail(&bytes)? } else { (kind.into(), bytes) };
        use base64::Engine;
        Ok(Response::AgentImageData { media_type, data: base64::engine::general_purpose::STANDARD.encode(bytes) })
    }

    fn text(&self, id: u64) -> Result<Response> {
        let c = self.get(id)?;
        let text = match &c.content.text_part {
            None => c.content.text,
            Some(b) => {
                let path = self.store()?.find_blob(&b.hash).ok_or("아직 받지 않은 글이에요")?;
                std::fs::read_to_string(path).map_err(|e| format!("글을 읽지 못했어요: {e}"))?
            }
        };
        Ok(Response::Text { text })
    }

    // ---- 도우미 ----

    /// 이 연결이 도우미다. 클립보드가 비었으면 가장 최근 복사를 넣는다
    fn join(&self, conn: u64, tx: mpsc::UnboundedSender<Frame>, empty: bool) {
        let mut s = self.state.lock().unwrap();
        s.host = Some((conn, tx));
        s.current = None;
        s.put_at = 0;
        s.touched_at = if empty { 0 } else { now_ms() };
        drop(s);
        info!(event = "clipboard_helper_joined", conn, empty);
    }

    pub fn leave(&self, conn: u64) {
        let mut s = self.state.lock().unwrap();
        if s.host.as_ref().is_some_and(|(c, _)| *c == conn) {
            s.host = None;
        }
    }

    /// 다른 프로그램이 클립보드를 바꿨다. 내용을 읽어도 되면 true
    fn touched(&self, conn: u64) -> bool {
        let on = self.on();
        let mut s = self.state.lock().unwrap();
        if s.host.as_ref().is_none_or(|(c, _)| *c != conn) {
            return false;
        }
        s.touched_at = now_ms();
        if let Some(c) = s.current.take() {
            s.before = Some(c);
        }
        on && !s.paused
    }

    /// 도우미가 읽은 것을 기록에 남긴다. 되돌아온 것이면 남기지 않고 false
    fn captured(&self, capture: ClipCapture) -> Result<bool> {
        let done = self.capture(capture);
        let notice = done.as_ref().err().cloned();
        let mut s = self.state.lock().unwrap();
        if s.notice != notice {
            s.notice = notice;
            drop(s);
            self.changed(false);
        }
        done
    }

    fn capture(&self, capture: ClipCapture) -> Result<bool> {
        let store = self.store()?;
        if !self.active() {
            return Ok(false);
        }
        let (touched_at, max) = (self.state.lock().unwrap().touched_at, self.auto_max());
        let big = |n: usize| n as u64 > max;
        // 담은 내용이 줄을 넣기 전에 정리되지 않게 한다
        let _hold = store.blobs.read().unwrap();
        let mut sources = Vec::new();
        let mut local = Vec::new();
        let content = match capture {
            ClipCapture::TooBig => return Err("복사한 글이 너무 길어 공유하지 못했어요".into()),
            ClipCapture::Text { text, html } => {
                let html = html.filter(|h| !big(h.len()));
                if text.is_empty() {
                    return Ok(false);
                }
                if big(text.len()) {
                    return Err("복사한 글이 너무 길어 공유하지 못했어요".into());
                }
                if self.echoed(&files::text_print(&text), touched_at) {
                    return Ok(false);
                }
                text_content(store, text, html)?
            }
            ClipCapture::Image { path } => {
                // 도우미가 두는 자리의 파일만 읽는다
                let name = std::path::Path::new(&path).file_name().ok_or("그림 경로가 이상해요")?;
                let path = store.dir.join("in").join(name);
                let png = std::fs::read(&path).map_err(unsaved)?;
                let _ = std::fs::remove_file(&path);
                if big(png.len()) {
                    return Err("복사한 그림이 너무 커서 공유하지 못했어요".into());
                }
                let print = files::image_print(&png);
                if self.echoed(&print, touched_at) {
                    return Ok(false);
                }
                let png = files::save(store, &mut &png[..]).map_err(unsaved)?;
                ClipContent { kind: ClipKind::Image, print, text: String::new(), text_part: None, html: None, png: Some(png), files: vec![], from: None }
            }
            ClipCapture::Files { paths } => {
                let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).filter(|p| p.is_absolute()).collect();
                // 우리가 펼쳐 넣은 파일을 다시 복사한 것이다
                if paths.is_empty() || paths.iter().any(|p| p.starts_with(store.dir.join("files"))) {
                    return Ok(false);
                }
                let (content, big) = files::snapshot(store, &paths, max)?;
                if self.echoed(&content.print, touched_at) {
                    return Ok(false);
                }
                sources = big;
                local = paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();
                content
            }
        };
        store.add_sources(&sources)?;
        store.add(vec![ClipChange::Copy { content, pin: None }], &local, touched_at, now_ms())?;
        self.state.lock().unwrap().dirty = true;
        self.changed(true);
        self.phones.tell(None);
        Ok(true)
    }

    /// 방금 읽은 것이 바뀌기 전과 같은 내용인지. 아니면 지금 클립보드에 있는 것으로 적어 둔다
    fn echoed(&self, print: &str, touched_at: u64) -> bool {
        let mut s = self.state.lock().unwrap();
        // 읽는 동안 또 바뀌었으면 지금 있는 것은 이것이 아니다
        let still = s.touched_at == touched_at;
        let same_size = |b: &String| files::image_size(b).is_some_and(|x| Some(x) == files::image_size(print));
        let echo = s.before.as_ref().is_some_and(|b| b == print || (same_size(b) && touched_at.saturating_sub(s.put_at) < ECHO));
        if still {
            s.current = Some(if echo { s.before.take().unwrap_or_default() } else { print.into() });
            if !echo {
                s.before = None;
                s.put_at = 0;
            }
        }
        echo
    }

    // ---- 넣기 ----

    /// 가장 최근 복사를 이 컴퓨터 클립보드에 넣을 때면 넣는다. 파일을 펼칠 수 있어 블로킹 스레드에서 부른다
    fn settle(&self) {
        let Ok(store) = &self.store else { return };
        if let Some(c) = store.newest() {
            self.put(store, c.at, c, false);
        }
    }

    /// 이 컴퓨터 클립보드가 `since` 보다 먼저 바뀌었을 때만 넣는다. `asked` 면 사용자가 고른 것이라 잠시 멈췄어도 넣는다
    fn put(&self, store: &Store, since: u64, c: Copy, asked: bool) {
        let _one = self.putting.lock().unwrap();
        let now = now_ms();
        let due = |s: &mut State| {
            // 시계가 뒤로 옮겨졌을 수 있다
            s.touched_at = s.touched_at.min(now);
            s.host.is_some() && (asked || !s.paused) && since > s.touched_at && s.current.as_ref() != Some(&c.content.print)
        };
        if !self.on() || !due(&mut self.state.lock().unwrap()) || !store.here(&c) {
            return;
        }
        let blob = |b: &Option<ClipBlob>| b.as_ref().and_then(|b| store.find_blob(&b.hash)).map(|p| p.to_string_lossy().into_owned());
        let text = |c: &Copy| c.content.text_part.is_none().then(|| c.content.text.clone());
        let mut put = ClipPut::default();
        match c.content.kind {
            ClipKind::Text => (put.text, put.text_path, put.html_path) = (text(&c), blob(&c.content.text_part), blob(&c.content.html)),
            ClipKind::Image => put.png_path = blob(&c.content.png),
            ClipKind::Files => {
                // 정리가 펼친 폴더를 지우지 않게 먼저 적어 둔다
                self.state.lock().unwrap().unpacked.insert(c.id, now);
                let _hold = store.blobs.read().unwrap();
                match files::unpack(store, &c) {
                    Ok(paths) => {
                        put.files = paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();
                        // PNG 파일 하나면 그림으로도 넣는다. 파일을 받지 않는 프로그램(그림판, 터미널의 claude)에도 붙는다
                        if let [one] = &put.files[..]
                            && media::content_type(one) == "image/png"
                            && c.size() <= PICTURE_MAX
                        {
                            put.png_path = Some(one.clone());
                        }
                    }
                    Err(e) => {
                        warn!(event = "clipboard_unpack_failed", id = c.id, error = %e);
                        self.state.lock().unwrap().notice = Some(e);
                        return;
                    }
                }
            }
        }
        // 파일을 펼치는 동안 사용자가 다른 것을 복사했을 수 있다
        let mut s = self.state.lock().unwrap();
        if !due(&mut s) {
            return;
        }
        let Some((_, host)) = &s.host else { return };
        let _ = host.send(Frame::json(&ServerMessage::Event { event: Event::ClipboardPut { put } }));
        info!(event = "clipboard_put", id = c.id, kind = ?c.content.kind, age = now.saturating_sub(c.at));
        s.current = Some(c.content.print);
        s.before = None;
        s.put_at = now;
    }

    // ---- 맞추기와 정리 ----

    /// 다른 데몬이 자기에게 없는 것을 달라고 한다
    fn serve(&self, node: Option<&str>, me: &str, devices: &[ClipDevice], have: &std::collections::BTreeMap<String, u64>) -> Result<ClipSync> {
        let store = self.store()?;
        self.met(node, me, devices)?;
        let mut out = if self.on() && store.device(me).is_some_and(|d| d.on == Some(true)) { store.page(have, now_ms())? } else { ClipSync { me: store.me.clone(), ..ClipSync::default() } };
        out.devices = store.devices()?;
        Ok(out)
    }

    /// 다른 데몬이 아는 기기들을 합친다
    fn met(&self, node: Option<&str>, device: &str, devices: &[ClipDevice]) -> Result<()> {
        let store = self.store()?;
        let changed = store.merge_devices(devices)?;
        if let Some(node) = node {
            store.met(device, node, now_ms())?;
            let mut s = self.state.lock().unwrap();
            match s.peers.get_mut(node) {
                Some(p) => p.device = device.into(),
                // 우리는 아직 그쪽에 붙지 않았다. 방금 켜진 컴퓨터일 수 있다
                None if self.on() => self.look.notify_one(),
                None => {}
            }
        }
        if changed {
            self.devices_changed();
        }
        self.follow()
    }

    /// 다른 데몬에게서 받은 것을 넣는다
    fn receive(&self, node: &str, sync: &ClipSync) -> Result<()> {
        self.met(Some(node), &sync.me, &sync.devices)?;
        if !self.on() {
            return Ok(());
        }
        let got = self.store()?.apply(sync, now_ms())?;
        if got.entries == 0 {
            return Ok(());
        }
        info!(event = "clipboard_received", from = %sync.me, entries = got.entries, newest = got.newest);
        self.changed(true);
        self.state.lock().unwrap().dirty = true;
        if !got.deleted.is_empty() {
            self.erased(&got.deleted.into_iter().collect());
        }
        if got.newest {
            self.settle();
        }
        self.jobs.wake();
        Ok(())
    }

    fn plan(&self) -> Result<Plan> {
        let (store, limit, auto_max, now) = (self.store()?, self.limit(), self.auto_max(), now_ms());
        let mut plan = Plan { used: 0, drop: Vec::new(), fetch: Vec::new() };
        let mut seen: HashSet<String> = HashSet::new();
        for (i, c) in store.live()?.into_iter().enumerate() {
            let wanted = c.size() <= auto_max || c.wanted_at > 0;
            let mut add = if c.content.kind == ClipKind::Text { c.content.text.len() as u64 } else { 0 };
            let mut missing = false;
            for b in c.blobs() {
                let kept = store.blob_path(&b.hash).is_file();
                let here = kept || store.find_blob(&b.hash).is_some();
                missing |= !here;
                // 원래 자리에 둔 것과 받지 않을 것은 자리를 차지하지 않는다
                if (kept || (!here && wanted)) && !seen.contains(&b.hash) {
                    add += b.size;
                }
            }
            if i > 0 && !c.pinned && c.kept_until < now && plan.used + add > limit {
                plan.drop.push(c.id);
                continue;
            }
            plan.used += add;
            seen.extend(c.blobs().iter().map(|b| b.hash.clone()));
            if missing && wanted {
                plan.fetch.push(c);
            }
        }
        Ok(plan)
    }

    /// 기한 · 한도를 넘은 것과 쓰지 않는 파일을 지운다
    fn tidy(&self) {
        let now = now_ms();
        let done = (|| -> Result<bool> {
            let store = self.store()?;
            let expired = store.expire(now)?;
            let plan = self.plan()?;
            store.drop_here(&plan.drop)?;
            let items = {
                let mut s = self.state.lock().unwrap();
                s.dirty = false;
                s.used = plan.used;
                let current = s.put_at;
                s.unpacked.retain(|_, at| now.saturating_sub(*at) < UNPACKED_KEEP || (current > 0 && *at == current));
                s.unpacked.keys().copied().collect()
            };
            store.sweep(&items)?;
            if expired + plan.drop.len() > 0 {
                info!(event = "clipboard_tidied", expired, dropped = plan.drop.len(), used = plan.used);
            }
            Ok(expired + plan.drop.len() > 0)
        })();
        if done.unwrap_or(false) {
            self.changed(false);
        }
    }

    /// 1초마다: 잠시 멈춤이 끝났는지, 정리할 것이 있는지
    fn tick(&self) {
        let until = self.state.lock().unwrap().paused.then(|| self.paused_until()).flatten();
        if until.is_some_and(|t| t <= now_ms()) {
            let _ = self.pause(0);
            self.changed(false);
        }
        if self.state.lock().unwrap().dirty {
            self.tidy();
        }
    }

    /// `/api/clip/<해시>` 로 내줄 파일
    pub(crate) fn blob(&self, hash: &str) -> Option<PathBuf> {
        self.on().then(|| self.store.as_ref().ok()?.find_blob(hash)).flatten()
    }

    /// 공유가 켜져 있는 동안 도우미를 띄워 둔다. 죽으면 조금씩 늦춰 다시 띄운다
    async fn keep_helper(self: Arc<Self>) {
        let Some(helper) = self.helper.clone() else { return };
        const WAIT: Duration = Duration::from_secs(1);
        let (mut on, mut wait) = (self.on.subscribe(), WAIT);
        loop {
            if on.wait_for(|v| *v == Some(true)).await.is_err() {
                return;
            }
            let log = std::fs::create_dir_all(self.home.join("logs")).and_then(|_| std::fs::File::create(self.home.join("logs/clipboard.log")));
            let mut cmd = helper.clipboard(&self.home);
            // 표준 입력이 닫히면 그만두라는 뜻이다 (데몬이 사고로 끝나도 닫힌다)
            cmd.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(log.map_or_else(|_| Stdio::null(), Stdio::from));
            let started = Instant::now();
            match cmd.spawn() {
                Err(e) => warn!(event = "clipboard_helper_failed", error = %e),
                Ok(mut child) => {
                    info!(event = "clipboard_helper_started", pid = child.id());
                    // `wait` 는 표준 입력을 닫고 기다린다. 도우미에게는 그만두라는 뜻이라 따로 쥔다
                    let stdin = child.stdin.take();
                    tokio::select! {
                        status = child.wait() => {
                            info!(event = "clipboard_helper_exited", ?status);
                            if status.is_ok_and(|s| s.code() == Some(CLIPBOARD_UNSUPPORTED)) {
                                self.state.lock().unwrap().unsupported = true;
                                self.changed(false);
                                return;
                            }
                        }
                        _ = async { let _ = on.wait_for(|v| *v != Some(true)).await; } => {
                            drop(stdin);
                            tokio::spawn(async move { child.wait().await });
                            wait = WAIT;
                            continue;
                        }
                    }
                }
            }
            if started.elapsed() > Duration::from_secs(60) {
                wait = WAIT;
            }
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(Duration::from_secs(60));
        }
    }
}

impl Server {
    pub(crate) async fn clipboard_request(self: &Server, conn: u64, remote: Option<&RemotePeer>, request: Request, tx: &mpsc::UnboundedSender<Frame>) -> std::result::Result<Response, ErrorBody> {
        let clip = self.clipboard.clone();
        let fail = |message: String| ErrorBody { code: ErrorCode::InvalidRequest, message };
        // 도우미가 알리는 것은 받은 차례대로 바로 처리한다
        match &request {
            Request::ClipboardTouched => return Ok(Response::ClipboardRead { read: clip.touched(conn) }),
            Request::ClipboardHost { empty } => clip.join(conn, tx.clone(), *empty),
            Request::GetClipboard => return clip.status(self).map(|clipboard| Response::Clipboard { clipboard }).map_err(fail),
            _ => {}
        }
        let node = remote.and_then(|p| p.node().map(str::to_string));
        let status = matches!(request, Request::SetClipboard { .. } | Request::SetClipboardDevice { .. });
        let c = clip.clone();
        let done = tokio::task::spawn_blocking(move || -> Result<Response> {
            Ok(match request {
                Request::ClipboardHost { .. } => {
                    c.settle();
                    Response::Ok
                }
                Request::ClipboardCaptured { capture } => Response::ClipboardRead { read: c.captured(capture)? },
                Request::SetClipboard { on, paused, pause_minutes, limit } => {
                    c.set(on, paused, pause_minutes, limit)?;
                    Response::Ok
                }
                Request::SetClipboardDevice { device, on } => {
                    c.set_device(&device, on)?;
                    Response::Ok
                }
                Request::ListClips { query, pinned, skip, limit } => c.list(&query, pinned, skip, limit)?,
                Request::CopyClip { id } => {
                    c.copy_again(id)?;
                    Response::Ok
                }
                Request::RemoveClips { ids, all } => {
                    c.remove(&ids, all)?;
                    Response::Ok
                }
                Request::PinClip { id, pinned } => {
                    c.pin(id, pinned)?;
                    Response::Ok
                }
                Request::FetchClip { id, stop } => {
                    c.want(id, stop)?;
                    Response::Ok
                }
                Request::ClipImage { id, thumb } => c.image(id, thumb)?,
                Request::ClipText { id } => c.text(id)?,
                Request::SyncClips { me, devices, have } => Response::ClipSync { sync: c.serve(node.as_deref(), &me, &devices, &have)? },
                _ => return Err("클립보드 요청이 아니에요".into()),
            })
        })
        .await
        .map_err(|e| ErrorBody { code: ErrorCode::Internal, message: e.to_string() })?
        .map_err(fail)?;
        if status { clip.status(self).map(|clipboard| Response::Clipboard { clipboard }).map_err(fail) } else { Ok(done) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) struct Desk {
        _dir: tempfile::TempDir,
        pub clip: Arc<Clipboard>,
        rx: mpsc::UnboundedReceiver<Frame>,
    }

    /// 켜진 클립보드와, 비어 있는 채로 붙은 도우미
    pub(super) fn desk() -> Desk {
        let dir = tempfile::tempdir().unwrap();
        let clip = Clipboard::new(dir.path().into(), None, "내 컴퓨터".into(), broadcast::channel(64).0);
        assert!(!clip.touched(1), "켜기 전에는 읽지 않는다");
        clip.set(Some(true), None, None, None).unwrap();
        let (tx, rx) = mpsc::unbounded_channel();
        clip.join(1, tx, true);
        Desk { _dir: dir, clip, rx }
    }

    impl Desk {
        pub fn copy(&self, text: &str) -> Result<bool> {
            assert!(self.clip.touched(1));
            self.clip.captured(ClipCapture::Text { text: text.into(), html: None })
        }

        pub fn put(&mut self) -> Option<ClipPut> {
            match self.rx.try_recv() {
                Ok(Frame::Json(b)) => match serde_json::from_slice(&b).unwrap() {
                    ServerMessage::Event { event: Event::ClipboardPut { put } } => Some(put),
                    m => panic!("{m:?}"),
                },
                _ => None,
            }
        }

        pub fn list(&self) -> Vec<Clip> {
            match self.clip.list("", false, 0, 0).unwrap() {
                Response::Clips { clips, .. } => clips,
                r => panic!("{r:?}"),
            }
        }

        /// 다른 컴퓨터가 `age` ms 전에 복사한 글이 왔다
        fn arrive(&self, seq: u64, text: &str, age: u64) {
            let content = ClipContent { kind: ClipKind::Text, print: files::text_print(text), text: text.into(), text_part: None, html: None, png: None, files: vec![], from: None };
            let entry = ClipEntry { origin: "other".into(), seq, clock: 100 + seq, age, change: ClipChange::Copy { content, pin: None } };
            self.clip.receive("n1", &ClipSync { me: "other".into(), entries: vec![entry], have: [("other".into(), seq)].into(), ..ClipSync::default() }).unwrap();
        }
    }

    #[test]
    fn puts_only_what_is_newer_than_this_clipboard() {
        let mut d = desk();
        d.arrive(1, "옛것", 60_000);
        assert_eq!(d.put().unwrap().text.unwrap(), "옛것", "빈 클립보드에는 가장 최근 것이 들어간다");
        assert!(d.copy("여기서 복사").unwrap());
        d.arrive(2, "복사하기 전 것", 30_000);
        assert_eq!(d.put(), None);
        assert_eq!(d.list()[0].text, "여기서 복사");
        // 비밀을 복사하면 읽지 않지만, 그 앞의 것이 덮지도 않는다
        std::thread::sleep(Duration::from_millis(400));
        assert!(d.clip.touched(1));
        d.arrive(3, "비밀보다 먼저", 200);
        assert_eq!(d.put(), None);
        std::thread::sleep(Duration::from_millis(5));
        d.arrive(4, "새것", 0);
        assert_eq!(d.put().unwrap().text.unwrap(), "새것");
        // 넣은 것을 다른 프로그램이 다시 써도 새 기록이 아니다
        let n = d.list().len();
        assert!(!d.copy("새것").unwrap());
        assert_eq!(d.list().len(), n);
        // 지우면 넣어 둔 것도 치우고, 그 앞의 것을 대신 넣지 않는다
        d.clip.remove(&[d.list()[0].id], false).unwrap();
        assert_eq!(d.put(), Some(ClipPut::default()));
        d.clip.settle();
        assert_eq!(d.put(), None);
    }

    #[test]
    fn copying_again_while_paused_stays_here() {
        let mut d = desk();
        d.copy("하나").unwrap();
        d.copy("둘").unwrap();
        d.clip.set(None, Some(true), None, None).unwrap();
        assert!(!d.clip.touched(1), "멈춘 동안은 읽지 않는다");
        let one = d.list()[1].id;
        d.clip.copy_again(one).unwrap();
        assert_eq!(d.put().unwrap().text.unwrap(), "하나");
        assert_eq!(d.list()[0].text, "둘", "다른 컴퓨터에 넘길 변화를 남기지 않는다");
        d.clip.set(Some(false), None, None, None).unwrap();
        assert!(d.clip.copy_again(one).is_err());
    }

    #[test]
    fn keeps_within_the_limit() {
        let d = desk();
        d.clip.store().unwrap().set_meta("limit", "10000").unwrap();
        for i in 0..5 {
            d.copy(&format!("{i}{}", "x".repeat(2999))).unwrap();
        }
        d.clip.pin(d.list().last().unwrap().id, true).unwrap();
        d.clip.tick();
        let kept: Vec<_> = d.list().iter().map(|c| c.text[..1].to_string()).collect();
        assert_eq!(kept, ["4", "3", "2", "0"], "고정한 것은 한도를 넘어도 남는다");
        assert_eq!(d.clip.state.lock().unwrap().used, 12_000);
        // 한도를 넘어 여기서만 지운 것도 "모두 지우기"로는 다른 컴퓨터에서까지 지운다
        d.clip.remove(&[], true).unwrap();
        assert_eq!(d.list().len(), 1);
        let page = d.clip.store().unwrap().page(&Default::default(), now_ms()).unwrap();
        assert_eq!(page.entries.iter().filter(|e| matches!(e.change, ClipChange::Delete { .. })).count(), 4);
    }

    #[test]
    fn long_text_is_kept_apart() {
        let mut d = desk();
        let long = "가".repeat(200_000);
        d.copy(&long).unwrap();
        let c = d.list().remove(0);
        assert!(c.truncated && c.state == ClipState::Here && c.size == 600_000);
        assert!(matches!(d.clip.text(c.id).unwrap(), Response::Text { text } if text == long));
        d.clip.copy_again(c.id).unwrap();
        assert_eq!(std::fs::read_to_string(d.put().unwrap().text_path.unwrap()).unwrap(), long);
        // 너무 큰 것은 남기지 않고 까닭을 알린다
        d.clip.touched(1);
        assert!(d.clip.captured(ClipCapture::TooBig).is_err());
        assert!(d.clip.state.lock().unwrap().notice.is_some());
        d.copy("다음").unwrap();
        assert!(d.clip.state.lock().unwrap().notice.is_none());
    }

    #[test]
    fn swept_files_are_only_the_unused() {
        let d = desk();
        d.copy(&"a".repeat(300_000)).unwrap();
        d.copy(&"b".repeat(300_000)).unwrap();
        let blobs = || std::fs::read_dir(d.clip.store().unwrap().dir.join("blobs")).unwrap().count();
        d.clip.tidy();
        assert_eq!(blobs(), 2);
        d.clip.remove(&[d.list()[1].id], false).unwrap();
        assert_eq!(blobs(), 1);
        assert!(d.clip.store().unwrap().here(&d.clip.store().unwrap().newest().unwrap()));
    }
}
