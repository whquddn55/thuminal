//! 컴퓨터 · 폰끼리 파일 보내기.
//!
//! 보낸 쪽과 받는 쪽 데몬이 같은 id 의 일([`Job`])을 하나씩 들고 디스크에 남긴다. 그래서 상대가 꺼져 있거나, 도중에 끊기거나,
//! 어느 쪽 데몬이 다시 떠도 이어진다.
//!
//! - **컴퓨터 → 컴퓨터**: 보낸 쪽이 목록을 알리고(`POST /api/transfer`), 받는 쪽이 내용을 **당겨 간다**(`GET …/data`, [`wire`]).
//!   파일을 모두 이은 바이트 줄 하나를 이어받으므로 작은 파일이 많아도 파일마다 왕복하지 않는다. 보낸 쪽은 끝날 때까지 가끔
//!   같은 목록을 다시 알린다. 답에 받는 쪽 상태가 실려 와, 도중의 소식을 놓쳐도 둘이 맞는다.
//! - **컴퓨터 → 폰**: 폰에는 데몬이 없다. FCM 으로 "받을 것이 있다"만 알리고, 폰이 목록을 물어(`GET /api/transfer`) 당겨 간다.
//! - **폰 → 컴퓨터**: 폰이 목록을 알린 뒤 내용을 올린다(`PUT …/data`). 어디까지 받았는지 물어 이어 올린다.
//! - **다른 컴퓨터에서 가져오기**: 그 컴퓨터 데몬에 "나에게 보내 달라"고 한다 (`SendFiles` 의 `to` 를 비운다).
//!
//! 같은 Tailscale 계정으로 확인한 상대하고만 주고받고([`allowed`]), 내용은 받을 그 기기에만 준다. 그런 기기는 이미 터미널을
//! 쓸 수 있어 폴더 보기를 따로 가두지 않는다.

mod files;
pub mod wire;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use thuminal_protocol::*;
use tokio::sync::{Notify, broadcast, watch as cell};
use tracing::{info, warn};

use crate::screen::RemotePeer;
use crate::server::Server;
use crate::session::now_ms;

type Result<T> = std::result::Result<T, String>;

/// 화면에 보일 이름의 수
const NAMES: usize = 20;
/// 진행을 알리는 간격
const REPORT: Duration = Duration::from_millis(250);
/// 끝난 것을 목록에 두는 시간
const KEEP: u64 = 30 * 24 * 60 * 60 * 1000;
/// 실패했거나 오지 않는 것의 받다 만 내용을 두는 시간
const KEEP_PART: u64 = 7 * 24 * 60 * 60 * 1000;
/// 보낸 쪽이 상대와 상태를 맞추는 간격
const RESYNC: Duration = Duration::from_secs(20);
/// 폰이 다음 조각을 이만큼 올리지 않으면 끊긴 것으로 본다
const STALLED: Duration = Duration::from_secs(15);
/// 한꺼번에 받는 수
const JOBS: usize = 3;

pub(crate) fn is_request(r: &Request) -> bool {
    matches!(r, Request::ListTransfers | Request::SendFiles { .. } | Request::ControlTransfer { .. } | Request::BrowseFolder { .. })
}

pub(crate) fn is_event(e: &Event) -> bool {
    matches!(e, Event::TransferChanged { .. } | Event::TransferRemoved { .. })
}

/// 이 상대와 파일을 주고받아도 되는지
pub(crate) fn allowed(remote: Option<&RemotePeer>) -> bool {
    remote.is_none_or(|p| p.account)
}

/// 디스크에 남기는 모양
#[derive(Serialize, Deserialize)]
struct Stored {
    info: Transfer,
    entries: Vec<TransferEntry>,
    #[serde(default)]
    sources: Vec<PathBuf>,
    #[serde(default)]
    phone: bool,
    #[serde(default)]
    hidden: bool,
}

struct Live {
    info: Transfer,
    /// 사용자가 목록에서 지웠다. 상대가 다시 알려 와도 또 받지 않게 얼마 동안 기억한다
    hidden: bool,
    /// 처음 알리거나 다시 보낼 때 참. 받는 쪽이 끝낸 것도 다시 받는다
    again: bool,
    /// 지금 도는 작업이 있다
    running: bool,
    next_at: Instant,
    tries: u32,
    reported: Option<Instant>,
}

pub struct Job {
    id: String,
    entries: Vec<TransferEntry>,
    /// 보내는 것이면 항목마다 원래 자리
    sources: Vec<PathBuf>,
    /// 상대가 폰이다: 내가 먼저 걸지 못한다
    phone: bool,
    live: Mutex<Live>,
    /// 늘면 내용을 옮기던 것이 모두 멈춘다 (취소했거나 새 연결이 왔다)
    turn: cell::Sender<u64>,
    /// 폰 브라우저가 끝까지 내려받은 파일들 (항목 번호)
    given: Mutex<HashSet<usize>>,
    /// 받은 것을 한 번에 하나만 쓴다
    writing: tokio::sync::Mutex<()>,
}

impl Job {
    fn new(s: Stored, again: bool) -> Arc<Self> {
        let live = Live { info: s.info, hidden: s.hidden, again, running: false, next_at: Instant::now(), tries: 0, reported: None };
        Arc::new(Self { id: live.info.id.clone(), entries: s.entries, sources: s.sources, phone: s.phone, live: Mutex::new(live), turn: cell::channel(0).0, given: Default::default(), writing: Default::default() })
    }

    pub fn info(&self) -> Transfer {
        self.live.lock().unwrap().info.clone()
    }

    fn halt(&self) {
        self.turn.send_modify(|n| *n += 1);
    }
}

pub struct Transfers {
    dir: PathBuf,
    jobs: Mutex<HashMap<String, Arc<Job>>>,
    events: broadcast::Sender<Event>,
    wake: Notify,
    http: OnceLock<reqwest::Client>,
}

impl Transfers {
    pub fn load(home: &Path, events: broadcast::Sender<Event>) -> Arc<Self> {
        let dir = home.join("transfers");
        let _ = std::fs::create_dir_all(&dir);
        let _ = crate::sys::set_mode(&dir, 0o700);
        let mut jobs = HashMap::new();
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "json")) {
            let read = std::fs::read(e.path()).ok().and_then(|b| serde_json::from_slice::<Stored>(&b).ok());
            let Some(mut s) = read else {
                warn!(event = "transfer_unreadable", file = %e.path().display());
                continue;
            };
            if s.info.state == TransferState::Moving {
                s.info.state = TransferState::Waiting;
            }
            jobs.insert(s.info.id.clone(), Job::new(s, false));
        }
        Arc::new(Self { dir, jobs: Mutex::new(jobs), events, wake: Notify::new(), http: OnceLock::new() })
    }

    fn http(&self) -> &reqwest::Client {
        self.http.get_or_init(|| {
            // tailnet.rs 와 같다: 암호 구현을 골라 두고, 상대는 tailnet 안이라 프록시를 거치지 않는다
            let _ = rustls::crypto::ring::default_provider().install_default();
            reqwest::Client::builder().connect_timeout(Duration::from_secs(5)).read_timeout(Duration::from_secs(20)).no_proxy().build().unwrap_or_default()
        })
    }

    fn save(&self, job: &Job) {
        let (info, hidden) = {
            let l = job.live.lock().unwrap();
            (l.info.clone(), l.hidden)
        };
        // 끝난 것은 내용 목록이 더 쓸모없다 (실패 · 취소는 다시 보낼 수 있어 남긴다)
        let done = info.state == TransferState::Done;
        let keep = Stored { info, hidden, phone: job.phone, entries: if done { vec![] } else { job.entries.clone() }, sources: if done { vec![] } else { job.sources.clone() } };
        let (to, tmp) = (self.dir.join(format!("{}.json", job.id)), self.dir.join(format!("{}.tmp", job.id)));
        let written = serde_json::to_vec(&keep).map_err(std::io::Error::other).and_then(|b| std::fs::write(&tmp, b)).and_then(|()| std::fs::rename(&tmp, &to));
        if let Err(e) = written {
            warn!(event = "transfer_save_failed", error = %e);
        }
    }

    fn add(&self, job: Arc<Job>) {
        self.save(&job);
        self.jobs.lock().unwrap().insert(job.id.clone(), job.clone());
        self.tell(&job);
        self.wake.notify_one();
    }

    fn get(&self, id: &str) -> Option<Arc<Job>> {
        self.jobs.lock().unwrap().get(id).cloned()
    }

    fn tell(&self, job: &Job) {
        let l = job.live.lock().unwrap();
        if !l.hidden {
            let _ = self.events.send(Event::TransferChanged { transfer: l.info.clone() });
        }
    }

    /// 상태를 바꾼다. 이미 끝난 것은 그대로 둔다. 바뀌었으면 참
    fn turn_to(&self, job: &Job, state: TransferState, error: Option<String>) -> bool {
        {
            let mut l = job.live.lock().unwrap();
            if l.info.state.ended() || (l.info.state == state && l.info.error == error) {
                return false;
            }
            (l.info.state, l.info.error) = (state, error);
            if state.ended() {
                l.info.ended_at = now_ms();
            }
            if state == TransferState::Done {
                l.info.done = l.info.size;
            }
        }
        if state.ended() {
            let i = job.info();
            info!(event = "transfer_ended", state = ?state, outgoing = i.outgoing, files = i.files, size = i.size, ms = i.ended_at.saturating_sub(i.at), error = i.error);
            job.halt();
            self.save(job);
        }
        self.tell(job);
        true
    }

    fn progress(&self, job: &Job, done: u64) {
        {
            let mut l = job.live.lock().unwrap();
            if l.info.state.ended() {
                return;
            }
            let fresh = l.info.state != TransferState::Moving;
            (l.info.state, l.info.error, l.info.done, l.tries) = (TransferState::Moving, None, done.min(l.info.size), 0);
            if !fresh && l.reported.is_some_and(|t| t.elapsed() < REPORT) {
                return;
            }
            l.reported = Some(Instant::now());
        }
        self.tell(job);
    }

    /// 옮기던 것이 끊겼다. 잠시 뒤 다시 한다
    fn wait(&self, job: &Job, why: Option<String>) {
        {
            let mut l = job.live.lock().unwrap();
            l.next_at = Instant::now() + Duration::from_secs(2) * 2u32.pow(l.tries.min(4));
            l.tries += 1;
        }
        self.turn_to(job, TransferState::Waiting, why);
    }

    fn list(&self) -> Vec<Transfer> {
        let jobs = self.jobs.lock().unwrap();
        let mut out: Vec<Transfer> = jobs.values().filter_map(|j| Some(j.live.lock().unwrap()).filter(|l| !l.hidden).map(|l| l.info.clone())).collect();
        out.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.id.cmp(&b.id)));
        out
    }

    /// 받다 만 내용을 지운다
    fn drop_part(&self, job: &Job) {
        let i = job.info();
        if let Some(folder) = i.folder.filter(|_| !i.outgoing) {
            let part = files::part_dir(Path::new(&folder), &job.id);
            if let Err(e) = std::fs::remove_dir_all(&part)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                warn!(event = "transfer_part_left", dir = %part.display(), error = %e);
            }
        }
    }

    /// 취소한 것의 받다 만 내용을 쓰던 것이 멈춘 뒤에 지운다. 그사이 다시 시작했으면 새로 받는 것이라 둔다
    async fn drop_canceled(&self, job: &Job) {
        let _writing = job.writing.lock().await;
        if job.info().state == TransferState::Canceled {
            self.drop_part(job);
        }
    }

    /// 오래된 것을 치운다
    fn tidy(&self) {
        let now = now_ms();
        let jobs: Vec<Arc<Job>> = self.jobs.lock().unwrap().values().cloned().collect();
        for job in jobs {
            let i = job.info();
            if i.state.ended() {
                if now.saturating_sub(i.ended_at) > KEEP_PART {
                    self.drop_part(&job);
                }
                if now.saturating_sub(i.ended_at) > KEEP {
                    self.jobs.lock().unwrap().remove(&job.id);
                    let _ = std::fs::remove_file(self.dir.join(format!("{}.json", job.id)));
                    let _ = self.events.send(Event::TransferRemoved { id: job.id.clone() });
                }
            } else if now.saturating_sub(i.at) > KEEP {
                self.turn_to(&job, TransferState::Failed, Some("한 달 동안 받지 않아 그만뒀어요".into()));
            }
        }
    }
}

fn describe(entries: &[TransferEntry]) -> (Vec<String>, u32, u32, u64) {
    let tops = entries.iter().filter(|e| e.path.len() == 1);
    (tops.clone().take(NAMES).map(|e| e.path[0].clone()).collect(), tops.count() as u32, entries.iter().filter(|e| e.size.is_some()).count() as u32, files::total(entries).unwrap_or(0))
}

/// 보낼 수 있는 기기. 컴퓨터 먼저, 폰은 뒤에
fn peers(server: &Server) -> Vec<TransferPeer> {
    let net = &server.remote.tailnet;
    let mut out: Vec<TransferPeer> = net
        .hosts()
        .into_iter()
        .filter(|h| h.version.is_some() || h.state != TailnetHostState::Silent)
        .map(|h| {
            let speaks = speaks(&h);
            TransferPeer { online: h.state == TailnetHostState::Ready && speaks, outdated: h.state == TailnetHostState::Outdated || (h.protocol.is_some() && !speaks), node: h.node, name: h.name, os: h.os, phone: false }
        })
        .collect();
    if let Some(s) = net.snapshot() {
        out.extend(s.mine().filter(|n| is_phone(&n.os)).map(|n| TransferPeer { node: n.id.clone(), name: n.name.clone(), os: n.os.clone(), phone: true, online: n.online, outdated: false }));
    }
    out
}

/// 이름을 아는 상대. 같은 계정이지만 thuminal 이 없는 기기(노트북의 브라우저 등)는 폰과 같이 다룬다: 내가 먼저 걸지 못한다
fn known(server: &Server, node: &str) -> Option<TransferPeer> {
    peers(server).into_iter().find(|p| p.node == node).or_else(|| {
        let s = server.remote.tailnet.snapshot()?;
        s.mine().find(|n| n.id == node).map(|n| TransferPeer { node: n.id.clone(), name: n.name.clone(), os: n.os.clone(), phone: true, online: n.online, outdated: false })
    })
}

fn is_phone(os: &str) -> bool {
    matches!(os, "android" | "ios")
}

fn speaks(h: &TailnetHost) -> bool {
    h.protocol.is_some_and(|(major, minor)| major == PROTOCOL_MAJOR && minor >= TRANSFER_PROTOCOL_MINOR)
}

/// 지금 닿는 컴퓨터의 주소
fn address(server: &Server, node: &str) -> Option<String> {
    server.remote.tailnet.hosts().into_iter().find(|h| h.node == node && h.state == TailnetHostState::Ready && speaks(h)).map(|h| h.address)
}

pub(crate) async fn request(server: &Server, remote: Option<&RemotePeer>, r: Request) -> std::result::Result<Response, ErrorBody> {
    let bad = |message: String| ErrorBody { code: ErrorCode::InvalidRequest, message };
    let me = &server.transfers;
    let asker = remote.and_then(|p| p.node()).map(str::to_string);
    match r {
        Request::ListTransfers => Ok(Response::Transfers { transfers: me.list(), peers: peers(server), me: asker }),
        Request::SendFiles { paths, to, folder } => {
            let to = to.or(asker).ok_or_else(|| bad("받을 기기를 골라 주세요".into()))?;
            send(server, paths.iter().map(|p| files::untilde(p)).collect(), &to, folder).await.map(|transfer| Response::Transfer { transfer }).map_err(bad)
        }
        Request::ControlTransfer { id, action } => control(server, &id, action).await.map(|()| Response::Ok).map_err(bad),
        Request::BrowseFolder { path, hidden } => {
            let view = tokio::task::spawn_blocking(move || files::browse(path.as_deref(), hidden)).await;
            view.map_err(|e| ErrorBody { code: ErrorCode::Internal, message: e.to_string() })?.map(|folder| Response::Folder { folder }).map_err(bad)
        }
        _ => Err(bad("파일 보내기 요청이 아니에요".into())),
    }
}

async fn send(server: &Server, paths: Vec<PathBuf>, to: &str, folder: Option<String>) -> Result<Transfer> {
    let peer = known(server, to).ok_or("그 기기를 찾지 못했어요. 같은 Tailscale 계정인지 확인해 주세요")?;
    if peer.outdated {
        return Err(format!("{}의 thuminal을 업데이트하면 파일을 보낼 수 있어요", peer.name));
    }
    if server.remote.status().listening.is_empty() {
        return Err("이 컴퓨터의 원격 접속이 꺼져 있어 상대가 받아 갈 수 없어요. 설정 → 원격 접속에서 켜 주세요".into());
    }
    let (entries, sources) = tokio::task::spawn_blocking(move || files::walk(&paths)).await.map_err(|e| e.to_string())??;
    let (names, tops, count, size) = describe(&entries);
    let info = Transfer {
        id: crate::remote::random_hex(12),
        outgoing: true,
        peer: peer.node,
        peer_name: peer.name,
        names,
        tops,
        files: count,
        size,
        done: 0,
        state: TransferState::Waiting,
        error: None,
        folder,
        at: now_ms(),
        ended_at: 0,
    };
    info!(event = "transfer_started", files = count, size, phone = peer.phone);
    let job = Job::new(Stored { info: info.clone(), entries, sources, phone: peer.phone, hidden: false }, true);
    server.transfers.add(job);
    Ok(info)
}

async fn control(server: &Server, id: &str, action: TransferAction) -> Result<()> {
    let me = &server.transfers;
    let job = me.get(id).ok_or("없는 전송이에요")?;
    let i = job.info();
    match action {
        TransferAction::Cancel => {
            if me.turn_to(&job, TransferState::Canceled, None) {
                me.drop_canceled(&job).await;
                wire::tell_peer(server, &job).await;
            }
            Ok(())
        }
        TransferAction::Remove => {
            if !i.state.ended() {
                return Err("보내는 중인 것은 먼저 취소해 주세요".into());
            }
            job.live.lock().unwrap().hidden = true;
            me.drop_part(&job);
            me.save(&job);
            let _ = me.events.send(Event::TransferRemoved { id: id.into() });
            Ok(())
        }
        TransferAction::Retry if !i.state.ended() => {
            job.live.lock().unwrap().next_at = Instant::now();
            me.wake.notify_one();
            Ok(())
        }
        TransferAction::Retry if i.state == TransferState::Done => Err("이미 다 보냈어요".into()),
        TransferAction::Retry if i.outgoing => again(server, &job).await,
        TransferAction::Retry => wire::ask_again(server, &job).await,
    }
}

/// 실패했거나 취소한 것을 다시 보낸다. 그사이 파일이 바뀌었으면 새로 훑어 새 것으로 보낸다
async fn again(server: &Server, job: &Arc<Job>) -> Result<()> {
    let me = &server.transfers;
    let j = job.clone();
    if tokio::task::spawn_blocking(move || files::unchanged(&j.entries, &j.sources)).await.unwrap_or(false) {
        revive(me, job);
        return Ok(());
    }
    let tops = job.entries.iter().zip(&job.sources).filter(|(e, _)| e.path.len() == 1).map(|(_, at)| at.clone()).collect();
    let i = job.info();
    send(server, tops, &i.peer, i.folder).await?;
    job.live.lock().unwrap().hidden = true;
    me.save(job);
    let _ = me.events.send(Event::TransferRemoved { id: job.id.clone() });
    Ok(())
}

/// 끝난 것을 다시 기다리는 상태로 되돌린다
fn revive(me: &Transfers, job: &Job) {
    {
        let mut l = job.live.lock().unwrap();
        (l.info.state, l.info.error, l.info.ended_at, l.hidden, l.again) = (TransferState::Waiting, None, 0, false, true);
        (l.next_at, l.tries) = (Instant::now(), 0);
    }
    me.save(job);
    me.tell(job);
    me.wake.notify_one();
}

/// 데몬이 도는 동안 기다리던 것을 보내고 받는다
pub async fn watch(server: Arc<Server>) {
    let me = server.transfers.clone();
    let mut events = me.events.subscribe();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut n = 0u64;
    loop {
        tokio::select! {
            _ = me.wake.notified() => {}
            _ = tick.tick() => {
                if n.is_multiple_of(3600) {
                    let me = me.clone();
                    let _ = tokio::task::spawn_blocking(move || me.tidy()).await;
                }
                n += 1;
            }
            e = events.recv() => match e {
                // 꺼져 있던 컴퓨터가 켜졌을 수 있다
                Ok(Event::TailnetHostsChanged) => {
                    for j in me.jobs.lock().unwrap().values() {
                        j.live.lock().unwrap().next_at = Instant::now();
                    }
                }
                Err(broadcast::error::RecvError::Closed) => return,
                _ => continue,
            },
        }
        let jobs: Vec<Arc<Job>> = me.jobs.lock().unwrap().values().cloned().collect();
        let mut pulling = jobs.iter().filter(|j| Some(j.live.lock().unwrap()).is_some_and(|l| l.running && !l.info.outgoing)).count();
        for job in jobs {
            let (outgoing, peer) = {
                let l = job.live.lock().unwrap();
                if l.info.state.ended() || l.running || Instant::now() < l.next_at {
                    continue;
                }
                (l.info.outgoing, l.info.peer.clone())
            };
            if job.phone {
                // 처음 한 번 알린다. 폰은 앱을 열 때도 묻는다
                if outgoing && std::mem::take(&mut job.live.lock().unwrap().again) {
                    let (server, peer) = (server.clone(), peer);
                    tokio::spawn(async move { server.remote.push.send_files(&peer).await });
                }
                if !outgoing && job.writing.try_lock().is_ok() && Some(job.live.lock().unwrap()).is_some_and(|l| l.info.state == TransferState::Moving && l.reported.is_some_and(|t| t.elapsed() > STALLED)) {
                    me.turn_to(&job, TransferState::Waiting, Some(wire::CUT.into()));
                }
                continue;
            }
            let Some(address) = address(&server, &peer) else { continue };
            if !outgoing {
                if pulling >= JOBS {
                    continue;
                }
                pulling += 1;
            }
            job.live.lock().unwrap().running = true;
            let server = server.clone();
            tokio::spawn(async move {
                if outgoing {
                    wire::offer(&server, &job, &address).await;
                } else {
                    wire::pull(&server, &job, &address).await;
                }
                job.live.lock().unwrap().running = false;
                server.transfers.wake.notify_one();
            });
        }
    }
}
