//! 컴퓨터끼리 클립보드 공유를 끝에서 끝까지 본다: 가상 X 서버(Xvfb)에서 복사 → 도우미 → 데몬 → 다른 데몬 → 도우미 → 붙여 넣기.
//! 컴퓨터 하나가 데몬 하나 + X 서버 하나다.
#![cfg(target_os = "linux")]

#[path = "../../thuminal-clipboard-x11/tests/desk/mod.rs"]
mod desk;

mod computer;

use std::path::{Path, PathBuf};
use std::time::Duration;

use computer::{Desk, Net, free_port, wait};
use desk::{Xvfb, copy, eventually, paste, paste_text, xvfb};
use thuminal_client::{Client, ClientError};
use thuminal_protocol::*;

type Computer = computer::Computer<Xvfb>;

impl Desk for Xvfb {
    /// 도우미마다 볼 X 서버가 달라 실행 파일을 감싼다
    fn helper(&self, dir: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let file = dir.join("helper.sh");
        std::fs::write(&file, format!("#!/bin/sh\nTHUMINAL_X11_DISPLAYS={} exec {} \"$@\"\n", self.number, env!("CARGO_BIN_EXE_thuminal-screen"))).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        file
    }
}

impl Computer {
    fn display(&self) -> u32 {
        self.desk.as_ref().unwrap().number
    }
}

fn text(s: &str) -> [(&'static str, &[u8]); 1] {
    [("UTF8_STRING", s.as_bytes())]
}

fn png(w: u32, h: u32) -> Vec<u8> {
    let mut x = 1u32;
    let img = image::RgbImage::from_fn(w, h, |_, _| {
        x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        image::Rgb([(x >> 24) as u8, (x >> 16) as u8, (x >> 8) as u8])
    });
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

#[tokio::test(flavor = "multi_thread")]
async fn copies_reach_the_other_computers() {
    let (Some(xa), Some(xb), Some(xc)) = (xvfb(), xvfb(), xvfb()) else { return };
    let net: Net = vec![("a", free_port()), ("b", free_port()), ("c", free_port())];
    let (a, b) = (Computer::start("a", &net, Some(xa)).await, Computer::start("b", &net, Some(xb)).await);
    let st = a.status().await;
    assert_eq!((st.available, st.on), (true, None), "처음에는 꺼져 있다");
    let _early = copy(a.display(), &text("켜기 전"), None);

    // 한쪽에서 켜면 아직 정하지 않은 쪽도 켜진다
    a.look().await;
    b.look().await;
    a.on().await;
    wait("b 도 켜진다", async || b.status().await.on == Some(true)).await;
    a.ready().await;
    b.ready().await;
    a.linked(1).await;
    b.linked(1).await;
    assert!(a.texts().await.is_empty(), "켜기 전에 복사한 것은 남기지 않는다");

    // 글
    let _t = copy(a.display(), &[("UTF8_STRING", "안녕 b".as_bytes()), ("text/html", b"<b>hi</b>")], None);
    let took = eventually("b 에 붙여 넣는다", Some("안녕 b".into()), || paste_text(b.display()));
    eprintln!("글 복사 → 다른 컴퓨터 붙여 넣기 {took:?}");
    assert_eq!(paste(b.display(), "text/html").unwrap(), b"<b>hi</b>");
    let got = b.clips().await;
    assert_eq!((got.len(), got[0].mine, got[0].device_name.is_empty()), (1, false, false));

    // 그림을 반대쪽으로. 나눠 주고(INCR) 받아도 한 바이트도 달라지지 않는다
    let picture = png(1600, 1000);
    let _p = copy(b.display(), &[("image/png", &picture)], Some(200_000));
    let took = eventually("a 에 그림을 붙여 넣는다", true, || paste(a.display(), "image/png").is_some_and(|p| p == picture));
    eprintln!("그림 {}KB 복사 → 다른 컴퓨터 붙여 넣기 {took:?}", picture.len() / 1024);
    let shown = a.clips().await;
    assert_eq!((shown[0].kind, shown[0].state, shown[0].size), (ClipKind::Image, ClipState::Here, picture.len() as u64));
    match a.c.request(Request::ClipImage { id: shown[0].id, thumb: true }).await.unwrap() {
        Response::AgentImageData { data, .. } => assert!(!data.is_empty() && data.len() < picture.len()),
        r => panic!("{r:?}"),
    }

    // 비밀로 표시한 것은 어디에도 남지 않고, 그 뒤로 옛것이 덮지도 않는다
    let _s = copy(a.display(), &[("UTF8_STRING", b"hunter2"), ("x-kde-passwordManagerHint", b"secret")], None);
    // 두 컴퓨터에서 거의 함께 복사하면 어느 쪽이 나중인지는 정해 두지 않는다
    tokio::time::sleep(Duration::from_millis(200)).await;
    let _s2 = copy(b.display(), &text("b 의 새것"), None);
    eventually("a 에 붙여 넣는다", Some("b 의 새것".into()), || paste_text(a.display()));
    let want = ["b 의 새것", "", "안녕 b"];
    assert_eq!(a.texts().await, want);

    // 되돌아오지 않는다: 모두 가만히 있으면 기록도 늘지 않는다
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!((a.texts().await, b.texts().await), (want.map(String::from).to_vec(), want.map(String::from).to_vec()));
    let raw = std::fs::read(a.home().join("clipboard.sqlite-wal")).unwrap();
    assert!(!raw.windows(7).any(|w| w == b"hunter2"));

    // 다른 프로그램이 클립보드를 그대로 다시 써도(클립보드 관리 프로그램) 새 기록이 아니다
    let _again = copy(a.display(), &text("b 의 새것"), None);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(b.texts().await.len(), 3);

    // 꺼져 있던 컴퓨터가 켜지면 그동안의 것을 받고, 빈 클립보드에는 가장 최근 것이 들어간다
    let c = Computer::start("c", &net, Some(xc)).await;
    a.look().await;
    c.look().await;
    wait("c 가 따라잡는다", async || c.texts().await == want).await;
    eventually("c 에 붙여 넣는다", Some("b 의 새것".into()), || paste_text(c.display()));
    wait("c 가 그림도 받는다", async || c.clips().await.iter().all(|c| c.state == ClipState::Here)).await;

    // 옛 기록을 다시 복사하면 어디서나 가장 최근 것이 된다
    let old = c.clips().await[2].id;
    c.c.request(Request::CopyClip { id: old }).await.unwrap();
    for x in [&a, &b, &c] {
        eventually("다시 복사한 것이 간다", Some("안녕 b".into()), || paste_text(x.display()));
    }
    assert_eq!(b.texts().await, ["안녕 b", "b 의 새것", ""]);

    // 지우면 모든 컴퓨터의 기록과, 우리가 넣어 둔 클립보드에서 사라진다. 고정은 함께 퍼진다
    let ids = b.clips().await;
    b.c.request(Request::PinClip { id: ids[2].id, pinned: true }).await.unwrap();
    b.c.request(Request::RemoveClips { ids: vec![ids[0].id], all: false }).await.unwrap();
    // a 도 기다린다. 고정한 것을 아직 모르는 컴퓨터에서 모두 지우면 그것까지 지운다
    for x in [&a, &c] {
        wait("다른 컴퓨터에서도 지워진다", async || x.texts().await == ["b 의 새것", ""] && x.clips().await[1].pinned).await;
    }
    eventually("c 의 클립보드에서도 지운다", None, || paste_text(c.display()));
    a.c.request(Request::RemoveClips { ids: vec![], all: true }).await.unwrap();
    wait("고정한 것만 남는다", async || c.texts().await == [""] && b.texts().await == [""]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn off_and_paused_computers_get_nothing() {
    let (Some(xa), Some(xb)) = (xvfb(), xvfb()) else { return };
    let net: Net = vec![("a", free_port()), ("b", free_port())];
    let (a, b) = (Computer::start("a", &net, Some(xa)).await, Computer::start("b", &net, Some(xb)).await);
    a.look().await;
    b.look().await;
    a.on().await;
    b.ready().await;
    a.ready().await;
    a.linked(1).await;
    b.linked(1).await;

    // 잠시 멈춤: 읽지도 넣지도 않는다. 기록은 맞춘다. 풀어도 멈춘 동안의 것을 뒤늦게 넣지 않는다
    let pause = |paused| Request::SetClipboard { on: None, paused: Some(paused), pause_minutes: Some(10), limit: None };
    assert!(b.set(pause(true)).await.paused_until.is_some());
    let _b = copy(b.display(), &text("b 의 비밀"), None);
    let _a = copy(a.display(), &text("a 의 글"), None);
    wait("기록은 온다", async || b.texts().await == ["a 의 글"]).await;
    assert!(!b.set(pause(false)).await.paused);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(paste_text(b.display()).unwrap(), "b 의 비밀");
    assert_eq!(a.texts().await, ["a 의 글"]);

    // a 에서 b 를 끈다. b 의 도우미가 끝나고 새 기록이 가지 않는다
    let id = a.status().await.devices.into_iter().find(|d| !d.me && !d.id.is_empty()).unwrap().id;
    a.c.request(Request::SetClipboardDevice { device: id.clone(), on: false }).await.unwrap();
    wait("b 가 꺼진다", async || b.status().await.on == Some(false)).await;
    std::fs::remove_file(b.home().join("logs/clipboard.log")).unwrap();
    let _a2 = copy(a.display(), &text("b 는 못 본다"), None);
    let _b2 = copy(b.display(), &text("a 는 못 본다"), None);
    wait("a 에는 남는다", async || a.texts().await.len() == 2).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(b.texts().await, ["a 의 글"]);
    assert_eq!(paste_text(b.display()).unwrap(), "a 는 못 본다");
    assert_eq!(a.texts().await, ["b 는 못 본다", "a 의 글"]);

    // 다시 켜면 그동안의 것을 받는다
    a.c.request(Request::SetClipboardDevice { device: id, on: true }).await.unwrap();
    wait("b 가 따라잡는다", async || b.texts().await == ["b 는 못 본다", "a 의 글"]).await;

    b.ready().await;

    // 데몬이 다시 떠도 기록과 설정이 남고, 넣어 둔 것은 그사이에도 붙여 넣을 수 있다
    let _b3 = copy(b.display(), &text("b 에서"), None);
    eventually("a 에 온다", Some("b 에서".into()), || paste_text(a.display()));
    let number = a.display();
    let (dir, x) = a.kill();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(paste_text(number).unwrap(), "b 에서");
    let a = Computer::start_in(dir, "a", &net, x).await;
    assert_eq!(a.status().await.on, Some(true));
    assert_eq!(a.texts().await, ["b 에서", "b 는 못 본다", "a 의 글"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_same_account_sees_the_clipboard() {
    let net: Net = vec![("a", free_port()), ("b", free_port())];
    let a = Computer::start("a", &net, None).await;
    a.on().await;
    assert!(!a.status().await.available, "도우미가 없는 컴퓨터다");
    let base = format!("http://127.0.0.1:{}", a.port);
    let same = Client::connect_ws(&base, "", CLIPBOARD_PEER).await.unwrap();
    assert!(same.request(Request::GetClipboard).await.is_ok());
    let sync = Request::SyncClips { me: "ab12".into(), devices: vec![], have: Default::default() };
    assert!(same.request(sync.clone()).await.is_ok());
    // 도우미 자리는 이 컴퓨터 안에서만 앉는다
    assert!(same.request(Request::ClipboardHost { empty: true }).await.is_err());

    // 토큰으로 붙은 상대: 터미널은 쓰지만 클립보드는 없다
    let stored: serde_json::Value = serde_json::from_slice(&std::fs::read(a.home().join("remote.json")).unwrap()).unwrap();
    let token = stored["token"].as_str().unwrap().to_string();
    let stranger = Computer::start("b", &vec![("b", net[1].1)], None).await;
    stranger.on().await;
    let base = format!("http://127.0.0.1:{}", stranger.port);
    assert!(matches!(Client::connect_ws(&base, "", CLIPBOARD_PEER).await, Err(ClientError::Unauthorized)), "다른 계정은 붙지도 못한다");
    let stored: serde_json::Value = serde_json::from_slice(&std::fs::read(stranger.home().join("remote.json")).unwrap()).unwrap();
    let old = Client::connect_ws(&base, stored["token"].as_str().unwrap(), "옛 앱").await.unwrap();
    let mut events = old.events();
    assert!(old.list().await.is_ok());
    for r in [Request::GetClipboard, sync, Request::ListClips { query: String::new(), pinned: false, skip: 0, limit: 0 }, Request::RemoveClips { ids: vec![], all: true }] {
        match old.request(r).await {
            Err(ClientError::Daemon(_, why)) => assert!(why.contains("같은 Tailscale 계정"), "{why}"),
            r => panic!("{r:?}"),
        }
    }
    stranger.c.request(Request::SetClipboard { on: None, paused: Some(true), pause_minutes: None, limit: None }).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    while let Ok(e) = events.try_recv() {
        assert!(!matches!(e, Event::ClipboardChanged { .. }), "소식도 가지 않는다");
    }
    // 내용 주소도 토큰으로는 열리지 않는다
    let get = async |port: u16, token: &str| {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let req = format!("GET /api/clip/{}?token={token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n{CLIENT_HEADER}: x\r\n\r\n", "a".repeat(64));
        s.write_all(req.as_bytes()).await.unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        out.split(' ').nth(1).unwrap().to_string()
    };
    assert_eq!(get(stranger.port, stored["token"].as_str().unwrap()).await, "401");
    assert_eq!(get(a.port, &token).await, "404", "같은 계정이면 열리고, 없는 내용이다");
}

/// 파일 하나를 복사했을 때 파일 관리자가 넣는 것
/// 폰 앱처럼 HTTP 로 부른다. (상태, 본문)
async fn phone(port: u16, method: &str, path: &str, body: &[u8]) -> (u16, String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let head = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: {}\r\n{CLIENT_HEADER}: android\r\nX-Thuminal-Phone: fcm\r\n\r\n", body.len());
    s.write_all(head.as_bytes()).await.unwrap();
    s.write_all(body).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    let (head, body) = out.split_once("\r\n\r\n").unwrap();
    (head.split(' ').nth(1).unwrap().parse().unwrap(), body.into())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_shares_through_one_computer() {
    let net: Net = vec![("a", free_port()), ("b", free_port())];
    let a = Computer::start("a", &net, None).await;
    let b = Computer::start("b", &net, None).await;
    assert_eq!(phone(a.port, "GET", "/api/clip", b"").await.1, r#"{"on":false}"#);
    assert_eq!(phone(a.port, "POST", "/api/clip", b"x").await.0, 409, "꺼진 컴퓨터는 받지 않는다");
    a.on().await;
    b.on().await;
    a.look().await;
    b.look().await;
    a.linked(1).await;

    assert_eq!(phone(a.port, "POST", "/api/clip?name=%ED%8F%B0+1", "폰에서 쓴 글".as_bytes()).await.0, 200);
    // 이름이 폴더를 빠져나가지 못하고, 같은 이름 둘도 따로 남는다
    let files = "/api/clip?name=p&files=%5B%5B%22..%2F..%2Fx.txt%22%2C3%5D%2C%5B%22x.txt%22%2C0%5D%2C%5B%22x.txt%22%2C4%5D%5D";
    assert_eq!(phone(a.port, "POST", files, b"onefour").await.0, 200);
    assert_eq!(phone(a.port, "POST", files, b"cut").await.0, 400, "덜 온 것은 남기지 않는다");
    assert_eq!(phone(a.port, "POST", "/api/clip?files=%5B%5B%22x%22%2C99999999999%5D%5D", b"").await.0, 400);
    wait("다른 컴퓨터에도 간다", async || b.texts().await.len() == 2).await;
    let got = b.clips().await;
    assert_eq!((got[1].text.as_str(), got[1].device_name.as_str()), ("폰에서 쓴 글", "폰 1"));
    assert_eq!((got[0].files, got[0].size), (3, 7));
    assert!(std::fs::read_dir(a.home().join("clipboard/in")).unwrap().next().is_none(), "받은 자리를 치운다");
    assert!(!a.home().join("x.txt").exists() && !a.home().join("clipboard/x.txt").exists());

    // 토큰으로 붙은 폰에는 없다
    let other = Computer::start("c", &vec![("c", free_port())], None).await;
    other.on().await;
    let stored: serde_json::Value = serde_json::from_slice(&std::fs::read(other.home().join("remote.json")).unwrap()).unwrap();
    let path = format!("/api/clip?token={}", stored["token"].as_str().unwrap());
    assert_eq!(phone(other.port, "GET", &path, b"").await.0, 401);
    assert_eq!(phone(other.port, "POST", &path, b"x").await.0, 401);
}

fn uris(files: &[&Path]) -> Vec<u8> {
    files.iter().map(|f| format!("file://{}\r\n", f.display().to_string().replace(' ', "%20"))).collect::<String>().into_bytes()
}

/// 붙여 넣은 파일들의 경로
fn pasted(number: u32) -> Vec<PathBuf> {
    let list = String::from_utf8(paste(number, "text/uri-list").unwrap_or_default()).unwrap();
    list.lines().map(|l| l.strip_prefix("file://").unwrap().replace("%20", " ").into()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn files_and_folders_arrive_as_files() {
    let (Some(xa), Some(xb)) = (xvfb(), xvfb()) else { return };
    let net: Net = vec![("a", free_port()), ("b", free_port())];
    let (a, b) = (Computer::start("a", &net, Some(xa)).await, Computer::start("b", &net, Some(xb)).await);
    a.look().await;
    b.look().await;
    a.on().await;
    a.ready().await;
    b.ready().await;
    a.linked(1).await;
    b.linked(1).await;

    // 폴더와 파일: 아래 구조까지 그대로 온다
    let src = tempfile::tempdir().unwrap();
    let dir = src.path().join("my folder");
    std::fs::create_dir_all(dir.join("sub/empty")).unwrap();
    std::fs::write(dir.join("sub/note.txt"), "글").unwrap();
    let movie: Vec<u8> = (0..12_000_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    let file = src.path().join("movie.mp4");
    std::fs::write(&file, &movie).unwrap();
    let _f = copy(a.display(), &[("text/uri-list", &uris(&[&dir, &file]))], None);
    let took = eventually("b 에 파일을 붙여 넣는다", 2, || pasted(b.display()).len());
    eprintln!("파일 {}MB 복사 → 다른 컴퓨터 붙여 넣기 {took:?}", movie.len() / 1_000_000);
    let got = pasted(b.display());
    assert!(got.iter().all(|p| p.starts_with(b.home())), "{got:?}");
    assert_eq!(std::fs::read(got[0].join("sub/note.txt")).unwrap(), "글".as_bytes());
    assert!(got[0].join("sub/empty").is_dir());
    assert!(std::fs::read(&got[1]).unwrap() == movie);
    assert!(paste(b.display(), "x-special/gnome-copied-files").unwrap().starts_with(b"copy\nfile:///"));
    let shown = b.clips().await.remove(0);
    assert_eq!((shown.text.as_str(), shown.files), ("my folder\nmovie.mp4", 2));
    // 받은 파일을 거기서 다시 복사해도 새 기록이 아니다
    let _again = copy(b.display(), &[("text/uri-list", &uris(&[&got[1]]))], None);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(a.clips().await.len(), 1);

    // PNG 파일 하나는 파일로도 그림으로도 붙는다. 그래도 기록은 파일 하나다
    let (shot, picture) = (src.path().join("shot.png"), png(64, 48));
    std::fs::write(&shot, &picture).unwrap();
    let _p = copy(a.display(), &[("text/uri-list", &uris(&[&shot]))], None);
    eventually("b 에 그림으로도 붙여 넣는다", true, || paste(b.display(), "image/png").is_some_and(|p| p == picture));
    assert_eq!(pasted(b.display())[0].file_name().unwrap(), "shot.png");
    assert_eq!(b.clips().await[0].kind, ClipKind::Files);

    // 큰 파일: 이름과 크기만 먼저 가고, 받기를 눌러야 받는다
    let limit = 100 * 1024 * 1024;
    for x in [&a, &b] {
        let st = x.set(Request::SetClipboard { on: None, paused: None, pause_minutes: None, limit: Some(limit) }).await;
        assert_eq!(st.limit_set, limit);
    }
    let big = src.path().join("big.bin");
    std::fs::File::create(&big).unwrap().set_len(limit + 5_000_000).unwrap();
    {
        use std::os::unix::fs::FileExt;
        let f = std::fs::OpenOptions::new().write(true).open(&big).unwrap();
        f.write_all_at(b"head", 0).unwrap();
        f.write_all_at(b"tail", limit + 5_000_000 - 4).unwrap();
    }
    let _g = copy(a.display(), &[("text/uri-list", &uris(&[&big]))], None);
    wait("이름이 온다", async || b.clips().await[0].text == "big.bin").await;
    let id = b.clips().await[0].id;
    let clip = async || b.clips().await.into_iter().find(|c| c.id == id).unwrap();
    let c = clip().await;
    assert_eq!((c.state, c.size), (ClipState::Remote, limit + 5_000_000));
    assert_eq!(std::fs::read_dir(a.home().join("clipboard/blobs")).unwrap().count(), 3, "보내는 쪽도 큰 파일은 베껴 두지 않는다");

    // 받는 도중 보내는 컴퓨터가 꺼졌다 켜지면 받은 데서 잇는다
    let mut events = b.c.events();
    b.c.request(Request::FetchClip { id, stop: false }).await.unwrap();
    loop {
        if let Event::ClipProgress { received, .. } = events.recv().await.unwrap()
            && received > 0
        {
            break;
        }
    }
    let (home, x) = a.kill();
    wait("끊긴 까닭이 보인다", async || clip().await.error.is_some()).await;
    let part = std::fs::read_dir(b.home().join("clipboard/part")).unwrap().next().unwrap().unwrap().path();
    let had = std::fs::metadata(&part).unwrap().len();
    assert!(had > 0 && had < limit, "{had}");
    let a = Computer::start_in(home, "a", &net, x).await;
    b.look().await;
    let mut least = u64::MAX;
    wait("다 받는다", async || {
        let c = clip().await;
        if c.state == ClipState::Receiving && c.error.is_none() {
            least = least.min(c.received);
        }
        c.state == ClipState::Here
    })
    .await;
    assert!(least >= had, "처음부터 다시 받지 않는다: {least} < {had}");
    eventually("받은 것을 붙여 넣는다", true, || pasted(b.display())[0].ends_with("big.bin"));
    let got = std::fs::read(&pasted(b.display())[0]).unwrap();
    assert!(got.len() as u64 == limit + 5_000_000 && got.starts_with(b"head") && got.ends_with(b"tail"));
    drop(a);
}
