//! 원격 제어의 뼈대.
//!
//! 화면을 내는 쪽([`host`])과 보는 쪽([`viewer`])은 OS 를 모른다. 화면 잡기 · 입력 · 코덱은 여기 trait 으로만 부르고,
//! 어댑터는 실행 파일(`thuminal-screen`)이 고른다.
//!
//! 연결은 QUIC 하나다 ([`net`]). 그 안에서 길을 넷으로 나눈다 ([`wire`]):
//! - 제어 스트림(양방향 하나): 모니터 목록, 열기 · 닫기, 키와 단추. 순서가 지켜진다.
//! - 화면 스트림(프레임마다 단방향 하나): 한 프레임이 늦어도 다음 프레임을 막지 않는다.
//! - 파일 스트림(놓을 때마다 양방향 하나): 끌어 놓은 파일. 키보다 뒤로 미룬다 ([`files`]).
//! - 데이터그램: 마우스 이동과 소리([`sound`]). 잃어버려도 다음 것이 덮는다.

pub mod convert;
pub mod files;
pub mod host;
pub mod keys;
pub mod nap;
pub mod net;
pub mod rate;
pub mod sound;
pub mod typing;
pub mod viewer;
pub mod wire;

use std::time::Duration;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ScreenError {
    /// 이 컴퓨터에서 쓸 수 없다 (화면이 없다, 권한이 없다). 글은 보는 쪽 화면에 그대로 뜬다
    #[error("{0}")]
    Unavailable(String),
    /// 지금은 안 되지만 그 컴퓨터에서 허용하면 저절로 된다. 글은 [`Self::Unavailable`] 처럼 쓴다
    #[error("{0}")]
    Waiting(String),
    #[error("{0}")]
    Other(String),
}

impl ScreenError {
    pub fn other(e: impl std::fmt::Display) -> Self {
        Self::Other(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, ScreenError>;

/// 모니터 하나. 자리와 크기는 그 화면의 실제 픽셀이다
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Monitor {
    /// 이 컴퓨터 안에서 모니터를 가리키는 번호. 꽂고 빼도 같은 모니터면 같다
    pub id: u32,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    #[serde(default = "one")]
    pub scale: f32,
    /// 주사율(Hz). 모르면 0
    #[serde(default)]
    pub refresh: f32,
    #[serde(default)]
    pub primary: bool,
    /// 원격 제어로 더한 가상 모니터다 ([`ExtraMonitors`]). 크기를 마음대로 바꾸고 지울 수 있다
    #[serde(default, rename = "virtual", skip_serializing_if = "std::ops::Not::not")]
    pub extra: bool,
}

/// 모니터의 왼쪽 위가 갈 자리. [`Monitor`] 의 `x` · `y` 와 같은 단위다
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spot {
    pub monitor: u32,
    pub x: i32,
    pub y: i32,
}

fn one() -> f32 {
    1.0
}

/// 잡은 화면 한 장 (BGRA, 위에서 아래로). 어댑터의 버퍼를 빌려 쓴다
#[derive(Debug, Clone, Copy)]
pub struct Picture<'a> {
    pub width: u32,
    pub height: u32,
    /// 한 줄의 바이트 수
    pub stride: usize,
    /// 그림이 GPU 에만 있으면 비어 있다. 그때는 [`Picture::pixels`] 로 내려받는다
    pub data: &'a [u8],
    pub surface: Option<&'a dyn Surface>,
}

/// GPU 에 있는 그림. 같은 OS 크레이트의 하드웨어 인코더는 [`Surface::any`] 로 알아보고 내려받지 않고 쓴다
pub trait Surface: std::fmt::Debug {
    fn any(&self) -> &dyn std::any::Any;
    /// BGRA 로 내려받는다. 한 줄의 바이트 수를 돌려준다
    fn read(&self, out: &mut Vec<u8>) -> Result<usize>;
}

impl<'a> Picture<'a> {
    pub fn new(width: u32, height: u32, stride: usize, data: &'a [u8]) -> Self {
        Self { width, height, stride, data, surface: None }
    }

    pub fn on_gpu(width: u32, height: u32, surface: &'a dyn Surface) -> Self {
        Self { width, height, stride: 0, data: &[], surface: Some(surface) }
    }

    /// CPU 에서 읽을 수 있는 그림. GPU 에 있으면 `buffer` 에 내려받는다
    pub fn pixels<'b>(&self, buffer: &'b mut Vec<u8>) -> Result<Picture<'b>>
    where
        'a: 'b,
    {
        match self.surface {
            Some(surface) if self.data.is_empty() => {
                let stride = surface.read(buffer)?;
                Ok(Picture::new(self.width, self.height, stride, buffer))
            }
            _ => Ok(*self),
        }
    }
}

/// 마우스 포인터 그림 (RGBA, 알파를 곱하지 않은 값). 화면 그림에는 포인터를 그리지 않고 따로 보내, 보는 쪽이 제 포인터로 그린다
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Cursor {
    pub width: u16,
    pub height: u16,
    pub hot_x: u16,
    pub hot_y: u16,
    /// 비었으면 포인터를 숨긴 것이다
    pub rgba: Vec<u8>,
}

/// 화면을 잡는 어댑터
pub trait ScreenSource: Send + Sync {
    /// 지금 꽂힌 모니터들
    fn monitors(&self) -> Result<Vec<Monitor>>;
    /// 모니터 하나를 잡기 시작한다. 잡는 스레드에서 부른다
    fn open(&self, monitor: u32) -> Result<Box<dyn Capture>>;
    /// 꺼진 화면을 켜고, 돌려준 것을 들고 있는 동안 화면이 꺼지거나 컴퓨터가 잠들지 않게 한다. 버리면 되돌린다
    fn keep_awake(&self) -> Box<dyn Send> {
        Box::new(())
    }
    /// 모니터 해상도를 보는 창 크기(화소)에 가장 가깝게 바꾼다. 돌려준 것을 버리면 되돌린다.
    /// 되돌리기 전에 도우미가 죽어도 다음에 되돌릴 수 있으면 더 좋다
    fn fit(&self, _monitor: u32, _width: u32, _height: u32) -> Result<Box<dyn Send>> {
        Err(ScreenError::Unavailable("이 컴퓨터에서는 해상도를 바꿀 수 없어요".into()))
    }
    /// [`ScreenSource::fit`] 이 된다. 안 되면 보는 쪽에 단추를 보이지 않는다
    fn can_fit(&self) -> bool {
        false
    }
    /// 이 화면에 짝인 [`InputSink`] 가 글자를 그대로 넣을 수 있다 ([`InputSink::text`]). 안 되면 보는 쪽이 키로 풀어 보낸다
    fn takes_text(&self) -> bool {
        false
    }
    /// 가상 모니터를 더하고 모니터 배치를 바꿀 수 있으면 그것. 안 되면 보는 쪽에 단추를 보이지 않는다
    fn extra(&self) -> Option<&dyn ExtraMonitors> {
        None
    }
}

/// 꽂지 않은 모니터를 만들어 더하는 것. 더한 모니터는 연결이 끊겨도 남고, 지우거나 도우미가 끝나면 없어진다.
/// 바꾸는 데 몇 초 걸리기도 한다. 그동안 [`ScreenSource::monitors`] 는 기다렸다가 다 바뀐 목록을 준다
pub trait ExtraMonitors: Send + Sync {
    /// 이 크기(화소)와 배율의 모니터를 맨 오른쪽에 더하고 그 번호를 준다
    fn add(&self, width: u32, height: u32, scale: f32) -> Result<u32>;
    fn resize(&self, monitor: u32, width: u32, height: u32, scale: f32) -> Result<()>;
    /// 더한 모니터를 지운다. `None` 이면 모두
    fn remove(&self, monitor: Option<u32>) -> Result<()>;
    /// 모니터들을 옮긴다. 진짜 모니터도 된다. 주 모니터는 그대로 주 모니터다
    fn arrange(&self, spots: &[Spot]) -> Result<()>;
    /// 더해 둔 수. 기다리지 않는다
    fn count(&self) -> usize;
}

/// 고를 수 있는 해상도 가운데 `want` 크기의 화면에 가장 잘 맞는 것 ([`ScreenSource::fit`]).
/// 위아래나 옆에 남는 띠가 적은 것을 크기가 비슷한 것보다 먼저 본다
pub fn closest_mode(modes: impl IntoIterator<Item = (u32, u32)>, want: (u32, u32)) -> Option<(u32, u32)> {
    let shape = |(w, h): (u32, u32)| f64::from(w) / f64::from(h.max(1));
    let area = |(w, h): (u32, u32)| f64::from(w) * f64::from(h);
    let cost = |m: (u32, u32)| {
        let (a, b) = (shape(m), shape(want));
        let wasted = 1.0 - a.min(b) / a.max(b);
        wasted * 8.0 + (area(m) / area(want)).log2().abs()
    };
    modes.into_iter().filter(|m| m.0 > 0 && m.1 > 0).min_by(|a, b| cost(*a).total_cmp(&cost(*b)))
}

/// 모니터 하나를 잡고 있는 것. 한 스레드에서만 쓴다
pub trait Capture {
    /// 화면이 바뀔 때까지 `timeout` 만큼 기다렸다가 준다. 바뀌지 않았으면 `None`
    fn next(&mut self, timeout: Duration) -> Result<Option<Picture<'_>>>;
    /// 마지막으로 준 그림을 다시 준다 (바뀌지 않은 화면을 또렷하게 다시 보내거나 키 프레임을 만들 때)
    fn last(&mut self) -> Option<Picture<'_>>;
    /// 포인터 모양이 바뀌었으면 준다
    fn cursor(&mut self) -> Option<Cursor>;
    /// 어떤 길로 잡고 있나 (진단용)
    fn name(&self) -> String {
        "기본".into()
    }
}

/// 입력을 넣는 어댑터. 한 스레드에서만 쓴다
pub trait InputSink: Send {
    /// 모니터 안 자리(0~1)로 포인터를 옮긴다
    fn move_to(&mut self, monitor: u32, x: f32, y: f32) -> Result<()>;
    fn button(&mut self, button: MouseButton, down: bool) -> Result<()>;
    /// 휠. 한 칸이 1.0 이고 아래 · 오른쪽이 양수다
    fn wheel(&mut self, dx: f32, dy: f32) -> Result<()>;
    /// 물리 키 (USB HID 키보드 사용 번호, [`keys`])
    fn key(&mut self, hid: u16, down: bool) -> Result<()>;
    /// 글자를 그대로 넣는다. 자판 배열과 입력기의 한/영 상태에 매이지 않는다
    fn text(&mut self, _text: &str) -> Result<()> {
        Err(ScreenError::Unavailable("이 컴퓨터에는 글자를 바로 넣을 수 없어요".into()))
    }
    /// Ctrl+Alt+Del (Windows 는 키를 넣는 것으로는 안 되고 서비스가 따로 부른다)
    fn secure_attention(&mut self) -> Result<()> {
        Err(ScreenError::Unavailable("이 컴퓨터에는 Ctrl+Alt+Del을 보낼 수 없어요".into()))
    }
}

/// 소리의 표본율. 두 채널을 번갈아 담은 `f32` 로 주고받는다
pub const AUDIO_RATE: u32 = 48_000;

/// 이 컴퓨터에서 나는 소리를 잡는 어댑터
pub trait AudioSource: Send + Sync {
    /// 지금 쓰는 출력 장치의 소리를 잡기 시작한다. 잡는 스레드에서 부른다
    fn open(&self) -> Result<Box<dyn AudioCapture>>;
}

pub trait AudioCapture {
    /// 소리가 날 때까지 `timeout` 만큼 기다렸다가 준다 (48kHz, 왼쪽 · 오른쪽 번갈아). 출력 장치가 바뀌면 알아서 따라간다
    fn next(&mut self, timeout: Duration) -> Result<Option<&[f32]>>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    Back,
    Forward,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Codec {
    H264,
    Hevc,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EncoderConfig {
    pub width: u32,
    pub height: u32,
    pub fps: f32,
    pub bitrate: u32,
}

/// 인코딩한 프레임 하나 (Annex B)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    pub key: bool,
    pub data: Vec<u8>,
}

pub trait VideoEncoder {
    /// 한 장을 인코딩한다. `key` 면 앞 프레임 없이 풀리는 프레임으로 만든다. 인코더가 건너뛰면 `None`
    fn encode(&mut self, picture: &Picture<'_>, key: bool) -> Result<Option<Packet>>;
    fn set_bitrate(&mut self, bitrate: u32) -> Result<()>;
    /// 어떤 인코더인가 (진단용)
    fn name(&self) -> String {
        "소프트웨어".into()
    }
    /// 그래픽 카드로 만들어 초당 60장 넘게도 거뜬하다
    fn fast(&self) -> bool {
        false
    }
}

/// 푼 프레임 (I420, BT.709 · 좁은 범위)
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Decoded {
    pub width: u32,
    pub height: u32,
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
}

pub trait VideoDecoder: Send {
    fn decode(&mut self, data: &[u8]) -> Result<Option<Decoded>>;
    /// 어떤 디코더인가 (진단용)
    fn name(&self) -> String {
        "소프트웨어".into()
    }
}

/// 코덱을 만드는 곳. 하드웨어를 먼저 써 보고 안 되면 소프트웨어로 만드는 일은 어댑터가 한다
pub trait Codecs: Send + Sync {
    /// 풀 수 있는 코덱, 좋아하는 차례
    fn decodes(&self) -> Vec<Codec>;
    /// 상대가 풀 수 있는 것 가운데 하나로 인코더를 만든다
    fn encoder(&self, accepts: &[Codec], config: EncoderConfig) -> Result<(Codec, Box<dyn VideoEncoder>)>;
    fn decoder(&self, codec: Codec) -> Result<Box<dyn VideoDecoder>>;
    /// [`Codecs::encoder`] 와 같고, 인코딩할 첫 그림을 함께 준다. GPU 가 여럿인 컴퓨터에서 그림이 있는 GPU 의 인코더를 고를 수 있다
    fn encoder_for(&self, _picture: &Picture<'_>, accepts: &[Codec], config: EncoderConfig) -> Result<(Codec, Box<dyn VideoEncoder>)> {
        self.encoder(accepts, config)
    }
    /// CPU 그림을 하드웨어 인코더가 바로 쓰는 GPU 그림으로 올린다. 잡은 화면처럼 인코딩해 재 보는 진단에만 쓴다
    fn upload(&self, _picture: &Picture<'_>) -> Option<Box<dyn Surface>> {
        None
    }
    /// 이 컴퓨터에 있는 코덱들을 한 줄에 하나씩 (진단용)
    fn list(&self) -> Vec<String> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::closest_mode;

    #[test]
    fn picks_the_mode_that_fills_the_viewer() {
        let modes = [(3840, 2160), (2560, 1440), (1920, 1200), (1920, 1080), (1600, 1200), (1280, 1024), (1280, 720)];
        let pick = |w, h| closest_mode(modes, (w, h));
        assert_eq!(pick(2560, 1440), Some((2560, 1440)));
        // 크기가 비슷한 것보다 모양이 같은 것
        assert_eq!(pick(2048, 1152), Some((1920, 1080)));
        // 맥 노트북(노치 아래 자리)은 16:10 이 가장 가깝다
        assert_eq!(pick(3024, 1890), Some((1920, 1200)));
        assert_eq!(pick(1024, 768), Some((1280, 1024)));
        assert_eq!(closest_mode([], (1, 1)), None);
        assert_eq!(closest_mode([(0, 0)], (1920, 1080)), None);
    }
}
