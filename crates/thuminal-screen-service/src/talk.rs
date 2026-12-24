//! 서비스 파이프의 한 줄 읽고 쓰기 ([`thuminal_protocol::screen_service`]).

use serde::Serialize;
use serde::de::DeserializeOwned;
use thuminal_protocol::screen_service::{Answer, Ask, LONGEST};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub async fn say(to: &mut (impl AsyncWrite + Unpin), what: &impl Serialize) -> Result<(), String> {
    let mut line = serde_json::to_vec(what).map_err(|e| e.to_string())?;
    line.push(b'\n');
    to.write_all(&line).await.map_err(|e| e.to_string())
}

/// 한 줄. 상대가 누구인지 모르므로 길이를 막는다
pub async fn hear<T: DeserializeOwned>(from: &mut (impl AsyncRead + Unpin)) -> Result<T, String> {
    let mut line = Vec::new();
    loop {
        match from.read_u8().await.map_err(|e| e.to_string())? {
            b'\n' => return serde_json::from_slice(&line).map_err(|e| e.to_string()),
            b if line.len() < LONGEST => line.push(b),
            _ => return Err("말이 너무 길다".into()),
        }
    }
}

pub async fn ask(rd: &mut (impl AsyncRead + Unpin), wr: &mut (impl AsyncWrite + Unpin), what: &Ask) -> Result<Answer, String> {
    say(wr, what).await?;
    hear(rd).await
}
