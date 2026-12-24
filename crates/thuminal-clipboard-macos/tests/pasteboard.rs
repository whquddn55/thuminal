//! 이 맥의 진짜 클립보드로 본다. 클립보드를 덮어쓰므로 쓰고 있는 맥에서는 돌리지 않는다 (`THUMINAL_LIVE=1` 이나 CI 에서만).
//! 클립보드가 하나뿐이라 시험을 한 번에 하나씩 한다([`ONE`]). 이름에 `other_` 가 붙은 것은 시험이 아니라 다른 프로그램 노릇이다.
#![cfg(target_os = "macos")]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::{NSObject, ProtocolObject};
use objc2_app_kit::{NSPasteboard, NSPasteboardItem, NSPasteboardWriting};
use objc2_foundation::{NSArray, NSData, NSString, NSURL};
use thuminal_clipboard::{ClipboardBackend, Content, Reading};
use thuminal_clipboard_macos::{Clipboard, allowed};

static ONE: Mutex<()> = Mutex::new(());

const TEXT: &str = "public.utf8-plain-text";
const HTML: &str = "public.html";
const PNG: &str = "public.png";
const FILE: &str = "public.file-url";

struct Desk {
    clip: Clipboard,
    heard: Receiver<()>,
    empty: bool,
    _one: MutexGuard<'static, ()>,
}

/// `before` 를 한 뒤에 지켜보기 시작한다
fn desk(before: impl FnOnce()) -> Option<Desk> {
    if std::env::var_os("CI").is_none() && std::env::var_os("THUMINAL_LIVE").is_none() {
        println!("건너뜀: THUMINAL_LIVE=1 일 때만 돈다");
        return None;
    }
    let one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    before();
    let clip = Clipboard::default();
    let (tx, heard) = mpsc::channel();
    let empty = clip.start(Arc::new(move || tx.send(()).unwrap_or_default())).unwrap();
    Some(Desk { clip, heard, empty, _one: one })
}

impl Desk {
    /// 다른 프로그램이 바꿨다는 소식이 올 때까지 걸린 시간
    fn hears(&self) -> Duration {
        let start = Instant::now();
        self.heard.recv_timeout(Duration::from_secs(5)).expect("바뀐 것을 안다");
        start.elapsed()
    }

    fn quiet(&self) {
        assert!(self.heard.recv_timeout(Duration::from_millis(700)).is_err(), "알리지 않아야 한다");
    }

    fn reads(&self) -> Content {
        self.hears();
        match self.clip.read().unwrap() {
            Reading::Content(c) => c,
            r => panic!("{r:?}"),
        }
    }
}

fn run(program: &str, args: &[&str], input: &[u8]) -> Vec<u8> {
    let mut c = Command::new(program).args(args).env("LC_ALL", "en_US.UTF-8").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    c.stdin.take().unwrap().write_all(input).unwrap();
    let out = c.wait_with_output().unwrap();
    assert!(out.status.success(), "{program} {args:?}");
    out.stdout
}

fn pbcopy(text: &str) {
    run("pbcopy", &[], text.as_bytes());
}

fn pbpaste() -> String {
    String::from_utf8(run("pbpaste", &[], b"")).unwrap()
}

fn script(s: &str) -> String {
    String::from_utf8(run("osascript", &["-e", s], b"")).unwrap().trim().to_string()
}

fn board() -> Retained<NSPasteboard> {
    NSPasteboard::generalPasteboard()
}

fn put(items: &[&[(&str, &[u8])]]) {
    let items: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = items
        .iter()
        .map(|kinds| {
            let item = NSPasteboardItem::new();
            for (kind, data) in *kinds {
                assert!(item.setData_forType(&NSData::with_bytes(data), &NSString::from_str(kind)));
            }
            ProtocolObject::from_retained(item)
        })
        .collect();
    board().clearContents();
    assert!(board().writeObjects(&NSArray::from_retained_slice(&items)));
}

fn get(kind: &str) -> Option<Vec<u8>> {
    board().dataForType(&NSString::from_str(kind)).map(|d| d.to_vec())
}

fn types() -> Vec<String> {
    board().types().iter().flatten().map(|t| t.to_string()).collect()
}

fn text(s: &str) -> Content {
    Content { text: Some(s.into()), ..Content::default() }
}

#[test]
fn text_and_html_go_both_ways() {
    let Some(d) = desk(|| pbcopy("켜기 전에 복사한 것")) else { return };
    println!("읽기 허용: {:?}", allowed());
    assert!(!d.empty);
    d.quiet();

    pbcopy("안녕 b\r\n둘\r셋");
    println!("복사한 것을 아는 데 {:?}", d.hears());
    let start = Instant::now();
    assert_eq!(d.clip.read().unwrap(), Reading::Content(text("안녕 b\n둘\n셋")));
    println!("읽는 데 {:?}", start.elapsed());

    put(&[&[(TEXT, "글".as_bytes()), (HTML, "<b>글</b>".as_bytes()), (PNG, b"\x89PNG")]]);
    assert_eq!(d.reads(), Content { html: Some("<b>글</b>".into()), ..text("글") });

    // 우리가 쓴 것은 알리지 않고, 읽으라고 해도 주지 않는다
    d.clip.write(Content { html: Some("<b>돌려준 글</b>".into()), ..text("돌려준 글\n둘째 줄") }).unwrap();
    assert_eq!(pbpaste(), "돌려준 글\n둘째 줄");
    println!("쓴 뒤의 형식: {:?}", types());
    d.quiet();
    assert_eq!(d.clip.read().unwrap(), Reading::Nothing);
    // 글자 종류를 적어 두어야 macOS 의 프로그램이 한글을 제대로 읽는다
    let plain = |html: &[u8]| String::from_utf8(run("textutil", &["-stdin", "-stdout", "-format", "html", "-convert", "txt"], html)).unwrap();
    println!("글자 종류가 없는 HTML: {:?}", plain("<b>돌려준 글</b>".as_bytes()));
    assert_eq!(plain(&get(HTML).unwrap()).trim(), "돌려준 글");

    // 그 뒤에 같은 글이라도 다른 프로그램이 복사하면 안다
    pbcopy("돌려준 글\n둘째 줄");
    assert_eq!(d.reads(), text("돌려준 글\n둘째 줄"));

    // 짧은 사이에 여러 번 복사해도 마지막 것을 읽는다
    for i in 0..20 {
        pbcopy(&format!("{i}"));
    }
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(d.reads(), text("19"));
}

#[test]
fn knows_an_empty_clipboard() {
    let clear = || {
        board().clearContents();
    };
    let Some(d) = desk(clear) else { return };
    assert!(d.empty);
    clear();
    d.hears();
    assert_eq!(d.clip.read().unwrap(), Reading::Nothing);
}

#[test]
fn secrets_are_not_read() {
    let Some(d) = desk(|| ()) else { return };
    for kind in ["org.nspasteboard.ConcealedType", "org.nspasteboard.TransientType", "org.nspasteboard.AutoGeneratedType", "com.agilebits.onepassword"] {
        put(&[&[(TEXT, b"hunter2"), (kind, b"")]]);
        d.hears();
        assert_eq!(d.clip.read().unwrap(), Reading::Secret, "{kind}");
        // 둘째 것에만 붙어 있어도
        put(&[&[(TEXT, b"hunter2")], &[(kind, b"")]]);
        d.hears();
        assert_eq!(d.clip.read().unwrap(), Reading::Secret, "{kind}");
    }
    // 다른 기기에서 Universal Clipboard 로 온 것은 나누지 않는다
    put(&[&[(TEXT, b"phone"), ("com.apple.is-remote-clipboard", b"")]]);
    d.hears();
    assert_eq!(d.clip.read().unwrap(), Reading::Nothing);

    // 비밀번호를 먼저 넣고 표시를 조금 뒤에 붙이는 프로그램. 붙이기 전에 읽기 시작해도 비밀로 안다
    for wait in [0, 5, 20, 60] {
        let mut other = other("other_slow_secret", wait);
        d.hears();
        assert_eq!(d.clip.read().unwrap(), Reading::Secret, "{wait}ms 뒤에 붙인 표시");
        other.wait().unwrap();
        while d.heard.recv_timeout(Duration::from_millis(400)).is_ok() {}
    }
}

fn picture(w: u32, h: u32) -> (Vec<u8>, Vec<u8>) {
    let pixels: Vec<u8> = (0..w * h).flat_map(|i| [(i % w * 255 / w) as u8, (i / w * 255 / h) as u8, 90, 255]).collect();
    let mut out = Vec::new();
    let mut e = png::Encoder::new(&mut out, w, h);
    e.set_color(png::ColorType::Rgba);
    e.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    e.write_header().unwrap().write_image_data(&pixels).unwrap();
    (out, pixels)
}

fn pixels(data: &[u8]) -> (u32, u32, Vec<u8>) {
    let mut d = png::Decoder::new(std::io::Cursor::new(data));
    d.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA | png::Transformations::STRIP_16);
    let mut r = d.read_info().unwrap();
    let mut buf = vec![0; r.output_buffer_size().unwrap()];
    let i = r.next_frame(&mut buf).unwrap();
    assert_eq!(i.color_type, png::ColorType::Rgba);
    (i.width, i.height, buf)
}

#[test]
fn pictures_are_png() {
    let Some(d) = desk(|| ()) else { return };
    let dir = tempfile::tempdir().unwrap();
    let (data, want) = picture(64, 40);
    let png = dir.path().join("a.png");
    std::fs::write(&png, &data).unwrap();
    let same = |got: &[u8]| {
        let (w, h, p) = pixels(got);
        assert_eq!((w, h), (64, 40));
        let off = p.iter().zip(&want).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
        println!("  화소 차이 {off}");
        assert!(off <= 2);
    };

    // 다른 프로그램이 넣은 PNG 는 한 바이트도 바꾸지 않는다
    script(&format!("set the clipboard to (read (POSIX file \"{}\") as «class PNGf»)", png.display()));
    assert!(d.reads().png.unwrap() == data);
    // TIFF · JPEG 만 넣는 프로그램
    for (format, kind, exact) in [("tiff", "public.tiff", true), ("jpeg", "public.jpeg", false)] {
        let file = dir.path().join(format);
        run("sips", &["-s", "format", format, png.to_str().unwrap(), "--out", file.to_str().unwrap()], b"");
        put(&[&[(kind, &std::fs::read(&file).unwrap())]]);
        let got = d.reads().png.unwrap();
        println!("{format} → PNG {}바이트", got.len());
        if exact { same(&got) } else { assert_eq!(pixels(&got).0, 64) }
    }
    // 화면을 찍어 클립보드에 (⌃⇧⌘4)
    if Command::new("screencapture").args(["-c", "-x"]).status().unwrap().success() {
        println!("찍은 화면의 형식: {:?}", types());
        let start = Instant::now();
        let (w, h, _) = pixels(&d.reads().png.unwrap());
        println!("찍은 화면 {w}×{h}, 읽는 데 {:?}", start.elapsed());
    }

    d.clip.write(Content { png: Some(data.clone()), ..Content::default() }).unwrap();
    assert!(get(PNG).unwrap() == data);
    println!("그림을 쓴 뒤의 형식: {:?}, TIFF 로 달라면 {:?}바이트, {}", types(), get("public.tiff").map(|t| t.len()), script("clipboard info"));
    d.quiet();
}

/// macOS 의 파일 주소는 한글을 자모로 푼다
fn composed(s: &str) -> String {
    NSString::from_str(s).precomposedStringWithCanonicalMapping().to_string()
}

fn url(p: &Path) -> Vec<u8> {
    NSURL::fileURLWithPath(&NSString::from_str(p.to_str().unwrap())).absoluteString().unwrap().to_string().into_bytes()
}

#[test]
fn files_go_both_ways() {
    let Some(d) = desk(|| ()) else { return };
    let dir = tempfile::tempdir().unwrap();
    // 임시 폴더는 /private 로 가는 링크다
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let (a, b) = (root.join("한글 이름 #1%.txt"), root.join("폴더"));
    std::fs::write(&a, "글").unwrap();
    std::fs::create_dir(&b).unwrap();
    let files = |paths: &[&PathBuf]| Content { files: paths.iter().map(|p| p.to_path_buf()).collect(), ..Content::default() };

    // Finder 가 하듯 파일마다 하나씩, 이름을 글로도 넣는다. 없는 파일은 뺀다
    script(&format!("set the clipboard to POSIX file \"{}\"", a.display()));
    assert_eq!(d.reads(), files(&[&a]));
    let gone = url(&root.join("없는 파일"));
    put(&[&[(FILE, &url(&a)), (TEXT, "한글 이름".as_bytes())], &[(FILE, &url(&b))], &[(FILE, &gone)]]);
    assert_eq!(d.reads(), files(&[&a, &b]));
    // 번호로 된 주소
    let by_number = NSURL::fileURLWithPath(&NSString::from_str(a.to_str().unwrap())).fileReferenceURL().unwrap().absoluteString().unwrap().to_string();
    println!("번호로 된 주소: {by_number}");
    put(&[&[(FILE, by_number.as_bytes())]]);
    assert_eq!(d.reads(), files(&[&a]));
    // 아직 없는 파일을 약속만 한 것
    put(&[&[("com.apple.pasteboard.promised-file-url", &url(&a)), ("com.apple.pasteboard.promised-file-content-type", b"public.text")]]);
    d.hears();
    assert_eq!(d.clip.read().unwrap(), Reading::Nothing);

    let (data, _) = picture(8, 8);
    d.clip.write(Content { png: Some(data.clone()), ..files(&[&a, &b]) }).unwrap();
    println!("파일을 쓴 뒤의 형식: {:?}", types());
    let old = board().propertyListForType(&NSString::from_str("NSFilenamesPboardType")).unwrap().downcast::<NSArray>().unwrap();
    let old: Vec<String> = old.iter().map(|p| composed(&p.downcast::<NSString>().unwrap().to_string())).collect();
    assert_eq!(old, [a.to_str().unwrap(), b.to_str().unwrap()]);
    assert_eq!(composed(&script("POSIX path of (the clipboard as «class furl»)")), a.to_str().unwrap());
    assert!(get(PNG).unwrap() == data);
    d.quiet();
}

#[test]
fn clears_only_what_we_put() {
    let Some(d) = desk(|| ()) else { return };
    d.clip.write(text("우리 것")).unwrap();
    d.clip.write(Content::default()).unwrap();
    assert_eq!(pbpaste(), "");
    d.quiet();

    d.clip.write(text("우리 것")).unwrap();
    pbcopy("사용자가 복사한 것");
    d.clip.write(Content::default()).unwrap();
    assert_eq!(pbpaste(), "사용자가 복사한 것");
    assert_eq!(d.reads(), text("사용자가 복사한 것"));

    // 도우미가 다시 떠도 앞의 도우미가 넣은 것을 알아본다
    d.clip.write(text("우리 것")).unwrap();
    let again = Clipboard::default();
    again.write(Content::default()).unwrap();
    assert_eq!(pbpaste(), "");
}

/// 이 실행 파일을 다른 프로그램으로 띄우고, 클립보드에 넣었다고 할 때까지 기다린다
fn other(name: &str, millis: u64) -> Child {
    let mut c = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--ignored", "--nocapture"])
        .env("THUMINAL_OTHER", millis.to_string())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(c.stdout.take().unwrap()).lines();
    assert!(lines.any(|l| l.unwrap().contains("넣었다")));
    std::thread::spawn(move || lines.for_each(drop));
    c
}

fn told() -> Option<Duration> {
    Some(Duration::from_millis(std::env::var("THUMINAL_OTHER").ok()?.parse().unwrap()))
}

#[test]
#[ignore = "다른 프로그램 노릇"]
fn other_slow_secret() {
    let Some(wait) = told() else { return };
    board().clearContents();
    println!("넣었다");
    std::thread::sleep(wait);
    board().setString_forType(&NSString::from_str("hunter2"), &NSString::from_str(TEXT));
    std::thread::sleep(wait);
    board().setString_forType(&NSString::from_str(""), &NSString::from_str("org.nspasteboard.ConcealedType"));
    std::thread::sleep(Duration::from_millis(500));
}

/// 형식만 적어 두고, 달라고 해도 대답하지 않는다
#[test]
#[ignore = "다른 프로그램 노릇"]
fn other_never_answers() {
    let Some(wait) = told() else { return };
    let owner = NSObject::new();
    // SAFETY: 주인은 이 함수가 끝날 때까지 산다. 앱 루프가 없어 불릴 일도 없다
    unsafe { board().declareTypes_owner(&NSArray::from_retained_slice(&[NSString::from_str(TEXT)]), Some(&owner)) };
    println!("넣었다");
    std::thread::sleep(wait);
}

#[test]
fn a_silent_program_does_not_stop_us() {
    let Some(d) = desk(|| ()) else { return };
    let mut silent = other("other_never_answers", 60_000);
    d.hears();
    let start = Instant::now();
    std::thread::scope(|s| {
        let reading = s.spawn(|| (d.clip.read(), start.elapsed()));
        std::thread::sleep(Duration::from_secs(1));
        let count = Instant::now();
        let n = board().changeCount();
        println!("막힌 동안 바뀐 횟수 {n} 를 보는 데 {:?}", count.elapsed());
        assert!(d.clip.read().is_err(), "앞서 읽던 것이 끝나야 다시 읽는다");
        let (got, took) = reading.join().unwrap();
        println!("대답하지 않는 프로그램: {took:?} 뒤 {got:?}");
        assert!(took < Duration::from_secs(12));
    });
    // 막힌 읽기가 있어도 쓰고, 새로 복사한 것을 읽는다
    let start = Instant::now();
    println!("막힌 동안 쓰기: {:?} {:?}", d.clip.write(text("우리 것")), start.elapsed());
    assert!(start.elapsed() < Duration::from_secs(12));
    let start = Instant::now();
    pbcopy("새것");
    println!("막힌 동안 pbcopy {:?}", start.elapsed());
    let start = Instant::now();
    let got = loop {
        if d.heard.recv_timeout(Duration::from_secs(20)).is_err() {
            break None;
        }
        if let Ok(Reading::Content(c)) = d.clip.read() {
            break Some(c);
        }
    };
    println!("새것을 읽기까지 {:?}: {got:?}, 프로그램은 {:?}", start.elapsed(), silent.try_wait());
    let _ = silent.kill();
    let _ = silent.wait();
    assert_eq!(got, Some(text("새것")));
}

/// macOS 가 읽을 때 묻게 켜고 본다. 창이 뜨고 답하는 사람이 없으므로 CI 가 따로 부른다 (screen.yml "붙여넣기 권한")
#[test]
#[ignore = "macOS 설정을 바꾼 뒤에만"]
fn asks_at_most_once() {
    let Some(d) = desk(|| ()) else { return };
    println!("처음: {:?} {:?}", allowed(), board().accessBehavior());
    for i in 0..3 {
        pbcopy(&format!("{i}"));
        d.hears();
        let start = Instant::now();
        let got = d.clip.read();
        println!("{i}번째 읽기 {:?}: {got:?}, 지금 {:?} {:?}", start.elapsed(), allowed(), board().accessBehavior());
        if i == 0 {
            let shot = std::env::var_os("THUMINAL_PROBE_DIR").map(|d| Path::new(&d).join("mac-pasteboard.png"));
            if let Some(shot) = shot {
                let _ = Command::new("screencapture").arg("-x").arg(shot).status();
            }
        }
        if allowed() == Some(false) && i > 0 {
            assert!(got.is_err() && start.elapsed() < Duration::from_secs(1), "묻게 되어 있으면 읽지 않는다");
        }
    }
}
