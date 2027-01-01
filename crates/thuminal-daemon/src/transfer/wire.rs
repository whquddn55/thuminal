//! 네트워크 쪽: `/api/transfer` 와, 그 주소로 다른 데몬에 거는 것.
//!
//! | 요청 | 누가 | 무엇 |
//! |---|---|---|
//! | `POST /api/transfer` | 보내는 쪽 | 목록([`Offer`])을 알린다. 이미 아는 것이면 상태만 답한다 |
//! | `GET /api/transfer` | 폰 | 나에게 온, 아직 받지 않은 것들 |
//! | `GET /api/transfer/<id>` | 양쪽 | 상태와 받은 데. 받을 것이면 파일 목록도 |
//! | `POST /api/transfer/<id>/state` | 양쪽 | 끝났다 · 그만둔다 · 다시 보내 달라 |
//! | `GET /api/transfer/<id>/data` | 받는 쪽 | `Range` 의 시작부터 끝까지 |
//! | `PUT /api/transfer/<id>/data?at=` | 폰 | 그 자리부터 올린다. 자리가 다르면 409 와 맞는 자리 |
//! | `GET /api/transfer/<id>/file/<번호>` | 폰 브라우저 | 파일 하나를 내려받는다 |
//!
//! 같은 계정 기기만 부를 수 있고, 그 기기가 주고받는 것만 보인다. 남의 것은 없는 것과 똑같이 답한다.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes, to_bytes};
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use futures_util::{Stream, StreamExt};
use serde::{Deserialize, Serialize};
use thuminal_protocol::{CLIENT_HEADER, TransferEntry, TransferState};
use tokio::sync::{mpsc, oneshot};
use tracing::{debug, warn};

use super::files::{self, Sink, Source};
use super::{Job, RESYNC, Stored, Transfers, address, again, describe, known, revive};
use crate::remote::{Caller, unauthorized};
use crate::server::Server;
use crate::session::now_ms;

/// 데몬이 거는 요청의 [`CLIENT_HEADER`] 값
const DAEMON: &str = "daemon";
const CHUNK: usize = 256 * 1024;
/// 파일 목록의 크기 한도
const LIST_MAX: usize = 64 * 1024 * 1024;
const ASK: Duration = Duration::from_secs(30);
pub(super) const CUT: &str = "연결이 끊겼어요. 다시 연결되면 이어서 보내요";

pub(crate) fn routes() -> axum::Router<Arc<Server>> {
    axum::Router::new()
        .route("/api/transfer", get(waiting).post(offered))
        .route("/api/transfer/{id}", get(look))
        .route("/api/transfer/{id}/state", post(told))
        .route("/api/transfer/{id}/data", get(give).put(take))
        .route("/api/transfer/{id}/file/{index}", get(give_file))
}

#[derive(Serialize, Deserialize)]
struct Offer {
    id: String,
    entries: Vec<TransferEntry>,
    #[serde(default)]
    folder: Option<String>,
    /// 폰이 정한 자기 이름
    #[serde(default)]
    name: Option<String>,
    /// 받는 쪽이 그만둔 것이어도 다시 받아 달라
    #[serde(default)]
    again: bool,
}

/// 한쪽이 아는 상태
#[derive(Debug, Serialize, Deserialize)]
struct Status {
    state: TransferState,
    #[serde(default)]
    done: u64,
    #[serde(default)]
    error: Option<String>,
}

impl Status {
    fn of(job: &Job) -> Self {
        let i = job.info();
        Self { state: i.state, done: i.done, error: i.error }
    }
}

fn gone(job: &Job) -> Response {
    (StatusCode::GONE, axum::Json(Status::of(job))).into_response()
}

fn missing() -> Response {
    (StatusCode::NOT_FOUND, "없는 전송이에요").into_response()
}

/// 이 기기가 주고받는 것인지 보고 찾는다
fn find(server: &Server, caller: &Caller, id: &str) -> Result<Arc<Job>, Response> {
    let node = caller.node().ok_or_else(unauthorized)?;
    server.transfers.get(id).filter(|j| j.live.lock().unwrap().info.peer == node).ok_or_else(missing)
}

// ───────────── 받는 문 ─────────────

async fn waiting(State(server): State<Arc<Server>>, caller: Caller) -> Response {
    let Some(node) = caller.node() else { return unauthorized() };
    let mine: Vec<_> = server.transfers.list().into_iter().filter(|t| t.outgoing && t.peer == node && !t.state.ended()).collect();
    ([(header::CACHE_CONTROL, "no-store")], axum::Json(serde_json::json!({ "computer": server.workspace.computer_name(), "transfers": mine }))).into_response()
}

async fn look(State(server): State<Arc<Server>>, caller: Caller, UrlPath(id): UrlPath<String>) -> Response {
    let job = match find(&server, &caller, &id) {
        Ok(j) => j,
        Err(r) => return r,
    };
    let s = Status::of(&job);
    let entries = if job.info().outgoing { &job.entries[..] } else { &[] };
    ([(header::CACHE_CONTROL, "no-store")], axum::Json(serde_json::json!({ "state": s.state, "done": s.done, "error": s.error, "entries": entries }))).into_response()
}

async fn offered(State(server): State<Arc<Server>>, caller: Caller, headers: HeaderMap, body: Body) -> Response {
    let Some(node) = caller.node().map(str::to_string) else { return unauthorized() };
    let refuse = |why: String| (StatusCode::BAD_REQUEST, why).into_response();
    let Ok(body) = to_bytes(body, LIST_MAX).await else { return refuse("파일 목록이 너무 커요".into()) };
    let Ok(offer) = serde_json::from_slice::<Offer>(&body) else { return refuse("파일 목록이 잘못됐어요".into()) };
    // 이 이름으로 파일을 만든다
    if !(16..=64).contains(&offer.id.len()) || !offer.id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return refuse("전송 번호가 잘못됐어요".into());
    }
    let me = &server.transfers;
    if address(&server, &node).is_none() {
        // 방금 켜진 컴퓨터면 아직 주소를 모른다
        let server = server.clone();
        tokio::spawn(async move { crate::tailnet::poll(&server, true).await });
    }
    if let Some(job) = me.get(&offer.id) {
        let i = job.info();
        if i.peer != node || i.outgoing {
            return refuse("전송 번호가 겹쳐요".into());
        }
        if offer.again && matches!(i.state, TransferState::Failed | TransferState::Canceled) {
            if let Err(why) = files::receiving_folder(i.folder.as_deref(), i.size) {
                return refuse(why);
            }
            revive(me, &job);
        }
        return axum::Json(Status::of(&job)).into_response();
    }
    let peer = known(&server, &node);
    // 데몬이 알린 것이 아니면 (폰 · 브라우저) 당겨 올 수 없으니 그쪽이 올린다
    let phone = headers.get(CLIENT_HEADER).is_none_or(|v| v != DAEMON);
    let called = offer.name.map(|n| n.trim().chars().filter(|c| !c.is_control()).take(40).collect::<String>()).filter(|n| phone && !n.is_empty());
    let name = called.or(peer.map(|p| p.name)).unwrap_or_else(|| "다른 기기".into());
    let (id, entries, asked) = (offer.id, offer.entries, offer.folder);
    let made = tokio::task::spawn_blocking(move || {
        files::check(&entries)?;
        let (names, tops, count, size) = describe(&entries);
        let folder = files::receiving_folder(asked.as_deref(), size)?;
        let info = thuminal_protocol::Transfer {
            id,
            outgoing: false,
            peer: node,
            peer_name: name,
            names,
            tops,
            files: count,
            size,
            done: 0,
            state: TransferState::Waiting,
            error: None,
            folder: Some(folder.to_string_lossy().into_owned()),
            at: now_ms(),
            ended_at: 0,
        };
        Ok::<_, String>(Job::new(Stored { info, entries, sources: vec![], phone, hidden: false }, false))
    });
    match made.await.unwrap_or_else(|e| Err(e.to_string())) {
        Ok(job) => {
            me.add(job.clone());
            // 폰이 올릴 것이 없는 목록(빈 파일 · 빈 폴더)은 여기서 끝난다
            if phone && job.info().size == 0 {
                finish(me, &job, write(me, &job, None, futures_util::stream::empty::<Result<Bytes, std::io::Error>>()).await);
            }
            axum::Json(Status::of(&job)).into_response()
        }
        Err(why) => refuse(why),
    }
}

/// 상대가 알려 온 상태. `waiting` 은 다시 보내 달라는 것이다
async fn told(State(server): State<Arc<Server>>, caller: Caller, UrlPath(id): UrlPath<String>, axum::Json(s): axum::Json<Status>) -> Response {
    let job = match find(&server, &caller, &id) {
        Ok(j) => j,
        Err(r) => return r,
    };
    let me = &server.transfers;
    let outgoing = job.info().outgoing;
    match s.state {
        TransferState::Waiting if outgoing => {
            if !job.info().state.ended() {
                return StatusCode::NO_CONTENT.into_response();
            }
            return match again(&server, &job).await {
                Ok(()) => StatusCode::NO_CONTENT.into_response(),
                Err(why) => (StatusCode::BAD_REQUEST, why).into_response(),
            };
        }
        // 다 받았는지는 받는 쪽만 안다
        TransferState::Done if !outgoing => {}
        state if state.ended() => heard(me, &job, state, s.error).await,
        _ => {}
    }
    StatusCode::NO_CONTENT.into_response()
}

/// 상대가 끝낸 것을 여기서도 끝낸다
async fn heard(me: &Transfers, job: &Job, state: TransferState, error: Option<String>) {
    let outgoing = job.info().outgoing;
    let error = match state {
        TransferState::Canceled => Some(if outgoing { "받는 쪽에서 취소했어요" } else { "보낸 쪽에서 취소했어요" }.to_string()),
        TransferState::Failed => Some(error.map_or_else(|| "상대 기기에서 실패했어요".into(), |e| e.chars().take(300).collect())),
        _ => None,
    };
    me.turn_to(job, state, error);
    if state == TransferState::Canceled && !outgoing {
        me.drop_canceled(job).await;
    }
}

fn range_start(headers: &HeaderMap) -> Option<u64> {
    headers.get(header::RANGE)?.to_str().ok()?.strip_prefix("bytes=")?.split('-').next()?.parse().ok()
}

/// 블로킹 스레드에서 읽어 스트림으로 낸다. `next` 가 빈 조각을 주면 끝이다
fn stream(mut next: impl FnMut(&mut [u8]) -> Result<usize, String> + Send + 'static) -> impl Stream<Item = std::io::Result<Bytes>> + Send {
    let (tx, rx) = mpsc::channel(4);
    tokio::task::spawn_blocking(move || {
        let mut buf = vec![0u8; CHUNK];
        loop {
            let got = next(&mut buf);
            let stop = !matches!(got, Ok(n) if n > 0);
            let item = match got {
                Ok(0) => break,
                Ok(n) => Ok(Bytes::copy_from_slice(&buf[..n])),
                Err(e) => Err(std::io::Error::other(e)),
            };
            if tx.blocking_send(item).is_err() || stop {
                break;
            }
        }
    });
    futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|b| (b, rx)) })
}

async fn give(State(server): State<Arc<Server>>, caller: Caller, UrlPath(id): UrlPath<String>, headers: HeaderMap) -> Response {
    let job = match find(&server, &caller, &id) {
        Ok(j) if j.info().outgoing => j,
        Ok(_) => return missing(),
        Err(r) => return r,
    };
    let info = job.info();
    if info.state.ended() {
        return gone(&job);
    }
    let start = range_start(&headers).unwrap_or(0);
    if start > info.size {
        return (StatusCode::RANGE_NOT_SATISFIABLE, [(header::CONTENT_RANGE, format!("bytes */{}", info.size))]).into_response();
    }
    // 같은 것을 다시 받으러 왔다. 앞의 연결은 끊긴 것이다
    job.halt();
    let turn = job.turn.subscribe();
    let (me, j) = (server.transfers.clone(), job.clone());
    let mut at = start;
    let mut source = Source::new(&job.entries, start);
    let mut watch = Left { me: me.clone(), job: job.clone(), turn: turn.clone(), whole: start == info.size };
    let body = stream(move |buf| {
        if turn.has_changed().unwrap_or(true) {
            return Err("그만뒀어요".into());
        }
        match source.next(&j.entries, &j.sources, buf) {
            Ok(n) => {
                at += n as u64;
                watch.gave(at);
                me.progress(&j, at);
                Ok(n)
            }
            Err(why) => {
                me.turn_to(&j, TransferState::Failed, Some(why.clone()));
                Err(why)
            }
        }
    });
    let mut res = Body::from_stream(body).into_response();
    *res.status_mut() = StatusCode::PARTIAL_CONTENT;
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/octet-stream"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::CONTENT_LENGTH, (info.size - start).into());
    if info.size > start
        && let Ok(v) = HeaderValue::from_str(&format!("bytes {start}-{}/{}", info.size - 1, info.size))
    {
        h.insert(header::CONTENT_RANGE, v);
    }
    res
}

/// 내주던 것이 다 가지 못하고 끝나면 기다리는 상태로 되돌린다
struct Left {
    me: Arc<Transfers>,
    job: Arc<Job>,
    turn: tokio::sync::watch::Receiver<u64>,
    whole: bool,
}

impl Left {
    fn gave(&mut self, at: u64) {
        self.whole = at >= self.job.info().size;
    }
}

impl Drop for Left {
    fn drop(&mut self) {
        // 새 연결이 이어 받고 있으면 그쪽이 알린다
        if !self.whole && !self.turn.has_changed().unwrap_or(true) {
            self.me.turn_to(&self.job, TransferState::Waiting, Some(CUT.into()));
        }
    }
}

/// 파일 하나를 내려받는다 (폰 브라우저 · 아이폰). 모두 끝까지 주면 다 보낸 것으로 친다
async fn give_file(State(server): State<Arc<Server>>, caller: Caller, UrlPath((id, index)): UrlPath<(String, usize)>, headers: HeaderMap) -> Response {
    let job = match find(&server, &caller, &id) {
        Ok(j) if j.info().outgoing => j,
        Ok(_) => return missing(),
        Err(r) => return r,
    };
    if job.info().state.ended() {
        return (StatusCode::GONE, "이미 받았거나 취소한 파일이에요").into_response();
    }
    let Some((name, size)) = job.entries.get(index).and_then(|e| Some((e.path.last()?.clone(), e.size?))) else { return missing() };
    let (first, last, part) = match headers.get(header::RANGE).and_then(|v| v.to_str().ok()) {
        None => (0, size, false),
        Some(r) => match thuminal_protocol::media::parse_range(r, size) {
            Some((a, b)) => (a, b + 1, true),
            None => return (StatusCode::RANGE_NOT_SATISFIABLE, [(header::CONTENT_RANGE, format!("bytes */{size}"))]).into_response(),
        },
    };
    let (me, j, turn) = (server.transfers.clone(), job.clone(), job.turn.subscribe());
    let mut left = last - first;
    let mut source = Source::at(index, first);
    let served = move |me: &Transfers, j: &Job| {
        let mut given = j.given.lock().unwrap();
        given.insert(index);
        let all = j.entries.iter().enumerate().all(|(i, e)| e.size.is_none() || given.contains(&i));
        let done = given.iter().filter_map(|i| j.entries[*i].size).sum();
        drop(given);
        me.progress(j, done);
        if all {
            me.turn_to(j, TransferState::Done, None);
        }
    };
    if size == 0 {
        served(&me, &j);
    }
    let body = stream(move |buf| {
        if left == 0 {
            return Ok(0);
        }
        if turn.has_changed().unwrap_or(true) {
            return Err("그만뒀어요".into());
        }
        let room = left.min(buf.len() as u64) as usize;
        let n = source.next(&j.entries, &j.sources, &mut buf[..room]).inspect_err(|why| {
            me.turn_to(&j, TransferState::Failed, Some(why.clone()));
        })?;
        left -= n as u64;
        if left == 0 && last == size {
            served(&me, &j);
        }
        Ok(n)
    });
    let mut res = Body::from_stream(body).into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/octet-stream"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    h.insert(header::CONTENT_LENGTH, (last - first).into());
    if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename*=UTF-8''{}", percent(&name))) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    if part && let Ok(v) = HeaderValue::from_str(&format!("bytes {first}-{}/{size}", last - 1)) {
        h.insert(header::CONTENT_RANGE, v);
        *res.status_mut() = StatusCode::PARTIAL_CONTENT;
    }
    res
}

/// 주소에 쓸 수 있는 글자만 남기고 나머지는 `%XX` 로 적는다
fn percent(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

#[derive(Deserialize)]
struct At {
    #[serde(default)]
    at: u64,
}

async fn take(State(server): State<Arc<Server>>, caller: Caller, UrlPath(id): UrlPath<String>, Query(q): Query<At>, body: Body) -> Response {
    let job = match find(&server, &caller, &id) {
        Ok(j) if j.phone && !j.info().outgoing => j,
        Ok(_) => return missing(),
        Err(r) => return r,
    };
    if job.info().state == TransferState::Done {
        return axum::Json(Status::of(&job)).into_response();
    }
    if job.info().state.ended() {
        return gone(&job);
    }
    let me = &server.transfers;
    let wrote = write(me, &job, Some(q.at), body.into_data_stream()).await;
    let moved = matches!(wrote, Wrote::Elsewhere);
    finish(me, &job, wrote);
    let s = Status::of(&job);
    match s.state {
        _ if moved => (StatusCode::CONFLICT, axum::Json(s)).into_response(),
        TransferState::Failed | TransferState::Canceled => gone(&job),
        _ => axum::Json(s).into_response(),
    }
}

// ───────────── 받아 쓰기 ─────────────

enum Wrote {
    /// 다 받아 이 이름들로 두었다
    Whole(Vec<String>),
    /// 여기까지 받고 끊겼다
    Part,
    /// 폰이 한 조각을 다 올렸다. 곧 다음 조각이 온다
    Piece,
    /// 받을 자리가 아니다. 맞는 자리는 일의 `done` 에 적어 뒀다
    Elsewhere,
    /// 이 컴퓨터에 쓰지 못했다
    Broken(String),
}

/// 온 것을 디스크에 쓴다. 디스크는 블로킹 스레드에서 쓰고, 밀리면 네트워크가 기다린다
struct Writer {
    tx: mpsc::Sender<Bytes>,
    task: tokio::task::JoinHandle<std::io::Result<Option<Vec<String>>>>,
    start: u64,
}

impl Writer {
    async fn open(me: &Arc<Transfers>, job: &Arc<Job>) -> Result<Self, String> {
        let (tx, mut rx) = mpsc::channel::<Bytes>(16);
        let (ready, started) = oneshot::channel();
        let (me, j) = (me.clone(), job.clone());
        let task = tokio::task::spawn_blocking(move || {
            let folder = j.info().folder.unwrap_or_default();
            let mut sink = Sink::open(&j.entries, folder.as_ref(), &j.id)?;
            let size = files::total(&j.entries).unwrap_or(0);
            let _ = ready.send(sink.done);
            while let Some(b) = rx.blocking_recv() {
                sink.write(&b)?;
                me.progress(&j, sink.done);
            }
            if sink.done < size || j.info().state.ended() {
                return Ok(None);
            }
            sink.place().map(Some)
        });
        match started.await {
            Ok(start) => Ok(Self { tx, task, start }),
            Err(_) => Err(task.await.map_or_else(|e| e.to_string(), |r| r.err().map_or_else(String::new, |e| files::reason(&e)))),
        }
    }

    async fn close(self) -> Wrote {
        drop(self.tx);
        match self.task.await {
            Ok(Ok(Some(names))) => Wrote::Whole(names),
            Ok(Ok(None)) => Wrote::Part,
            Ok(Err(e)) => Wrote::Broken(files::reason(&e)),
            Err(e) => Wrote::Broken(e.to_string()),
        }
    }
}

/// 스트림을 끝까지 쓴다. 취소하거나 같은 것을 다른 연결이 이어 오면 멈춘다
async fn write<E>(me: &Arc<Transfers>, job: &Arc<Job>, at: Option<u64>, body: impl Stream<Item = Result<Bytes, E>>) -> Wrote {
    // 앞의 연결이 끊긴 줄 모르고 붙들고 있을 수 있다
    job.halt();
    let mut turn = job.turn.subscribe();
    let _writing = job.writing.lock().await;
    let w = match Writer::open(me, job).await {
        Ok(w) => w,
        Err(why) => return Wrote::Broken(why),
    };
    if at.is_some_and(|at| at != w.start) {
        let start = w.start;
        me.progress(job, start);
        drop(w);
        return Wrote::Elsewhere;
    }
    let clean = pour(&w, &mut turn, body).await;
    match w.close().await {
        Wrote::Part if clean => Wrote::Piece,
        wrote => wrote,
    }
}

/// 상대가 보낸 것을 끝까지 받았으면 참
async fn pour<E>(w: &Writer, turn: &mut tokio::sync::watch::Receiver<u64>, body: impl Stream<Item = Result<Bytes, E>>) -> bool {
    let mut body = std::pin::pin!(body);
    loop {
        tokio::select! {
            _ = turn.changed() => return false,
            b = body.next() => match b {
                Some(Ok(b)) => if w.tx.send(b).await.is_err() { return false },
                Some(Err(_)) => return false,
                None => return true,
            },
        }
    }
}

fn finish(me: &Transfers, job: &Job, wrote: Wrote) {
    match wrote {
        Wrote::Whole(names) => {
            {
                let mut l = job.live.lock().unwrap();
                l.info.names = names.into_iter().take(super::NAMES).collect();
            }
            me.turn_to(job, TransferState::Done, None);
        }
        Wrote::Part => me.wait(job, Some(CUT.into())),
        Wrote::Elsewhere | Wrote::Piece => {}
        Wrote::Broken(why) => {
            me.turn_to(job, TransferState::Failed, Some(format!("받은 파일을 쓰지 못했어요: {why}")));
            // 가득 찬 디스크에 받다 만 것까지 남기지 않는다
            if job.info().state == TransferState::Failed {
                me.drop_part(job);
            }
        }
    }
}

// ───────────── 거는 쪽 ─────────────

/// 보낼 목록을 알리고 상대의 상태에 맞춘다
pub(super) async fn offer(server: &Server, job: &Arc<Job>, address: &str) {
    let me = &server.transfers;
    let again = job.live.lock().unwrap().again;
    let offer = Offer { id: job.id.clone(), entries: job.entries.clone(), folder: job.info().folder, name: None, again };
    let sent = me.http().post(format!("http://{address}/api/transfer")).header(CLIENT_HEADER, DAEMON).timeout(ASK).json(&offer).send().await;
    let res = match sent {
        Ok(r) => r,
        Err(e) => {
            debug!(event = "transfer_offer_failed", error = %e);
            return me.wait(job, None);
        }
    };
    let code = res.status();
    if code == StatusCode::BAD_REQUEST {
        let why = res.text().await.unwrap_or_default();
        me.turn_to(job, TransferState::Failed, Some(why));
        return;
    }
    let Ok(s) = res.json::<Status>().await else {
        warn!(event = "transfer_offer_refused", %code);
        return me.wait(job, Some("상대 컴퓨터가 아직 받지 못해요. 잠시 뒤 다시 해 볼게요".into()));
    };
    {
        let mut l = job.live.lock().unwrap();
        (l.again, l.tries, l.next_at) = (false, 0, Instant::now() + RESYNC);
    }
    if s.state.ended() {
        heard(me, job, s.state, s.error).await;
    }
}

/// 상대가 가진 것을 받은 데부터 끝까지 당겨 온다
pub(super) async fn pull(server: &Server, job: &Arc<Job>, address: &str) {
    let me = &server.transfers;
    let mut turn = job.turn.subscribe();
    let wrote = {
        let _writing = job.writing.lock().await;
        match Writer::open(me, job).await {
            Err(why) => Wrote::Broken(why),
            Ok(w) => {
                let mut ended = None;
                if w.start < job.info().size {
                    let ask = me.http().get(format!("http://{address}/api/transfer/{}/data", job.id)).header(CLIENT_HEADER, DAEMON).header("range", format!("bytes={}-", w.start));
                    match ask.send().await {
                        Ok(r) if r.status() == StatusCode::PARTIAL_CONTENT => {
                            pour(&w, &mut turn, r.bytes_stream()).await;
                        }
                        Ok(r) if r.status() == StatusCode::GONE => ended = r.json::<Status>().await.ok(),
                        Ok(r) if r.status() == StatusCode::NOT_FOUND => ended = Some(Status { state: TransferState::Canceled, done: 0, error: None }),
                        Ok(r) => warn!(event = "transfer_pull_refused", status = %r.status()),
                        Err(e) => debug!(event = "transfer_pull_failed", error = %e),
                    }
                }
                let wrote = w.close().await;
                if let Some(s) = ended {
                    // 보낸 쪽은 다 보냈다고 아는데 여기에는 없다
                    let state = if s.state == TransferState::Done { TransferState::Failed } else { s.state };
                    drop(_writing);
                    return heard(me, job, state, s.error).await;
                }
                wrote
            }
        }
    };
    finish(me, job, wrote);
    if job.info().state.ended() {
        tell_peer(server, job).await;
    }
}

/// 여기서 끝난 것을 상대에게 알린다. 닿지 않으면 다음에 맞춰진다 (보낸 쪽이 다시 알리거나, 받는 쪽이 다시 당길 때)
pub(super) async fn tell_peer(server: &Server, job: &Job) {
    let _ = tell(server, job, &Status::of(job)).await;
}

async fn tell(server: &Server, job: &Job, s: &Status) -> Result<(), String> {
    const AWAY: &str = "상대 컴퓨터에 연결되지 않아요. 켜져 있는지 확인해 주세요";
    if job.phone {
        return Ok(());
    }
    let address = address(server, &job.info().peer).ok_or(AWAY)?;
    let sent = server.transfers.http().post(format!("http://{address}/api/transfer/{}/state", job.id)).header(CLIENT_HEADER, DAEMON).timeout(ASK).json(s).send().await;
    let res = sent.map_err(|_| AWAY)?;
    match res.status() {
        s if s.is_success() => Ok(()),
        StatusCode::BAD_REQUEST => Err(res.text().await.unwrap_or_default()),
        StatusCode::NOT_FOUND => Err("보낸 컴퓨터에 남아 있지 않아요".into()),
        s => Err(format!("상대 컴퓨터가 받아 주지 않았어요 ({s})")),
    }
}

/// 받지 못한 것을 다시 보내 달라고 한다
pub(super) async fn ask_again(server: &Server, job: &Arc<Job>) -> Result<(), String> {
    if job.phone {
        return Err("폰에서 다시 보내 주세요".into());
    }
    tell(server, job, &Status { state: TransferState::Waiting, done: 0, error: None }).await
}
