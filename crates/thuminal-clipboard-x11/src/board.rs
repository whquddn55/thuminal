//! X 서버 하나의 CLIPBOARD 선택. 서버마다 스레드 하나가 연결을 혼자 든다.
//!
//! 큰 내용은 INCR 로 나눠 주고받는다: 보내는 쪽이 속성에 한 조각을 쓰고, 받는 쪽이 읽고 지우면 다음 조각을 쓴다.
//! 빈 조각이 끝이다. 여러 프로그램이 한꺼번에 붙여 넣을 수 있어 보내는 일은 목록으로 든다.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use thuminal_clipboard::{ClipboardError, Content, Reading, Result};
use thuminal_screen_x11::{Display, Keys};
use tracing::debug;
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::Event;
use x11rb::protocol::xfixes::{ConnectionExt as _, SelectionEventMask};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, CreateWindowAux, EventMask, PropMode, Property, SELECTION_NOTIFY_EVENT,
    SelectionNotifyEvent, SelectionRequestEvent, Timestamp, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{CURRENT_TIME, NONE};

use crate::uri;

/// 주인이 이만큼 아무 대답이 없으면 그만 읽는다 (멈춘 프로그램)
const SILENT: Duration = Duration::from_secs(5);
/// 받는 쪽이 이만큼 다음 조각을 가져가지 않으면 그만 보낸다
const STALLED: Duration = Duration::from_secs(30);
/// 한 형식에서 읽는 가장 큰 크기
const MAX_READ: usize = 256 * 1024 * 1024;
/// INCR 로 보낼 때 한 조각
const CHUNK: usize = 256 * 1024;

x11rb::atom_manager! {
    Atoms: AtomCookies {
        CLIPBOARD,
        TARGETS,
        MULTIPLE,
        TIMESTAMP,
        INCR,
        ATOM_PAIR,
        UTF8_STRING,
        TEXT,
        TEXT_PLAIN_UTF8: b"text/plain;charset=utf-8",
        TEXT_PLAIN: b"text/plain",
        HTML: b"text/html",
        PNG: b"image/png",
        URI_LIST: b"text/uri-list",
        GNOME_FILES: b"x-special/gnome-copied-files",
        SECRET: b"x-kde-passwordManagerHint",
        THUMINAL_TIME,
        // 읽을 때마다 다른 속성에 받는다. 읽다 만 INCR 을 옛 주인이 이어 써도 새로 읽는 것과 섞이지 않는다
        THUMINAL_READ_0,
        THUMINAL_READ_1,
        THUMINAL_READ_2,
        THUMINAL_READ_3,
    }
}

enum Command {
    Read(mpsc::Sender<Result<Reading>>),
    Write(Arc<Content>, mpsc::Sender<Result<()>>),
}

/// 서버 스레드에 일을 맡기는 손잡이
#[derive(Clone)]
pub struct Handle {
    pub number: u32,
    /// 붙었을 때 클립보드가 비어 있었다
    pub empty: bool,
    commands: mpsc::Sender<Command>,
    wake: Arc<OwnedFd>,
    alive: Arc<AtomicBool>,
    serving: Arc<AtomicBool>,
}

impl Handle {
    pub fn alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    pub fn serving(&self) -> bool {
        self.serving.load(Ordering::Relaxed)
    }

    fn ask<T>(&self, make: impl FnOnce(mpsc::Sender<Result<T>>) -> Command) -> Result<T> {
        let gone = || ClipboardError::Failed(format!("X 서버 :{} 와 연결이 끊겼어요", self.number));
        let (tx, rx) = mpsc::channel();
        self.commands.send(make(tx)).map_err(|_| gone())?;
        // SAFETY: eventfd 는 이 손잡이가 드는 동안 열려 있고, 8바이트를 쓴다
        unsafe { libc::write(self.wake.as_raw_fd(), 1u64.to_ne_bytes().as_ptr().cast(), 8) };
        rx.recv().map_err(|_| gone())?
    }

    pub fn read(&self) -> Result<Reading> {
        self.ask(Command::Read)
    }

    pub fn write(&self, content: Arc<Content>) -> Result<()> {
        self.ask(|tx| Command::Write(content, tx))
    }
}

/// 서버에 붙어 지켜보는 스레드를 띄운다. `changed` 는 다른 프로그램이 복사할 때마다 그 스레드에서 부른다
pub fn open(number: u32, keys: &mut Keys, changed: Arc<dyn Fn() + Send + Sync>) -> Result<Handle> {
    let display = Display::open(number, keys).map_err(ClipboardError::other)?;
    let root = display.root();
    let conn = display.conn;
    let atoms = Atoms::new(&conn).map_err(ClipboardError::other)?.reply().map_err(ClipboardError::other)?;
    conn.xfixes_query_version(5, 0).map_err(ClipboardError::other)?.reply().map_err(ClipboardError::other)?;
    let window = conn.generate_id().map_err(ClipboardError::other)?;
    let aux = CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE);
    conn.create_window(0, window, root, -10, -10, 1, 1, 0, WindowClass::INPUT_ONLY, 0, &aux).map_err(ClipboardError::other)?.check().map_err(ClipboardError::other)?;
    // 주인이 바뀐 것만 본다. 주인이 사라진 것(프로그램이 끝남)은 복사가 아니다
    conn.xfixes_select_selection_input(window, atoms.CLIPBOARD, SelectionEventMask::SET_SELECTION_OWNER).map_err(ClipboardError::other)?.check().map_err(ClipboardError::other)?;
    let owner = conn.get_selection_owner(atoms.CLIPBOARD).map_err(ClipboardError::other)?.reply().map_err(ClipboardError::other)?.owner;

    // SAFETY: 새로 만든 fd 를 바로 OwnedFd 에 넘긴다
    let wake = unsafe {
        let fd = libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK);
        if fd < 0 {
            return Err(ClipboardError::other(std::io::Error::last_os_error()));
        }
        Arc::new(OwnedFd::from_raw_fd(fd))
    };
    let (tx, rx) = mpsc::channel();
    let (alive, serving) = (Arc::new(AtomicBool::new(true)), Arc::new(AtomicBool::new(false)));
    let handle = Handle { number, empty: owner == NONE, commands: tx, wake: wake.clone(), alive: alive.clone(), serving: serving.clone() };
    let mut board = Board { conn, window, atoms, changed, wake, offer: None, sends: Vec::new(), copies: 0, reads: 0, serving };
    std::thread::Builder::new()
        .name(format!("clip-x{number}"))
        .spawn(move || {
            if let Err(e) = board.run(&rx) {
                debug!(event = "x11_clipboard_closed", display = number, error = %e);
            }
            board.serving.store(false, Ordering::Relaxed);
            alive.store(false, Ordering::Relaxed);
        })
        .map_err(ClipboardError::other)?;
    Ok(handle)
}

/// 우리가 주인일 때 내주는 것
struct Offer {
    since: Timestamp,
    formats: Vec<(Atom, Arc<Vec<u8>>)>,
}

/// INCR 로 보내는 중인 것 하나
struct Sending {
    to: Window,
    property: Atom,
    kind: Atom,
    data: Arc<Vec<u8>>,
    at: usize,
    moved: Instant,
}

struct Board {
    conn: RustConnection,
    window: Window,
    atoms: Atoms,
    changed: Arc<dyn Fn() + Send + Sync>,
    wake: Arc<OwnedFd>,
    offer: Option<Offer>,
    sends: Vec<Sending>,
    /// 다른 프로그램이 복사한 횟수. 읽는 동안 늘면 읽던 것을 버린다
    copies: u64,
    /// 읽기 요청을 보낸 횟수 (받을 속성을 돌려 쓴다)
    reads: usize,
    serving: Arc<AtomicBool>,
}

impl Board {
    fn run(&mut self, commands: &mpsc::Receiver<Command>) -> Result<()> {
        loop {
            loop {
                match commands.try_recv() {
                    Ok(Command::Read(reply)) => drop(reply.send(self.read())),
                    Ok(Command::Write(content, reply)) => drop(reply.send(self.write(&content))),
                    Err(mpsc::TryRecvError::Empty) => break,
                    // 손잡이가 모두 사라졌다
                    Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
                }
            }
            let stalled = self.sends.iter().map(|s| s.moved + STALLED).min();
            if let Some(e) = self.next(stalled, true)? {
                self.handle(e)?;
            }
            self.drop_stalled()?;
        }
    }

    /// 다음 이벤트. `until` 이 지나거나(없으면 기다린다) `commands` 이고 할 일이 들어오면 None
    fn next(&self, until: Option<Instant>, commands: bool) -> Result<Option<Event>> {
        self.conn.flush().map_err(ClipboardError::other)?;
        loop {
            if let Some(e) = self.conn.poll_for_event().map_err(ClipboardError::other)? {
                return Ok(Some(e));
            }
            let wait = match until {
                None => -1,
                Some(t) => match t.checked_duration_since(Instant::now()) {
                    Some(d) => d.as_millis() as i32 + 1,
                    None => return Ok(None),
                },
            };
            let mut fds = [self.conn.stream().as_raw_fd(), self.wake.as_raw_fd()].map(|fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 });
            let watched = if commands { 2 } else { 1 };
            // SAFETY: 배열과 그 길이를 함께 준다. fd 는 이 구조체가 드는 동안 열려 있다
            let n = unsafe { libc::poll(fds.as_mut_ptr(), watched, wait) };
            if n < 0 {
                let e = std::io::Error::last_os_error();
                if e.kind() != std::io::ErrorKind::Interrupted {
                    return Err(ClipboardError::other(e));
                }
            }
            if commands && fds[1].revents != 0 {
                let mut n = [0u8; 8];
                // SAFETY: eventfd 는 8바이트를 준다. 막지 않는 fd 다
                unsafe { libc::read(self.wake.as_raw_fd(), n.as_mut_ptr().cast(), 8) };
                return Ok(None);
            }
        }
    }

    fn handle(&mut self, e: Event) -> Result<()> {
        match e {
            Event::XfixesSelectionNotify(e) if e.selection == self.atoms.CLIPBOARD && e.owner != self.window => {
                self.release();
                if e.owner != NONE {
                    self.copies += 1;
                    (self.changed)();
                }
            }
            Event::SelectionClear(e) if e.selection == self.atoms.CLIPBOARD => {
                // 우리가 다시 주인이 되기 전에 보낸 옛 소식일 수 있다
                if self.owner()? != self.window {
                    self.release();
                }
            }
            Event::SelectionRequest(e) => {
                // 묻던 창이 그사이 닫히면 X 오류가 온다. 우리 일은 계속한다
                if let Err(e) = self.answer(&e) {
                    debug!(event = "x11_clipboard_answer_failed", error = %e);
                }
            }
            Event::PropertyNotify(e) if e.state == Property::DELETE && e.window != self.window => self.send_more(e.window, e.atom)?,
            _ => {}
        }
        Ok(())
    }

    fn release(&mut self) {
        self.offer = None;
        self.serving.store(false, Ordering::Relaxed);
    }

    fn owner(&self) -> Result<Window> {
        Ok(self.conn.get_selection_owner(self.atoms.CLIPBOARD).map_err(ClipboardError::other)?.reply().map_err(ClipboardError::other)?.owner)
    }

    // ---- 읽기 ----

    fn read(&mut self) -> Result<Reading> {
        let a = self.atoms;
        let owner = self.owner()?;
        if owner == NONE || owner == self.window {
            return Ok(Reading::Nothing);
        }
        let Some((_, list)) = self.convert(a.TARGETS)? else { return Ok(Reading::Nothing) };
        let targets: Vec<Atom> = list.as_chunks::<4>().0.iter().map(|b| u32::from_ne_bytes(*b)).collect();
        if targets.contains(&a.SECRET) {
            return Ok(Reading::Secret);
        }
        let mut got = Content::default();
        for target in [a.GNOME_FILES, a.URI_LIST] {
            if got.files.is_empty()
                && targets.contains(&target)
                && let Some((_, b)) = self.convert(target)?
            {
                got.files = uri::parse(&b).into_iter().filter(|p| p.exists()).collect();
            }
        }
        if !got.files.is_empty() {
            return Ok(Reading::Content(got));
        }
        let plain = [a.UTF8_STRING, a.TEXT_PLAIN_UTF8, a.TEXT_PLAIN, AtomEnum::STRING.into()];
        if let Some(target) = plain.into_iter().find(|t| targets.contains(t)) {
            got.text = self.convert(target)?.map(|(kind, b)| if kind == u32::from(AtomEnum::STRING) { latin1(&b) } else { decode(&b) }).filter(|t| !t.is_empty());
        }
        if targets.contains(&a.HTML) && got.text.is_some() {
            got.html = self.convert(a.HTML)?.map(|(_, b)| decode(&b)).filter(|t| !t.is_empty());
        }
        if targets.contains(&a.PNG) && got.text.is_none() {
            got.png = self.convert(a.PNG)?.map(|(_, b)| b).filter(|b| b.starts_with(b"\x89PNG"));
        }
        Ok(if got.is_empty() { Reading::Nothing } else { Reading::Content(got) })
    }

    /// 주인에게 이 형식으로 달라고 한다. 주지 않으면 None. (받은 형식, 내용)
    fn convert(&mut self, target: Atom) -> Result<Option<(Atom, Vec<u8>)>> {
        let a = &self.atoms;
        let property = [a.THUMINAL_READ_0, a.THUMINAL_READ_1, a.THUMINAL_READ_2, a.THUMINAL_READ_3][self.reads % 4];
        self.reads += 1;
        let copies = self.copies;
        self.conn.delete_property(self.window, property).map_err(ClipboardError::other)?;
        self.conn.convert_selection(self.window, self.atoms.CLIPBOARD, target, property, CURRENT_TIME).map_err(ClipboardError::other)?;
        let silent = || ClipboardError::Failed("복사한 프로그램이 내용을 주지 않아요".into());
        let mut until = Instant::now() + SILENT;
        // 답(SelectionNotify)이 오고, INCR 이면 조각마다 속성이 새로 쓰인다
        let mut incremental: Option<(Atom, Vec<u8>)> = None;
        loop {
            let e = self.next(Some(until), false)?.ok_or_else(silent)?;
            match e {
                Event::SelectionNotify(e) if e.requestor == self.window && e.target == target && incremental.is_none() => {
                    if e.property == NONE {
                        return Ok(None);
                    }
                    let (kind, data) = self.take_property(property)?;
                    if kind != self.atoms.INCR {
                        return Ok(Some((kind, data)));
                    }
                    incremental = Some((NONE, Vec::new()));
                }
                Event::PropertyNotify(e) if e.window == self.window && e.atom == property && e.state == Property::NEW_VALUE => {
                    // INCR 답보다 앞선 것(답 자신이 쓴 속성)은 위에서 읽는다
                    let Some((kind, all)) = &mut incremental else { continue };
                    let (k, part) = self.take_property(property)?;
                    if part.is_empty() {
                        return Ok(incremental);
                    }
                    *kind = k;
                    all.extend_from_slice(&part);
                    if all.len() > MAX_READ {
                        return Err(ClipboardError::Failed("복사한 내용이 너무 커요".into()));
                    }
                }
                other => {
                    self.handle(other)?;
                    if self.copies != copies {
                        return Err(ClipboardError::Failed("읽는 동안 다른 것을 복사했어요".into()));
                    }
                    continue;
                }
            }
            until = Instant::now() + SILENT;
        }
    }


    /// 우리 창의 속성을 읽고 지운다. 지우면 보내는 쪽이 다음 조각을 쓴다
    fn take_property(&self, property: Atom) -> Result<(Atom, Vec<u8>)> {
        let r = self.conn.get_property(true, self.window, property, AtomEnum::ANY, 0, u32::MAX / 4).map_err(ClipboardError::other)?.reply().map_err(ClipboardError::other)?;
        Ok((r.type_, r.value))
    }

    // ---- 쓰기 ----

    fn write(&mut self, content: &Content) -> Result<()> {
        if content.is_empty() {
            if self.offer.is_some() {
                self.conn.set_selection_owner(NONE, self.atoms.CLIPBOARD, CURRENT_TIME).map_err(ClipboardError::other)?;
                self.release();
                self.conn.flush().map_err(ClipboardError::other)?;
            }
            return Ok(());
        }
        // 여기까지 밀린 소식을 모두 본다. 그 안에 다른 프로그램의 복사가 있으면 그것이 더 새것이다
        let copies = self.copies;
        let since = self.now()?;
        if self.copies != copies {
            return Err(ClipboardError::Failed("그사이 다른 것을 복사했어요".into()));
        }
        self.conn.set_selection_owner(self.window, self.atoms.CLIPBOARD, since).map_err(ClipboardError::other)?;
        if self.owner()? != self.window {
            return Err(ClipboardError::Failed("클립보드를 가져오지 못했어요".into()));
        }
        self.offer = Some(Offer { since, formats: self.formats(content) });
        self.serving.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// X 서버의 지금 시각. 선택을 가져올 때 이것을 써야 늦게 도착한 옛 요청과 순서가 가려진다 (ICCCM 2.1)
    fn now(&mut self) -> Result<Timestamp> {
        let property = self.atoms.THUMINAL_TIME;
        self.conn.change_property8(PropMode::APPEND, self.window, property, AtomEnum::STRING, &[]).map_err(ClipboardError::other)?;
        let until = Instant::now() + SILENT;
        loop {
            match self.next(Some(until), false)? {
                Some(Event::PropertyNotify(e)) if e.window == self.window && e.atom == property => return Ok(e.time),
                Some(e) => self.handle(e)?,
                None => return Err(ClipboardError::Failed("X 서버가 대답하지 않아요".into())),
            }
        }
    }

    fn formats(&self, c: &Content) -> Vec<(Atom, Arc<Vec<u8>>)> {
        let a = &self.atoms;
        let mut out = Vec::new();
        let paths: Option<String> = (!c.files.is_empty()).then(|| c.files.iter().map(|p: &PathBuf| p.to_string_lossy()).collect::<Vec<_>>().join("\n"));
        if !c.files.is_empty() {
            out.push((a.URI_LIST, Arc::new(uri::list(&c.files))));
            out.push((a.GNOME_FILES, Arc::new(uri::gnome(&c.files))));
        }
        if let Some(png) = &c.png {
            out.push((a.PNG, Arc::new(png.clone())));
        }
        if let Some(html) = &c.html {
            out.push((a.HTML, Arc::new(html.clone().into_bytes())));
        }
        if let Some(text) = c.text.as_ref().or(paths.as_ref()) {
            let bytes = Arc::new(text.clone().into_bytes());
            for t in [a.UTF8_STRING, a.TEXT_PLAIN_UTF8, a.TEXT_PLAIN, a.TEXT] {
                out.push((t, bytes.clone()));
            }
            // STRING 은 Latin-1 이다. 담지 못하는 글자가 있으면 내놓지 않는다
            if text.chars().all(|c| (c as u32) < 256) {
                out.push((AtomEnum::STRING.into(), Arc::new(text.chars().map(|c| c as u8).collect())));
            }
        }
        out
    }

    /// 붙여 넣으려는 프로그램에 답한다
    fn answer(&mut self, e: &SelectionRequestEvent) -> Result<()> {
        // 옛 프로그램은 속성을 비워 보낸다. 그때는 형식 이름을 속성으로 쓴다 (ICCCM 2.2)
        let property = if e.property == NONE { e.target } else { e.property };
        let ok = if e.selection == self.atoms.CLIPBOARD && self.offer.is_some() {
            if e.target == self.atoms.MULTIPLE { self.answer_many(e.requestor, property)? } else { self.give(e.requestor, property, e.target)? }
        } else {
            false
        };
        let reply = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: e.time,
            requestor: e.requestor,
            selection: e.selection,
            target: e.target,
            property: if ok { property } else { NONE },
        };
        self.conn.send_event(false, e.requestor, EventMask::NO_EVENT, reply).map_err(ClipboardError::other)?;
        self.conn.flush().map_err(ClipboardError::other)
    }

    /// 한 번에 여러 형식을 달라는 요청. (형식, 속성) 짝마다 답하고, 주지 못한 짝은 속성을 비운다
    fn answer_many(&mut self, to: Window, property: Atom) -> Result<bool> {
        let pair = self.atoms.ATOM_PAIR;
        let r = self.conn.get_property(false, to, property, AtomEnum::ANY, 0, 4096).map_err(ClipboardError::other)?.reply().map_err(ClipboardError::other)?;
        let Some(mut atoms) = r.value32().map(Iterator::collect::<Vec<u32>>) else { return Ok(false) };
        for p in atoms.as_chunks_mut::<2>().0 {
            if p[1] == NONE || p[0] == self.atoms.MULTIPLE || !self.give(to, p[1], p[0])? {
                p[1] = NONE;
            }
        }
        self.conn.change_property32(PropMode::REPLACE, to, property, pair, &atoms).map_err(ClipboardError::other)?;
        Ok(true)
    }

    fn give(&mut self, to: Window, property: Atom, target: Atom) -> Result<bool> {
        let Some(offer) = &self.offer else { return Ok(false) };
        let c = &self.conn;
        if target == self.atoms.TARGETS {
            let mut list = vec![self.atoms.TARGETS, self.atoms.TIMESTAMP, self.atoms.MULTIPLE];
            list.extend(offer.formats.iter().map(|(t, _)| *t));
            c.change_property32(PropMode::REPLACE, to, property, AtomEnum::ATOM, &list).map_err(ClipboardError::other)?;
            return Ok(true);
        }
        if target == self.atoms.TIMESTAMP {
            c.change_property32(PropMode::REPLACE, to, property, AtomEnum::INTEGER, &[offer.since]).map_err(ClipboardError::other)?;
            return Ok(true);
        }
        let Some((_, data)) = offer.formats.iter().find(|(t, _)| *t == target) else { return Ok(false) };
        // TEXT 는 "아무 글 형식"이라 답의 형식은 UTF8_STRING 이다
        let kind = if target == self.atoms.TEXT { self.atoms.UTF8_STRING } else { target };
        if data.len() <= CHUNK.min(c.maximum_request_bytes().saturating_sub(64)) {
            c.change_property8(PropMode::REPLACE, to, property, kind, data).map_err(ClipboardError::other)?;
            return Ok(true);
        }
        let data = data.clone();
        // 받는 쪽이 조각을 지우는 것을 보아야 다음을 쓴다
        c.change_window_attributes(to, &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE)).map_err(ClipboardError::other)?;
        c.change_property32(PropMode::REPLACE, to, property, self.atoms.INCR, &[data.len() as u32]).map_err(ClipboardError::other)?;
        self.sends.retain(|s| (s.to, s.property) != (to, property));
        self.sends.push(Sending { to, property, kind, data, at: 0, moved: Instant::now() });
        Ok(true)
    }

    /// 받는 쪽이 조각을 가져갔다. 다음 조각을 쓴다. 빈 조각이 끝을 알린다
    fn send_more(&mut self, to: Window, property: Atom) -> Result<()> {
        let Some(i) = self.sends.iter().position(|s| (s.to, s.property) == (to, property)) else { return Ok(()) };
        let s = &mut self.sends[i];
        let end = (s.at + CHUNK.min(self.conn.maximum_request_bytes().saturating_sub(64))).min(s.data.len());
        self.conn.change_property8(PropMode::REPLACE, to, property, s.kind, &s.data[s.at..end]).map_err(ClipboardError::other)?;
        let done = s.at == end;
        s.at = end;
        s.moved = Instant::now();
        if done {
            self.forget(i)?;
        }
        self.conn.flush().map_err(ClipboardError::other)
    }

    fn drop_stalled(&mut self) -> Result<()> {
        while let Some(i) = self.sends.iter().position(|s| s.moved.elapsed() >= STALLED) {
            self.forget(i)?;
        }
        Ok(())
    }

    fn forget(&mut self, i: usize) -> Result<()> {
        let to = self.sends.remove(i).to;
        if !self.sends.iter().any(|s| s.to == to) {
            self.conn.change_window_attributes(to, &ChangeWindowAttributesAux::new().event_mask(EventMask::NO_EVENT)).map_err(ClipboardError::other)?;
        }
        Ok(())
    }
}

/// UTF-8 이 아니면 머리(BOM)를 보고 UTF-16 으로 읽는다 (HTML 을 UTF-16 으로 주는 프로그램이 있다). 끝의 0 은 뗀다
fn decode(b: &[u8]) -> String {
    let wide = |b: &[u8], f: fn([u8; 2]) -> u16| String::from_utf16_lossy(&b.as_chunks::<2>().0.iter().map(|c| f(*c)).collect::<Vec<_>>());
    let text = match b {
        [0xff, 0xfe, rest @ ..] => wide(rest, u16::from_le_bytes),
        [0xfe, 0xff, rest @ ..] => wide(rest, u16::from_be_bytes),
        [0xef, 0xbb, 0xbf, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => String::from_utf8_lossy(b).into_owned(),
    };
    text.trim_end_matches('\0').to_string()
}

fn latin1(b: &[u8]) -> String {
    b.iter().map(|b| *b as char).collect::<String>().trim_end_matches('\0').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_text() {
        assert_eq!(decode("가\0".as_bytes()), "가");
        assert_eq!(decode(&[0xff, 0xfe, b'a', 0, 0x00, 0xac]), "a가");
        assert_eq!(decode(&[0xfe, 0xff, 0, b'a']), "a");
        assert_eq!(latin1(&[0xe9]), "é");
    }
}
