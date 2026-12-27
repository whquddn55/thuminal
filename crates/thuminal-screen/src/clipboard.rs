//! 클립보드 도우미. 데몬이 공유를 켜 둔 동안 띄운다. 이 컴퓨터의 클립보드를 읽어 데몬에 넘기고, 데몬이 준 것을 넣는다.
//!
//! 무엇을 남기고 언제 넣을지는 데몬이 정한다. 여기서는 바뀐 것을 바로 알리고(그래야 먼저 복사한 것이 뒤늦게 와서 덮지 않는다)
//! 읽어도 된다고 할 때만 읽는다. X11 은 넣은 프로그램이 살아 있어야 붙여 넣을 수 있어, 그만두라고 해도 넣은 것이 클립보드에
//! 있는 동안은 끝나지 않고 기다린다.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use thuminal_client::Client;
use thuminal_clipboard::{ClipboardBackend, ClipboardError, Content, Reading};
use thuminal_protocol::paths::Paths;
use thuminal_protocol::{CLIPBOARD_HELPER, CLIPBOARD_UNSUPPORTED, ClipCapture, ClipPut, Event, Request, Response};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::time::MissedTickBehavior;
use tracing::{debug, info, warn};

use crate::adapters;

/// 데몬에 한 번에 보내는 가장 긴 글
const MAX_TEXT: usize = 16 * 1024 * 1024;
/// 클립보드를 열 수 없어 넣지 못한 것을 다시 넣어 보는 틈
const AGAIN: Duration = Duration::from_secs(1);

#[tokio::main(worker_threads = 2)]
pub async fn run(paths: Paths) -> Result<(), String> {
    let text = |e: &dyn std::fmt::Display| e.to_string();
    let backend = adapters::clipboard();
    let (tell, mut changes) = mpsc::unbounded_channel();
    let changed = Arc::new(move || {
        let _ = tell.send(());
    });
    let empty = match backend.start(changed) {
        Ok(empty) => empty,
        Err(ClipboardError::Unsupported(why)) => {
            info!(event = "clipboard_unsupported", why);
            std::process::exit(CLIPBOARD_UNSUPPORTED);
        }
        Err(e) => return Err(text(&e)),
    };
    let client = Arc::new(Client::connect(&paths, CLIPBOARD_HELPER).await.map_err(|e| text(&e))?);
    // 자기를 알리기 전에 듣기 시작해야 첫 것을 놓치지 않는다
    let mut events = client.events();
    client.request(Request::ClipboardHost { empty }).await.map_err(|e| text(&e))?;
    info!(event = "clipboard_ready", empty);

    let go = Arc::new(Notify::new());
    let reader = tokio::spawn(read_loop(client.clone(), backend.clone(), go.clone(), paths.home.join("clipboard").join("in")));
    let mut ended = told_to_end();
    // 화면이 잠긴 Windows 처럼 클립보드를 열 수 없어 아직 넣지 못한 것. 그사이 여기서 복사하거나 새것이 오면 버린다
    let mut waiting: Option<ClipPut> = None;
    let mut again = tokio::time::interval(AGAIN);
    again.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        let (put, late) = tokio::select! {
            _ = client.closed() => break,
            _ = &mut ended => break,
            c = changes.recv() => {
                if c.is_none() {
                    break;
                }
                while changes.try_recv().is_ok() {}
                waiting = None;
                match client.request(Request::ClipboardTouched).await {
                    Ok(Response::ClipboardRead { read: true }) => go.notify_one(),
                    Ok(_) => {}
                    Err(_) => break,
                }
                continue;
            }
            e = events.recv() => match e {
                Ok(Event::ClipboardPut { put }) => (put, false),
                Ok(_) | Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => break,
            },
            _ = again.tick(), if waiting.is_some() && changes.is_empty() => match waiting.take() {
                Some(put) => (put, true),
                None => continue,
            },
        };
        let (to, what) = (backend.clone(), put.clone());
        // 다시 넣을 때는 열리는지부터 본다. 넣기는 열릴 때까지 한동안 기다리고 큰 그림은 풀기도 한다
        let done = tokio::task::spawn_blocking(move || if late && !to.ready() { Err(ClipboardError::Busy(String::new())) } else { write(&*to, what) }).await;
        waiting = None;
        match done {
            Ok(Ok(())) if late => info!(event = "clipboard_written_late"),
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                if matches!(e, ClipboardError::Busy(_)) {
                    waiting = Some(put);
                }
                // 열리지 않는 동안 되풀이해 적지 않는다
                if waiting.is_none() || !late {
                    warn!(event = "clipboard_write_failed", error = %e, again = waiting.is_some());
                }
            }
            Err(e) => warn!(event = "clipboard_write_panicked", error = %e),
        }
    }
    reader.abort();
    backend.end();
    while backend.serving() {
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    info!(event = "clipboard_ended");
    // 표준 입력을 기다리는 스레드가 남아 있을 수 있다
    std::process::exit(0);
}

/// 표준 입력이 닫히면 온다. 데몬이 도우미를 그만두게 할 때도, 데몬이 사고로 끝날 때도 닫힌다
fn told_to_end() -> oneshot::Receiver<()> {
    let (tx, rx) = oneshot::channel();
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
        let _ = tx.send(());
    });
    rx
}

/// 읽으라고 할 때마다 지금 클립보드를 읽어 데몬에 넘긴다. 큰 파일은 데몬이 담는 데 시간이 걸리므로 바뀜 알림과 따로 돈다
async fn read_loop(client: Arc<Client>, backend: Arc<dyn ClipboardBackend>, go: Arc<Notify>, dir: PathBuf) {
    let mut n = 0u64;
    loop {
        go.notified().await;
        n += 1;
        let (backend, dir) = (backend.clone(), dir.clone());
        let capture = tokio::task::spawn_blocking(move || read(&*backend, &dir, n)).await;
        match capture {
            Ok(Ok(Some(capture))) => match client.request(Request::ClipboardCaptured { capture }).await {
                Ok(_) => {}
                Err(e) => debug!(event = "clipboard_not_kept", error = %e),
            },
            Ok(Ok(None)) => {}
            // 읽는 사이 다른 것을 복사했으면 곧 다시 온다
            Ok(Err(e)) => debug!(event = "clipboard_read_failed", error = %e),
            Err(e) => warn!(event = "clipboard_read_panicked", error = %e),
        }
    }
}

fn read(backend: &dyn ClipboardBackend, dir: &Path, n: u64) -> Result<Option<ClipCapture>, ClipboardError> {
    let content = match backend.read()? {
        Reading::Content(c) => c,
        Reading::Secret => {
            info!(event = "clipboard_secret_skipped");
            return Ok(None);
        }
        Reading::Nothing => return Ok(None),
    };
    let Some(c) = content.pick() else { return Ok(None) };
    // 한 컴퓨터의 다른 화면(X 서버)에도 넣는다. 되지 않아도 공유는 한다
    if let Err(e) = backend.mirror(c.clone()) {
        debug!(event = "clipboard_mirror_failed", error = %e);
    }
    let capture = if !c.files.is_empty() {
        ClipCapture::Files { paths: c.files.iter().map(|p| p.to_string_lossy().into_owned()).collect() }
    } else if let Some(text) = c.text {
        if text.len() > MAX_TEXT { ClipCapture::TooBig } else { ClipCapture::Text { text, html: c.html.filter(|h| h.len() <= MAX_TEXT) } }
    } else if let Some(png) = c.png {
        let path = dir.join(format!("{}-{n}.png", std::process::id()));
        std::fs::write(&path, png).map_err(ClipboardError::other)?;
        ClipCapture::Image { path: path.to_string_lossy().into_owned() }
    } else {
        return Ok(None);
    };
    Ok(Some(capture))
}

fn write(backend: &dyn ClipboardBackend, put: ClipPut) -> Result<(), ClipboardError> {
    let string = |p: Option<String>| p.map(std::fs::read_to_string).transpose().map_err(ClipboardError::other);
    let content = Content {
        text: put.text.or(string(put.text_path)?),
        html: string(put.html_path)?,
        png: put.png_path.map(std::fs::read).transpose().map_err(ClipboardError::other)?,
        files: put.files.into_iter().map(PathBuf::from).collect(),
    };
    backend.write(content)
}
