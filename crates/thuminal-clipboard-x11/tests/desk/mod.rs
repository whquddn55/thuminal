//! 시험용 가상 X 서버와, 거기서 복사 · 붙여 넣기를 하는 프로그램 흉내. `thuminal-screen` 의 시험도 이 파일을 쓴다.
#![allow(dead_code)]

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use x11rb::NONE;
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{Atom, AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, PropMode, Property, SELECTION_NOTIFY_EVENT, SelectionNotifyEvent, WindowClass};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

pub struct Xvfb {
    child: Child,
    pub number: u32,
}

impl Drop for Xvfb {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// 빈 번호를 X 서버가 고르게 한다 (`-displayfd`). Xvfb 가 없는 컴퓨터에서는 None (CI 의 Ubuntu 에는 깐다)
pub fn xvfb() -> Option<Xvfb> {
    xvfb_with(&[])
}

pub fn xvfb_with(more: &[&str]) -> Option<Xvfb> {
    let spawned = Command::new("Xvfb").args(["-displayfd", "1", "-screen", "0", "320x240x24", "-nolisten", "tcp", "-noreset"]).args(more).stdout(Stdio::piped()).stderr(Stdio::null()).spawn();
    let mut child = match spawned {
        Ok(c) => c,
        Err(_) if std::env::var_os("CI").is_none() => {
            eprintln!("Xvfb 가 없어 건너뛴다");
            return None;
        }
        Err(e) => panic!("CI 에는 Xvfb 가 있어야 한다: {e}"),
    };
    let mut out = child.stdout.take().unwrap();
    let (mut text, mut b) = (String::new(), [0u8; 1]);
    while out.read(&mut b).unwrap() == 1 && b[0] != b'\n' {
        text.push(b[0] as char);
    }
    Some(Xvfb { child, number: text.trim().parse().expect("화면 번호") })
}

/// 복사한 프로그램. 놓으면 프로그램이 끝난 것처럼 선택도 사라진다
pub struct Owner {
    running: Option<(mpsc::Sender<()>, std::thread::JoinHandle<()>)>,
}

impl Drop for Owner {
    fn drop(&mut self) {
        let (stop, thread) = self.running.take().unwrap();
        drop(stop);
        let _ = thread.join();
    }
}

/// 이 형식들로 복사한다. `chunk` 를 주면 그 크기로 나눠(INCR) 준다
pub fn copy(number: u32, formats: &[(&str, &[u8])], chunk: Option<usize>) -> Owner {
    let (conn, screen) = RustConnection::connect(Some(&format!(":{number}"))).unwrap();
    let atom = |n: &str| conn.intern_atom(false, n.as_bytes()).unwrap().reply().unwrap().atom;
    let formats: Vec<(Atom, Vec<u8>)> = formats.iter().map(|(n, d)| (atom(n), d.to_vec())).collect();
    let (clipboard, targets, incr) = (atom("CLIPBOARD"), atom("TARGETS"), atom("INCR"));
    let window = conn.generate_id().unwrap();
    conn.create_window(0, window, conn.setup().roots[screen].root, 0, 0, 1, 1, 0, WindowClass::INPUT_ONLY, 0, &CreateWindowAux::new()).unwrap();
    conn.set_selection_owner(window, clipboard, x11rb::CURRENT_TIME).unwrap();
    assert_eq!(conn.get_selection_owner(clipboard).unwrap().reply().unwrap().owner, window);
    let (stop, stopped) = mpsc::channel::<()>();
    let thread = std::thread::spawn(move || {
        let mut sending: Vec<(u32, Atom, Atom, Vec<u8>)> = Vec::new();
        while stopped.try_recv() != Err(mpsc::TryRecvError::Disconnected) {
            // X 서버가 먼저 닫혔으면 프로그램도 끝난다
            let Ok(e) = conn.poll_for_event() else { return };
            let Some(e) = e else {
                std::thread::sleep(Duration::from_millis(1));
                continue;
            };
            match e {
                Event::SelectionRequest(e) => {
                    let mut property = e.property;
                    if e.target == targets {
                        let list: Vec<Atom> = formats.iter().map(|f| f.0).chain([targets]).collect();
                        conn.change_property32(PropMode::REPLACE, e.requestor, property, AtomEnum::ATOM, &list).unwrap();
                    } else if let Some((kind, data)) = formats.iter().find(|f| f.0 == e.target) {
                        if chunk.is_some() {
                            conn.change_window_attributes(e.requestor, &x11rb::protocol::xproto::ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE)).unwrap();
                            conn.change_property32(PropMode::REPLACE, e.requestor, property, incr, &[data.len() as u32]).unwrap();
                            sending.push((e.requestor, property, *kind, data.clone()));
                        } else {
                            conn.change_property8(PropMode::REPLACE, e.requestor, property, *kind, data).unwrap();
                        }
                    } else {
                        property = NONE;
                    }
                    let reply = SelectionNotifyEvent { response_type: SELECTION_NOTIFY_EVENT, sequence: 0, time: e.time, requestor: e.requestor, selection: e.selection, target: e.target, property };
                    conn.send_event(false, e.requestor, EventMask::NO_EVENT, reply).unwrap();
                    conn.flush().unwrap();
                }
                Event::PropertyNotify(e) if e.state == Property::DELETE => {
                    if let Some(i) = sending.iter().position(|s| (s.0, s.1) == (e.window, e.atom)) {
                        let s = &mut sending[i];
                        let rest = s.3.split_off(s.3.len().min(chunk.unwrap()));
                        let part = std::mem::replace(&mut s.3, rest);
                        conn.change_property8(PropMode::REPLACE, s.0, s.1, s.2, &part).unwrap();
                        conn.flush().unwrap();
                        if part.is_empty() {
                            sending.remove(i);
                        }
                    }
                }
                _ => {}
            }
        }
    });
    Owner { running: Some((stop, thread)) }
}

/// 이 형식으로 붙여 넣는다. 클립보드가 비었거나 그 형식이 없으면 None
pub fn paste(number: u32, format: &str) -> Option<Vec<u8>> {
    let (conn, screen) = RustConnection::connect(Some(&format!(":{number}"))).unwrap();
    let atom = |n: &str| conn.intern_atom(false, n.as_bytes()).unwrap().reply().unwrap().atom;
    let (clipboard, incr, property) = (atom("CLIPBOARD"), atom("INCR"), atom("PASTE"));
    let window = conn.generate_id().unwrap();
    let aux = CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE);
    conn.create_window(0, window, conn.setup().roots[screen].root, 0, 0, 1, 1, 0, WindowClass::INPUT_ONLY, 0, &aux).unwrap();
    conn.convert_selection(window, clipboard, atom(format), property, x11rb::CURRENT_TIME).unwrap();
    conn.flush().unwrap();
    let take = || {
        let r = conn.get_property(true, window, property, AtomEnum::ANY, 0, u32::MAX / 4).unwrap().reply().unwrap();
        conn.flush().unwrap();
        (r.type_, r.value)
    };
    let until = Instant::now() + Duration::from_secs(10);
    let mut all: Option<Vec<u8>> = None;
    loop {
        assert!(Instant::now() < until, "붙여 넣기에 답이 오지 않는다");
        let Some(e) = conn.poll_for_event().unwrap() else {
            std::thread::sleep(Duration::from_millis(1));
            continue;
        };
        match e {
            Event::SelectionNotify(e) if e.property == NONE => return None,
            Event::SelectionNotify(_) => {
                let (kind, data) = take();
                if kind != incr {
                    return Some(data);
                }
                all = Some(Vec::new());
            }
            Event::PropertyNotify(e) if e.state == Property::NEW_VALUE && e.atom == property => {
                if let Some(got) = &mut all {
                    let (_, part) = take();
                    if part.is_empty() {
                        return all;
                    }
                    got.extend_from_slice(&part);
                }
            }
            _ => {}
        }
    }
}

pub fn paste_text(number: u32) -> Option<String> {
    paste(number, "UTF8_STRING").map(|b| String::from_utf8(b).unwrap())
}

/// 조건이 될 때까지 기다린다. 되기까지 걸린 시간을 돌려준다
pub fn eventually<T: PartialEq + std::fmt::Debug>(what: &str, want: T, mut get: impl FnMut() -> T) -> Duration {
    let start = Instant::now();
    loop {
        let got = get();
        if got == want {
            return start.elapsed();
        }
        assert!(start.elapsed() < Duration::from_secs(20), "{what}: {got:?} 이고 {want:?} 가 되지 않는다");
        std::thread::sleep(Duration::from_millis(5));
    }
}
