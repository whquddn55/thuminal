//! 가상 X 서버(Xvfb)에 모니터 둘을 만들어 화면 잡기 → 인코딩 → QUIC → 풀기, 입력 넣기를 끝까지 돌린다.
//! Xvfb 가 없는 컴퓨터에서는 건너뛴다 (CI 의 Ubuntu 에는 깐다).
#![cfg(target_os = "linux")]

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use thuminal_audio_opus::Opus;
use thuminal_codec_openh264::OpenH264;
use thuminal_screen_core::convert::rgb_at;
use thuminal_screen_core::host::{Host, Parts};
use thuminal_screen_core::net::Identity;
use thuminal_screen_core::sound::{AudioCodec, Jitter};
use thuminal_screen_core::viewer::{Ended, Event, Viewer};
use thuminal_screen_core::{AudioCapture, AudioSource, Decoded, InputSink, MouseButton, ScreenSource, keys};
use thuminal_screen_x11::{X11, X11Input};
use x11rb::connection::Connection;
use x11rb::protocol::randr::{self, ConnectionExt as _};
use x11rb::protocol::screensaver::{ConnectionExt as _, State};
use x11rb::protocol::xproto::{self, ConnectionExt as _, CreateGCAux, CreateWindowAux, EventMask, Rectangle, WindowClass};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

struct Xvfb {
    child: Child,
    number: u32,
}

impl Drop for Xvfb {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// 빈 번호를 X 서버가 고르게 한다 (`-displayfd`)
fn xvfb() -> Option<Xvfb> {
    let spawned = Command::new("Xvfb").args(["-displayfd", "1", "-screen", "0", "1000x600x24", "-nolisten", "tcp"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn();
    let mut child = match spawned {
        Ok(c) => c,
        Err(_) if std::env::var_os("CI").is_none() => {
            eprintln!("Xvfb 가 없어 건너뛴다");
            return None;
        }
        Err(e) => panic!("CI 에는 Xvfb 가 있어야 한다: {e}"),
    };
    let mut out = child.stdout.take().unwrap();
    let mut text = String::new();
    let mut b = [0u8; 1];
    while out.read(&mut b).unwrap() == 1 && b[0] != b'\n' {
        text.push(b[0] as char);
    }
    Some(Xvfb { child, number: text.trim().parse().expect("화면 번호") })
}

/// 모니터 둘(왼쪽 600×600, 오른쪽 400×600)과 색칠한 창을 둔 화면
struct Desk {
    conn: RustConnection,
    root: u32,
    window: u32,
    gc: u32,
}

impl Desk {
    fn new(number: u32) -> Self {
        let (conn, screen) = RustConnection::connect(Some(&format!(":{number}"))).unwrap();
        let s = &conn.setup().roots[screen];
        let (root, visual) = (s.root, s.root_visual);
        let output = conn.randr_get_screen_resources_current(root).unwrap().reply().unwrap().outputs[0];
        for (name, x, width, outputs) in [("LEFT", 0, 600, vec![output]), ("RIGHT", 600, 400, vec![])] {
            let name = conn.intern_atom(false, name.as_bytes()).unwrap().reply().unwrap().atom;
            let info = randr::MonitorInfo { name, primary: x == 600, automatic: false, x, y: 0, width, height: 600, width_in_millimeters: 100, height_in_millimeters: 100, outputs };
            conn.randr_set_monitor(root, info).unwrap().check().unwrap();
        }
        let window = conn.generate_id().unwrap();
        let aux = CreateWindowAux::new().background_pixel(0x204080).override_redirect(1).event_mask(EventMask::KEY_PRESS | EventMask::KEY_RELEASE | EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE);
        conn.create_window(24, window, root, 0, 0, 1000, 600, 0, WindowClass::INPUT_OUTPUT, visual, &aux).unwrap().check().unwrap();
        conn.map_window(window).unwrap();
        conn.set_input_focus(xproto::InputFocus::POINTER_ROOT, window, x11rb::CURRENT_TIME).unwrap();
        // 누르고 있는 키를 X 서버가 되풀이하면 이벤트 수가 시험마다 다르다
        conn.change_keyboard_control(&xproto::ChangeKeyboardControlAux::new().auto_repeat_mode(xproto::AutoRepeatMode::OFF)).unwrap();
        let gc = conn.generate_id().unwrap();
        conn.create_gc(gc, window, &CreateGCAux::new()).unwrap();
        conn.sync().unwrap();
        Self { conn, root, window, gc }
    }

    fn paint(&self, color: u32, x: i16, width: u16) {
        self.conn.change_gc(self.gc, &xproto::ChangeGCAux::new().foreground(color)).unwrap();
        self.conn.poly_fill_rectangle(self.window, self.gc, &[Rectangle { x, y: 0, width, height: 600 }]).unwrap();
        self.conn.sync().unwrap();
    }

    /// 창이 받은 키 · 단추 이벤트 `n` 개
    fn events(&self, n: usize) -> Vec<(&'static str, u8)> {
        let until = Instant::now() + Duration::from_secs(5);
        let mut got = Vec::new();
        while got.len() < n && Instant::now() < until {
            match self.conn.poll_for_event().unwrap() {
                Some(x11rb::protocol::Event::KeyPress(e)) => got.push(("key+", e.detail)),
                Some(x11rb::protocol::Event::KeyRelease(e)) => got.push(("key-", e.detail)),
                Some(x11rb::protocol::Event::ButtonPress(e)) => got.push(("btn+", e.detail)),
                Some(x11rb::protocol::Event::ButtonRelease(e)) => got.push(("btn-", e.detail)),
                Some(_) => {}
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        got
    }

    fn pointer(&self) -> (i16, i16) {
        let p = self.conn.query_pointer(self.root).unwrap().reply().unwrap();
        (p.root_x, p.root_y)
    }
}

fn near(d: &Decoded, x: usize, y: usize, want: u32) -> bool {
    let [_, r, g, b] = want.to_be_bytes();
    rgb_at(d, x, y).iter().zip([r, g, b]).all(|(a, w)| a.abs_diff(w) < 20)
}

struct Seen {
    rx: mpsc::Receiver<Event>,
    log: Arc<Mutex<Vec<String>>>,
}

impl Seen {
    /// 조건에 맞는 소식이 올 때까지 기다린다
    fn wait<T>(&self, what: &str, mut f: impl FnMut(Event) -> Option<T>) -> T {
        let until = Instant::now() + Duration::from_secs(10);
        while let Ok(e) = self.rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
            if let Some(v) = f(e) {
                return v;
            }
        }
        panic!("{what} 을(를) 받지 못했다. 지금까지: {:?}", self.log.lock().unwrap());
    }
}

/// 끝없이 나는 440Hz
struct Hum;

struct Humming(Vec<f32>, Instant);

impl AudioSource for Hum {
    fn open(&self) -> thuminal_screen_core::Result<Box<dyn AudioCapture>> {
        let tone = (0..4800).flat_map(|i| [(i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5; 2]).collect();
        Ok(Box::new(Humming(tone, Instant::now())))
    }
}

impl AudioCapture for Humming {
    fn next(&mut self, _: Duration) -> thuminal_screen_core::Result<Option<&[f32]>> {
        self.1 += Duration::from_millis(100);
        std::thread::sleep(self.1.saturating_duration_since(Instant::now()));
        Ok(Some(&self.0))
    }
}

async fn start(number: u32) -> (Arc<Host>, std::net::SocketAddr, String) {
    let host = Host::new(Parts {
        screen: Arc::new(X11::only(vec![number])),
        input: Arc::new(move || Ok(Box::new(X11Input::new(X11::only(vec![number]))?) as Box<dyn InputSink>)),
        codecs: Arc::new(OpenH264),
        audio: Some((Arc::new(Hum), Arc::new(Opus))),
        secure_attention: true,
        folders: Arc::new(|_| None),
    });
    let id = Identity::generate().unwrap();
    let endpoint = id.listen("127.0.0.1:0".parse().unwrap()).unwrap();
    let addr = endpoint.local_addr().unwrap();
    tokio::spawn(host.clone().serve(endpoint));
    (host, addr, id.fingerprint)
}

async fn view(addr: std::net::SocketAddr, fingerprint: &str, ticket: &str) -> (Viewer, Seen) {
    let (tx, rx) = mpsc::channel();
    let log = Arc::new(Mutex::new(Vec::new()));
    let (tx, l) = (Mutex::new(tx), log.clone());
    let on = Arc::new(move |e: Event| {
        l.lock().unwrap().push(match &e {
            Event::Frame(f) => format!("Frame({} {}x{})", f.monitor, f.picture.width, f.picture.height),
            Event::Cursor(c) => format!("Cursor({}x{})", c.width, c.height),
            e => format!("{e:?}"),
        });
        let _ = tx.lock().unwrap().send(e);
    });
    (Viewer::connect(addr, fingerprint, ticket.into(), Arc::new(OpenH264), on).await.unwrap(), Seen { rx, log })
}

#[tokio::test(flavor = "multi_thread")]
async fn watches_and_controls_two_monitors() {
    let Some(x) = xvfb() else { return };
    let desk = Desk::new(x.number);
    let (host, addr, fingerprint) = start(x.number).await;
    let mut watchers = host.watchers();
    host.admit("표".into(), addr.ip(), "내 맥".into());
    let (viewer, seen) = view(addr, &fingerprint, "표").await;

    let (monitors, can) = seen.wait("환영", |e| if let Event::Welcome { monitors, can, .. } = e { Some((monitors, can)) } else { None });
    // 출력 하나를 나눠 만든 모니터라 해상도는 맞출 수 없다
    assert!(!can.fit && can.audio && can.secure_attention && can.text);
    assert_eq!(monitors.iter().map(|m| (m.x, m.width, m.primary)).collect::<Vec<_>>(), [(0, 600, false), (600, 400, true)]);
    let (left, right) = (monitors[0].id, monitors[1].id);
    watchers.wait_for(|w| w.len() == 1 && w[0].name == "내 맥").await.unwrap();

    // 화면: 모니터마다 제 자리만 오고, 바뀌면 새 그림이 온다
    viewer.open(right, 0);
    seen.wait("오른쪽 화면", |e| matches!(e, Event::Frame(f) if f.monitor == right && f.picture.width == 400 && near(&f.picture, 200, 300, 0x204080)).then_some(()));
    desk.paint(0xd03020, 600, 400);
    seen.wait("바뀐 오른쪽 화면", |e| matches!(e, Event::Frame(f) if near(&f.picture, 200, 300, 0xd03020)).then_some(()));
    viewer.open(left, 0);
    let took = seen.wait("왼쪽 화면", |e| match e {
        Event::Frame(f) if f.monitor == left && near(&f.picture, 300, 300, 0x204080) => f.latency,
        _ => None,
    });
    assert!(took < Duration::from_secs(2), "{took:?}");

    // 입력: 오른쪽 모니터의 한가운데를 누른다
    viewer.move_to(right, 0.1, 0.1);
    viewer.button(right, 0.5, 0.5, MouseButton::Left, true);
    viewer.button(right, 0.5, 0.5, MouseButton::Left, false);
    viewer.wheel(0.0, 0.6);
    viewer.wheel(0.0, 0.6);
    viewer.key(keys::by_code("ShiftLeft").unwrap().hid, true);
    viewer.key(keys::by_code("KeyA").unwrap().hid, true);
    viewer.key(keys::HANGUL, true);
    assert_eq!(desk.events(7), [("btn+", 1), ("btn-", 1), ("btn+", 5), ("btn-", 5), ("key+", 50), ("key+", 38), ("key+", 130)]);
    assert_eq!(desk.pointer(), (800, 300));

    // 글자: 빌린 키에 그 글자의 기호가 붙어 온다. 빌린 수보다 많이 넣어도 앞 글자가 바뀌지 않는다
    let said = "한글 aZ!안녕하세요😀";
    viewer.text(said.into());
    let read: String = said
        .chars()
        .map(|_| {
            let code = desk.events(2)[0].1;
            let sym = desk.conn.get_keyboard_mapping(code, 1).unwrap().reply().unwrap().keysyms[0];
            char::from_u32(if sym >= 0x0100_0000 { sym - 0x0100_0000 } else { sym }).unwrap()
        })
        .collect();
    assert_eq!(read, said);

    // 길이 살아 있으면 오래 눌러도 떼지 않는다
    tokio::time::sleep(Duration::from_millis(2200)).await;
    assert_eq!(desk.conn.poll_for_event().unwrap().map(|e| format!("{e:?}")), None);
    // 끊으면 눌린 키가 모두 풀린다
    drop(viewer);
    let mut up = desk.events(3);
    up.sort();
    assert_eq!(up, [("key-", 38), ("key-", 50), ("key-", 130)]);
    watchers.wait_for(|w| w.is_empty()).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn tickets_work_once_and_kicked_viewers_are_told() {
    let Some(x) = xvfb() else { return };
    let _desk = Desk::new(x.number);
    let (host, addr, fingerprint) = start(x.number).await;
    let refused = |seen: &Seen| seen.wait("거절", |e| if let Event::Disconnected(why) = e { Some(why) } else { None });

    // 모르는 표
    let (_v, seen) = view(addr, &fingerprint, "없는 표").await;
    assert_eq!(refused(&seen), Some(Ended::Refused));
    // 다른 컴퓨터에 준 표
    host.admit("남의 표".into(), "100.64.0.9".parse().unwrap(), "x".into());
    let (_v, seen) = view(addr, &fingerprint, "남의 표").await;
    assert_eq!(refused(&seen), Some(Ended::Refused));
    // 한 번 쓴 표
    host.admit("표".into(), addr.ip(), "x".into());
    let (_first, first) = view(addr, &fingerprint, "표").await;
    first.wait("환영", |e| matches!(e, Event::Welcome { .. }).then_some(()));
    let (_v, seen) = view(addr, &fingerprint, "표").await;
    assert_eq!(refused(&seen), Some(Ended::Refused));
    // 제어받는 쪽에서 끊기
    host.kick(None);
    assert_eq!(refused(&first), Some(Ended::Kicked));
    // 지문이 다르면 붙지 않는다
    let other = Identity::generate().unwrap().fingerprint;
    assert!(Viewer::connect(addr, &other, "표".into(), Arc::new(OpenH264), Arc::new(|_| {})).await.is_err());
}

/// 소리는 켜 달라고 한 때만 오고, Ctrl+Alt+Del 은 눌렀다 뗀 채로 끝난다
#[tokio::test(flavor = "multi_thread")]
async fn sends_sound_and_ctrl_alt_del_on_request() {
    let Some(x) = xvfb() else { return };
    let desk = Desk::new(x.number);
    let (host, addr, fingerprint) = start(x.number).await;
    host.admit("표".into(), addr.ip(), "내 맥".into());
    let (viewer, seen) = view(addr, &fingerprint, "표").await;
    seen.wait("환영", |e| matches!(e, Event::Welcome { .. }).then_some(()));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!seen.log.lock().unwrap().iter().any(|l| l.starts_with("Sound")));

    viewer.audio(true);
    let mut jitter = Jitter::new(Opus.decoder().unwrap());
    let mut got = 0;
    seen.wait("소리 1초", |e| {
        if let Event::Sound(p) = e {
            jitter.push(&p).unwrap();
            got += 1;
        }
        (got == 50).then_some(())
    });
    let mut pcm = vec![0f32; 9600];
    jitter.pull(&mut pcm);
    let rises = pcm.iter().step_by(2).collect::<Vec<_>>().windows(2).filter(|w| *w[0] < 0.0 && *w[1] >= 0.0).count();
    // 쌓아 두는 만큼만 남는다 (40~160ms 의 440Hz)
    assert!((17..=71).contains(&rises), "{rises}");
    viewer.audio(false);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let n = seen.log.lock().unwrap().len();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!seen.log.lock().unwrap()[n..].iter().any(|l| l.starts_with("Sound")));

    viewer.secure_attention();
    assert_eq!(desk.events(6), [("key+", 37), ("key+", 64), ("key+", 119), ("key-", 119), ("key-", 64), ("key-", 37)]);
}

/// 해상도를 맞추면 그 크기로 오고, 끊으면 원래대로 돌아간다
#[tokio::test(flavor = "multi_thread")]
async fn fits_the_resolution_and_puts_it_back() {
    let Some(x) = xvfb() else { return };
    let source = X11::only(vec![x.number]);
    let size = || source.monitors().unwrap().first().map(|m| (m.width, m.height));
    assert_eq!(size(), Some((1000, 600)));
    let (host, addr, fingerprint) = start(x.number).await;
    host.admit("표".into(), addr.ip(), "내 맥".into());
    let (viewer, seen) = view(addr, &fingerprint, "표").await;
    let id = seen.wait("환영", |e| if let Event::Welcome { monitors, .. } = e { Some(monitors[0].id) } else { None });
    viewer.open(id, 0);
    let frame = |w: u32, h: u32| seen.wait(&format!("{w}x{h} 화면"), |e| matches!(e, Event::Frame(f) if (f.picture.width, f.picture.height) == (w, h)).then_some(()));
    frame(1000, 600);
    viewer.fit(id, 800, 500);
    frame(800, 500);
    assert_eq!(size(), Some((800, 500)));
    // 화면보다 큰 것을 달라면 모양만 맞춘다
    viewer.fit(id, 4000, 4000);
    frame(600, 600);
    viewer.unfit(id);
    frame(1000, 600);
    viewer.fit(id, 640, 480);
    frame(640, 480);
    // 도우미가 꺼질 때도 되돌린 뒤에 꺼진다
    host.shut().await;
    assert_eq!(size(), Some((1000, 600)));
}

#[test]
fn finds_monitors_only_where_asked() {
    let Some(x) = xvfb() else { return };
    let _desk = Desk::new(x.number);
    let m = X11::only(vec![x.number]).monitors().unwrap();
    assert_eq!(m.len(), 2);
    assert!(m[0].name.contains(&format!(":{}", x.number)));
    assert!(X11::only(vec![64_999]).monitors().is_err());
}

#[test]
fn wakes_the_screen_and_keeps_it_awake_while_held() {
    let Some(x) = xvfb() else { return };
    let desk = Desk::new(x.number);
    let blank = || desk.conn.screensaver_query_info(desk.root).unwrap().reply().unwrap().state == u8::from(State::ON);
    let blanks_within = |limit: Duration| {
        let until = Instant::now() + limit;
        while Instant::now() < until && !blank() {
            std::thread::sleep(Duration::from_millis(50));
        }
        blank()
    };
    // 1초 동안 입력이 없으면 화면을 끈다
    desk.conn.set_screen_saver(1, 0, xproto::Blanking::PREFERRED, xproto::Exposures::ALLOWED).unwrap().check().unwrap();
    assert!(blanks_within(Duration::from_secs(5)), "화면 보호기가 켜지지 않는다");

    let awake = X11::only(vec![x.number]).keep_awake();
    assert!(!blank(), "꺼진 화면을 켜지 못했다");
    // 바탕 화면이 보는 "마지막 입력 때" 도 되돌아갔다
    let idle = desk.conn.screensaver_query_info(desk.root).unwrap().reply().unwrap().ms_since_user_input;
    assert!(idle < 900, "{idle}ms 전 입력으로 남아 있다");
    assert!(!blanks_within(Duration::from_millis(2500)), "들고 있는데 꺼졌다");
    drop(awake);
    assert!(blanks_within(Duration::from_secs(5)), "놓은 뒤에도 타이머가 멈춰 있다");
}

/// 창 관리자가 떠 있다고 적는다 (EWMH)
fn announce_desktop(d: &Desk) {
    let name = d.conn.intern_atom(false, b"_NET_SUPPORTING_WM_CHECK").unwrap().reply().unwrap().atom;
    for on in [d.root, d.window] {
        d.conn.change_property32(xproto::PropMode::REPLACE, on, name, xproto::AtomEnum::WINDOW, &[d.window]).unwrap().check().unwrap();
    }
}

/// 다른 프로그램이 시험하려고 띄운 빈 Xvfb 는, 데스크톱이 있는 화면이 함께 있으면 보이지 않는다
#[test]
fn hides_empty_test_screens_next_to_a_desktop() {
    let (Some(empty), Some(used)) = (xvfb(), xvfb()) else { return };
    let _bare = Desk::new(empty.number);
    let desk = Desk::new(used.number);
    let seen = |x: &X11| {
        let names: Vec<String> = x.monitors().unwrap().into_iter().map(|m| m.name).collect();
        [empty.number, used.number].map(|n| names.iter().any(|m| m.ends_with(&format!(" (:{n})"))))
    };
    announce_desktop(&desk);
    assert_eq!(seen(&X11::all()), [false, true]);
    // 볼 서버를 정했으면 모두 보인다
    assert_eq!(seen(&X11::only(vec![empty.number, used.number])), [true, true]);
    // 창 관리자가 죽어 적어 둔 것만 남으면 둘은 다를 것이 없다
    desk.conn.destroy_window(desk.window).unwrap().check().unwrap();
    let [a, b] = seen(&X11::all());
    assert_eq!(a, b);
}
