//! 다른 컴퓨터에 있는 내용 받기 (`GET /api/clip/<해시>`).
//!
//! 4MB 씩 나눠 받아 `part/<해시>` 에 이어 쓴다. 끊기거나 데몬이 다시 떠도 받은 데서 잇는다. 다 받으면 해시를 맞춰 보고
//! `blobs/` 로 옮긴다. 만든 컴퓨터가 꺼져 있으면 같은 것을 가진 다른 컴퓨터에서 받는다.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use futures_util::{StreamExt, TryStreamExt};
use thuminal_protocol::{CLIENT_HEADER, ClipBlob, Event};
use tokio::sync::Notify;
use tracing::{debug, info};

use super::store::Copy;
use super::{Clipboard, FETCH_KEEP, Result, files, now_ms};

const PART: u64 = 4 * 1024 * 1024;
/// 한꺼번에 받는 기록 수와, 기록 하나에서 한꺼번에 받는 파일 수
const JOBS: usize = 3;
const FILES: usize = 4;
/// 이만큼 아무것도 오지 않으면 끊긴 것으로 본다
const SILENT: Duration = Duration::from_secs(20);
/// 진행을 알리는 간격
const REPORT: Duration = Duration::from_millis(250);

#[derive(Default)]
struct Job {
    received: u64,
    error: Option<String>,
    /// 받는 중이면 그 작업과 받는 해시들
    running: Option<(tokio::task::AbortHandle, HashSet<String>)>,
    tries: u32,
    retry_at: Option<Instant>,
    /// 사용자가 멈췄다
    stopped: bool,
    reported: Option<Instant>,
}

/// 화면에 보일 받기 상태
#[derive(Default)]
pub struct View {
    pub received: u64,
    pub error: Option<String>,
    pub stopped: bool,
}

#[derive(Default)]
pub struct Jobs {
    jobs: Mutex<HashMap<u64, Job>>,
    wake: Notify,
    http: OnceLock<reqwest::Client>,
}

impl Jobs {
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    pub fn get(&self, id: u64) -> View {
        self.jobs.lock().unwrap().get(&id).map(|j| View { received: j.received, error: j.error.clone(), stopped: j.stopped }).unwrap_or_default()
    }

    /// 실패해 기다리던 것도 바로 다시 받는다
    pub fn retry(&self) {
        for j in self.jobs.lock().unwrap().values_mut() {
            (j.retry_at, j.tries) = (None, 0);
        }
        self.wake();
    }

    fn client(&self) -> &reqwest::Client {
        self.http.get_or_init(|| {
            // tailnet.rs 와 같다: 암호 구현을 골라 두고, 상대는 tailnet 안이라 프록시를 거치지 않는다
            let _ = rustls::crypto::ring::default_provider().install_default();
            reqwest::Client::builder().connect_timeout(Duration::from_secs(5)).read_timeout(SILENT).no_proxy().build().unwrap_or_default()
        })
    }
}

impl Clipboard {
    /// 커서 받지 않은 것을 받거나, 받던 것을 멈춘다
    pub(super) fn want(self: &Arc<Self>, id: u64, stop: bool) -> Result<()> {
        let c = self.get(id)?;
        let now = now_ms();
        self.store()?.want(id, if stop { 0 } else { now }, if stop { 0 } else { now + FETCH_KEEP })?;
        {
            let mut jobs = self.jobs.jobs.lock().unwrap();
            let j = jobs.entry(id).or_default();
            (j.stopped, j.error, j.retry_at, j.tries) = (stop, None, None, 0);
            if stop && let Some((task, _)) = j.running.take() {
                task.abort();
            }
        }
        self.changed(false);
        if !stop && self.store()?.here(&c) {
            // 이미 있다. 넣기만 한다
            self.put(self.store()?, now, c, true);
        }
        self.jobs.wake();
        Ok(())
    }

    pub(super) async fn fetch_loop(self: Arc<Self>) {
        loop {
            let next = self.jobs.jobs.lock().unwrap().values().filter_map(|j| j.retry_at).min();
            let wait = next.map_or(Duration::from_secs(60), |t| t.saturating_duration_since(Instant::now()));
            tokio::select! {
                _ = self.jobs.wake.notified() => {}
                _ = tokio::time::sleep(wait) => {}
            }
            if !self.on() {
                for j in self.jobs.jobs.lock().unwrap().values_mut() {
                    if let Some((task, _)) = j.running.take() {
                        task.abort();
                    }
                }
                continue;
            }
            let c = self.clone();
            let Ok(Ok(todo)) = tokio::task::spawn_blocking(move || c.todo()).await else { continue };
            let mut jobs = self.jobs.jobs.lock().unwrap();
            let live: HashSet<u64> = todo.iter().map(|(c, _)| c.id).collect();
            jobs.retain(|id, j| {
                // 지워진 기록이면 그만 받는다
                let keep = live.contains(id);
                if !keep && let Some((task, _)) = &j.running {
                    task.abort();
                }
                keep
            });
            for (i, (copy, missing)) in todo.into_iter().enumerate() {
                let busy: HashSet<String> = jobs.values().filter_map(|j| j.running.as_ref()).flat_map(|r| r.1.iter().cloned()).collect();
                let running = jobs.values().filter(|j| j.running.is_some()).count();
                let j = jobs.entry(copy.id).or_default();
                let waiting = j.retry_at.is_some_and(|t| Instant::now() < t);
                // 같은 내용을 두 작업이 함께 받지 않는다
                if j.running.is_some() || j.stopped || waiting || missing.iter().any(|b| busy.contains(&b.hash)) {
                    continue;
                }
                // 가장 최근 것은 앞에 큰 것이 있어도 바로 받는다
                if running >= JOBS && i > 0 {
                    break;
                }
                (j.retry_at, j.error) = (None, None);
                let hashes = missing.iter().map(|b| b.hash.clone()).collect();
                let task = tokio::spawn(self.clone().fetch(copy, missing));
                j.running = Some((task.abort_handle(), hashes));
            }
        }
    }

    /// 받아야 할 기록과 없는 내용들
    fn todo(&self) -> Result<Vec<(Copy, Vec<ClipBlob>)>> {
        let store = self.store()?;
        Ok(self.plan()?.fetch.into_iter().map(|c| (store.missing(&c), c)).map(|(m, c)| (c, m)).collect())
    }

    async fn fetch(self: Arc<Self>, copy: Copy, missing: Vec<ClipBlob>) {
        let (id, size) = (copy.id, copy.size());
        let Ok(store) = &self.store else { return };
        let part = |b: &ClipBlob| std::fs::metadata(store.dir.join("part").join(&b.hash)).map_or(0, |m| m.len().min(b.size));
        let had = size - missing.iter().map(|b| b.size).sum::<u64>().min(size) + missing.iter().map(part).sum::<u64>();
        self.jobs.jobs.lock().unwrap().entry(id).or_default().received = had;
        self.changed(false);
        let started = Instant::now();
        let unhashed: HashSet<String> = copy.content.files.iter().filter(|f| f.unhashed).filter_map(|f| Some(f.blob.as_ref()?.hash.clone())).collect();
        let done = futures_util::stream::iter(missing)
            .map(|b| {
                let (me, origin, unhashed) = (self.clone(), copy.origin.clone(), unhashed.contains(&b.hash));
                async move { me.fetch_one(id, &origin, size, &b, unhashed).await }
            })
            .buffer_unordered(FILES)
            .try_collect::<Vec<()>>()
            .await;
        {
            let mut jobs = self.jobs.jobs.lock().unwrap();
            let j = jobs.entry(id).or_default();
            j.running = None;
            if let Err(e) = &done {
                let wait = Duration::from_secs(5) * 2u32.pow(j.tries.min(6));
                (j.error, j.retry_at, j.tries) = (Some(e.clone()), Some(Instant::now() + wait), j.tries + 1);
            }
        }
        match done {
            Ok(_) => {
                info!(event = "clipboard_fetched", id, size, ms = started.elapsed().as_millis() as u64);
                let c = self.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    c.settle();
                    // [받기]를 누른 뒤 다른 것을 복사하지 않았으면 넣는다
                    if copy.wanted_at > 0
                        && let Ok(store) = c.store()
                        && let Some(now) = store.get(id)
                    {
                        c.put(store, now.wanted_at, now, true);
                    }
                })
                .await;
            }
            Err(e) => debug!(event = "clipboard_fetch_failed", id, error = %e),
        }
        self.state.lock().unwrap().dirty = true;
        self.changed(false);
        self.jobs.wake();
    }

    async fn fetch_one(&self, id: u64, origin: &str, size: u64, blob: &ClipBlob, unhashed: bool) -> Result<()> {
        let mut last = "내용을 가진 컴퓨터가 꺼져 있어요. 켜지면 받아요".to_string();
        for address in self.holders(origin) {
            match self.fetch_from(&address, id, size, blob, unhashed).await {
                Ok(()) => return Ok(()),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    async fn fetch_from(&self, address: &str, id: u64, size: u64, blob: &ClipBlob, unhashed: bool) -> Result<()> {
        let store = self.store()?;
        let part = store.dir.join("part").join(&blob.hash);
        let unsaved = |e: std::io::Error| format!("받은 내용을 저장하지 못했어요: {e}");
        let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&part).map_err(unsaved)?;
        let mut at = file.metadata().map_err(unsaved)?.len();
        if at > blob.size {
            file.set_len(0).map_err(unsaved)?;
            at = 0;
        }
        while at < blob.size {
            let end = (at + PART).min(blob.size) - 1;
            let ask = self.jobs.client().get(format!("http://{address}/api/clip/{}", blob.hash)).header(CLIENT_HEADER, "daemon").header("range", format!("bytes={at}-{end}"));
            let res = ask.send().await.map_err(|_| "연결이 끊겼어요. 다시 이어 받아요")?;
            match res.status().as_u16() {
                206 => {}
                404 => return Err("그 컴퓨터에 내용이 남아 있지 않아요".into()),
                s => return Err(format!("내용을 받지 못했어요 ({s})")),
            }
            let mut body = res.bytes_stream();
            while let Some(chunk) = body.next().await {
                // 여기까지 쓴 것은 남아 다음에 잇는다
                let chunk = chunk.map_err(|_| "연결이 끊겼어요. 다시 이어 받아요")?;
                let left = (end + 1 - at).min(chunk.len() as u64) as usize;
                file.write_all(&chunk[..left]).map_err(unsaved)?;
                at += left as u64;
                self.progress(id, left as u64, size);
            }
        }
        drop(file);
        let (path, want, to) = (part.clone(), blob.clone(), store.blob_path(&blob.hash));
        let same = unhashed || tokio::task::spawn_blocking(move || files::hash_file(&path).is_ok_and(|b| b == want)).await.unwrap_or(false);
        if !same {
            let _ = std::fs::remove_file(&part);
            return Err("받은 내용이 깨졌어요. 다시 받아요".into());
        }
        std::fs::rename(&part, to).map_err(unsaved)
    }

    fn progress(&self, id: u64, more: u64, size: u64) {
        let mut jobs = self.jobs.jobs.lock().unwrap();
        let Some(j) = jobs.get_mut(&id) else { return };
        j.received = (j.received + more).min(size);
        if j.reported.is_none_or(|t| t.elapsed() >= REPORT) {
            j.reported = Some(Instant::now());
            let _ = self.events.send(Event::ClipProgress { id, received: j.received, size });
        }
    }
}
