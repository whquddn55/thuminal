//! `thuminal-screen service`: 잠금 화면 · 관리자 승인 창까지 제어하게 하는 Windows 서비스.
//!
//! 권한을 다루는 것은 [`thuminal_screen_service`] 에 있고, 여기서는 그것을 화면 · 입력 · 소리 어댑터에 잇는다.

use std::fs::File;
use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use clap::Subcommand;
use thuminal_audio_opus::Opus;
use thuminal_client::Client;
use thuminal_protocol::ScreenLock;
use thuminal_screen_core::files::Place;
use thuminal_screen_core::host::{Guard, Host, Parts};
use thuminal_screen_core::net::Identity;
use thuminal_screen_core::{AudioCapture, AudioSource, InputSink, MouseButton, Result, ScreenError, wire};
use thuminal_screen_service::{self as privileged, Child, Seat, Trouble, guard};
use thuminal_screen_windows::{Loopback, WindowsInput};
use tokio::runtime::Handle;
use tracing::{info, warn};

use crate::host::{Admit, serve};
use crate::{adapters, log_filter};

/// 깔린 도우미는 앱을 업데이트해도 옛것으로 남는다. 보는 쪽과의 말이 바뀌면 서비스 버전도 올려 다시 깔게 한다
const _: () = assert!(wire::VERSION == 1 && thuminal_protocol::screen_service::VERSION == 1, "wire::VERSION 을 바꿨으면 screen_service::VERSION 도 올린다");

#[derive(Subcommand)]
pub enum Action {
    /// 깔렸는지와 지금 상태를 JSON 으로 찍는다
    Status,
    /// 관리자 승인을 받아 깔고 상태를 찍는다
    Enable,
    /// 관리자 승인을 받아 지우고 상태를 찍는다
    Disable,
    /// 깐다 (관리자 권한으로 부른다)
    Install,
    /// 깔았던 것과 바꾼 설정을 모두 되돌린다 (관리자 권한으로 부른다)
    Uninstall,
    /// Windows 방화벽이 이 실행 파일과 옆의 데몬으로 들어오는 연결을 받게 한다 (관리자 권한으로 부른다)
    AllowInbound,
    /// 서비스 본체. Windows 가 부른다
    #[command(hide = true)]
    Run,
    /// 이 컴퓨터 앞의 세션에서 도는 도우미. 서비스가 부른다
    #[command(hide = true)]
    Host,
    /// 이 컴퓨터의 소리를 표준 출력으로 낸다. 도우미가 로그인한 사용자의 권한으로 부른다
    #[command(hide = true)]
    Sound,
}

/// 종료 코드를 준다. 까닭은 표준 오류의 마지막 줄에 찍는다
pub fn main(action: Action) -> i32 {
    if let Err(e) = privileged::only_system_libraries() {
        eprintln!("{e}");
        return 1;
    }
    let done = match action {
        Action::Status => show(privileged::status()),
        Action::Enable => show(privileged::enable()),
        Action::Disable => show(privileged::disable()),
        Action::Install => return changed(privileged::install()),
        Action::Uninstall => return changed(privileged::uninstall()),
        Action::AllowInbound => return changed(privileged::allow_inbound()),
        Action::Run => privileged::run(|log| tracing_subscriber::fmt().with_env_filter(log_filter()).with_ansi(false).with_writer(Mutex::new(log)).init()),
        Action::Host => {
            tracing_subscriber::fmt().with_env_filter(log_filter()).with_ansi(false).with_writer(io::stderr).init();
            host()
        }
        Action::Sound => sound(),
    };
    match done {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

type Outcome<T> = std::result::Result<T, String>;

#[tokio::main(flavor = "current_thread")]
async fn show(asked: impl Future<Output = Outcome<ScreenLock>>) -> Outcome<()> {
    println!("{}", serde_json::to_string(&asked.await?).map_err(|e| e.to_string())?);
    Ok(())
}

fn changed(done: std::result::Result<(), Trouble>) -> i32 {
    match done {
        Ok(()) => 0,
        Err(t) => {
            eprintln!("{}", t.detail);
            t.code
        }
    }
}

// ───────────── SYSTEM 도우미 ─────────────

#[tokio::main]
async fn host() -> Outcome<()> {
    let seat = Arc::new(Seat::take()?);
    let (rd, wr) = seat.daemon().await.map_err(|e| format!("데몬에 붙지 못했다: {e}"))?;
    let client = Client::from_stream(rd, wr, "screen").await.map_err(|e| e.to_string())?;
    let on = Handle::current();
    let parts = Parts {
        screen: adapters::screen(),
        input: Arc::new({
            let seat = seat.clone();
            move || Ok(Box::new(Hands { input: WindowsInput::new()?, seat: seat.clone(), on: on.clone() }) as _)
        }),
        codecs: adapters::codecs(),
        audio: Some((Arc::new(UserSound(seat.clone())), Arc::new(Opus))),
        secure_attention: seat.can_send_attention(),
        folders: Arc::new({
            let seat = seat.clone();
            move |place| folder(&seat, place)
        }),
    };
    let guard = Guard {
        vet: Arc::new({
            let seat = seat.clone();
            move |from| {
                let seat = seat.clone();
                Box::pin(async move { seat.vet(from).await })
            }
        }),
        as_user: Arc::new({
            let seat = seat.clone();
            move || Ok(Box::new(seat.become_user()?))
        }),
    };
    let mut identity = Identity::generate().map_err(|e| e.to_string())?;
    // 들일지 본 주소에서만 와야 한다
    identity.roaming = false;
    // 데몬은 사용자 권한이다. 준 것을 모두 다시 본다
    let vet = async |a: &mut Admit| {
        if !guard::is_ticket(&a.ticket) {
            return Err("표의 모양이 이상해요".to_string());
        }
        a.name = guard::plain_name(&a.name);
        seat.vet(a.from).await?;
        seat.may_listen(a.listen)
    };
    info!(event = "screen_host_privileged");
    serve(client, Host::guarded(parts, guard), identity, vet, let_go()).await
}

/// 서비스가 표준 입력을 닫으면 끝낸다
async fn let_go() {
    let (tell, told) = tokio::sync::oneshot::channel::<()>();
    // 런타임의 스레드에서 읽으면 끝날 때 런타임이 이것을 기다린다
    std::thread::spawn(move || {
        let mut rest = [0u8; 64];
        while matches!(io::stdin().read(&mut rest), Ok(n) if n > 0) {}
        drop(tell);
    });
    let _ = told.await;
}

/// 끌어 놓은 파일을 받을, 로그인한 사용자의 폴더
fn folder(seat: &Seat, place: Place) -> Option<std::path::PathBuf> {
    // 받는 스레드는 이미 그 사용자의 권한이라 사용자의 토큰을 얻을 수 없다. 새 스레드는 이 프로세스의 권한으로 시작한다
    std::thread::scope(|s| {
        s.spawn(|| match place {
            Place::Downloads => seat.downloads(),
            Place::Desktop => seat.desktop(),
        })
        .join()
        .ok()
        .flatten()
    })
}

/// 입력. Ctrl+Alt+Del 만 서비스에 부탁한다
struct Hands {
    input: WindowsInput,
    seat: Arc<Seat>,
    on: Handle,
}

impl InputSink for Hands {
    fn move_to(&mut self, monitor: u32, x: f32, y: f32) -> Result<()> {
        self.input.move_to(monitor, x, y)
    }

    fn button(&mut self, button: MouseButton, down: bool) -> Result<()> {
        self.input.button(button, down)
    }

    fn wheel(&mut self, dx: f32, dy: f32) -> Result<()> {
        self.input.wheel(dx, dy)
    }

    fn key(&mut self, hid: u16, down: bool) -> Result<()> {
        self.input.key(hid, down)
    }

    fn text(&mut self, text: &str) -> Result<()> {
        self.input.text(text)
    }

    fn secure_attention(&mut self) -> Result<()> {
        self.on.block_on(self.seat.send_attention()).map_err(|e| {
            warn!(event = "screen_attention_failed", error = e);
            ScreenError::Unavailable("Ctrl+Alt+Del을 보내지 못했어요".into())
        })
    }
}

// ───────────── 소리: 사용자 권한 프로세스가 잡아 넘긴다 ─────────────

/// 한 조각의 한도: 두 채널 1초. 넘으면 이상한 것이다
const LONGEST: usize = 48_000 * 2;
/// 소리 프로세스가 죽으면 이만큼 뒤에 다시 띄운다
const AGAIN: Duration = Duration::from_secs(2);

/// `[개수 u32][f32 …]` 를 이어 찍는다. 조용해도 빈 조각을 보내, 받는 쪽이 사라진 것을 안다
fn sound() -> Outcome<()> {
    let mut capture = Loopback.open().map_err(|e| e.to_string())?;
    let mut out = io::stdout().lock();
    let mut bytes = Vec::new();
    loop {
        let pcm = capture.next(Duration::from_millis(200)).map_err(|e| e.to_string())?.unwrap_or_default();
        for piece in pcm.chunks(LONGEST).chain(pcm.is_empty().then_some(pcm)) {
            bytes.clear();
            bytes.extend((piece.len() as u32).to_le_bytes());
            bytes.extend(piece.iter().flat_map(|s| s.to_le_bytes()));
            out.write_all(&bytes).and_then(|_| out.flush()).map_err(|e| e.to_string())?;
        }
    }
}

struct UserSound(Arc<Seat>);

impl AudioSource for UserSound {
    fn open(&self) -> Result<Box<dyn AudioCapture>> {
        let ear = Ear::start(&self.0).map_err(ScreenError::other)?;
        Ok(Box::new(Listening { seat: self.0.clone(), ear: Some(ear), started: Instant::now(), pcm: Vec::new() }))
    }
}

/// 소리를 잡는 프로세스 하나. 버리면 끝낸다
struct Ear {
    pieces: mpsc::Receiver<Vec<f32>>,
    _child: Child,
}

impl Ear {
    fn start(seat: &Seat) -> Outcome<Self> {
        let (child, out) = seat.as_user(&["service", "sound"])?;
        info!(event = "screen_audio_helper", pid = child.pid);
        let (tx, pieces) = mpsc::sync_channel(32);
        std::thread::Builder::new()
            .name("screen-audio-in".into())
            .spawn(move || {
                let mut out = out;
                while let Ok(p) = piece(&mut out) {
                    if tx.send(p).is_err() {
                        break;
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self { pieces, _child: child })
    }
}

fn piece(from: &mut File) -> io::Result<Vec<f32>> {
    let mut count = [0u8; 4];
    from.read_exact(&mut count)?;
    let count = u32::from_le_bytes(count) as usize;
    // 사용자 권한 프로세스가 보낸 것이라 아무 값이나 올 수 있다
    if count > LONGEST {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0u8; count * 4];
    from.read_exact(&mut bytes)?;
    Ok(bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).map(|s| if s.is_finite() { s.clamp(-1.0, 1.0) } else { 0.0 }).collect())
}

struct Listening {
    seat: Arc<Seat>,
    ear: Option<Ear>,
    started: Instant,
    pcm: Vec<f32>,
}

impl AudioCapture for Listening {
    fn next(&mut self, timeout: Duration) -> Result<Option<&[f32]>> {
        let until = Instant::now() + timeout;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let Some(ear) = &self.ear else {
                if self.started.elapsed() < AGAIN {
                    std::thread::sleep(left);
                    return Ok(None);
                }
                self.started = Instant::now();
                self.ear = Ear::start(&self.seat).inspect_err(|e| warn!(event = "screen_audio_helper_failed", error = e)).ok();
                continue;
            };
            match ear.pieces.recv_timeout(left) {
                Ok(p) if p.is_empty() => {}
                Ok(p) => {
                    self.pcm = p;
                    return Ok(Some(&self.pcm));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => return Ok(None),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    warn!(event = "screen_audio_helper_ended");
                    self.ear = None;
                }
            }
        }
    }
}
