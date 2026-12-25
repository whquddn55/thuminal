//! Windows 의 클립보드 공유를 끝에서 끝까지 본다: 진짜 클립보드에 복사 → 도우미 → 데몬 → 다른 데몬, 그리고 그 반대로.
//!
//! 클립보드는 컴퓨터에 하나뿐이라, 한 데몬(a)만 진짜 도우미를 띄우고 다른 데몬(b)의 도우미 자리에는 시험이 앉는다.
//! 복사하고 붙여 넣는 것은 PowerShell 이다. tailnet 은 가짜를 끼운다. 이 컴퓨터의 클립보드를 덮어써 CI 에서만 한다.
#![cfg(windows)]

mod computer;
#[path = "../../thuminal-clipboard-windows/tests/other/mod.rs"]
mod other;

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use computer::{Net, free_port, wait};
use other::{How, Other, alone, format, opened, ps, wide};
use thuminal_client::Client;
use thuminal_protocol::paths::Paths;
use thuminal_protocol::*;
use tokio::sync::broadcast::Receiver;
use windows::Win32::System::DataExchange::CountClipboardFormats;

/// 이 컴퓨터의 진짜 클립보드
struct Real;

impl computer::Desk for Real {
    fn helper(&self, _: &Path) -> PathBuf {
        env!("CARGO_BIN_EXE_thuminal-screen").into()
    }
}

type Computer = computer::Computer<Real>;

/// b 의 도우미 자리에 넣으라고 온 것
async fn put(events: &mut Receiver<Event>) -> ClipPut {
    let next = async {
        loop {
            if let Event::ClipboardPut { put } = events.recv().await.unwrap() {
                return put;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(30), next).await.expect("b 의 클립보드에 넣으라고 온다")
}

/// b 에서 복사했다
async fn copy(helper: &Client, capture: ClipCapture) {
    assert!(matches!(helper.request(Request::ClipboardTouched).await.unwrap(), Response::ClipboardRead { read: true }));
    assert!(matches!(helper.request(Request::ClipboardCaptured { capture }).await.unwrap(), Response::ClipboardRead { read: true }));
}

/// PowerShell 로 붙여 넣은 것이 `want` 가 될 때까지 되풀이한다. 아직 오지 않았으면 없는 것을 다루다 오류가 난다
async fn pasted(script: &str, want: &str) {
    let script = format!("try {{ {script} }} catch {{ \"$_\" }}");
    let start = Instant::now();
    loop {
        let got = tokio::task::spawn_blocking({
            let script = script.clone();
            move || ps(&script)
        });
        let got = got.await.unwrap();
        if got == want {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(30), "붙여 넣은 것이 다르다: {got:?} != {want:?}");
    }
}

/// 부를 때까지 클립보드를 쥐고 아무도 열지 못하게 한다
fn hold() -> impl FnOnce() {
    let ((tell, held), (open, wait)) = (mpsc::channel(), mpsc::channel::<()>());
    let thread = std::thread::spawn(move || {
        opened(None, || {
            tell.send(()).unwrap();
            let _ = wait.recv();
        });
    });
    held.recv().unwrap();
    move || {
        drop(open);
        thread.join().unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn windows_shares_with_another_computer() {
    // 이 파일의 시험은 하나뿐이라 잠금은 쥐지 않는다
    if alone().is_none() {
        return;
    }
    let run = async |script: String| tokio::task::spawn_blocking(move || ps(&script)).await.unwrap();
    let early = Other::copy(&[(13, &wide("켜기 전"))], How::Now);
    let net: Net = vec![("a", free_port()), ("b", free_port())];
    let (a, b) = (Computer::start("a", &net, Some(Real)).await, Computer::start("b", &net, None).await);
    let seat = Client::connect(&Paths::new(b.home()), CLIPBOARD_HELPER).await.unwrap();
    let mut puts = seat.events();
    seat.request(Request::ClipboardHost { empty: true }).await.unwrap();
    a.look().await;
    b.look().await;
    assert!(a.status().await.available);
    a.on().await;
    wait("b 도 켜진다", async || b.status().await.on == Some(true)).await;
    a.ready().await;
    a.linked(1).await;
    b.linked(1).await;
    assert!(a.clips().await.is_empty(), "켜기 전에 복사한 것은 남기지 않는다");
    drop(early);

    // Windows 에서 복사한 글 · 그림 · 파일이 다른 컴퓨터에 간다
    let start = Instant::now();
    let _t = Other::copy(&[(13, &wide("안녕\r\nb"))], How::Now);
    assert_eq!(put(&mut puts).await.text.as_deref(), Some("안녕\nb"));
    println!("글 복사 → 다른 컴퓨터에 넣기 {:?}", start.elapsed());
    run("$b = New-Object Drawing.Bitmap 50,40; $b.SetPixel(0,0,[Drawing.Color]::Red); [Windows.Forms.Clipboard]::SetImage($b)".into()).await;
    let png = std::fs::read(put(&mut puts).await.png_path.unwrap()).unwrap();
    let info = png::Decoder::new(std::io::Cursor::new(&png)).read_info().unwrap().info().clone();
    assert_eq!((info.width, info.height), (50, 40));
    let src = tempfile::tempdir().unwrap();
    let (dir, file) = (src.path().join("내 폴더"), src.path().join("data.bin"));
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("sub/note.txt"), "글").unwrap();
    let data: Vec<u8> = (0..3_000_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    std::fs::write(&file, &data).unwrap();
    run(format!("Set-Clipboard -Path '{}','{}'", dir.display(), file.display())).await;
    let got = put(&mut puts).await.files;
    assert_eq!(std::fs::read_to_string(Path::new(&got[0]).join("sub/note.txt")).unwrap(), "글");
    assert!(got[0].ends_with("내 폴더") && std::fs::read(&got[1]).unwrap() == data, "{got:?}");

    // 비밀로 표시한 것은 남지 않는다
    let secret = Other::copy(&[(13, &wide("hunter2")), (format("ExcludeClipboardContentFromMonitorProcessing"), &[0])], How::Now);
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(a.clips().await.len(), 3);
    drop(secret);

    // 다른 컴퓨터에서 복사한 것을 Windows 프로그램이 붙여 넣는다
    copy(&seat, ClipCapture::Text { text: "b 에서\n온 글".into(), html: Some("<b>from b</b>".into()) }).await;
    pasted("Get-Clipboard -Raw", "b 에서\r\n온 글").await;
    pasted("[Windows.Forms.Clipboard]::GetText('Html') -match '<b>from b</b>'", "True").await;
    let picture = src.path().join("picture.png");
    std::fs::write(&picture, &png).unwrap();
    copy(&seat, ClipCapture::Files { paths: vec![dir.display().to_string(), picture.display().to_string()] }).await;
    pasted("$f = (Get-Clipboard -Format FileDropList).FullName; \"$($f.Count) $([IO.File]::ReadAllText($f[0] + '\\sub\\note.txt')) $((Get-Item $f[1]).Length) $((Get-Item $f[1]).FullName.EndsWith('picture.png'))\"", &format!("2 글 {} True", png.len())).await;
    // PNG 파일 하나는 그림으로도 붙는다
    copy(&seat, ClipCapture::Files { paths: vec![picture.display().to_string()] }).await;
    pasted("$i = [Windows.Forms.Clipboard]::GetImage(); \"$($i.Width)x$($i.Height) $($i.GetPixel(0,0).R)\"", "50x40 255").await;

    // 우리가 넣은 것이 되돌아가 새 기록이 되지 않는다
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!((a.clips().await.len(), b.clips().await.len()), (6, 6));

    // 기록에서 지우면 넣어 둔 클립보드에서도 사라진다
    let newest = b.clips().await[0].id;
    b.c.request(Request::RemoveClips { ids: vec![newest], all: false }).await.unwrap();
    // SAFETY: 인자가 없다
    wait("Windows 의 클립보드에서도 지운다", async || unsafe { CountClipboardFormats() } == 0).await;

    // 클립보드를 열 수 없는 동안(잠금 화면에서도 이렇다) 온 것은 열리면 넣는다. 여럿이면 마지막 것만이다
    let log = a.home().join("logs/clipboard.log");
    let failed = async |n: usize| {
        let count = || std::fs::read_to_string(&log).map_or(0, |t| t.matches("clipboard_write_failed").count());
        wait("넣지 못했다고 적는다", async || count() == n).await;
    };
    let shut = hold();
    copy(&seat, ClipCapture::Text { text: "잠긴 동안 1".into(), html: None }).await;
    failed(1).await;
    copy(&seat, ClipCapture::Text { text: "잠긴 동안 2".into(), html: None }).await;
    failed(2).await;
    shut();
    pasted("Get-Clipboard -Raw", "잠긴 동안 2").await;
    // 열리고 나서 여기서 복사한 것은 덮지 않는다
    let shut = hold();
    copy(&seat, ClipCapture::Text { text: "잠긴 동안 3".into(), html: None }).await;
    failed(3).await;
    shut();
    let mine = Other::copy(&[(13, &wide("풀고 나서 복사"))], How::Now);
    tokio::time::sleep(Duration::from_millis(2500)).await;
    pasted("Get-Clipboard -Raw", "풀고 나서 복사").await;
    drop(mine);

    // 끄면 도우미가 끝나고, 넣어 둔 것은 그대로 붙여 넣을 수 있다
    copy(&seat, ClipCapture::Text { text: "마지막".into(), html: None }).await;
    pasted("Get-Clipboard -Raw", "마지막").await;
    a.set(Request::SetClipboard { on: Some(false), paused: None, pause_minutes: None, limit: None }).await;
    wait("도우미가 끝난다", async || std::fs::read_to_string(&log).is_ok_and(|t| t.contains("clipboard_ended"))).await;
    pasted("Get-Clipboard -Raw", "마지막").await;
}
