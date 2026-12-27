//! 가상 X 서버(Xvfb)에서 복사한 것을 읽고, 넣은 것을 붙여 넣어 본다.
#![cfg(target_os = "linux")]

mod desk;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use desk::{copy, eventually, paste, paste_text, xvfb};
use thuminal_clipboard::{ClipboardBackend, Content, Reading};
use thuminal_clipboard_x11::X11Clipboard;
use thuminal_screen_x11::{VIRTUAL_AUTH, X11};

const WAIT: Duration = Duration::from_secs(5);

fn watch(numbers: Vec<u32>) -> (X11Clipboard, bool, mpsc::Receiver<()>) {
    let c = X11Clipboard::new(X11::only(numbers));
    let (tx, rx) = mpsc::channel();
    let empty = c.start(Arc::new(move || {
        let _ = tx.send(());
    })).unwrap();
    (c, empty, rx)
}

fn text(s: &str) -> Content {
    Content { text: Some(s.into()), ..Content::default() }
}

/// 반복되지 않는 내용 (조각이 빠지거나 뒤바뀌면 드러난다)
fn noise(len: usize) -> Vec<u8> {
    let mut x = 0x9e37_79b9u32;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .collect()
}

#[test]
fn test_displays_are_not_shared() {
    let Some(x) = xvfb() else { return };
    assert!(X11::all().is_throwaway(x.number));
    assert!(!X11::only(vec![x.number]).is_throwaway(x.number), "정해 준 서버는 본다");
}

#[test]
fn our_virtual_screen_is_not_a_test_display() {
    let dir = std::env::temp_dir().join(format!("thm-virtual-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let auth = dir.join(VIRTUAL_AUTH);
    std::fs::write(&auth, b"").unwrap();
    let Some(x) = desk::xvfb_with(&["-auth", auth.to_str().unwrap()]) else { return };
    assert!(!X11::all().is_throwaway(x.number), "사람이 쓰는 화면이다");
    assert_eq!(X11::only(vec![x.number]).virtual_display(), Some(x.number));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn reads_what_programs_copy() {
    let Some(x) = xvfb() else { return };
    let _before = copy(x.number, &[("UTF8_STRING", "켜기 전".as_bytes())], None);
    let (c, empty, changed) = watch(vec![x.number]);
    assert!(!empty);
    assert!(changed.recv_timeout(Duration::from_millis(200)).is_err(), "이미 있던 것은 알리지 않는다");

    let _a = copy(x.number, &[("UTF8_STRING", "글 가나다".as_bytes()), ("text/html", b"<b>x</b>"), ("image/png", b"\x89PNG...")], None);
    changed.recv_timeout(WAIT).unwrap();
    assert_eq!(c.read().unwrap(), Reading::Content(Content { text: Some("글 가나다".into()), html: Some("<b>x</b>".into()), ..Content::default() }));

    // 8MB 그림을 100KB 씩 나눠 준다
    let mut png = b"\x89PNG".to_vec();
    png.extend(noise(8 << 20));
    let _b = copy(x.number, &[("image/png", &png), ("text/html", b"<img>")], Some(100_000));
    changed.recv_timeout(WAIT).unwrap();
    let at = Instant::now();
    assert_eq!(c.read().unwrap(), Reading::Content(Content { png: Some(png), ..Content::default() }));
    eprintln!("8MB INCR 읽기 {:?}", at.elapsed());

    let dir = std::env::temp_dir().join(format!("thm-clip-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("폴더 a")).unwrap();
    let list = format!("file://{}/%ED%8F%B4%EB%8D%94%20a\r\n", dir.display());
    let _c = copy(x.number, &[("text/uri-list", list.as_bytes()), ("UTF8_STRING", b"/x")], None);
    changed.recv_timeout(WAIT).unwrap();
    assert_eq!(c.read().unwrap(), Reading::Content(Content { files: vec![dir.join("폴더 a")], ..Content::default() }));
    std::fs::remove_dir_all(&dir).unwrap();

    // 비밀 표시가 있으면 내용을 읽지 않는다
    let _d = copy(x.number, &[("UTF8_STRING", b"hunter2"), ("x-kde-passwordManagerHint", b"secret")], None);
    changed.recv_timeout(WAIT).unwrap();
    assert_eq!(c.read().unwrap(), Reading::Secret);

    // 웹 주소는 파일이 아니라 글이다
    let _e = copy(x.number, &[("text/uri-list", b"https://example.com/\r\n"), ("UTF8_STRING", b"https://example.com/")], None);
    changed.recv_timeout(WAIT).unwrap();
    assert_eq!(c.read().unwrap(), Reading::Content(text("https://example.com/")));

    // 프로그램이 끝나 선택이 사라진 것은 복사가 아니다
    drop(_e);
    eventually("선택이 사라진다", None, || paste_text(x.number));
    assert!(changed.recv_timeout(Duration::from_millis(200)).is_err());
    assert_eq!(c.read().unwrap(), Reading::Nothing);
}

#[test]
fn programs_paste_what_we_write() {
    let Some(x) = xvfb() else { return };
    let (c, empty, changed) = watch(vec![x.number]);
    assert!(empty && !c.serving());
    c.write(Content { text: Some("붙여 넣기".into()), html: Some("<i>h</i>".into()), ..Content::default() }).unwrap();
    assert!(c.serving());
    assert_eq!(paste_text(x.number).unwrap(), "붙여 넣기");
    assert_eq!(paste(x.number, "text/html").unwrap(), b"<i>h</i>");
    assert_eq!(paste(x.number, "STRING"), None, "Latin-1 로 담지 못하는 글이다");
    assert_eq!(paste(x.number, "image/png"), None);

    // 큰 것은 나눠서, 여러 프로그램에 한꺼번에
    let png = noise(20 << 20);
    c.write(Content { png: Some(png.clone()), ..Content::default() }).unwrap();
    let at = Instant::now();
    std::thread::scope(|s| {
        for _ in 0..3 {
            s.spawn(|| assert!(paste(x.number, "image/png").unwrap() == png));
        }
        // 붙여 넣는 동안 다음 것을 넣어도 앞의 것은 끝까지 간다
        std::thread::sleep(Duration::from_millis(20));
        c.write(text("다음")).unwrap();
    });
    eprintln!("20MB 셋에 한꺼번에 {:?}", at.elapsed());
    assert_eq!(paste_text(x.number).unwrap(), "다음");

    let files = vec![PathBuf::from("/tmp/영상 1.mp4"), PathBuf::from("/tmp/b")];
    c.write(Content { files, ..Content::default() }).unwrap();
    let uris = "file:///tmp/%EC%98%81%EC%83%81%201.mp4";
    assert_eq!(paste(x.number, "text/uri-list").unwrap(), format!("{uris}\r\nfile:///tmp/b\r\n").as_bytes());
    assert_eq!(paste(x.number, "x-special/gnome-copied-files").unwrap(), format!("copy\n{uris}\nfile:///tmp/b").as_bytes());
    assert_eq!(paste_text(x.number).unwrap(), "/tmp/영상 1.mp4\n/tmp/b");

    assert!(changed.try_recv().is_err(), "우리가 넣은 것은 알리지 않는다");

    // 빈 것은 우리가 넣은 것만 치운다
    c.write(Content::default()).unwrap();
    assert_eq!(paste_text(x.number), None);
    assert!(!c.serving());
    let _a = copy(x.number, &[("UTF8_STRING", b"mine")], None);
    changed.recv_timeout(WAIT).unwrap();
    c.write(Content::default()).unwrap();
    assert_eq!(paste_text(x.number).unwrap(), "mine");
}

#[test]
fn many_displays_are_one_clipboard() {
    let (Some(a), Some(b)) = (xvfb(), xvfb()) else { return };
    let (c, empty, changed) = watch(vec![a.number, b.number]);
    assert!(empty);
    c.write(text("둘 다")).unwrap();
    assert_eq!((paste_text(a.number).unwrap(), paste_text(b.number).unwrap()), ("둘 다".into(), "둘 다".into()));
    let _o = copy(b.number, &[("UTF8_STRING", b"from b")], None);
    changed.recv_timeout(WAIT).unwrap();
    let Reading::Content(got) = c.read().unwrap() else { panic!() };
    assert_eq!(got, text("from b"));
    c.mirror(got).unwrap();
    assert_eq!(paste_text(a.number).unwrap(), "from b");
    assert!(changed.recv_timeout(Duration::from_millis(100)).is_err());
}

#[test]
fn silent_program_does_not_hang() {
    let Some(x) = xvfb() else { return };
    let (c, _, changed) = watch(vec![x.number]);
    // 주인은 됐지만 답하지 않는 프로그램
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{ConnectionExt as _, CreateWindowAux, WindowClass};
    let (conn, screen) = x11rb::rust_connection::RustConnection::connect(Some(&format!(":{}", x.number))).unwrap();
    let w = conn.generate_id().unwrap();
    conn.create_window(0, w, conn.setup().roots[screen].root, 0, 0, 1, 1, 0, WindowClass::INPUT_ONLY, 0, &CreateWindowAux::new()).unwrap();
    let atom = conn.intern_atom(false, b"CLIPBOARD").unwrap().reply().unwrap().atom;
    conn.set_selection_owner(w, atom, x11rb::CURRENT_TIME).unwrap();
    conn.flush().unwrap();
    changed.recv_timeout(WAIT).unwrap();
    let at = Instant::now();
    assert!(c.read().is_err());
    assert!(at.elapsed() < Duration::from_secs(7), "{:?}", at.elapsed());
    c.write(text("다시")).unwrap();
    assert_eq!(paste_text(x.number).unwrap(), "다시");
}
