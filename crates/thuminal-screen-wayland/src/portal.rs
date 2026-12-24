//! xdg-desktop-portal 의 원격 데스크톱 세션 (`org.freedesktop.portal.RemoteDesktop` · `ScreenCast` · `Inhibit`).
//!
//! 요청마다 답이 `Request` 객체의 `Response` 신호로 온다. 신호를 놓치지 않게 부르기 전에 듣는다.
//! 화면을 고르고 허용하는 창은 데스크톱(GNOME · KDE)이 띄운다. 포털 판 2 부터는 한 번 허용한 것을 표(`restore_token`)로 다시 연다.

use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures_lite::{FutureExt, StreamExt};
use tracing::{debug, info};
use zbus::message::{Flags, Type};
use zbus::zvariant::{DynamicType, ObjectPath, OwnedObjectPath, OwnedValue, Value};
use zbus::{Connection, MatchRule, Message, MessageStream};

const DESKTOP: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const REMOTE: &str = "org.freedesktop.portal.RemoteDesktop";
const CAST: &str = "org.freedesktop.portal.ScreenCast";
const INHIBIT: &str = "org.freedesktop.portal.Inhibit";
const REQUEST: &str = "org.freedesktop.portal.Request";
const SESSION: &str = "org.freedesktop.portal.Session";

/// 답이 신호로 오는 요청 말고 D-Bus 호출 자체가 돌아오는 데 걸리는 시간
const CALL_TIMEOUT: Duration = Duration::from_secs(10);

const KEYBOARD: u32 = 1;
const POINTER: u32 = 2;
const MONITOR: u32 = 1;
/// 포인터를 그림에 굽지 않고 버퍼에 따로 싣는다
const CURSOR_METADATA: u32 = 4;
const CURSOR_HIDDEN: u32 = 1;
/// 허용을 거둘 때까지 기억한다
const PERSIST: u32 = 2;
/// 잠들기 · 화면 보호기 막기
const NO_SUSPEND_OR_IDLE: u32 = 4 | 8;

type Options<'a> = HashMap<&'a str, Value<'a>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// 그 컴퓨터에서 취소를 눌렀다
    Denied,
    /// 허용하기 전에 보는 쪽이 나갔다
    Gone,
    /// 이 데스크톱에는 원격 데스크톱 포털이 없다
    Unsupported,
    Failed(String),
}

impl From<zbus::Error> for Refusal {
    fn from(e: zbus::Error) -> Self {
        match &e {
            zbus::Error::MethodError(name, ..) if ["ServiceUnknown", "UnknownMethod", "UnknownInterface", "UnknownObject"].iter().any(|n| name.ends_with(n)) => Self::Unsupported,
            zbus::Error::InterfaceNotFound => Self::Unsupported,
            _ => Self::Failed(e.to_string()),
        }
    }
}

impl From<zbus::zvariant::Error> for Refusal {
    fn from(e: zbus::zvariant::Error) -> Self {
        Self::Failed(e.to_string())
    }
}

/// 허용받은 모니터 하나. 자리와 크기는 배율을 나눈 값이고, 포인터 자리도 이 값으로 준다
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stream {
    pub node: u32,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// 허용받은 원격 데스크톱 세션. 버리면 닫는다
pub struct Session {
    conn: Connection,
    path: OwnedObjectPath,
    pub streams: Vec<Stream>,
    pub keyboard: bool,
    pub pointer: bool,
    /// 다음에 묻지 않고 다시 여는 표
    pub token: Option<String>,
}

fn token() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    format!("thuminal_{}_{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))
}

async fn connect() -> Result<Connection, Refusal> {
    Ok(zbus::connection::Builder::session()?.method_timeout(CALL_TIMEOUT).build().await?)
}

async fn version(conn: &Connection, interface: &str) -> Result<u32, Refusal> {
    let reply = conn.call_method(Some(DESKTOP), PATH, Some("org.freedesktop.DBus.Properties"), "Get", &(interface, "version")).await;
    let reply = reply.map_err(|e| match Refusal::from(e) {
        // 인터페이스가 없으면 포털은 InvalidArgs 로 답한다
        Refusal::Failed(e) if e.contains("InvalidArgs") || e.contains("No such interface") => Refusal::Unsupported,
        r => r,
    })?;
    Ok(u32::try_from(reply.body().deserialize::<Value>()?)?)
}

/// 포털 요청 하나를 보내고 답을 기다린다. `body` 는 요청 이름(`handle_token`)을 받아 인자를 만든다
async fn ask<B>(conn: &Connection, interface: &str, method: &str, body: impl FnOnce(String) -> B) -> Result<HashMap<String, OwnedValue>, Refusal>
where
    B: zbus::export::serde::Serialize + DynamicType,
{
    let token = token();
    let me = conn.unique_name().map(|n| n.trim_start_matches(':').replace('.', "_")).unwrap_or_default();
    let path = format!("{PATH}/request/{me}/{token}");
    let rule = MatchRule::builder().msg_type(Type::Signal).sender(DESKTOP)?.interface(REQUEST)?.member("Response")?.path(path.as_str())?.build();
    let mut answers = MessageStream::for_match_rule(rule, conn, None).await?;
    // 답을 기다리다 그만두면 떠 있는 창도 닫는다
    let mut open = OpenRequest { conn: conn.clone(), path: Some(path) };
    conn.call_method(Some(DESKTOP), PATH, Some(interface), method, &body(token)).await?;
    let answer = answers.next().await.ok_or_else(|| Refusal::Failed("포털이 답하지 않았어요".into()))??;
    open.path = None;
    let (code, results): (u32, HashMap<String, OwnedValue>) = answer.body().deserialize()?;
    debug!(event = "portal_answer", method, code);
    match code {
        0 => Ok(results),
        1 => Err(Refusal::Denied),
        _ => Err(Refusal::Failed(format!("{method}: 데스크톱이 요청을 끝내지 못했어요"))),
    }
}

struct OpenRequest {
    conn: Connection,
    path: Option<String>,
}

impl Drop for OpenRequest {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            tell(&self.conn, &path, REQUEST, "Close", &());
        }
    }
}

/// 답을 기다리지 않는 호출
fn tell<B: zbus::export::serde::Serialize + DynamicType>(conn: &Connection, path: &str, interface: &str, method: &str, body: &B) {
    let send = async {
        let m = Message::method_call(path, method)?.destination(DESKTOP)?.interface(interface)?.with_flags(Flags::NoReplyExpected)?.build(body)?;
        conn.send(&m).await
    };
    if let Err(e) = async_io::block_on(send) {
        debug!(event = "portal_tell_failed", method, error = %e);
    }
}

fn options<'a>(pairs: impl IntoIterator<Item = (&'a str, Value<'a>)>) -> Options<'a> {
    pairs.into_iter().collect()
}

/// 원격 데스크톱 세션을 연다. 데스크톱이 창을 띄우고 사용자가 답할 때까지 기다린다. `gone` 이 닫히면 그만둔다
pub async fn open(restore: Option<String>, gone: async_channel::Receiver<()>) -> Result<Session, Refusal> {
    let work = async {
        let conn = connect().await?;
        let remote = version(&conn, REMOTE).await?;
        let cast = version(&conn, CAST).await?;
        let mut made = ask(&conn, REMOTE, "CreateSession", |t| (options([("handle_token", t.into()), ("session_handle_token", token().into())]),)).await?;
        // 옛 포털은 경로를 글(s)로 준다
        let path = made.remove("session_handle").ok_or_else(|| Refusal::Failed("포털이 세션을 주지 않았어요".into()))?;
        let path = OwnedObjectPath::try_from(String::try_from(path.try_clone()?).or_else(|_| ObjectPath::try_from(path).map(|p| p.to_string()))?).map_err(|e| Refusal::Failed(e.to_string()))?;
        // 여기서부터 실패하면 Drop 이 세션을 닫는다
        let mut session = Session { conn: conn.clone(), path: path.clone(), streams: Vec::new(), keyboard: false, pointer: false, token: None };

        ask(&conn, REMOTE, "SelectDevices", |t| {
            let mut o = options([("handle_token", t.into()), ("types", (KEYBOARD | POINTER).into())]);
            if remote >= 2 {
                o.insert("persist_mode", PERSIST.into());
                if let Some(r) = restore {
                    o.insert("restore_token", r.into());
                }
            }
            (path.clone(), o)
        })
        .await?;

        let modes = async {
            let reply = conn.call_method(Some(DESKTOP), PATH, Some("org.freedesktop.DBus.Properties"), "Get", &(CAST, "AvailableCursorModes")).await?;
            Ok::<_, Refusal>(u32::try_from(reply.body().deserialize::<Value>()?)?)
        };
        // 판 1 에는 포인터를 고르는 값이 없다
        let modes = if cast >= 2 { modes.await.unwrap_or(0) } else { 0 };
        ask(&conn, CAST, "SelectSources", |t| {
            let mut o = options([("handle_token", t.into()), ("types", MONITOR.into()), ("multiple", true.into())]);
            if modes & CURSOR_METADATA != 0 {
                o.insert("cursor_mode", CURSOR_METADATA.into());
            } else if modes & CURSOR_HIDDEN != 0 {
                o.insert("cursor_mode", CURSOR_HIDDEN.into());
            }
            (path.clone(), o)
        })
        .await?;

        let mut started = ask(&conn, REMOTE, "Start", |t| (path.clone(), "", options([("handle_token", t.into())]))).await?;
        let devices = started.remove("devices").and_then(|v| u32::try_from(v).ok()).unwrap_or(0);
        (session.keyboard, session.pointer) = (devices & KEYBOARD != 0, devices & POINTER != 0);
        session.token = started.remove("restore_token").and_then(|v| String::try_from(v).ok()).filter(|t| !t.is_empty());
        let streams: Vec<(u32, HashMap<String, OwnedValue>)> = match started.remove("streams") {
            Some(v) => v.try_into()?,
            None => Vec::new(),
        };
        session.streams = streams.into_iter().map(|(node, props)| stream(node, &props)).collect();
        // 왼쪽 위부터. 데스크톱이 준 차례는 고른 차례라 열 때마다 다르다
        session.streams.sort_by_key(|s| (s.x, s.y));
        info!(event = "portal_started", monitors = session.streams.len(), devices, lasting = session.token.is_some());
        Ok(session)
    };
    let left = async {
        // 보내는 쪽이 버려지면 끝난다
        let _ = gone.recv().await;
        Err(Refusal::Gone)
    };
    work.or(left).await
}

fn stream(node: u32, props: &HashMap<String, OwnedValue>) -> Stream {
    let pair = |name: &str| props.get(name).and_then(|v| v.try_clone().ok()).and_then(|v| <(i32, i32)>::try_from(v).ok());
    let ((x, y), (width, height)) = (pair("position").unwrap_or((0, 0)), pair("size").unwrap_or((0, 0)));
    Stream { node, x, y, width, height }
}

impl Session {
    /// 화면 스트림을 받을 PipeWire 연결
    pub fn pipewire(&self) -> Result<OwnedFd, Refusal> {
        async_io::block_on(async {
            let reply = self.conn.call_method(Some(DESKTOP), PATH, Some(CAST), "OpenPipeWireRemote", &(&self.path, Options::new())).await?;
            Ok(reply.body().deserialize::<zbus::zvariant::OwnedFd>()?.into())
        })
    }

    /// 데스크톱이 세션을 닫을 때까지 기다린다 (그 컴퓨터에서 공유를 멈췄다). `gone` 이 닫히면 먼저 끝난다
    pub fn closed(&self, gone: async_channel::Receiver<()>) -> impl Future<Output = bool> + Send + 'static {
        let (conn, path) = (self.conn.clone(), self.path.clone());
        async move {
            let wait = async {
                let rule = MatchRule::builder().msg_type(Type::Signal).sender(DESKTOP)?.interface(SESSION)?.member("Closed")?.path(path)?.build();
                zbus::Result::Ok(MessageStream::for_match_rule(rule, &conn, None).await?.next().await.is_some())
            };
            let left = async {
                let _ = gone.recv().await;
                Ok(false)
            };
            wait.or(left).await.unwrap_or(false)
        }
    }

    fn notify<B: zbus::export::serde::Serialize + DynamicType>(&self, method: &str, body: &B) {
        tell(&self.conn, PATH, REMOTE, method, body);
    }

    /// 스트림 안 자리로 포인터를 옮긴다 (배율을 나눈 값)
    pub fn point(&self, node: u32, x: f64, y: f64) {
        self.notify("NotifyPointerMotionAbsolute", &(&self.path, Options::new(), node, x, y));
    }

    /// `button` 은 리눅스 입력 번호 (`BTN_LEFT` …)
    pub fn button(&self, button: i32, down: bool) {
        self.notify("NotifyPointerButton", &(&self.path, Options::new(), button, u32::from(down)));
    }

    /// 휠 칸. 아래 · 오른쪽이 양수다
    pub fn scroll(&self, horizontal: bool, steps: i32) {
        self.notify("NotifyPointerAxisDiscrete", &(&self.path, Options::new(), u32::from(horizontal), steps));
    }

    /// `code` 는 리눅스 입력 번호 (`KEY_A` …)
    pub fn key(&self, code: i32, down: bool) {
        self.notify("NotifyKeyboardKeycode", &(&self.path, Options::new(), code, u32::from(down)));
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        tell(&self.conn, self.path.as_str(), SESSION, "Close", &());
    }
}

/// 들고 있는 동안 화면이 꺼지거나 컴퓨터가 잠들지 않게 한다
pub struct Awake {
    conn: Connection,
    path: String,
}

pub fn keep_awake() -> Option<Awake> {
    let work = async {
        let conn = connect().await?;
        let body = ("", NO_SUSPEND_OR_IDLE, options([("handle_token", token().into()), ("reason", "원격 제어 중이에요".into())]));
        let reply = conn.call_method(Some(DESKTOP), PATH, Some(INHIBIT), "Inhibit", &body).await?;
        Ok::<_, Refusal>(Awake { path: reply.body().deserialize::<OwnedObjectPath>()?.to_string(), conn })
    };
    async_io::block_on(work).inspect_err(|e| debug!(event = "portal_inhibit_failed", error = ?e)).ok()
}

impl Drop for Awake {
    fn drop(&mut self) {
        tell(&self.conn, &self.path, REQUEST, "Close", &());
    }
}
