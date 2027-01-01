//! 와이어: 제어 메시지(JSON), 화면 스트림 머리, 데이터그램.
//!
//! 제어 메시지는 `[길이 u32][JSON]` 이다. 모르는 메시지는 [`ToHost::Unknown`] · [`ToViewer::Unknown`] 으로 읽고 넘어가,
//! 서로 다른 버전이 말을 섞어도 끊기지 않는다. 새 필드는 `#[serde(default)]` 로 넣는다.

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::{Codec, Cursor, Monitor, MouseButton, Spot};

/// 원격 제어 와이어 버전. 옛것과 말이 통하지 않게 바뀔 때만 올린다
pub const VERSION: u32 = 1;
/// QUIC ALPN
pub const ALPN: &[u8] = b"thuminal-screen/1";
/// 제어 메시지 하나의 한도
const MAX_CONTROL: usize = 1 << 20;
/// 화면 스트림 하나의 한도 (4K 키 프레임도 넉넉히 든다)
pub const MAX_STREAM: usize = 32 << 20;

/// 보는 쪽 → 내는 쪽
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToHost {
    /// 맨 처음 하나. 표가 맞지 않으면 끊긴다
    Hello {
        version: u32,
        ticket: String,
        /// 풀 수 있는 코덱, 좋아하는 차례
        codecs: Vec<Codec>,
    },
    /// 이 모니터를 보내 달라
    Open {
        monitor: u32,
        /// 보는 쪽 모니터가 1초에 그릴 수 있는 장수. 0 이면 모른다
        #[serde(default)]
        max_fps: u32,
    },
    Close { monitor: u32 },
    /// 프레임을 놓쳐 앞 프레임 없이 풀리는 것이 필요하다
    KeyFrame { monitor: u32 },
    /// 이 번호까지 받아 풀었다. 내는 쪽이 이것으로 길이 막혔는지 본다
    Got { monitor: u32, seq: u64 },
    /// 보낼 수 있는 최대 비트레이트 (0 이면 알아서)
    Quality { max_bitrate: u32 },
    Key { hid: u16, down: bool },
    /// 글자를 그대로 넣는다 (폰 자판). 상대 입력기를 거치지 않는다. [`Can::text`] 일 때만 보낸다
    Text { text: String },
    /// 단추. 자리를 함께 보내 앞선 이동을 잃어버려도 그 자리에서 눌린다
    Button { seq: u64, monitor: u32, x: f32, y: f32, button: MouseButton, down: bool },
    Wheel { dx: f32, dy: f32 },
    /// 눌러 둔 키와 단추를 모두 뗀다 (창이 포커스를 잃었다)
    ReleaseAll,
    Ping { t: u64 },
    /// 모니터 해상도를 이 크기(화소)에 맞춘다. 연결이 끝나면 되돌아간다
    Fit { monitor: u32, width: u32, height: u32 },
    /// 맞춘 해상도를 되돌린다
    Unfit { monitor: u32 },
    /// 소리를 보내거나 멈춘다. 처음에는 보내지 않는다
    Audio { on: bool },
    /// Ctrl+Alt+Del
    SecureAttention,
    /// 가상 모니터를 더한다 (크기는 화소). 아래 넷은 [`Can::monitors`] 일 때만 보내고, 답은 [`ToViewer::MonitorsDone`] · [`ToViewer::MonitorsFailed`] 다
    AddMonitor { width: u32, height: u32, scale: f32 },
    ResizeMonitor { monitor: u32, width: u32, height: u32, scale: f32 },
    RemoveMonitor { monitor: u32 },
    ArrangeMonitors { spots: Vec<Spot> },
    #[serde(other)]
    Unknown,
}

/// 내는 쪽 → 보는 쪽
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToViewer {
    Welcome {
        version: u32,
        /// `linux` · `macos` · `windows`
        os: String,
        monitors: Vec<Monitor>,
        #[serde(default)]
        can: Can,
    },
    /// 모니터를 꽂거나 뺐다
    Monitors { monitors: Vec<Monitor> },
    Opened { monitor: u32, codec: Codec, width: u32, height: u32 },
    /// 이 모니터를 더 보내지 못한다
    Closed { monitor: u32, message: String },
    /// 보일 모니터가 하나도 없는 까닭. `waiting` 이면 그 컴퓨터에서 허용하는 대로 모니터가 온다
    NoMonitors {
        message: String,
        #[serde(default)]
        waiting: bool,
    },
    /// 화면은 나오지만 알려야 할 것 (입력을 넣지 못한다 등)
    Notice { message: String },
    /// 해상도를 맞추지 못했다. 화면은 그대로 온다
    FitFailed { monitor: u32, message: String },
    /// 모니터를 더하거나 지우거나 옮겼다. 바뀐 목록을 먼저 보낸다. `added` 는 새로 더한 모니터
    MonitorsDone {
        #[serde(default)]
        added: Option<u32>,
    },
    MonitorsFailed { message: String },
    /// `t` 는 받은 그대로, `now_us` 는 내는 쪽 시계 (화면 스트림 머리의 `at_us` 와 같은 시계)
    Pong { t: u64, now_us: u64 },
    #[serde(other)]
    Unknown,
}

/// 내는 쪽이 할 수 있는 것. 못 하는 것은 보는 쪽이 단추를 보이지 않는다
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Can {
    /// 해상도 맞추기
    pub fit: bool,
    pub audio: bool,
    pub secure_attention: bool,
    /// 끌어 놓은 파일을 받는다
    pub files: bool,
    /// 글자를 그대로 넣는다 ([`ToHost::Text`])
    pub text: bool,
    /// 가상 모니터를 더하고 모니터를 옮긴다 ([`ToHost::AddMonitor`])
    pub monitors: bool,
}

pub async fn write_message<W: AsyncWrite + Unpin, T: Serialize>(w: &mut W, message: &T) -> std::io::Result<()> {
    let body = serde_json::to_vec(message).map_err(std::io::Error::other)?;
    let mut out = Vec::with_capacity(body.len() + 4);
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(&body);
    w.write_all(&out).await
}

/// 상대가 스트림을 닫았으면 `None`
pub async fn read_message<R: AsyncRead + Unpin, T: for<'de> Deserialize<'de>>(r: &mut R) -> std::io::Result<Option<T>> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_CONTROL {
        return Err(std::io::Error::other("제어 메시지가 너무 크다"));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body).await?;
    serde_json::from_slice(&body).map(Some).map_err(std::io::Error::other)
}

/// 화면 스트림 머리의 크기
pub const HEADER: usize = 32;

/// 단방향 스트림 하나에 든 것의 머리
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Header {
    /// 뒤에 인코딩한 프레임이 온다
    Frame { key: bool, codec: Codec, monitor: u32, seq: u64, at_us: u64, width: u16, height: u16 },
    /// 뒤에 포인터 그림(RGBA)이 온다
    Cursor { seq: u64, width: u16, height: u16, hot_x: u16, hot_y: u16 },
}

impl Header {
    pub fn cursor(seq: u64, c: &Cursor) -> Self {
        Self::Cursor { seq, width: c.width, height: c.height, hot_x: c.hot_x, hot_y: c.hot_y }
    }

    pub fn encode(&self) -> [u8; HEADER] {
        let mut b = [0u8; HEADER];
        match *self {
            Self::Frame { key, codec, monitor, seq, at_us, width, height } => {
                b[0] = 1;
                b[1] = key as u8;
                b[2] = match codec {
                    Codec::H264 => 1,
                    Codec::Hevc => 2,
                };
                b[4..8].copy_from_slice(&monitor.to_be_bytes());
                b[8..16].copy_from_slice(&seq.to_be_bytes());
                b[16..24].copy_from_slice(&at_us.to_be_bytes());
                b[24..26].copy_from_slice(&width.to_be_bytes());
                b[26..28].copy_from_slice(&height.to_be_bytes());
            }
            Self::Cursor { seq, width, height, hot_x, hot_y } => {
                b[0] = 2;
                b[8..16].copy_from_slice(&seq.to_be_bytes());
                b[24..26].copy_from_slice(&width.to_be_bytes());
                b[26..28].copy_from_slice(&height.to_be_bytes());
                b[28..30].copy_from_slice(&hot_x.to_be_bytes());
                b[30..32].copy_from_slice(&hot_y.to_be_bytes());
            }
        }
        b
    }

    /// 모르는 종류면 `None` (새 버전이 보낸 것이라 버린다)
    pub fn decode(b: &[u8; HEADER]) -> Option<Self> {
        let u16_at = |i: usize| u16::from_be_bytes([b[i], b[i + 1]]);
        let u64_at = |i: usize| u64::from_be_bytes(b[i..i + 8].try_into().unwrap());
        match b[0] {
            1 => Some(Self::Frame {
                key: b[1] & 1 == 1,
                codec: match b[2] {
                    1 => Codec::H264,
                    2 => Codec::Hevc,
                    _ => return None,
                },
                monitor: u32::from_be_bytes(b[4..8].try_into().unwrap()),
                seq: u64_at(8),
                at_us: u64_at(16),
                width: u16_at(24),
                height: u16_at(26),
            }),
            2 => Some(Self::Cursor { seq: u64_at(8), width: u16_at(24), height: u16_at(26), hot_x: u16_at(28), hot_y: u16_at(30) }),
            _ => None,
        }
    }
}

/// 마우스 이동 데이터그램. `seq` 는 [`ToHost::Button`] 과 같이 세어, 늦게 온 이동이 단추 자리를 되돌리지 않게 한다
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Move {
    pub seq: u64,
    pub monitor: u32,
    pub x: f32,
    pub y: f32,
}

impl Move {
    pub fn encode(&self) -> [u8; 21] {
        let mut b = [0u8; 21];
        b[0] = 1;
        b[1..9].copy_from_slice(&self.seq.to_be_bytes());
        b[9..13].copy_from_slice(&self.monitor.to_be_bytes());
        b[13..17].copy_from_slice(&self.x.to_be_bytes());
        b[17..21].copy_from_slice(&self.y.to_be_bytes());
        b
    }

    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() < 21 || b[0] != 1 {
            return None;
        }
        let f = |i: usize| f32::from_be_bytes(b[i..i + 4].try_into().unwrap());
        let (x, y) = (f(13), f(17));
        (x.is_finite() && y.is_finite()).then(|| Self {
            seq: u64::from_be_bytes(b[1..9].try_into().unwrap()),
            monitor: u32::from_be_bytes(b[9..13].try_into().unwrap()),
            x,
            y,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_and_moves_round_trip() {
        for h in [
            Header::Frame { key: true, codec: Codec::Hevc, monitor: 7, seq: 1 << 40, at_us: 123_456_789, width: 3840, height: 2160 },
            Header::Cursor { seq: 3, width: 24, height: 32, hot_x: 1, hot_y: 2 },
        ] {
            assert_eq!(Header::decode(&h.encode()), Some(h));
        }
        assert_eq!(Header::decode(&[9; HEADER]), None);
        let m = Move { seq: 5, monitor: 2, x: 0.25, y: 1.0 };
        assert_eq!(Move::decode(&m.encode()), Some(m));
        assert_eq!(Move::decode(&Move { x: f32::NAN, ..m }.encode()), None);
        assert_eq!(Move::decode(&[1, 2, 3]), None);
    }

    #[tokio::test]
    async fn unknown_messages_are_skipped_not_fatal() {
        let mut buf = Vec::new();
        write_message(&mut buf, &serde_json::json!({"type": "from_the_future", "x": 1})).await.unwrap();
        write_message(&mut buf, &ToHost::Ping { t: 9 }).await.unwrap();
        let mut r = &buf[..];
        assert_eq!(read_message::<_, ToHost>(&mut r).await.unwrap(), Some(ToHost::Unknown));
        assert_eq!(read_message::<_, ToHost>(&mut r).await.unwrap(), Some(ToHost::Ping { t: 9 }));
        assert_eq!(read_message::<_, ToHost>(&mut r).await.unwrap(), None);
    }
}
