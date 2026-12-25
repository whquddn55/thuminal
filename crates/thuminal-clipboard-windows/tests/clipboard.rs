//! 이 컴퓨터의 진짜 클립보드로 본다 (CI 에서만).
#![cfg(windows)]

mod other;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use other::{How, Other, alone, clear, eventually, format, opened, ps, raw, set, wide};
use thuminal_clipboard::{ClipboardBackend, ClipboardError, Content, Reading};
use thuminal_clipboard_windows::Clipboard;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::DataExchange::{CountClipboardFormats, EmptyClipboard, IsClipboardFormatAvailable};
use windows::Win32::System::Ole::{CF_DIB, CF_DIBV5, CF_HDROP, CF_UNICODETEXT};
use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, HWND_MESSAGE, WINDOW_EX_STYLE, WINDOW_STYLE};
use windows::core::w;

const TEXT: u32 = CF_UNICODETEXT.0 as u32;

/// 알림이 가라앉을 만큼
const QUIET: Duration = Duration::from_millis(400);

struct Ours {
    board: Arc<Clipboard>,
    told: Arc<AtomicUsize>,
    empty: bool,
}

fn start() -> Ours {
    let (board, told) = (Arc::new(Clipboard::default()), Arc::new(AtomicUsize::new(0)));
    let n = told.clone();
    let changed = Arc::new(move || {
        n.fetch_add(1, Ordering::Relaxed);
    });
    let empty = board.start(changed).unwrap();
    Ours { board, told, empty }
}

impl Ours {
    fn told(&self) -> usize {
        self.told.load(Ordering::Relaxed)
    }

    fn content(&self) -> Content {
        match self.board.read().unwrap() {
            Reading::Content(c) => c,
            r => panic!("{r:?}"),
        }
    }
}

fn text(s: &str) -> Content {
    Content { text: Some(s.into()), ..Default::default() }
}

/// (너비, 높이, 투명도가 있는지, 화소)
fn pixels(png: &[u8]) -> (u32, u32, bool, Vec<u8>) {
    let mut r = png::Decoder::new(std::io::Cursor::new(png)).read_info().unwrap();
    let mut px = vec![0; r.output_buffer_size().unwrap()];
    let i = r.next_frame(&mut px).unwrap();
    (i.width, i.height, i.color_type == png::ColorType::Rgba, px)
}

fn make_png(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut e = png::Encoder::new(&mut out, w, h);
    e.set_color(png::ColorType::Rgba);
    e.write_header().unwrap().write_image_data(rgba).unwrap();
    out
}

#[test]
fn text_and_html() {
    let Some(_one) = alone() else { return };
    let ours = start();
    let html = "Version:0.9\r\nStartHTML:0000000105\r\nEndHTML:0000000167\r\nStartFragment:0000000125\r\nEndFragment:0000000135\r\n";
    let body = "<html><body><!--StartFragment--><b>한</b><!--EndFragment--></body></html>";
    let html = html.replace("0000000105", &format!("{:010}", html.len())).replace("0000000167", &format!("{:010}", html.len() + body.len())) + body;
    let _o = Other::copy(&[(format("HTML Format"), html.as_bytes()), (TEXT, &wide("한 줄\r\n둘 😀"))], How::Now);
    assert_eq!(ours.content(), Content { text: Some("한 줄\n둘 😀".into()), html: Some(body.into()), ..Default::default() });

    // 진짜 프로그램이 복사한 것
    let before = ours.told();
    ps("Set-Clipboard -Value \"파워셸 글`r`n둘째 줄\"");
    eventually("알림이 온다", || ours.told() > before);
    assert_eq!(ours.content().text.as_deref().map(str::trim_end), Some("파워셸 글\n둘째 줄"));

    // 우리가 넣은 것을 진짜 프로그램이 붙여 넣는다
    ours.board.write(Content { html: Some("<b>hi</b> 안녕".into()), ..text("안녕\n둘째 😀") }).unwrap();
    assert_eq!(ps("Get-Clipboard -Raw"), "안녕\r\n둘째 😀");
    // PowerShell 5 의 .NET 은 이 형식의 UTF-8 을 시스템 코드 페이지로 읽는다. 한글은 바이트로 본다
    let got = ps("[Windows.Forms.Clipboard]::GetText('Html')");
    println!("PowerShell 이 받은 HTML: {got:?}");
    assert!(got.contains("<!--StartFragment--><b>hi</b> "), "{got:?}");
    let bytes = raw(format("HTML Format")).unwrap();
    let want = "<!--StartFragment--><b>hi</b> 안녕<!--EndFragment-->".as_bytes();
    assert!(bytes.windows(want.len()).any(|w| w == want));
    // 클라우드에는 올리지 않고, 이 컴퓨터의 기록(Win+V)에는 남긴다
    assert_eq!(raw(format("CanUploadToCloudClipboard")).unwrap()[..4], [0; 4]);
    // SAFETY: 형식 번호만 준다
    assert!(unsafe { IsClipboardFormatAvailable(format("CanIncludeInClipboardHistory")) }.is_err());
}

#[test]
fn pictures() {
    let Some(_one) = alone() else { return };
    let ours = start();
    let rgba = [255, 0, 0, 255, 0, 255, 0, 128, 0, 0, 255, 255, 10, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255];
    let png = make_png(3, 2, &rgba);

    // PNG 만 있는 것: 바이트가 달라지지 않는다
    let o = Other::copy(&[(format("PNG"), &png)], How::Now);
    assert_eq!(ours.content(), Content { png: Some(png.clone()), ..Default::default() });
    drop(o);

    // CF_DIBV5 만 있는 것: 투명도까지 온다
    let mut v5 = vec![0; 124];
    for (at, v) in [(0, 124u32), (4, 3), (8, 2), (12, 1 | 32 << 16), (16, 3), (40, 0x00ff_0000), (44, 0x0000_ff00), (48, 0x0000_00ff), (52, 0xff00_0000), (56, 0x7352_4742)] {
        v5[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
    for row in rgba.chunks(12).rev() {
        row.chunks(4).for_each(|p| v5.extend([p[2], p[1], p[0], p[3]]));
    }
    let o = Other::copy(&[(CF_DIBV5.0.into(), &v5)], How::Now);
    assert_eq!(pixels(&ours.content().png.unwrap()), (3, 2, true, rgba.to_vec()));
    drop(o);

    // CF_DIB 만 있는 것. Windows 가 CF_DIBV5 를 지어내지만 프로그램이 넣은 것을 읽는다
    let mut dib = vec![0; 40];
    for (at, v) in [(0, 40u32), (4, 1), (8, 2), (12, 1 | 24 << 16)] {
        dib[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
    dib.extend([3, 2, 1, 0, 6, 5, 4, 0]);
    let o = Other::copy(&[(CF_DIB.0.into(), &dib)], How::Now);
    assert_eq!(pixels(&ours.content().png.unwrap()), (1, 2, false, vec![4, 5, 6, 1, 2, 3]));
    drop(o);

    // 진짜 프로그램이 복사한 비트맵
    ps("$b = New-Object Drawing.Bitmap 5,4; $b.SetPixel(0,0,[Drawing.Color]::FromArgb(255,200,100,50)); $b.SetPixel(4,3,[Drawing.Color]::Blue); [Windows.Forms.Clipboard]::SetImage($b)");
    let (w, h, alpha, px) = pixels(&ours.content().png.unwrap());
    let step = if alpha { 4 } else { 3 };
    assert_eq!((w, h, &px[..3], &px[px.len() - step..][..3]), (5, 4, &[200, 100, 50][..], &[0, 0, 255][..]));

    // 우리가 넣은 것: PNG 를 아는 프로그램은 그대로, 모르는 프로그램은 비트맵으로 받는다
    ours.board.write(Content { png: Some(png.clone()), ..Default::default() }).unwrap();
    assert!(raw(format("PNG")).unwrap().starts_with(&png));
    let show = "$i = [Windows.Forms.Clipboard]::GetImage(); function p($x,$y) { $c = $i.GetPixel($x,$y); \"$($c.R),$($c.G),$($c.B)\" }";
    assert_eq!(ps(&format!("{show}; \"$($i.Width)x$($i.Height) $(p 0 0) $(p 2 0) $(p 0 1) $(p 2 1)\"")), "3x2 255,0,0 0,0,255 10,20,30 70,80,90");
}

#[test]
fn files() {
    let Some(_one) = alone() else { return };
    let ours = start();
    let dir = tempfile::tempdir().unwrap();
    // 러너의 임시 폴더는 짧은 이름(RUNNER~1)으로 온다
    let home = PathBuf::from(dir.path().canonicalize().unwrap().to_string_lossy().trim_start_matches("\\\\?\\"));
    let (note, folder) = (home.join("한글 파일.txt"), home.join("folder"));
    std::fs::write(&note, "글").unwrap();
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("in.txt"), "in").unwrap();

    ps(&format!("Set-Clipboard -Path '{}','{}'", note.display(), folder.display()));
    assert_eq!(ours.content(), Content { files: vec![note.clone(), folder.clone()], ..Default::default() });
    let _gone = Other::copy(&[(CF_HDROP.0.into(), &[&[20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0][..], &wide("C:\\없는 파일"), &[0, 0]].concat())], How::Now);
    assert_eq!(ours.board.read().unwrap(), Reading::Nothing, "지워진 파일은 주지 않는다");

    // 넣은 파일을 진짜 프로그램이 받는다. 그림도 함께 넣으면 둘 다 붙는다
    let png = make_png(1, 1, &[1, 2, 3, 255]);
    ours.board.write(Content { files: vec![note.clone(), folder.clone()], png: Some(png), ..Default::default() }).unwrap();
    assert_eq!(ps("(Get-Clipboard -Format FileDropList).FullName -join '|'"), format!("{}|{}", note.display(), folder.display()));
    assert_eq!(ps("$i = [Windows.Forms.Clipboard]::GetImage(); \"$($i.Width)x$($i.Height)\""), "1x1");

    // 탐색기의 붙여 넣기로 다른 폴더에 복사한다. 원래 것은 그대로 남는다
    let to = home.join("to");
    std::fs::create_dir(&to).unwrap();
    ps(&format!(
        "(New-Object -ComObject Shell.Application).NameSpace('{0}').Self.InvokeVerb('Paste'); $n = 0; while (-not (Test-Path '{0}\\folder\\in.txt') -and $n -lt 100) {{ [Windows.Forms.Application]::DoEvents(); Start-Sleep -Milliseconds 100; $n++ }}",
        to.display()
    ));
    assert_eq!(std::fs::read_to_string(to.join("한글 파일.txt")).unwrap(), "글");
    assert_eq!(std::fs::read_to_string(to.join("folder").join("in.txt")).unwrap(), "in");
    assert!(note.exists() && folder.join("in.txt").exists());
}

#[test]
fn secrets_are_not_read() {
    let Some(_one) = alone() else { return };
    let ours = start();
    let secret = wide("hunter2");
    for (name, value, hidden) in [
        ("ExcludeClipboardContentFromMonitorProcessing", 1u32, true),
        ("Clipboard Viewer Ignore", 1, true),
        ("CanIncludeInClipboardHistory", 0, true),
        ("CanUploadToCloudClipboard", 0, true),
        ("CanIncludeInClipboardHistory", 1, false),
        ("CanUploadToCloudClipboard", 1, false),
    ] {
        let _o = Other::copy(&[(TEXT, &secret), (format(name), &value.to_le_bytes())], How::Now);
        let got = ours.board.read().unwrap();
        assert_eq!(got == Reading::Secret, hidden, "{name}={value}: {got:?}");
    }
}

#[test]
fn only_others_are_told() {
    let Some(_one) = alone() else { return };
    clear();
    assert!(start().empty);
    let first = Other::copy(&[(TEXT, &wide("켜기 전"))], How::Now);
    let ours = start();
    assert!(!ours.empty);
    std::thread::sleep(QUIET);
    assert_eq!(ours.told(), 0, "시작할 때 있던 것");
    ours.board.write(text("우리 것")).unwrap();
    std::thread::sleep(QUIET);
    assert_eq!(ours.told(), 0, "우리가 넣은 것");
    drop(first);

    let took = Instant::now();
    let o = Other::copy(&[(TEXT, &wide("남의 것"))], How::Now);
    eventually("알림이 온다", || ours.told() > 0);
    println!("복사 → 알림 {:?}", took.elapsed());
    std::thread::sleep(QUIET);
    assert_eq!(ours.told(), 1, "한 번만 알린다");
    drop(o);

    // 달라고 할 때 만드는 프로그램(Office)의 것을 읽는다고 새로 바뀐 것이 되지 않는다
    let _o = Other::copy(&[(TEXT, &wide("늦게 만든 것"))], How::Late);
    eventually("알림이 온다", || ours.told() > 1);
    assert_eq!(ours.content(), text("늦게 만든 것"));
    std::thread::sleep(QUIET);
    assert_eq!(ours.told(), 2);

    // 우리가 넣은 바로 뒤에 다른 프로그램이 복사해도 놓치지 않는다
    for i in 0..20 {
        let before = ours.told();
        ours.board.write(text(&format!("우리 {i}"))).unwrap();
        let _o = Other::copy(&[(TEXT, &wide(&format!("남 {i}")))], How::Now);
        eventually("알림이 온다", || ours.told() > before);
        assert_eq!(ours.content(), text(&format!("남 {i}")));
    }
}

#[test]
fn empty_clears_only_ours() {
    let Some(_one) = alone() else { return };
    let ours = start();
    ours.board.write(text("우리 것")).unwrap();
    ours.board.write(Content::default()).unwrap();
    // SAFETY: 인자가 없다
    assert_eq!(unsafe { CountClipboardFormats() }, 0);
    std::thread::sleep(QUIET);
    assert_eq!(ours.told(), 0);

    ours.board.write(text("우리 것")).unwrap();
    let _o = Other::copy(&[(TEXT, &wide("사용자가 복사한 것"))], How::Now);
    ours.board.write(Content::default()).unwrap();
    assert!(raw(TEXT).unwrap().starts_with(&wide("사용자가 복사한 것")));

    // 넣은 도우미가 끝나도 내용은 남는다
    ours.board.write(text("남는 것")).unwrap();
    drop(ours);
    std::thread::sleep(QUIET);
    assert_eq!(ps("Get-Clipboard -Raw"), "남는 것");
}

/// 이 스레드의 창. 스레드가 끝나면 닫힌다. 창 없이 열면 비울 수는 있어도 넣지 못한다
fn window() -> HWND {
    // SAFETY: Windows 가 늘 갖고 있는 클래스다
    unsafe { CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), None, WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None) }.unwrap()
}

/// 다른 스레드가 이만큼 클립보드를 쥔다. 쥔 뒤에 돌아오고, 놓기 전에 `f` 를 한다
fn hold(time: Duration, f: impl FnOnce() + Send + 'static) -> std::thread::JoinHandle<()> {
    let (tx, rx) = std::sync::mpsc::channel();
    let t = std::thread::spawn(move || {
        opened(Some(window()), || {
            tx.send(()).unwrap();
            std::thread::sleep(time);
            f();
        });
    });
    rx.recv().unwrap();
    t
}

#[test]
fn waits_while_another_program_holds_it() {
    let Some(_one) = alone() else { return };
    let ours = start();
    let _o = Other::copy(&[(TEXT, &wide("쥔 동안"))], How::Now);
    let held = hold(Duration::from_millis(500), || {});
    assert_eq!(ours.content(), text("쥔 동안"));
    held.join().unwrap();
    let held = hold(Duration::from_millis(500), || {});
    ours.board.write(text("기다렸다 넣은 것")).unwrap();
    held.join().unwrap();
    assert!(raw(TEXT).unwrap().starts_with(&wide("기다렸다 넣은 것")));
    assert_eq!(ours.board.read().unwrap(), Reading::Secret, "우리가 넣은 것은 다른 thuminal 이 다시 나누지 않는다");

    // 쥐고 있던 것이 사용자가 복사하던 프로그램이면 그것을 덮지 않는다
    let held = hold(Duration::from_millis(500), || {
        // SAFETY: 이 스레드가 열어 두었다
        unsafe { EmptyClipboard() }.unwrap();
        set(TEXT, &wide("사용자의 새것"));
    });
    assert!(ours.board.write(text("늦은 것")).is_err());
    held.join().unwrap();
    assert_eq!(ours.content(), text("사용자의 새것"));

    // 글을 먼저 넣고 비밀 표시를 나중에 넣어도, 다 넣고 닫을 때까지는 읽지 못한다
    let (tx, rx) = std::sync::mpsc::channel();
    let before = ours.told();
    let t = std::thread::spawn(move || {
        opened(Some(window()), || {
            // SAFETY: 이 스레드가 열어 두었다
            unsafe { EmptyClipboard() }.unwrap();
            set(TEXT, &wide("hunter2"));
            tx.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(400));
            set(format("ExcludeClipboardContentFromMonitorProcessing"), &[0]);
        });
    });
    rx.recv().unwrap();
    assert_eq!(ours.board.read().unwrap(), Reading::Secret);
    t.join().unwrap();
    eventually("알림이 온다", || ours.told() > before);
    let _o = Other::copy(&[(TEXT, &wide("사용자의 새것"))], How::Now);

    // 놓지 않으면 그만둔다
    let held = hold(Duration::from_secs(6), || {});
    let start = Instant::now();
    assert!(ours.board.read().is_err() && matches!(ours.board.write(text("x")), Err(ClipboardError::Busy(_))));
    assert!(!ours.board.ready());
    assert!(start.elapsed() < Duration::from_millis(5_500), "{:?}", start.elapsed());
    held.join().unwrap();
    assert!(ours.board.ready());
    // 창 없이 연 프로그램의 것을 빼앗지 않는다. 빼앗기면 닫을 때 오류가 난다
    opened(None, || assert!(!ours.board.ready()));
    assert_eq!(ours.content(), text("사용자의 새것"));
}

#[test]
fn silent_program_does_not_hang() {
    let Some(_one) = alone() else { return };
    let ours = start();
    let o = Other::copy(&[(TEXT, &wide("늦은 답"))], How::Silent);
    let start = Instant::now();
    let got = ours.board.read();
    println!("멈춘 프로그램에게서 읽기 {:?}: {got:?}", start.elapsed());
    assert!(got.is_err() && start.elapsed() < Duration::from_secs(9), "{got:?}");
    // 앞서 읽던 것이 아직 기다리는 동안 다시 읽어도 쌓이지 않는다
    let start = Instant::now();
    assert!(ours.board.read().is_err());
    println!("다시 읽기 {:?}", start.elapsed());
    o.wake();
    eventually("프로그램이 돌아오면 읽는다", || ours.board.read().is_ok_and(|r| r == Reading::Content(text("늦은 답"))));

    // 멈춘 프로그램이 주인이어도 우리 것을 넣는다
    drop(o);
    let o = Other::copy(&[(TEXT, &wide("멈춘 것"))], How::Silent);
    let start = Instant::now();
    let put = ours.board.write(text("새것"));
    println!("멈춘 프로그램 위에 쓰기 {:?}: {put:?}", start.elapsed());
    put.unwrap();
    assert!(raw(TEXT).unwrap().starts_with(&wide("새것")));
    drop(o);
}
