//! X11 클립보드 어댑터. 다른 OS 에서는 빈 크레이트다.
//!
//! X 서버는 내용을 들고 있지 않다. 복사한 프로그램이 선택(CLIPBOARD)의 주인이 되고, 붙여 넣는 프로그램이 주인에게 형식을
//! 골라 달라고 한다. 그래서 읽을 때는 주인에게 묻고, 쓸 때는 우리가 주인이 되어 묻는 프로그램마다 답한다.
//! 마우스로 고른 글(PRIMARY)은 다루지 않는다.
//!
//! 한 컴퓨터에 X 서버가 여럿이면(모니터의 `:0` 과 가상 화면 `:99`) 모두 한 클립보드처럼 다룬다. 프로그램이 시험하려고 띄운
//! Xvfb 는 뺀다. 거기서 복사한 것이 모든 컴퓨터와 폰의 클립보드를 덮는다.
#![cfg(target_os = "linux")]

mod board;
mod uri;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use board::Handle;
use thuminal_clipboard::{Changed, ClipboardBackend, ClipboardError, Content, Reading, Result};
use thuminal_screen_x11::{Keys, X11};
use tracing::{debug, info};

/// 새로 뜬 X 서버를 찾는 간격 (로그인하기 전에 데몬이 먼저 뜰 수 있다)
const SCAN: Duration = Duration::from_secs(3);
/// 붙지 못한 서버(다른 사용자의 것)에 다시 붙어 보는 가장 긴 간격
const RETRY_MAX: Duration = Duration::from_secs(120);

#[derive(Default)]
struct State {
    boards: Vec<Handle>,
    /// 마지막으로 바뀐 서버. 읽기는 여기서 한다
    last: Option<u32>,
    /// 마지막에 넣은 것. 그 뒤로 다른 프로그램이 복사하지 않았으면 새로 뜬 서버에도 넣는다
    written: Option<Arc<Content>>,
    /// 그만두는 중이라 새로 뜬 서버에 붙지 않는다
    ended: bool,
}

pub struct X11Clipboard {
    source: Arc<X11>,
    state: Arc<Mutex<State>>,
}

impl X11Clipboard {
    pub fn new(source: X11) -> Self {
        Self { source: Arc::new(source), state: Default::default() }
    }

    fn put(&self, content: Content, boards: Vec<Handle>) -> Result<()> {
        if boards.is_empty() {
            return Err(ClipboardError::Failed("이 컴퓨터에 붙을 X11 화면이 없어요".into()));
        }
        let content = Arc::new(content);
        let mut done = Ok(());
        for b in &boards {
            if let Err(e) = b.write(content.clone()) {
                debug!(event = "x11_clipboard_write_failed", display = b.number, error = %e);
                done = Err(e);
            }
        }
        done
    }
}

/// 아직 붙지 않은 서버에 붙는다. 붙지 못한 서버는 `failed` 에 다음에 볼 때를 적어 둔다
fn attach(source: &X11, state: &Arc<Mutex<State>>, changed: &Changed, failed: &mut HashMap<u32, (Instant, Duration)>) {
    let have: Vec<u32> = {
        let mut s = state.lock().unwrap();
        if s.ended {
            return;
        }
        s.boards.retain(Handle::alive);
        s.boards.iter().map(|b| b.number).collect()
    };
    let numbers = source.numbers();
    failed.retain(|n, _| numbers.contains(n));
    let mut keys = Keys::default();
    for n in numbers {
        if have.contains(&n) || failed.get(&n).is_some_and(|(at, _)| Instant::now() < *at) {
            continue;
        }
        let tell = {
            let (state, changed) = (state.clone(), changed.clone());
            Arc::new(move || {
                let mut s = state.lock().unwrap();
                s.last = Some(n);
                s.written = None;
                drop(s);
                changed();
            })
        };
        let opened = if source.is_throwaway(n) { Err(ClipboardError::Failed("시험용 가상 화면이라 나누지 않는다".into())) } else { board::open(n, &mut keys, tell) };
        match opened {
            Ok(b) => {
                info!(event = "x11_clipboard_attached", display = n, empty = b.empty);
                failed.remove(&n);
                let mut s = state.lock().unwrap();
                if b.empty
                    && let Some(c) = &s.written
                {
                    let _ = b.write(c.clone());
                }
                s.boards.push(b);
            }
            Err(e) => {
                debug!(event = "x11_clipboard_unreachable", display = n, error = %e);
                let wait = failed.get(&n).map_or(SCAN, |(_, w)| (*w * 2).min(RETRY_MAX));
                failed.insert(n, (Instant::now() + wait, wait));
            }
        }
    }
}

impl ClipboardBackend for X11Clipboard {
    fn start(&self, changed: Changed) -> Result<bool> {
        let mut failed = HashMap::new();
        attach(&self.source, &self.state, &changed, &mut failed);
        let empty = self.state.lock().unwrap().boards.iter().all(|b| b.empty);
        let (source, state): (_, Weak<_>) = (self.source.clone(), Arc::downgrade(&self.state));
        std::thread::Builder::new()
            .name("clip-scan".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(SCAN);
                    let Some(state) = state.upgrade() else { return };
                    attach(&source, &state, &changed, &mut failed);
                }
            })
            .map_err(ClipboardError::other)?;
        Ok(empty)
    }

    fn read(&self) -> Result<Reading> {
        let board = {
            let s = self.state.lock().unwrap();
            s.boards.iter().find(|b| s.last.is_none_or(|n| n == b.number)).cloned()
        };
        board.ok_or_else(|| ClipboardError::Failed("그 X11 화면이 닫혔어요".into()))?.read()
    }

    fn write(&self, content: Content) -> Result<()> {
        let boards = {
            let mut s = self.state.lock().unwrap();
            s.written = (!content.is_empty()).then(|| Arc::new(content.clone()));
            s.boards.clone()
        };
        self.put(content, boards)
    }

    fn mirror(&self, content: Content) -> Result<()> {
        let others: Vec<Handle> = {
            let s = self.state.lock().unwrap();
            s.boards.iter().filter(|b| Some(b.number) != s.last).cloned().collect()
        };
        if others.is_empty() { Ok(()) } else { self.put(content, others) }
    }

    fn end(&self) {
        self.state.lock().unwrap().ended = true;
    }

    fn serving(&self) -> bool {
        self.state.lock().unwrap().boards.iter().any(|b| b.alive() && b.serving())
    }
}
