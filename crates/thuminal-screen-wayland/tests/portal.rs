//! 가짜 포털로 허용 · 거절 · 멈춤 · 다시 열기를 본다. `dbus-daemon` 이 있어야 한다. 그림은 PipeWire 가 있어야 해서 보지 않는다.
#![cfg(target_os = "linux")]

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_lite::StreamExt;
use thuminal_screen_core::{InputSink, MouseButton, ScreenError, ScreenSource, keys};
use thuminal_screen_wayland::{Wayland, owns};
use zbus::message::{Message, Type};
use zbus::zvariant::{ObjectPath, OwnedValue, Value};
use zbus::{Connection, MessageStream};

/// 허용 창에서 사용자가 할 일
#[derive(Clone)]
enum Answer {
    /// 창을 그대로 둔다
    Leave,
    Cancel,
    Share { devices: u32, token: Option<&'static str> },
}

struct Desk {
    version: u32,
    answer: Answer,
    /// 받은 요청. `이름 인자` 한 줄씩
    calls: Vec<String>,
    session: String,
}

#[derive(Clone)]
struct Portal {
    conn: Connection,
    desk: Arc<Mutex<Desk>>,
}

type Options = HashMap<String, OwnedValue>;

impl Portal {
    fn start() -> Self {
        let conn = async_io::block_on(async {
            let conn = Connection::session().await.unwrap();
            conn.request_name("org.freedesktop.portal.Desktop").await.unwrap();
            conn
        });
        let me = Self { conn, desk: Arc::new(Mutex::new(Desk { version: 1, answer: Answer::Leave, calls: Vec::new(), session: String::new() })) };
        let (it, mut calls) = (me.clone(), MessageStream::from(&me.conn));
        std::thread::spawn(move || {
            async_io::block_on(async {
                while let Some(Ok(m)) = calls.next().await {
                    if m.message_type() == Type::MethodCall {
                        it.serve(&m).await.unwrap();
                    }
                }
            })
        });
        me
    }

    fn note(&self, line: String) {
        self.desk.lock().unwrap().calls.push(line);
    }

    async fn serve(&self, m: &Message) -> zbus::Result<()> {
        let head = m.header();
        let member = head.member().unwrap().to_string();
        let body = m.body();
        let version = self.desk.lock().unwrap().version;
        match member.as_str() {
            "Get" => {
                let (_, name): (String, String) = body.deserialize()?;
                self.conn.reply(&head, &Value::from(if name == "version" { version } else { 7 })).await?;
            }
            "CreateSession" => {
                let (o,): (Options,) = body.deserialize()?;
                let path = format!("/org/freedesktop/portal/desktop/session/x/{}", text(&o, "session_handle_token"));
                self.desk.lock().unwrap().session = path.clone();
                self.note(member);
                self.answer(m, &o, 0, HashMap::from([("session_handle", Value::from(path))])).await?;
            }
            "SelectDevices" | "SelectSources" => {
                let (_, o): (ObjectPath, Options) = body.deserialize()?;
                self.note(format!("{member} {}", text(&o, "restore_token")).trim_end().into());
                self.answer(m, &o, 0, HashMap::new()).await?;
            }
            "Start" => {
                let (_, _, o): (ObjectPath, String, Options) = body.deserialize()?;
                self.note(member);
                let answer = self.desk.lock().unwrap().answer.clone();
                match answer {
                    Answer::Leave => self.conn.reply(&head, &request(m, &o)).await?,
                    Answer::Cancel => self.answer(m, &o, 1, HashMap::new()).await?,
                    Answer::Share { devices, token } => {
                        // 고른 차례대로 준다: 오른쪽 모니터가 먼저다
                        let place = |x: i32, w: i32, h: i32| HashMap::from([("position", Value::from((x, 0))), ("size", Value::from((w, h)))]);
                        let streams = vec![(72u32, place(1280, 1000, 500)), (71u32, place(0, 1280, 800))];
                        let mut r = HashMap::from([("devices", Value::from(devices)), ("streams", Value::from(streams))]);
                        if let Some(t) = token {
                            r.insert("restore_token", Value::from(t));
                        }
                        self.answer(m, &o, 0, r).await?;
                    }
                }
            }
            "Inhibit" => self.conn.reply(&head, &ObjectPath::try_from("/org/freedesktop/portal/desktop/request/x/awake")?).await?,
            "Close" => {
                let path = head.path().unwrap().as_str();
                self.note(format!("Close {}", if path.contains("/session/") { "session" } else if path.ends_with("awake") { "awake" } else { "request" }));
            }
            "NotifyPointerMotionAbsolute" => {
                let (_, _, node, x, y): (ObjectPath, Options, u32, f64, f64) = body.deserialize()?;
                self.note(format!("point {node} {x} {y}"));
            }
            "NotifyPointerButton" | "NotifyKeyboardKeycode" => {
                let (_, _, code, down): (ObjectPath, Options, i32, u32) = body.deserialize()?;
                self.note(format!("{} {code} {down}", if member.contains("Key") { "key" } else { "button" }));
            }
            _ => {}
        }
        Ok(())
    }

    /// 요청 경로를 돌려주고, 답은 신호로 보낸다
    async fn answer(&self, m: &Message, o: &Options, code: u32, results: HashMap<&str, Value<'_>>) -> zbus::Result<()> {
        let path = request(m, o);
        self.conn.reply(&m.header(), &path).await?;
        self.conn.emit_signal(None::<&str>, &path, "org.freedesktop.portal.Request", "Response", &(code, results)).await
    }

    fn set(&self, version: u32, answer: Answer) {
        let mut d = self.desk.lock().unwrap();
        (d.version, d.answer) = (version, answer);
        d.calls.clear();
    }

    fn calls(&self) -> Vec<String> {
        self.desk.lock().unwrap().calls.clone()
    }

    fn heard(&self, line: &str) -> bool {
        self.calls().iter().any(|c| c == line)
    }

    /// 데스크톱에서 공유를 멈춘다
    fn stop_sharing(&self) {
        let path = self.desk.lock().unwrap().session.clone();
        async_io::block_on(self.conn.emit_signal(None::<&str>, path, "org.freedesktop.portal.Session", "Closed", &(HashMap::<&str, Value>::new(),))).unwrap();
    }
}

fn text(o: &Options, name: &str) -> String {
    o.get(name).and_then(|v| String::try_from(v.try_clone().unwrap()).ok()).unwrap_or_default()
}

fn request(m: &Message, o: &Options) -> ObjectPath<'static> {
    let sender = m.header().sender().unwrap().trim_start_matches(':').replace('.', "_");
    ObjectPath::try_from(format!("/org/freedesktop/portal/desktop/request/{sender}/{}", text(o, "handle_token"))).unwrap()
}

struct Bus(Child);

impl Bus {
    fn start() -> Option<Self> {
        let mut child = match Command::new("dbus-daemon").args(["--session", "--nofork", "--print-address"]).stdout(Stdio::piped()).spawn() {
            Ok(c) => c,
            Err(_) if std::env::var_os("CI").is_none() => {
                eprintln!("dbus-daemon 이 없어 건너뛴다");
                return None;
            }
            Err(e) => panic!("CI 에는 dbus-daemon 이 있어야 한다: {e}"),
        };
        let mut address = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut address).unwrap();
        // SAFETY: 이 파일의 시험은 하나뿐이고 다른 스레드가 아직 없다
        unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", address.trim()) };
        Some(Self(child))
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[track_caller]
fn wait(what: &str, mut done: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < until, "기다리다 말았다: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn refused(w: &Wayland, part: &str) -> bool {
    matches!(w.monitors(), Err(ScreenError::Unavailable(e)) if e.contains(part))
}

#[test]
fn asks_the_desktop_and_follows_its_answer() {
    let Some(_bus) = Bus::start() else { return };
    let portal = Portal::start();
    let dir = std::env::temp_dir().join(format!("thuminal-portal-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("screen-portal");
    let w = Wayland::new(file.clone());
    let share = |devices, token| Answer::Share { devices, token };

    // 보러 오기 전에는 묻지 않는다. 기다리는 동안은 기다린다고 알리고, 그냥 나가면 창을 거둔다
    assert!(refused(&w, "허용해야"));
    assert!(portal.calls().is_empty());
    let view = w.keep_awake();
    wait("창이 뜬다", || portal.heard("Start"));
    assert!(matches!(w.monitors(), Err(ScreenError::Waiting(_))));
    drop(view);
    wait("창과 세션을 닫는다", || portal.heard("Close request") && portal.heard("Close session") && portal.heard("Close awake"));
    assert!(refused(&w, "허용해야"));

    // 거절하면 까닭을 알리고, 새로 보러 오면 다시 묻는다
    portal.set(1, Answer::Cancel);
    let view = w.keep_awake();
    wait("거절된다", || refused(&w, "허용하지 않았어요"));
    portal.set(1, share(3, None));
    let second = w.keep_awake();
    wait("허용된다", || w.monitors().is_ok());
    drop(view);

    // 왼쪽 모니터부터. 자리는 그 모니터의 스트림 안에서 센다
    let all = w.monitors().unwrap();
    assert_eq!(all.iter().map(|m| (m.x, m.width, m.primary)).collect::<Vec<_>>(), [(0, 1280, true), (1280, 1000, false)]);
    assert!(all.iter().all(|m| owns(m.id)));
    let mut input = w.input();
    input.move_to(all[1].id, 0.5, 1.0).unwrap();
    input.button(MouseButton::Left, true).unwrap();
    input.key(keys::by_code("KeyA").unwrap().hid, true).unwrap();
    wait("입력이 간다", || ["point 72 500 499", "button 272 1", "key 30 1"].iter().all(|l| portal.heard(l)));

    // 표를 주지 않는 옛 포털은 모두 나가도 열어 두어 다시 묻지 않는다
    portal.set(1, share(3, None));
    drop(second);
    let view = w.keep_awake();
    assert!(w.monitors().is_ok());
    assert!(!portal.heard("CreateSession") && !portal.heard("Close session"), "{:?}", portal.calls());

    // 그 컴퓨터에서 멈추면 저절로 다시 묻지 않는다
    portal.stop_sharing();
    wait("멈춘 것을 안다", || refused(&w, "멈췄어요"));
    assert!(!portal.heard("CreateSession"));
    drop(view);

    // 표를 주는 포털은 모두 나가면 닫고, 다음에는 그 표로 묻지 않고 연다
    portal.set(2, share(0, Some("표-1")));
    let view = w.keep_awake();
    wait("허용된다", || w.monitors().is_ok());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "표-1");
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    // 보기만 허용했다. 포인터가 지나가는 것까지 말하지는 않는다
    let id = w.monitors().unwrap()[0].id;
    input.move_to(id, 0.5, 0.5).unwrap();
    assert!(input.button(MouseButton::Left, true).unwrap_err().to_string().contains("보기만"));
    drop(view);
    wait("세션을 닫는다", || portal.heard("Close session"));
    portal.set(2, share(3, Some("표-2")));
    let _view = w.keep_awake();
    wait("다시 열린다", || w.monitors().is_ok());
    assert!(portal.heard("SelectDevices 표-1"), "{:?}", portal.calls());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "표-2");
    std::fs::remove_dir_all(&dir).unwrap();
}
