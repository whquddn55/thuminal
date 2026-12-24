//! 원격 제어 실행 파일.
//!
//! - `host`: 데몬이 띄우는 도우미. 이 컴퓨터 화면을 내고 입력을 넣는다. 데몬이 꺼지면 함께 끝난다.
//!
//! 데몬 · 앱과 다른 프로세스라 여기가 죽어도 터미널은 산다.

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use thuminal_protocol::paths::Paths;
use tracing_subscriber::EnvFilter;

mod adapters;
mod host;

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
    },
    /// 이 컴퓨터에서 보이는 모니터를 찍는다
    Monitors,
}

fn main() {
    let args = Args::parse();
    let filter = EnvFilter::try_from_env("THUMINAL_LOG").unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).with_writer(std::io::stderr).init();
    let done = match args.command {
        Command::Host { home } => host::run(home.map(Paths::new).unwrap_or_else(Paths::default_home)),
        Command::Monitors => monitors(),
    };
    if let Err(e) = done {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

fn monitors() -> Result<(), String> {
    for m in adapters::screen().monitors().map_err(|e| e.to_string())? {
        let main = if m.primary { " · 주 모니터" } else { "" };
        println!("{:08x}  {}  {}×{} ({}, {}) {:.0}Hz{main}", m.id, m.name, m.width, m.height, m.x, m.y, m.refresh);
    }
    Ok(())
}
