//! 원격 제어 실행 파일.
//!
//! - `host`: 데몬이 띄우는 도우미. 이 컴퓨터 화면을 내고 입력을 넣는다. 데몬이 꺼지면 함께 끝난다.
//! - `clipboard`: 데몬이 띄우는 다른 도우미. 이 컴퓨터의 클립보드를 읽고 쓴다.
//! - `view`: 다른 컴퓨터의 화면을 보는 창. 앱의 [원격 제어] 와 `thuminal --host <이름> screen` 이 띄운다.
//! - `service`(Windows): 잠금 화면까지 보게 하는 SYSTEM 서비스를 깔고 지우고 돌린다.
//! - `virtual`(Linux): 모니터가 없을 때 가상 화면을 만드는 사용자 서비스를 켜고 끄고 돌린다.
//! - `probe`: 이 컴퓨터에서 잡기 · 인코딩 · 풀기가 얼마나 빠른지 재어 글로 찍는다.
//!
//! 데몬 · 앱과 다른 프로세스라 여기가 죽어도 터미널은 산다.

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use thuminal_protocol::ScreenGrant;
use thuminal_protocol::paths::Paths;
use tracing_subscriber::EnvFilter;

mod adapters;
mod clipboard;
mod host;
mod probe;
#[cfg(windows)]
mod service;
mod view;
#[cfg(target_os = "linux")]
mod virtual_screen;

#[derive(Parser)]
#[command(name = "thuminal-screen", version, about = "thuminal 원격 제어. 보통은 데몬과 앱이 알아서 띄운다.")]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// 이 컴퓨터의 화면을 낸다 (데몬이 띄운다)
    Host {
        /// 데이터 폴더
        #[arg(long)]
        home: Option<PathBuf>,
        /// 출력을 이어 쓸 파일. macOS 는 LaunchServices 로 띄워 출력이 데몬에 이어지지 않는다
        #[arg(long)]
        log: Option<PathBuf>,
    },
    /// 이 컴퓨터의 클립보드를 다른 컴퓨터와 나눈다 (데몬이 띄운다)
    Clipboard {
        /// 데이터 폴더
        #[arg(long)]
        home: Option<PathBuf>,
    },
    /// 다른 컴퓨터의 화면을 창으로 본다. 예전 접속 토큰이 있으면 환경 변수 THUMINAL_SCREEN_TOKEN 으로 준다
    View {
        /// 원격 접속 주소 (http://100.80.1.2:6780)
        #[arg(long)]
        base: String,
        /// 창에 보일 이름
        #[arg(long)]
        name: String,
        /// 데이터 폴더. 고른 설정이 여기 남는다
        #[arg(long)]
        home: Option<PathBuf>,
    },
    /// 잠금 화면 · 관리자 승인 창까지 제어하게 하는 서비스
    #[cfg(windows)]
    #[command(subcommand)]
    Service(service::Action),
    /// 모니터가 없을 때 쓸 가상 화면
    #[cfg(target_os = "linux")]
    Virtual {
        action: VirtualAction,
        /// 데이터 폴더
        #[arg(long)]
        home: Option<PathBuf>,
        /// `run` 이 다른 화면이 뜨기를 기다리는 초
        #[arg(long, default_value_t = 20.0)]
        settle: f32,
    },
    /// 이 컴퓨터에서 보이는 모니터를 찍는다
    Monitors,
    /// 화면을 내보내는 데 필요한 OS 권한이 있는지 JSON 으로 찍는다. macOS 는 화면 기록 · 손쉬운 사용(`{"input":false,"screen":true}`),
    /// Windows 는 방화벽(`{"inbound":true}`)이고, 따로 허락받을 것이 없으면 `{}` 다.
    /// macOS 의 권한은 띄운 쪽에 붙으므로 도우미의 것을 보려면 `open -n -g thuminal-screen.app --args permissions --out <파일>` 로 띄운다
    Permissions {
        /// 이 권한이 없으면 묻는 OS 창을 띄운다
        #[arg(long)]
        ask: Option<Grant>,
        /// 찍는 대신 이 파일에 쓴다
        #[arg(long)]
        out: Option<PathBuf>,
        /// 화면 기록 권한이 없으면 실패로 끝난다
        #[arg(long)]
        need_screen: bool,
    },
    /// 화면 잡기 · 코덱 · 소리를 재어 글로 찍는다 (1분 안에 끝난다). 창을 띄우거나 입력을 넣지 않는다
    Probe {
        /// 모니터마다 잡은 첫 화면을 이 폴더에 PNG 로 남긴다. 화면에 뜬 것이 그대로 담긴다
        #[arg(long)]
        save: Option<PathBuf>,
        /// 하나를 재는 초
        #[arg(long, default_value_t = 1.5)]
        seconds: f32,
    },
    /// 그래픽 카드로 인코딩한 것이 제대로 풀리는지 본다. 도우미가 따로 띄운다
    #[cfg(target_os = "linux")]
    #[command(hide = true)]
    CheckEncoder,
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, clap::ValueEnum)]
enum VirtualAction {
    /// 상태를 JSON 으로 찍는다
    Status,
    /// 켠다. 부팅할 때마다 필요하면 만든다
    On,
    Off,
    /// 필요한지 지켜보다가 만든다 (서비스가 돌린다)
    Run,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum Grant {
    Screen,
    Input,
    Inbound,
}

fn main() {
    let args = Args::parse();
    if matches!(args.command, Command::View { .. } | Command::Clipboard { .. }) {
        adapters::own_permissions();
    }
    if let Command::Host { log: Some(log), .. } = &args.command
        && let Err(e) = adapters::log_to(log)
    {
        eprintln!("{e}");
    }
    #[cfg(windows)]
    if let Command::Service(action) = args.command {
        std::process::exit(service::main(action));
    }
    tracing_subscriber::fmt().with_env_filter(log_filter()).with_writer(std::io::stderr).init();
    let done = match args.command {
        // 창은 주 스레드에서 스스로 앱 루프를 돌린다
        Command::View { base, name, home } => {
            let target = view::Target { name, base, token: std::env::var("THUMINAL_SCREEN_TOKEN").unwrap_or_default() };
            view::run(target, home.map(Paths::new).unwrap_or_else(Paths::default_home))
        }
        Command::Permissions { ask, out, need_screen } => permissions(ask, out, need_screen),
        Command::Host { home, .. } => {
            let paths = home.map(Paths::new).unwrap_or_else(Paths::default_home);
            adapters::set_home(paths.home.clone());
            adapters::run(|| host::run(paths))
        }
        Command::Clipboard { home } => adapters::run(|| clipboard::run(home.map(Paths::new).unwrap_or_else(Paths::default_home))),
        #[cfg(target_os = "linux")]
        Command::Virtual { action, home, settle } => virtual_screen(action, home.map(Paths::new).unwrap_or_else(Paths::default_home), settle),
        Command::Monitors => adapters::run(monitors),
        Command::Probe { save, seconds } => adapters::run(move || probe::run(save.as_deref(), std::time::Duration::from_secs_f32(seconds.clamp(0.2, 10.0)))),
        #[cfg(target_os = "linux")]
        Command::CheckEncoder => adapters::check_encoder(),
        #[cfg(windows)]
        Command::Service(_) => unreachable!("위에서 했다"),
    };
    if let Err(e) = done {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

#[cfg(target_os = "linux")]
fn virtual_screen(action: VirtualAction, paths: Paths, settle: f32) -> Result<(), String> {
    let now = match action {
        VirtualAction::Run => return virtual_screen::run(paths, std::time::Duration::from_secs_f32(settle.clamp(0.1, 600.0))),
        VirtualAction::Status => virtual_screen::status(&paths.home),
        VirtualAction::On => virtual_screen::set(&paths.home, true)?,
        VirtualAction::Off => virtual_screen::set(&paths.home, false)?,
    };
    println!("{}", serde_json::to_string(&now).map_err(|e| e.to_string())?);
    Ok(())
}

fn permissions(ask: Option<Grant>, out: Option<PathBuf>, need_screen: bool) -> Result<(), String> {
    let ask = ask.map(|g| match g {
        Grant::Screen => ScreenGrant::Screen,
        Grant::Input => ScreenGrant::Input,
        Grant::Inbound => ScreenGrant::Inbound,
    });
    let access = adapters::permissions(ask);
    let text = serde_json::to_value(access).map_err(|e| e.to_string())?.to_string();
    match out {
        Some(p) => std::fs::write(p, text).map_err(|e| format!("쓰지 못했다: {e}"))?,
        None => println!("{text}"),
    }
    if need_screen && access.screen == Some(false) { Err("화면 기록 권한이 없다".into()) } else { Ok(()) }
}

fn log_filter() -> EnvFilter {
    // pulseaudio 크레이트는 우리가 소리를 끌 때마다 연결이 끊겼다고 오류를 남긴다. 진짜 오류는 어댑터가 적는다
    EnvFilter::try_from_env("THUMINAL_LOG").unwrap_or_else(|_| EnvFilter::new("info,pulseaudio=off"))
}

fn monitors() -> Result<(), String> {
    for m in adapters::screen().monitors().map_err(|e| e.to_string())? {
        let main = if m.primary { " · 주 모니터" } else { "" };
        println!("{:08x}  {}  {}×{} ({}, {}) {:.0}Hz{main}", m.id, m.name, m.width, m.height, m.x, m.y, m.refresh);
    }
    Ok(())
}
