//! `thuminal file …`: 컴퓨터 · 폰끼리 파일 보내기 · 가져오기 · 목록.
//!
//! 가져오기는 그 컴퓨터 데몬(`--host`)에 "나에게 보내 달라"고 하는 것이라, 그 컴퓨터의 전송 목록에 남는다.

use std::io::{IsTerminal, Write};
use std::path::Path;
use std::time::Duration;

use clap::Subcommand;
use thuminal_client::Client;
use thuminal_protocol::{Request, Response, TRANSFER_PROTOCOL_MINOR, Transfer, TransferAction, TransferPeer, TransferState};

use crate::{human_bytes, remote};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

#[derive(Subcommand)]
pub enum FileCmd {
    /// 파일이나 폴더를 다른 기기로 보낸다. 꺼져 있으면 켜졌을 때 간다
    Send {
        #[arg(required = true)]
        paths: Vec<String>,
        /// 받을 기기의 이름 (`thuminal file peers`)
        #[arg(long)]
        to: String,
        /// 받는 컴퓨터의 폴더 (없으면 다운로드 폴더)
        #[arg(long)]
        folder: Option<String>,
        /// 다 갈 때까지 기다린다
        #[arg(long)]
        wait: bool,
    },
    /// `--host` 컴퓨터의 파일이나 폴더를 이 컴퓨터로 가져온다 (예: thuminal --host mac1 file get ~/Desktop/a.png).
    /// 다 받을 때까지 기다린다
    Get {
        /// 그 컴퓨터의 전체 경로, 또는 '~/' 로 시작하는 경로
        #[arg(required = true)]
        paths: Vec<String>,
        /// 이 컴퓨터에서 둘 폴더 (없으면 다운로드 폴더)
        #[arg(long)]
        folder: Option<String>,
        /// 맡기기만 하고 바로 끝낸다
        #[arg(long)]
        no_wait: bool,
    },
    /// 보낼 수 있는 기기
    Peers {
        #[arg(long)]
        json: bool,
    },
    /// 주고받은 것을 최근 것부터 찍는다
    Ls {
        #[arg(short, default_value_t = 20)]
        n: usize,
        #[arg(long)]
        json: bool,
    },
    /// 그만둔다. 받다 만 것은 지운다
    Cancel { id: String },
    /// 실패했거나 취소한 것을 다시 보낸다
    Retry { id: String },
    /// 끝난 것을 목록에서 지운다. 받은 파일은 그대로 둔다
    Rm { id: String },
}

pub async fn run(c: &Client, cmd: FileCmd) -> Res<()> {
    remote::need_minor(c, TRANSFER_PROTOCOL_MINOR, "file")?;
    match cmd {
        FileCmd::Send { paths, to, folder, wait } => {
            let (_, peers) = list(c).await?;
            let to = pick(&peers, &to)?;
            // `--host` 면 그 컴퓨터의 경로라 여기서 풀지 않는다
            let paths = if remote::host().is_some() { paths } else { paths.iter().map(|p| here(p)).collect::<Res<_>>()? };
            let t = start(c, paths, Some(to.node.clone()), folder).await?;
            if wait { follow(c, t).await } else { started(&t, to) }
        }
        FileCmd::Get { paths, folder, no_wait } => {
            if remote::host().is_none() {
                return Err("어느 컴퓨터에서 가져올지 --host 로 정한다 (예: thuminal --host mac1 file get ~/a.png)".into());
            }
            let folder = folder.map(|f| here(&f)).transpose()?;
            let t = start(c, paths, None, folder).await?;
            if no_wait {
                println!("{} 가져오기를 맡겼다", t.id);
                return Ok(());
            }
            follow(c, t).await
        }
        FileCmd::Peers { json } => {
            let (_, peers) = list(c).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&peers)?);
            }
            for p in peers.iter().filter(|_| !json) {
                let state = if p.outdated { "업데이트 필요" } else if p.online { "켜짐" } else { "꺼짐" };
                println!("{}  {}  {state}", p.name, p.os);
            }
            Ok(())
        }
        FileCmd::Ls { n, json } => {
            let mut all = list(c).await?.0;
            all.truncate(n);
            if json {
                println!("{}", serde_json::to_string_pretty(&all)?);
                return Ok(());
            }
            if all.is_empty() {
                println!("주고받은 것이 없다");
            }
            for t in &all {
                println!("{}", line(t));
            }
            Ok(())
        }
        FileCmd::Cancel { id } => act(c, &id, TransferAction::Cancel, "그만뒀다").await,
        FileCmd::Retry { id } => act(c, &id, TransferAction::Retry, "다시 보낸다").await,
        FileCmd::Rm { id } => act(c, &id, TransferAction::Remove, "목록에서 지웠다").await,
    }
}

fn here(path: &str) -> Res<String> {
    let full = std::path::absolute(Path::new(path))?;
    if !full.exists() {
        return Err(format!("파일이 없다: {path}").into());
    }
    Ok(full.to_string_lossy().into_owned())
}

async fn list(c: &Client) -> Res<(Vec<Transfer>, Vec<TransferPeer>)> {
    match c.request(Request::ListTransfers).await? {
        Response::Transfers { transfers, peers, .. } => Ok((transfers, peers)),
        _ => Err("데몬이 다른 답을 했다".into()),
    }
}

async fn start(c: &Client, paths: Vec<String>, to: Option<String>, folder: Option<String>) -> Res<Transfer> {
    match c.request(Request::SendFiles { paths, to, folder }).await? {
        Response::Transfer { transfer } => Ok(transfer),
        _ => Err("데몬이 다른 답을 했다".into()),
    }
}

fn pick<'a>(peers: &'a [TransferPeer], name: &str) -> Res<&'a TransferPeer> {
    let mut found = peers.iter().filter(|p| p.node == name || p.name.eq_ignore_ascii_case(name));
    match (found.next(), found.next()) {
        (Some(p), None) => Ok(p),
        (Some(_), Some(_)) => Err(format!("이름이 {name} 인 기기가 여럿이다. `thuminal file peers --json` 의 node 로 고른다").into()),
        _ => Err(format!("{name} 기기가 없다. 보낼 수 있는 기기: {}", peers.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ")).into()),
    }
}

fn started(t: &Transfer, to: &TransferPeer) -> Res<()> {
    let when = if to.online { "보내기 시작했다" } else { "맡겼다. 그 기기가 켜지면 간다" };
    println!("{} {} {when} ({})", t.id, to.name, human_bytes(t.size));
    Ok(())
}

/// 번호의 앞부분만 적어도 된다
async fn act(c: &Client, id: &str, action: TransferAction, done: &str) -> Res<()> {
    let all = list(c).await?.0;
    let mut found = all.into_iter().filter(|t| t.id.starts_with(id));
    let (Some(t), None) = (found.next(), found.next()) else { return Err(format!("{id} 로 시작하는 전송을 하나로 정할 수 없다 (`thuminal file ls`)").into()) };
    c.request(Request::ControlTransfer { id: t.id, action }).await?;
    println!("{done}");
    Ok(())
}

/// 끝날 때까지 기다린다. 터미널이면 진행을 한 줄에 덮어 쓴다
async fn follow(c: &Client, mut t: Transfer) -> Res<()> {
    let live = std::io::stderr().is_terminal();
    loop {
        if live {
            eprint!("\r\x1b[K{}", line(&t));
            let _ = std::io::stderr().flush();
        }
        if t.state.ended() {
            if live {
                eprintln!();
            }
            return match t.state {
                TransferState::Done => {
                    println!("{} 다 보냈다 ({})", t.id, human_bytes(t.size));
                    Ok(())
                }
                _ => Err(t.error.unwrap_or_else(|| "취소했다".into()).into()),
            };
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
        t = list(c).await?.0.into_iter().find(|x| x.id == t.id).ok_or("목록에서 지워졌다")?;
    }
}

fn line(t: &Transfer) -> String {
    let first = t.names.first().map_or("", String::as_str);
    let what = if t.tops > 1 { format!("{first} 외 {}개", t.tops - 1) } else { first.to_string() };
    let state = match t.state {
        TransferState::Waiting => "기다림".to_string(),
        TransferState::Moving => format!("{}%", (t.done as u128 * 100).checked_div(t.size.into()).unwrap_or(0)),
        TransferState::Done => "끝남".into(),
        TransferState::Failed => "실패".into(),
        TransferState::Canceled => "취소".into(),
    };
    let why = t.error.as_ref().map(|e| format!("  {e}")).unwrap_or_default();
    format!("{}  {} {}  {}  {state}  {what}{why}", &t.id[..t.id.len().min(8)], if t.outgoing { "→" } else { "←" }, t.peer_name, human_bytes(t.size))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_line() {
        let mut t = Transfer { id: "0123456789abcdef".into(), outgoing: true, peer: "n".into(), peer_name: "mac1".into(), names: vec!["a.png".into()], tops: 3, files: 9, size: 1000, done: 250, state: TransferState::Moving, error: None, folder: None, at: 0, ended_at: 0 };
        assert!(line(&t).starts_with("01234567  → mac1  ") && line(&t).ends_with("  25%  a.png 외 2개"), "{}", line(&t));
        (t.size, t.tops, t.outgoing, t.state, t.error) = (0, 1, false, TransferState::Failed, Some("까닭".into()));
        assert!(line(&t).contains("← mac1") && line(&t).ends_with("실패  a.png  까닭"), "{}", line(&t));
    }
}
