//! 같은 Tailscale 계정 컴퓨터끼리 토큰 없이 붙고 서로 찾는지, 다른 계정 · 다른 웹 페이지는 막는지 본다.
//! tailnet 은 가짜를 끼운다: 127.0.0.1 로 온 상대를 정해 둔 기기로 본다.
#![cfg(unix)] // /tmp 를 쓰는 시험이다

use std::sync::{Arc, Mutex};
use std::time::Duration;

use thuminal_client::{Client, ClientError};
use thuminal_daemon::tailnet::{Node, Path, ReadFuture, Snapshot, Tailnet};
use thuminal_daemon::{Daemon, DaemonConfig};
use thuminal_engine_ghostty::GhosttyFactory;
use thuminal_protocol::paths::Paths;
use thuminal_protocol::{AppUpdatePhase, AppUpdateStatus, CLIENT_HEADER, Event, RemoteStatus, Request, Response, TailnetHost, TailnetHostState};
use thuminal_pty_portable::PortablePty;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

/// 바꿔 끼울 수 있는 가짜 tailnet
#[derive(Clone)]
struct FakeNet(Arc<Mutex<Result<Snapshot, String>>>);

impl Tailnet for FakeNet {
    fn read(&self) -> ReadFuture<'_> {
        let r = self.0.lock().unwrap().clone();
        Box::pin(async move { r })
    }
}

const ME: i64 = 7;

fn node(id: &str, port: u16) -> Node {
    Node {
        id: id.into(),
        name: format!("{id} 기기"),
        dns: format!("{id}.tail1.ts.net"),
        os: "linux".into(),
        ips: vec!["127.0.0.1".parse().unwrap()],
        user: ME,
        tagged: false,
        online: true,
        path: Path::Unknown,
        port,
    }
}

fn net(me: Node, peers: Vec<Node>) -> FakeNet {
    FakeNet(Arc::new(Mutex::new(Ok(Snapshot { me, peers }))))
}

fn free_port() -> u16 {
    use std::sync::atomic::{AtomicU16, Ordering::Relaxed};
    // OS 가 고르게 하면 데몬이 열기 전에 다른 시험이 같은 번호를 받을 수 있다. OS 가 나눠 주는 범위 밖에서 차례로 쓴다
    static NEXT: AtomicU16 = AtomicU16::new(0);
    loop {
        let port = 20000 + (std::process::id() as u16 % 100) * 100 + NEXT.fetch_add(1, Relaxed) % 100;
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

struct Computer {
    dir: tempfile::TempDir,
    local: Client,
    port: u16,
}

impl Computer {
    async fn start(port: u16, tailnet: FakeNet) -> Self {
        let dir = tempfile::Builder::new().prefix("thm").tempdir_in("/tmp").unwrap();
        let web = dir.path().join("web");
        std::fs::create_dir_all(&web).unwrap();
        std::fs::write(web.join("index.html"), "<title>web</title>").unwrap();
        let daemon = Daemon::bind(DaemonConfig {
            paths: Paths::new(dir.path()),
            engine: Arc::new(GhosttyFactory),
            pty: Arc::new(PortablePty),
            vcs: Arc::new(thuminal_vcs_git::GitCli),
            claude_plugin: None,
            web_root: Some(web),
            tailnet: Some(Arc::new(tailnet)), screen_helper: None,
        })
        .unwrap();
        tokio::spawn(daemon.run());
        let local = Client::connect(&Paths::new(dir.path()), "test").await.unwrap();
        assert!(!status(&local).await.decided, "켤지 아직 정하지 않았다");
        local.request(Request::SetRemote { enabled: Some(true), port: Some(port), lan: None }).await.unwrap();
        let st = status(&local).await;
        assert!(st.listening.contains(&format!("127.0.0.1:{port}")), "포트를 열지 못했다: {:?} {:?}", st.listening, st.error);
        Self { dir, local, port }
    }

    fn base(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn token(&self) -> String {
        let stored: serde_json::Value = serde_json::from_slice(&std::fs::read(self.dir.path().join("remote.json")).unwrap()).unwrap();
        stored["token"].as_str().unwrap().to_string()
    }

    /// 머리를 마음대로 붙인 GET. (상태 코드, 본문)
    async fn get(&self, path: &str, headers: &[(&str, &str)]) -> (u16, String) {
        let host = format!("127.0.0.1:{}", self.port);
        let mut req = format!("GET {path} HTTP/1.1\r\nConnection: close\r\n");
        if !headers.iter().any(|(k, _)| *k == "Host") {
            req += &format!("Host: {host}\r\n");
        }
        for (k, v) in headers {
            req += &format!("{k}: {v}\r\n");
        }
        let mut s = tokio::net::TcpStream::connect(&host).await.unwrap();
        s.write_all(format!("{req}\r\n").as_bytes()).await.unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).await.unwrap();
        let text = String::from_utf8_lossy(&out).into_owned();
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        (head.split(' ').nth(1).unwrap().parse().unwrap(), body.to_string())
    }

    /// JSON 을 보내고 상태 코드를 받는다
    async fn post(&self, path: &str, headers: &[(&str, &str)], body: &str) -> u16 {
        let mut req = format!("POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n", self.port, body.len());
        for (k, v) in headers {
            req += &format!("{k}: {v}\r\n");
        }
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", self.port)).await.unwrap();
        s.write_all(format!("{req}\r\n{body}").as_bytes()).await.unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).await.unwrap();
        String::from_utf8_lossy(&out).split(' ').nth(1).unwrap().parse().unwrap()
    }

    /// 브라우저처럼 `Origin` 을 붙여 웹소켓을 연다. 열렸으면 true
    async fn ws(&self, query: &str, headers: &[(&'static str, &str)]) -> bool {
        let mut req = format!("ws://127.0.0.1:{}/ws{query}", self.port).into_client_request().unwrap();
        for (k, v) in headers {
            req.headers_mut().insert(*k, v.parse().unwrap());
        }
        tokio_tungstenite::connect_async(req).await.is_ok()
    }
}

async fn status(c: &Client) -> RemoteStatus {
    match c.request(Request::GetRemote).await.unwrap() {
        Response::Remote { remote } => remote,
        r => panic!("{r:?}"),
    }
}

async fn hosts(c: &Client, refresh: bool) -> (Vec<TailnetHost>, Option<String>) {
    match c.request(Request::TailnetHosts { refresh }).await.unwrap() {
        Response::TailnetHosts { hosts, error } => (hosts, error),
        r => panic!("{r:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn same_account_needs_no_token() {
    let c = Computer::start(free_port(), net(node("me", 1), vec![node("other", 1)])).await;
    let remote = Client::connect_ws(&c.base(), "", "desktop").await.unwrap();
    assert!(remote.list().await.is_ok());
    let st = status(&c.local).await;
    assert_eq!((st.connected, st.decided, st.tailnet_error), (1, true, None));
    // 틀린 토큰이 남아 있어도 계정이 같으면 연다 (토큰을 바꾼 뒤의 옛 등록)
    assert!(Client::connect_ws(&c.base(), "0ld", "desktop").await.is_ok());

    let (code, body) = c.get("/api/hello", &[(CLIENT_HEADER, "test")]).await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!((code, v["app"].as_str(), v["device"].as_str().map(str::len)), (200, Some("thuminal"), Some(16)), "{body}");
}

#[tokio::test(flavor = "multi_thread")]
async fn others_need_the_token() {
    let mut stranger = node("stranger", 1);
    stranger.user = ME + 1;
    let mut tagged = node("ci", 1);
    tagged.tagged = true;
    let mut my_tagged = node("me", 1);
    my_tagged.tagged = true;
    let cases = [
        ("다른 계정", Ok(Snapshot { me: node("me", 1), peers: vec![stranger] })),
        ("태그 기기", Ok(Snapshot { me: node("me", 1), peers: vec![tagged] })),
        ("내가 태그 기기", Ok(Snapshot { me: my_tagged, peers: vec![node("other", 1)] })),
        ("모르는 주소", Ok(Snapshot { me: node("me", 1), peers: vec![] })),
        ("Tailscale 을 읽지 못함", Err("Tailscale이 꺼져 있어요".to_string())),
    ];
    // 데몬을 하나씩 띄우면 오래 걸린다. 한꺼번에 돌린다
    let runs = cases.map(|(why, snapshot)| async move {
        let failed = snapshot.is_err();
        let c = Computer::start(free_port(), FakeNet(Arc::new(Mutex::new(snapshot)))).await;
        assert!(matches!(Client::connect_ws(&c.base(), "", "desktop").await, Err(ClientError::Unauthorized)), "{why}");
        let (code, body) = c.get("/api/hello", &[(CLIENT_HEADER, "test")]).await;
        assert_eq!((code, body.as_str()), (403, r#"{"app":"thuminal"}"#), "{why}: 이름 · 버전은 알려 주지 않는다");
        assert_eq!(c.get("/api/summary", &[(CLIENT_HEADER, "test")]).await.0, 401, "{why}");
        assert_eq!(c.get("/api/peers", &[(CLIENT_HEADER, "test")]).await.0, 401, "{why}");
        // 옛 토큰은 아직 받는다
        let by_token = Client::connect_ws(&c.base(), &c.token(), "desktop").await.expect(why);
        assert!(by_token.request(Request::UpdateApp).await.is_err(), "{why}: 토큰만으로는 업데이트를 시키지 못한다");
        assert_eq!(status(&c.local).await.tailnet_error.is_some(), failed, "{why}");
    });
    futures_util::future::join_all(runs).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn other_web_pages_cannot_use_my_browser() {
    let c = Computer::start(free_port(), net(node("me", 1), vec![node("other", 1)])).await;
    let mine = c.base();
    let port = c.port;

    // 이 데몬이 낸 화면은 토큰 없이 붙는다
    assert!(c.ws("", &[("origin", &mine)]).await);
    // 다른 페이지 · 같은 컴퓨터의 다른 포트(대리한 개발 서버) · 샌드박스 iframe 은 토큰이 있어도 안 된다
    let token = c.token();
    for origin in ["https://evil.example", "null", &format!("http://127.0.0.1:{}", port.wrapping_add(1)), "http://localhost"] {
        assert!(!c.ws("", &[("origin", origin)]).await, "{origin}");
        assert!(!c.ws(&format!("?token={token}"), &[("origin", origin)]).await, "{origin}");
        assert_eq!(c.get("/api/summary", &[("Origin", origin), (CLIENT_HEADER, "web")]).await.0, 401, "{origin}");
    }
    // Origin 도 머리도 없는 요청은 다른 페이지의 <img> · <script> 일 수 있다
    assert!(!c.ws("", &[]).await);
    assert_eq!(c.get("/api/summary", &[]).await.0, 401);
    // DNS 를 바꿔 이 주소를 가리키게 한 페이지는 Origin 과 Host 가 같다
    let rebound = format!("evil.example:{port}");
    let origin = format!("http://{rebound}");
    assert_eq!(c.get("/api/summary", &[("Host", &rebound), ("Origin", &origin), (CLIENT_HEADER, "web")]).await.0, 401);
    // Tailscale 이름으로 연 화면은 된다
    let named = format!("me.tail1.ts.net:{port}");
    assert_eq!(c.get("/api/summary", &[("Host", &named), (CLIENT_HEADER, "web")]).await.0, 200);

    // 웹 화면은 표를 받아 <img> · 글꼴 주소에 싣는다. 표는 머리 없이 받을 수 없다
    assert_eq!(c.get("/api/check", &[]).await.0, 401);
    let (code, body) = c.get("/api/check", &[(CLIENT_HEADER, "web")]).await;
    assert_eq!(code, 200);
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let ticket = v["ticket"].as_str().unwrap();
    assert_ne!(ticket, token);
    assert_eq!(c.get(&format!("/api/fonts?family=x&token={ticket}"), &[]).await.0, 200);
    // 토큰으로 붙은 상대에게는 표를 주지 않는다 (옛 화면은 204 를 기대한다)
    assert_eq!(c.get(&format!("/api/check?token={token}"), &[]).await.0, 204);
}

#[tokio::test(flavor = "multi_thread")]
async fn ticket_needs_the_account_too() {
    let fake = net(node("me", 1), vec![node("other", 1)]);
    let c = Computer::start(free_port(), fake.clone()).await;
    let (_, body) = c.get("/api/check", &[(CLIENT_HEADER, "web")]).await;
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let ticket = v["ticket"].as_str().unwrap().to_string();
    *fake.0.lock().unwrap() = Ok(Snapshot { me: node("me", 1), peers: vec![] });
    tokio::time::sleep(Duration::from_millis(1100)).await;
    hosts(&c.local, true).await;
    assert_eq!(c.get(&format!("/api/fonts?family=x&token={ticket}"), &[]).await.0, 401, "표만으로는 열리지 않는다");
}

async fn update(c: &Client, r: Request) -> Result<AppUpdateStatus, ClientError> {
    c.request(r).await.map(|r| match r {
        Response::AppUpdate { update } => update,
        r => panic!("다른 답: {r:?}"),
    })
}

/// 다른 컴퓨터가 부탁하면 이 컴퓨터의 앱이 받고, 진행이 부탁한 쪽에 간다. 계정으로 확인한 상대만 부탁할 수 있다
#[tokio::test(flavor = "multi_thread")]
async fn updates_the_app_of_another_computer() {
    let c = Computer::start(free_port(), net(node("me", 1), vec![node("me", 1), node("mac", 1)])).await;
    let far = Client::connect_ws(&c.base(), "", "desktop").await.unwrap();
    let why = update(&far, Request::UpdateApp).await.unwrap_err().to_string();
    assert!(why.contains("한 번도 켜지 않아"), "앱이 온 적이 없으면 켤 자리를 모른다: {why}");

    let app = Client::connect(&Paths::new(c.dir.path()), "desktop").await.unwrap();
    let here = |v: &str| Request::AppHere { version: v.into(), exe: "/no/such/app".into() };
    assert_eq!(update(&app, here("0.4.0")).await.unwrap().phase, AppUpdatePhase::Idle);
    // 멀리서 제가 앱이라고 하거나 진행을 꾸미지 못한다
    let progress = |phase, percent| Request::AppUpdateProgress { phase, version: Some("0.4.1".into()), percent, error: None };
    assert!(update(&far, here("9.9.9")).await.is_err());
    assert!(far.request(progress(AppUpdatePhase::Latest, None)).await.is_err());

    let (mut app_events, mut far_events) = (app.events(), far.events());
    let asked = update(&far, Request::UpdateApp).await.unwrap();
    assert_eq!((asked.phase, asked.app.as_deref()), (AppUpdatePhase::Waiting, Some("0.4.0")));
    let limit = Duration::from_secs(5);
    tokio::time::timeout(limit, async { while app_events.recv().await.unwrap() != Event::AppUpdateWanted {} }).await.expect("앱에 닿지 않았다");
    app.request(progress(AppUpdatePhase::Downloading, Some(40))).await.unwrap();
    let seen = async {
        loop {
            if let Event::AppUpdateChanged { update } = far_events.recv().await.unwrap()
                && update.percent == Some(40)
            {
                break update;
            }
        }
    };
    assert_eq!(tokio::time::timeout(limit, seen).await.expect("진행이 오지 않았다").version.as_deref(), Some("0.4.1"));

    // 설치하러 앱이 끝났다가 새 버전으로 온다
    app.request(progress(AppUpdatePhase::Installing, None)).await.unwrap();
    drop(app);
    let app = Client::connect(&Paths::new(c.dir.path()), "desktop").await.unwrap();
    assert_eq!(update(&app, here("0.4.1")).await.unwrap().phase, AppUpdatePhase::Latest);
    assert_eq!(update(&far, Request::GetAppUpdate).await.unwrap().app.as_deref(), Some("0.4.1"));
}

#[tokio::test(flavor = "multi_thread")]
async fn computers_find_each_other() {
    let (pa, pb) = (free_port(), free_port());
    let mut phone = node("phone", 1);
    phone.os = "android".into();
    let mut off = node("off", 1);
    off.online = false;
    let old = old_daemon().await;
    let a = Computer::start(pa, net(node("a", pa), vec![node("b", pb), node("old", old), node("silent", free_port()), off, phone])).await;
    let b = Computer::start(pb, net(node("b", pb), vec![node("a", pa)])).await;

    let mut events = a.local.events();
    let (found, error) = hosts(&a.local, true).await;
    assert_eq!(error, None);
    let states: Vec<(&str, TailnetHostState)> = found.iter().map(|h| (h.node.as_str(), h.state)).collect();
    for want in [("b", TailnetHostState::Ready), ("old", TailnetHostState::Outdated), ("silent", TailnetHostState::Silent), ("off", TailnetHostState::Offline)] {
        assert!(states.contains(&want), "{want:?} 가 없다: {states:?}");
    }
    assert_eq!(states.len(), 4, "폰은 넣지 않는다: {states:?}");
    let hb = found.iter().find(|h| h.node == "b").unwrap();
    assert_eq!(hb.address, format!("127.0.0.1:{pb}"));
    assert_eq!(hb.protocol, Some((thuminal_protocol::PROTOCOL_MAJOR, thuminal_protocol::PROTOCOL_MINOR)));
    assert_eq!((hb.device.len(), hb.version.is_some()), (16, true));

    // 찾은 주소로 토큰 없이 붙는다. 반대쪽도 이쪽을 찾는다
    assert!(Client::connect_ws(&format!("http://{}", hb.address), "", "desktop").await.is_ok());
    let (back, _) = hosts(&b.local, true).await;
    assert_eq!((back.len(), back[0].node.as_str(), back[0].state), (1, "a", TailnetHostState::Ready));
    assert_ne!(back[0].device, hb.device);

    // 폰은 한 대에 물어 나머지를 받는다
    let (code, body) = a.get("/api/peers", &[(CLIENT_HEADER, "android")]).await;
    assert_eq!(code, 200);
    assert!(body.contains(&hb.address), "{body}");

    // 바뀌면 알린다
    b.local.request(Request::SetRemote { enabled: Some(false), port: None, lan: None }).await.unwrap();
    let (gone, _) = hosts(&a.local, true).await;
    let gone = gone.iter().find(|h| h.node == "b").unwrap();
    assert_eq!((gone.state, &gone.version), (TailnetHostState::Silent, &hb.version), "꺼져도 마지막으로 본 이름 · 버전은 남는다");
    let told = tokio::time::timeout(Duration::from_secs(5), async {
        while !matches!(events.recv().await, Ok(Event::TailnetHostsChanged)) {}
    });
    assert!(told.await.is_ok(), "목록이 바뀐 것을 알리지 않았다");
}

/// 꺼지기 전에 본 랜카드로 깨운다. 신호가 나갔는지는 `wake.rs` 단위 시험이 본다
#[tokio::test(flavor = "multi_thread")]
async fn wakes_a_computer_seen_before() {
    let (pa, pb) = (free_port(), free_port());
    let a = Computer::start(pa, net(node("a", pa), vec![node("b", pb), node("never", free_port())])).await;
    let b = Computer::start(pb, net(node("b", pb), vec![node("a", pa)])).await;
    let (found, _) = hosts(&a.local, true).await;
    let cards = thuminal_daemon::wake::cards();
    let wakeable = |name: &str, list: &[TailnetHost]| list.iter().find(|h| h.node == name).unwrap().wakeable;
    assert_eq!((wakeable("b", &found), wakeable("never", &found)), (!cards.is_empty(), false));
    assert!(a.local.request(Request::WakeHost { node: "never".into() }).await.is_err(), "본 적이 없으면 깨우지 못한다");

    // 다른 계정 · 다른 웹 페이지는 대신 깨워 달라고 하지 못한다
    let body = serde_json::json!({ "macs": ["02:00:00:00:00:01"] }).to_string();
    assert_eq!(b.post("/api/wake", &[(CLIENT_HEADER, "daemon")], &body).await, 200);
    assert_eq!(b.post("/api/wake", &[("Origin", "https://evil.example")], &body).await, 401);
    assert_eq!(b.post("/api/wake", &[(CLIENT_HEADER, "daemon")], r#"{"macs":["ff:ff:ff:ff:ff:ff"]}"#).await, 400);

    b.local.request(Request::SetRemote { enabled: Some(false), port: None, lan: None }).await.unwrap();
    let (gone, _) = hosts(&a.local, true).await;
    if cards.is_empty() {
        return; // 랜카드가 없는 CI 컴퓨터
    }
    assert!(wakeable("b", &gone), "꺼진 뒤에도 깨울 수 있다");
    match a.local.request(Request::WakeHost { node: "b".into() }).await.unwrap() {
        Response::HostWoken { by } => assert_eq!(by.len(), 1, "같은 컴퓨터라 같은 네트워크다: {by:?}"),
        r => panic!("{r:?}"),
    }
}

/// 부 버전 26 까지의 데몬 흉내: `/api/check` 는 401, 모르는 주소는 웹 화면 파일을 준다
async fn old_daemon() -> u16 {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let check = String::from_utf8_lossy(&buf[..n]).starts_with("GET /api/check");
                let (code, body) = if check { ("401 Unauthorized", "토큰") } else { ("200 OK", "<html></html>") };
                let _ = s.write_all(format!("HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
            });
        }
    });
    port
}
