//! `thuminal clip …`: 컴퓨터끼리 함께 쓰는 클립보드 기록 보기 · 다시 복사 · 지우기 · 잠시 멈춤.
//!
//! 기록 번호는 데몬마다 다르다. 다른 컴퓨터에는 `--host` 로 그 컴퓨터의 `clip ls` 에 찍힌 번호를 쓴다.

use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

use clap::Subcommand;
use thuminal_client::Client;
use thuminal_protocol::clipboard::{Clip, ClipKind, ClipLink, ClipState, ClipboardStatus};
use thuminal_protocol::{CLIPBOARD_PROTOCOL_MINOR, Request, Response};

use crate::{human_bytes, remote};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

#[derive(Subcommand)]
pub enum ClipCmd {
    /// 기록을 최근 것부터 찍는다: 번호, 때, 컴퓨터, 내용
    Ls {
        /// 글 · 파일 이름에서 찾을 글
        query: Option<String>,
        #[arg(short, default_value_t = 20)]
        n: u32,
        /// 고정한 것만
        #[arg(long)]
        pinned: bool,
        #[arg(long)]
        json: bool,
    },
    /// 기록 하나의 글 전부(파일이면 이름들)를 표준 출력에 찍는다
    Show { id: u64 },
    /// 다시 복사한다. 함께 쓰는 모든 컴퓨터의 클립보드에 들어간다
    Copy { id: u64 },
    /// 커서 저절로 받지 않은 파일을 받는다. 다 받으면 클립보드에 들어간다
    Fetch {
        id: u64,
        /// 받던 것을 멈춘다
        #[arg(long)]
        stop: bool,
    },
    /// 고정한다 (기간이 지나거나 용량을 넘어도 남는다)
    Pin {
        id: u64,
        /// 고정을 푼다
        #[arg(long)]
        off: bool,
    },
    /// 모든 컴퓨터의 기록에서 지운다
    Rm {
        #[arg(required_unless_present = "all")]
        ids: Vec<u64>,
        /// 고정하지 않은 것 모두
        #[arg(long, conflicts_with = "ids")]
        all: bool,
    },
    /// 이 컴퓨터의 공유를 잠시 멈춘다. 분을 주지 않으면 `clip resume` 할 때까지
    Pause { minutes: Option<u32> },
    /// 멈춘 것을 다시 시작한다
    Resume,
    /// 이 컴퓨터의 공유를 켠다. 아직 정하지 않은 다른 컴퓨터도 함께 켜진다
    On,
    /// 이 컴퓨터의 공유를 끈다
    Off,
    /// 켜져 있는지, 함께 쓰는 컴퓨터, 용량
    Status {
        #[arg(long)]
        json: bool,
    },
}

pub async fn run(c: &Client, cmd: ClipCmd) -> Res<()> {
    remote::need_minor(c, CLIPBOARD_PROTOCOL_MINOR, "clip")?;
    let set = |on, paused, pause_minutes| Request::SetClipboard { on, paused, pause_minutes, limit: None };
    let mut raw = false;
    let request = match cmd {
        ClipCmd::Ls { query, n, pinned, json } => return ls(c, query.unwrap_or_default(), n, pinned, json).await,
        ClipCmd::Show { id } => {
            let Response::Text { text } = c.request(Request::ClipText { id }).await? else { return Err("데몬이 다른 답을 했다".into()) };
            let mut out = std::io::stdout().lock();
            out.write_all(text.as_bytes())?;
            if !text.ends_with('\n') {
                out.write_all(b"\n")?;
            }
            return Ok(());
        }
        ClipCmd::Copy { id } => return act(c, Request::CopyClip { id }, "다시 복사했다").await,
        ClipCmd::Fetch { id, stop } => return act(c, Request::FetchClip { id, stop }, if stop { "받기를 멈췄다" } else { "받기 시작했다. 진행은 `thuminal clip ls` 에 나온다" }).await,
        ClipCmd::Pin { id, off } => return act(c, Request::PinClip { id, pinned: !off }, if off { "고정을 풀었다" } else { "고정했다" }).await,
        ClipCmd::Rm { ids, all } => return act(c, Request::RemoveClips { ids, all }, "모든 컴퓨터의 기록에서 지웠다").await,
        ClipCmd::Pause { minutes } => set(None, Some(true), minutes),
        ClipCmd::Resume => set(None, Some(false), None),
        ClipCmd::On => set(Some(true), None, None),
        ClipCmd::Off => set(Some(false), None, None),
        ClipCmd::Status { json } => {
            raw = json;
            Request::GetClipboard
        }
    };
    let Response::Clipboard { clipboard } = c.request(request).await? else { return Err("데몬이 다른 답을 했다".into()) };
    if raw {
        println!("{}", serde_json::to_string_pretty(&clipboard)?);
    } else {
        print!("{}", status_text(&clipboard, now()));
    }
    Ok(())
}

async fn act(c: &Client, request: Request, done: &str) -> Res<()> {
    c.request(request).await?;
    println!("{done}");
    Ok(())
}

async fn ls(c: &Client, query: String, n: u32, pinned: bool, json: bool) -> Res<()> {
    let Response::Clips { clips, more } = c.request(Request::ListClips { query, pinned, skip: 0, limit: n.max(1) }).await? else { return Err("데몬이 다른 답을 했다".into()) };
    if json {
        println!("{}", serde_json::to_string_pretty(&serde_json::json!({ "clips": clips, "more": more }))?);
        return Ok(());
    }
    if clips.is_empty() {
        println!("기록이 없다");
    }
    for clip in &clips {
        println!("{}", line(clip, now()));
    }
    Ok(())
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn ago(ms: u64) -> String {
    match ms / 60_000 {
        0 => "방금".into(),
        m @ 1..60 => format!("{m}분 전"),
        m @ 60..1440 => format!("{}시간 전", m / 60),
        m => format!("{}일 전", m / 1440),
    }
}

/// 한 줄: 번호 · 때 · 컴퓨터 · 내용. 여러 줄인 글은 첫 줄만
fn line(c: &Clip, now: u64) -> String {
    let mut lines = c.text.lines().filter(|l| !l.trim().is_empty());
    let first: String = lines.next().unwrap_or("").trim().chars().take(80).collect();
    let rest = lines.count();
    let what = match c.kind {
        ClipKind::Text if rest > 0 || c.truncated => format!("{first} …"),
        ClipKind::Text => first,
        ClipKind::Image => format!("[이미지 {}]", human_bytes(c.size)),
        ClipKind::Files if rest > 0 => format!("[파일 {}개 {}] {first} …", c.files, human_bytes(c.size)),
        ClipKind::Files => format!("[파일 {}] {first}", human_bytes(c.size)),
    };
    let state = match (c.state, &c.error) {
        (_, Some(e)) => format!("  ({e})"),
        (ClipState::Here, _) => String::new(),
        (ClipState::Receiving, _) => format!("  (받는 중 {}%)", (c.received * 100).checked_div(c.size).unwrap_or(0)),
        (ClipState::Remote, _) => format!("  (받지 않음. thuminal clip fetch {})", c.id),
    };
    format!("{}  {}  {}  {}{what}{state}", c.id, ago(now.saturating_sub(c.at)), c.device_name, if c.pinned { "[고정] " } else { "" })
}

fn status_text(s: &ClipboardStatus, now: u64) -> String {
    let mut out = match (s.on, s.paused) {
        (Some(true), false) => "클립보드 공유 켜짐".to_string(),
        (Some(true), true) => format!("클립보드 공유 잠시 멈춤 ({})", s.paused_until.map_or("다시 시작할 때까지".into(), |t| format!("{}분 남음", t.saturating_sub(now).div_ceil(60_000)))),
        (Some(false), _) => "클립보드 공유 꺼짐".into(),
        (None, _) => "클립보드 공유 꺼짐 (아직 정하지 않았다. `thuminal clip on` 으로 켠다)".into(),
    };
    if !s.available {
        out += "\n이 컴퓨터는 아직 클립보드를 읽고 쓰지 못한다. 기록만 맞춘다";
    }
    for why in [&s.offline, &s.notice].into_iter().flatten() {
        out += &format!("\n{why}");
    }
    out += &format!("\n기록 {}개  {} / {}  {}일 동안 둔다\n", s.count, human_bytes(s.used), human_bytes(s.limit), s.days);
    for d in &s.devices {
        let state = match (d.link, d.on) {
            (ClipLink::Outdated, _) => "옛 버전",
            (_, Some(false) | None) => "꺼짐",
            _ if d.me => "켜짐",
            (ClipLink::Connected, _) => "연결됨",
            (ClipLink::Offline, _) => "연결 안 됨",
        };
        out += &format!("  {}{}  {state}\n", d.name, if d.me { " (이 컴퓨터)" } else { "" });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_say_what_was_copied() {
        let c = Clip {
            id: 7,
            kind: ClipKind::Text,
            text: "\n  첫 줄\n둘째 줄".into(),
            truncated: false,
            size: 20,
            files: 0,
            device: "d".into(),
            device_name: "작업실".into(),
            mine: false,
            at: 1000,
            pinned: true,
            state: ClipState::Here,
            received: 0,
            error: None,
        };
        assert_eq!(line(&c, 125_000), "7  2분 전  작업실  [고정] 첫 줄 …");
        let big = Clip { kind: ClipKind::Files, text: "영상.mp4".into(), size: 3 << 30, files: 1, pinned: false, state: ClipState::Remote, ..c.clone() };
        assert_eq!(line(&big, 1000), "7  방금  작업실  [파일 3.0G] 영상.mp4  (받지 않음. thuminal clip fetch 7)");
        let coming = Clip { state: ClipState::Receiving, received: 3 << 28, ..big };
        assert!(line(&coming, 1000).ends_with("(받는 중 25%)"));
    }
}
