//! 파일 보내기: 데몬 둘(같은 계정)과, 데몬이 없는 폰이 서로 주고받는 것을 끝에서 끝까지 본다.
//! tailnet 은 가짜를 끼운다: 127.0.0.1 로 온 상대를 정해 둔 기기로 본다. 받는 폴더는 늘 시험 폴더를 준다.
#![cfg(unix)] // /tmp 를 쓰는 시험이다

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use thuminal_client::Client;
use thuminal_daemon::tailnet::{self, Node, ReadFuture, Snapshot, Tailnet};
use thuminal_daemon::{Daemon, DaemonConfig};
use thuminal_engine_ghostty::GhosttyFactory;
use thuminal_protocol::paths::Paths;
use thuminal_protocol::*;
use thuminal_pty_portable::PortablePty;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const ME: i64 = 7;

struct FakeNet(Mutex<Snapshot>);

impl Tailnet for FakeNet {
    fn read(&self) -> ReadFuture<'_> {
        let s = self.0.lock().unwrap().clone();
        Box::pin(async move { Ok(s) })
    }
}

fn node(id: &str, os: &str, port: u16) -> Node {
    Node { id: id.into(), name: format!("{id} 기기"), dns: String::new(), os: os.into(), ips: vec!["127.0.0.1".parse().unwrap()], user: ME, tagged: false, online: true, path: tailnet::Path::Unknown, port }
}

fn free_port() -> u16 {
    use std::sync::atomic::{AtomicU16, Ordering::Relaxed};
    static NEXT: AtomicU16 = AtomicU16::new(0);
    loop {
        let port = 20000 + (std::process::id() as u16 % 100) * 100 + NEXT.fetch_add(1, Relaxed) % 100;
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

struct Computer {
    dir: Arc<tempfile::TempDir>,
    c: Client,
    port: u16,
    net: Arc<FakeNet>,
    /// 버리면 프로세스가 죽은 것처럼 모두 끊긴다
    rt: Option<tokio::runtime::Runtime>,
}

impl Drop for Computer {
    fn drop(&mut self) {
        if let Some(rt) = self.rt.take() {
            rt.shutdown_background();
        }
    }
}

impl Computer {
    async fn start(port: u16, peer: Node) -> Self {
        let dir = tempfile::Builder::new().prefix("thmf").tempdir_in("/tmp").unwrap();
        for d in ["받은 것", "보낼 것"] {
            std::fs::create_dir(dir.path().join(d)).unwrap();
        }
        Self::start_in(Arc::new(dir), port, peer).await
    }

    async fn start_in(dir: Arc<tempfile::TempDir>, port: u16, peer: Node) -> Self {
        let net = Arc::new(FakeNet(Mutex::new(Snapshot { me: node("me", "linux", port), peers: vec![peer] })));
        let home = dir.path().join("h");
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let begin = Instant::now();
        let daemon = loop {
            let bound = {
                let _in = rt.enter();
                Daemon::bind(DaemonConfig { paths: Paths::new(&home), engine: Arc::new(GhosttyFactory), pty: Arc::new(PortablePty), vcs: Arc::new(thuminal_vcs_git::GitCli), claude_plugin: None, web_root: std::env::var_os("THUMINAL_WEB_ROOT").map(PathBuf::from), tailnet: Some(net.clone()), screen_helper: None })
            };
            match bound {
                Ok(d) => break d,
                // 앞서 죽인 데몬이 잠금을 놓을 때까지 다시 해 본다
                Err(e) => assert!(begin.elapsed() < Duration::from_secs(5), "{e}"),
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        rt.spawn(daemon.run());
        let c = Client::connect(&Paths::new(&home), "test").await.unwrap();
        c.request(Request::SetRemote { enabled: Some(true), port: Some(port), lan: None }).await.unwrap();
        Self { dir, c, port, net, rt: Some(rt) }
    }

    async fn look(&self) {
        self.c.request(Request::TailnetHosts { refresh: true }).await.unwrap();
    }

    fn at(&self, p: &str) -> PathBuf {
        self.dir.path().join(p)
    }

    fn put(&self, name: &str, body: &[u8]) -> PathBuf {
        let p = self.at("보낼 것").join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, body).unwrap();
        p
    }

    fn got(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(self.at("받은 것")).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        v.sort();
        v
    }

    async fn send(&self, paths: &[&Path], folder: &Path) -> Result<Transfer, String> {
        send(&self.c, paths, Some("other"), folder).await
    }

    async fn list(&self) -> Vec<Transfer> {
        match self.c.request(Request::ListTransfers).await.unwrap() {
            Response::Transfers { transfers, .. } => transfers,
            r => panic!("{r:?}"),
        }
    }

    async fn until(&self, id: &str, what: impl Fn(&Transfer) -> bool) -> Transfer {
        let begin = Instant::now();
        loop {
            let found = self.list().await.into_iter().find(|t| t.id == id);
            if let Some(t) = found.clone().filter(&what) {
                return t;
            }
            assert!(begin.elapsed() < Duration::from_secs(60), "{found:?}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    async fn ended(&self, id: &str, state: TransferState) -> Transfer {
        let t = self.until(id, |t| t.state.ended()).await;
        assert_eq!(t.state, state, "{t:?}");
        t
    }

    async fn control(&self, id: &str, action: TransferAction) -> Result<(), String> {
        self.c.request(Request::ControlTransfer { id: id.into(), action }).await.map(drop).map_err(|e| e.to_string())
    }

    /// 폰처럼 HTTP 로 부른다. (상태 코드, 머리, 본문)
    async fn http(&self, method: &str, path: &str, head: &str, body: &[u8]) -> (u16, String, Vec<u8>) {
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", self.port)).await.unwrap();
        let req = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n{CLIENT_HEADER}: test\r\n{head}Content-Length: {}\r\n\r\n", self.port, body.len());
        s.write_all(req.as_bytes()).await.unwrap();
        s.write_all(body).await.unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).await.unwrap();
        let cut = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = String::from_utf8_lossy(&out[..cut]).into_owned();
        (head.split(' ').nth(1).unwrap().parse().unwrap(), head, out[cut + 4..].to_vec())
    }
}

async fn send(c: &Client, paths: &[&Path], to: Option<&str>, folder: &Path) -> Result<Transfer, String> {
    let r = Request::SendFiles { paths: paths.iter().map(|p| p.to_str().unwrap().into()).collect(), to: to.map(str::to_string), folder: Some(folder.to_str().unwrap().into()) };
    match c.request(r).await.map_err(|e| e.to_string())? {
        Response::Transfer { transfer } => Ok(transfer),
        r => panic!("{r:?}"),
    }
}

async fn pair() -> (Computer, Computer) {
    pair_at(free_port(), free_port()).await
}

async fn pair_at(p: u16, q: u16) -> (Computer, Computer) {
    let (a, b) = tokio::join!(Computer::start(p, node("other", "linux", q)), Computer::start(q, node("other", "linux", p)));
    tokio::join!(a.look(), b.look());
    (a, b)
}

fn noise(n: usize) -> Vec<u8> {
    (0..n as u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect()
}

/// 자리만 잡은 빈 파일이라 디스크를 쓰지 않는다
fn sparse(at: &Path, size: u64) {
    std::fs::File::create(at).unwrap().set_len(size).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn files_and_folders_go_whole_and_replace_nothing() {
    let (a, b) = pair().await;
    let big = noise(3_000_000);
    let one = a.put("사진.png", &big);
    a.put("폴더/안/깊은 글.txt", "안녕".as_bytes());
    a.put("폴더/빈 파일", b"");
    for i in 0..300 {
        a.put(&format!("폴더/작은 것/{i}"), i.to_string().as_bytes());
    }
    std::fs::create_dir_all(a.at("보낼 것/폴더/빈 폴더")).unwrap();
    std::fs::write(b.at("받은 것/사진.png"), "old").unwrap();

    let t = a.send(&[&one, &a.at("보낼 것/폴더")], &b.at("받은 것")).await.unwrap();
    assert_eq!((t.outgoing, t.tops, t.files, t.names.clone()), (true, 2, 303, vec!["사진.png".to_string(), "폴더".into()]));
    let got = b.ended(&t.id, TransferState::Done).await;
    assert_eq!((got.outgoing, got.peer.as_str(), got.names), (false, "other", vec!["사진 (1).png".to_string(), "폴더".into()]));
    assert_eq!(a.ended(&t.id, TransferState::Done).await.done, t.size);
    assert_eq!(b.got(), ["사진 (1).png", "사진.png", "폴더"]);
    assert_eq!(std::fs::read(b.at("받은 것/사진.png")).unwrap(), b"old");
    assert_eq!(std::fs::read(b.at("받은 것/사진 (1).png")).unwrap(), big);
    assert_eq!(std::fs::read_to_string(b.at("받은 것/폴더/안/깊은 글.txt")).unwrap(), "안녕");
    assert_eq!(std::fs::read(b.at("받은 것/폴더/작은 것/299")).unwrap(), b"299");
    assert!(b.at("받은 것/폴더/빈 폴더").is_dir() && b.at("받은 것/폴더/빈 파일").is_file());

    // 내용이 하나도 없어도 간다
    let empty = a.put("없음.txt", b"");
    let t = a.send(&[&empty], &b.at("받은 것")).await.unwrap();
    b.ended(&t.id, TransferState::Done).await;
    a.ended(&t.id, TransferState::Done).await;
    assert!(b.at("받은 것/없음.txt").is_file());

    // 지운 줄은 상대가 다시 알려도 돌아오지 않고, 받은 파일은 남는다
    b.control(&t.id, TransferAction::Remove).await.unwrap();
    assert!(b.list().await.iter().all(|x| x.id != t.id) && b.at("받은 것/없음.txt").is_file());
}

/// 다른 컴퓨터의 폴더를 둘러보고 가져온다: 그 컴퓨터 데몬에 붙어 "나에게 보내 달라"고 한다
#[tokio::test(flavor = "multi_thread")]
async fn fetches_from_another_computer() {
    let (a, b) = pair().await;
    let p = b.put("보고서.pdf", b"pdf");
    let there = Client::connect_ws(&format!("http://127.0.0.1:{}", b.port), "", "desktop").await.unwrap();
    let Response::Folder { folder } = there.request(Request::BrowseFolder { path: Some(b.at("보낼 것").to_str().unwrap().into()), hidden: false }).await.unwrap() else { panic!() };
    assert_eq!(folder.entries.iter().map(|e| (e.name.as_str(), e.path.as_str(), e.size)).collect::<Vec<_>>(), [("보고서.pdf", p.to_str().unwrap(), 3)]);
    let t = send(&there, &[&p], None, &a.at("받은 것")).await.unwrap();
    a.ended(&t.id, TransferState::Done).await;
    assert_eq!(std::fs::read(a.at("받은 것/보고서.pdf")).unwrap(), b"pdf");
    // 이 컴퓨터의 화면이 부탁하면 누구에게 보낼지 모른다
    assert!(send(&b.c, &[&p], None, &a.at("받은 것")).await.is_err());
}

/// 받는 데몬과 보내는 데몬이 도중에 한 번씩 죽어도 받은 데서 이어 끝난다
#[tokio::test(flavor = "multi_thread")]
async fn resumes_after_either_side_dies() {
    let (a, b) = pair().await;
    let size = 800u64 << 20;
    let huge = a.at("보낼 것/큰 것.bin");
    sparse(&huge, size);
    std::os::unix::fs::FileExt::write_all_at(&std::fs::File::options().write(true).open(&huge).unwrap(), b"the end", size - 7).unwrap();
    let t = a.send(&[&huge], &b.at("받은 것")).await.unwrap();
    let part = b.at("받은 것").join(format!(".thuminal-receive-{}", t.id)).join("큰 것.bin");
    let had = || std::fs::metadata(&part).map_or(0, |m| m.len());

    b.until(&t.id, |x| x.done > 5_000_000).await;
    let (dir, port, aport) = (b.dir.clone(), b.port, a.port);
    drop(b);
    // 받는 쪽이 꺼진 동안 보낸 쪽은 실패로 치지 않고 기다린다
    a.until(&t.id, |x| x.state == TransferState::Waiting).await;
    let first = had();
    assert!(first > 5_000_000 && first < size, "{first}");
    let b = Computer::start_in(dir, port, node("other", "linux", aport)).await;
    tokio::join!(a.look(), b.look());
    let t2 = b.until(&t.id, |x| x.done > first).await;
    assert!(!t2.state.ended(), "너무 빨리 끝나 이어받기를 보지 못했다");

    let dir = a.dir.clone();
    drop(a);
    b.until(&t.id, |x| x.state == TransferState::Waiting && x.error.is_some()).await;
    let second = had();
    assert!(second > first && second < size, "{second}");
    let a = Computer::start_in(dir, aport, node("other", "linux", port)).await;
    tokio::join!(a.look(), b.look());
    b.ended(&t.id, TransferState::Done).await;
    a.ended(&t.id, TransferState::Done).await;
    let f = std::fs::File::open(b.at("받은 것/큰 것.bin")).unwrap();
    let mut end = [0u8; 7];
    std::os::unix::fs::FileExt::read_exact_at(&f, &mut end, size - 7).unwrap();
    assert_eq!((f.metadata().unwrap().len(), &end), (size, b"the end"));
    assert_eq!(b.got(), ["큰 것.bin"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn waits_for_a_computer_that_is_off() {
    let (p, q) = (free_port(), free_port());
    let a = Computer::start(p, node("other", "linux", q)).await;
    let b = Computer::start(q, node("other", "linux", p)).await;
    // 한 번 만난 적이 있는 컴퓨터가 꺼졌다
    tokio::join!(a.look(), b.look());
    let dir = b.dir.clone();
    drop(b);
    a.net.0.lock().unwrap().peers[0].online = false;
    tokio::time::sleep(Duration::from_millis(1100)).await;
    a.look().await;
    let f = a.put("나중에.txt", b"later");
    let t = a.send(&[&f], &dir.path().join("받은 것")).await.unwrap();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(a.list().await[0].state, TransferState::Waiting);
    let b = Computer::start_in(dir, q, node("other", "linux", p)).await;
    a.net.0.lock().unwrap().peers[0].online = true;
    a.look().await;
    b.look().await;
    b.ended(&t.id, TransferState::Done).await;
    a.ended(&t.id, TransferState::Done).await;
    assert_eq!(b.got(), ["나중에.txt"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn either_side_can_cancel_and_start_again() {
    let (a, b) = pair().await;
    let huge = a.at("보낼 것/큰 것.bin");
    sparse(&huge, 20 << 30);
    for by_sender in [true, false] {
        let t = a.send(&[&huge], &b.at("받은 것")).await.unwrap();
        b.until(&t.id, |x| x.done > 1_000_000).await;
        let (me, peer) = if by_sender { (&a, &b) } else { (&b, &a) };
        me.control(&t.id, TransferAction::Cancel).await.unwrap();
        let heard = peer.ended(&t.id, TransferState::Canceled).await;
        assert!(heard.error.unwrap().contains("취소했어요"));
        let begin = Instant::now();
        while !b.got().is_empty() {
            assert!(begin.elapsed() < Duration::from_secs(5), "받던 것이 남았다: {:?}", b.got());
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // 어느 쪽에서든 다시 시작할 수 있다
        me.control(&t.id, TransferAction::Retry).await.unwrap();
        b.until(&t.id, |x| x.done > 1_000_000 && !x.state.ended()).await;
        a.control(&t.id, TransferAction::Cancel).await.unwrap();
        b.ended(&t.id, TransferState::Canceled).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn says_why_it_cannot_be_received() {
    let (a, b) = pair().await;
    let f = a.put("a.txt", b"a");
    let on = &a;
    let fails = |t: Transfer| async move { on.ended(&t.id, TransferState::Failed).await.error.unwrap() };
    let t = a.send(&[&f], &b.at("없는 폴더")).await.unwrap();
    assert!(fails(t).await.contains("그 폴더가 없어요"));
    let huge = a.at("보낼 것/아주 큰 것.bin");
    sparse(&huge, 15 << 40);
    let t = a.send(&[&huge], &b.at("받은 것")).await.unwrap();
    assert!(fails(t).await.contains("공간이 모자라요"));
    assert!(a.send(&[&a.at("보낼 것/없는 것")], &b.at("받은 것")).await.unwrap_err().contains("없는 것"));
    assert!(send(&a.c, &[&f], Some("모르는 기기"), &b.at("받은 것")).await.is_err());

    // 보내는 동안 바뀐 파일은 섞이지 않는다. 다시 보내면 새 내용이 간다
    sparse(&huge, 8 << 30);
    let t = a.send(&[&huge], &b.at("받은 것")).await.unwrap();
    b.until(&t.id, |x| x.done > 1_000_000).await;
    b.control(&t.id, TransferAction::Cancel).await.unwrap();
    a.ended(&t.id, TransferState::Canceled).await;
    std::fs::write(&huge, "new").unwrap();
    a.control(&t.id, TransferAction::Retry).await.unwrap();
    let begin = Instant::now();
    while b.got() != ["아주 큰 것.bin"] {
        assert!(begin.elapsed() < Duration::from_secs(10), "{:?}", b.list().await);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(std::fs::read(b.at("받은 것/아주 큰 것.bin")).unwrap(), b"new");
    assert!(a.list().await.iter().all(|x| x.id != t.id), "바뀐 것은 새 전송으로 바뀐다");
}

const ID: &str = "00112233445566778899aabb";

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_sends_in_pieces() {
    let c = Computer::start(free_port(), node("phone", "android", 1)).await;
    let body = noise(700_000);
    let offer = serde_json::json!({ "id": ID, "name": " 내\n폰 ", "folder": c.at("받은 것"), "entries": [
        { "path": ["a.jpg"], "size": 300_000 }, { "path": ["../b.jpg"], "size": 400_000 }, { "path": ["빈 것"], "size": 0 }
    ] })
    .to_string();
    let json = |b: &[u8]| serde_json::from_slice::<serde_json::Value>(b).unwrap();
    let (code, _, r) = c.http("POST", "/api/transfer", "", offer.as_bytes()).await;
    assert_eq!((code, json(&r)["state"].as_str()), (200, Some("waiting")));
    let at = |n: usize| format!("/api/transfer/{ID}/data?at={n}");
    let (code, _, r) = c.http("PUT", &at(0), "", &body[..350_000]).await;
    assert_eq!((code, json(&r)["done"].as_u64()), (200, Some(350_000)));
    assert_eq!((c.list().await[0].state, c.list().await[0].error.clone()), (TransferState::Moving, None), "조각 사이는 끊긴 것이 아니다");
    // 답을 받지 못한 폰이 어디까지 갔는지 모르고 다시 올린다
    let (code, _, r) = c.http("PUT", &at(100), "", &body[100..200]).await;
    assert_eq!((code, json(&r)["done"].as_u64()), (409, Some(350_000)));
    assert_eq!(json(&c.http("GET", &format!("/api/transfer/{ID}"), "", b"").await.2)["done"], 350_000);
    let (code, _, r) = c.http("PUT", &at(350_000), "", &body[350_000..]).await;
    assert_eq!((code, json(&r)["state"].as_str()), (200, Some("done")), "{}", String::from_utf8_lossy(&r));
    assert_eq!(c.got(), [".._b.jpg", "a.jpg", "빈 것"]);
    assert_eq!(std::fs::read(c.at("받은 것/.._b.jpg")).unwrap(), body[300_000..]);
    assert_eq!(c.list().await[0].peer_name, "내폰");
    // 같은 것을 다시 알려도 한 번만 받는다
    assert_eq!(json(&c.http("POST", "/api/transfer", "", offer.as_bytes()).await.2)["state"], "done");
    assert_eq!(c.list().await.len(), 1);
    for bad in ["../../x", "zz112233445566778899aabb", "0011"] {
        let o = offer.replace(ID, bad);
        assert_eq!(c.http("POST", "/api/transfer", "", o.as_bytes()).await.0, 400, "{bad}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_takes_what_was_sent_to_it() {
    let c = Computer::start(free_port(), node("phone", "android", 1)).await;
    c.look().await;
    let (x, y) = (c.put("가 나.txt", b"12345"), c.put("b.txt", b"678"));
    let Response::Transfers { peers, .. } = c.c.request(Request::ListTransfers).await.unwrap() else { panic!() };
    assert!(peers[0].phone && peers[0].node == "phone");
    let to_phone = || async { send(&c.c, &[&x, &y], Some("phone"), Path::new("/")).await.unwrap() };

    // 앱: 목록을 묻고, 이어 받고, 다 받았다고 알린다
    let t = to_phone().await;
    let list: serde_json::Value = serde_json::from_slice(&c.http("GET", "/api/transfer", "", b"").await.2).unwrap();
    assert_eq!(list["transfers"][0]["id"], t.id);
    let (code, _, got) = c.http("GET", &format!("/api/transfer/{}/data", t.id), "Range: bytes=3-\r\n", b"").await;
    assert_eq!((code, got.as_slice()), (206, &b"45678"[..]));
    assert_ne!(c.list().await[0].state, TransferState::Done, "폰이 저장하기 전에는 끝난 것이 아니다");
    let done = br#"{"state":"done"}"#;
    assert_eq!(c.http("POST", &format!("/api/transfer/{}/state", t.id), "Content-Type: application/json\r\n", done).await.0, 204);
    c.ended(&t.id, TransferState::Done).await;
    assert_eq!(c.http("GET", &format!("/api/transfer/{}/data", t.id), "", b"").await.0, 410);

    // 브라우저: 파일을 하나씩 내려받고, 모두 받으면 끝난다
    let t = to_phone().await;
    let (code, head, got) = c.http("GET", &format!("/api/transfer/{}/file/0", t.id), "", b"").await;
    assert_eq!((code, got.as_slice()), (200, &b"12345"[..]));
    assert!(head.to_lowercase().contains("content-disposition: attachment; filename*=utf-8''%ea%b0%80%20%eb%82%98.txt"), "{head}");
    assert!(!c.until(&t.id, |_| true).await.state.ended());
    let (code, _, got) = c.http("GET", &format!("/api/transfer/{}/file/1", t.id), "Range: bytes=1-\r\n", b"").await;
    assert_eq!((code, got.as_slice()), (206, &b"78"[..]));
    c.ended(&t.id, TransferState::Done).await;
}

/// thuminal 이 없는 노트북의 브라우저도 폰처럼 올리고 내려받는다
#[tokio::test(flavor = "multi_thread")]
async fn a_browser_without_thuminal_works_like_a_phone() {
    let c = Computer::start(free_port(), node("laptop", "windows", 1)).await;
    c.look().await;
    let offer = serde_json::json!({ "id": ID, "folder": c.at("받은 것"), "entries": [{ "path": ["a.txt"], "size": 3 }] }).to_string();
    assert_eq!(c.http("POST", "/api/transfer", "", offer.as_bytes()).await.0, 200);
    assert_eq!(c.http("PUT", &format!("/api/transfer/{ID}/data?at=0"), "", b"abc").await.0, 200);
    assert_eq!(std::fs::read(c.at("받은 것/a.txt")).unwrap(), b"abc");
    assert_eq!(c.list().await[0].peer_name, "laptop 기기");
    let f = c.put("b.txt", b"b");
    let web = Client::connect_ws(&format!("http://127.0.0.1:{}", c.port), "", "web").await.unwrap();
    let t = send(&web, &[&f], None, Path::new("/")).await.unwrap();
    assert_eq!(c.http("GET", &format!("/api/transfer/{}/file/0", t.id), "", b"").await.2, b"b");
    c.ended(&t.id, TransferState::Done).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn other_accounts_and_devices_get_nothing() {
    let c = Computer::start(free_port(), node("phone", "android", 1)).await;
    c.look().await;
    let f = c.put("비밀.txt", b"secret");
    let t = send(&c.c, &[&f], Some("phone"), Path::new("/")).await.unwrap();
    let data = format!("/api/transfer/{}/data", t.id);
    let one = format!("/api/transfer/{}", t.id);
    let become_ = |n: Node| async {
        c.net.0.lock().unwrap().peers = vec![n];
        tokio::time::sleep(Duration::from_millis(1100)).await;
        c.look().await;
    };
    // 같은 계정이어도 받을 기기가 아니면 없는 것과 같다
    become_(node("tablet", "android", 1)).await;
    for path in [&data, &one, &format!("{one}/file/0")] {
        assert_eq!(c.http("GET", path, "", b"").await.0, 404, "{path}");
    }
    assert_eq!(c.http("POST", &format!("{one}/state"), "Content-Type: application/json\r\n", br#"{"state":"canceled"}"#).await.0, 404);

    let mut stranger = node("stranger", "android", 1);
    stranger.user = ME + 1;
    become_(stranger).await;
    // 옛 접속 토큰을 알아도 같은 계정이 아니면 파일은 주고받지 못한다
    let stored: serde_json::Value = serde_json::from_slice(&std::fs::read(c.at("h/remote.json")).unwrap()).unwrap();
    let token = stored["token"].as_str().unwrap();
    for path in [data, one, "/api/transfer".into()] {
        assert_eq!(c.http("GET", &path, "", b"").await.0, 401, "{path}");
        assert_eq!(c.http("GET", &format!("{path}?token={token}"), "", b"").await.0, 401, "{path}");
    }
    let by_token = Client::connect_ws(&format!("http://127.0.0.1:{}", c.port), token, "desktop").await.unwrap();
    for r in [Request::ListTransfers, Request::BrowseFolder { path: None, hidden: false }, Request::SendFiles { paths: vec!["/etc/hosts".into()], to: Some("phone".into()), folder: None }] {
        assert!(by_token.request(r).await.unwrap_err().to_string().contains("같은 Tailscale 계정"));
    }
    assert!(!c.list().await[0].state.ended());
}
