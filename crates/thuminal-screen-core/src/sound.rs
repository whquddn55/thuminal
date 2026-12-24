//! 소리: 데이터그램 모양, 내는 쪽의 조용할 때 쉬기, 보는 쪽의 고르게 펴기.
//!
//! 소리는 20ms 씩 잘라 데이터그램으로 보낸다. 잃어버린 조각은 코덱이 메우고, 늦게 온 조각은 버린다.

use std::collections::VecDeque;

use crate::{AUDIO_RATE, Result};

/// 조각 하나의 길이 (채널마다 표본 수). 20ms
pub const FRAME: usize = AUDIO_RATE as usize / 50;
/// 두 채널
pub const CHANNELS: usize = 2;
const PIECE: usize = FRAME * CHANNELS;
/// 이만큼 쌓이면 틀기 시작한다 (40ms). 작으면 끊기고 크면 화면보다 늦다. 끊길 때마다 한 조각씩 늘린다
const START: usize = PIECE * 2;
const START_MOST: usize = PIECE * 8;
/// 시작할 때보다 이만큼 더 쌓이면 새것만 남긴다 (120ms). 두 컴퓨터의 시계가 조금씩 어긋나 쌓인다
const SPARE: usize = PIECE * 6;
/// 이만큼까지 뒤처진 조각은 늦게 온 것으로 본다. 더 뒤면 보내는 쪽이 번호를 새로 센 것이다
const LATE: i32 = 50;
/// 이만큼까지 잃어버린 것은 코덱이 메운다 (100ms)
const CONCEAL: i32 = 5;
/// 조용한 채로 이만큼 지나면 보내지 않는다 (400ms)
const HUSH: u32 = 20;
const HEADER: usize = 6;

/// 소리 코덱을 만드는 곳
pub trait AudioCodec: Send + Sync {
    fn encoder(&self) -> Result<Box<dyn AudioEncoder>>;
    fn decoder(&self) -> Result<Box<dyn AudioDecoder>>;
}

pub trait AudioEncoder {
    /// [`FRAME`] × 2 표본 한 조각
    fn encode(&mut self, pcm: &[f32]) -> Result<Vec<u8>>;
}

pub trait AudioDecoder: Send {
    /// 한 조각을 `out` 뒤에 붙인다. `None` 이면 잃어버린 조각을 메운다
    fn decode(&mut self, data: Option<&[u8]>, out: &mut Vec<f32>) -> Result<()>;
}

/// 틀 소리를 채워 주는 것 (48kHz, 왼쪽 · 오른쪽 번갈아)
pub type Fill = Box<dyn FnMut(&mut [f32]) + Send>;

/// 이 컴퓨터의 기본 출력 장치로 소리를 내는 어댑터
pub trait AudioOutput: Send + Sync {
    /// 돌려준 것을 버릴 때까지 `fill` 이 주는 소리를 튼다. 바로 돌아오고, 장치가 바뀌거나 사라지면 알아서 다시 연다
    fn play(&self, fill: Fill) -> Box<dyn Send>;
}

/// 소리 데이터그램. 마우스 이동과 첫 바이트로 가른다
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    pub seq: u32,
    pub data: Vec<u8>,
}

impl Packet {
    pub fn encode(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(HEADER + self.data.len());
        // 두 번째 바이트는 코덱이다 (1 = Opus)
        b.extend_from_slice(&[2, 1]);
        b.extend_from_slice(&self.seq.to_be_bytes());
        b.extend_from_slice(&self.data);
        b
    }

    pub fn decode(b: &[u8]) -> Option<Self> {
        (b.len() > HEADER && b[..2] == [2, 1]).then(|| Self { seq: u32::from_be_bytes(b[2..6].try_into().unwrap()), data: b[HEADER..].to_vec() })
    }
}

/// 잡은 소리를 조각으로 자른다. 오래 조용하면 보내지 않아 길을 아낀다
#[derive(Default)]
pub struct Cutter {
    pending: Vec<f32>,
    quiet: u32,
}

impl Cutter {
    pub fn push(&mut self, pcm: &[f32], mut each: impl FnMut(&[f32])) {
        self.pending.extend_from_slice(pcm);
        let whole = self.pending.len() / PIECE * PIECE;
        for piece in self.pending[..whole].chunks(PIECE) {
            self.quiet = if piece.iter().all(|s| s.abs() < 1e-4) { self.quiet.saturating_add(1) } else { 0 };
            if self.quiet <= HUSH {
                each(piece);
            }
        }
        self.pending.drain(..whole);
    }
}

/// 받은 조각을 풀어 고르게 내준다. 받는 쪽은 `push`, 소리 장치는 `pull` 을 부른다
pub struct Jitter {
    decoder: Box<dyn AudioDecoder>,
    next: Option<u32>,
    ready: VecDeque<f32>,
    playing: bool,
    start: usize,
    piece: Vec<f32>,
}

impl Jitter {
    pub fn new(decoder: Box<dyn AudioDecoder>) -> Self {
        Self { decoder, next: None, ready: VecDeque::new(), playing: false, start: START, piece: Vec::new() }
    }

    pub fn push(&mut self, p: &Packet) -> Result<()> {
        let ahead = self.next.map_or(0, |n| p.seq.wrapping_sub(n) as i32);
        if (-LATE..0).contains(&ahead) {
            return Ok(());
        }
        self.piece.clear();
        if (0..=CONCEAL).contains(&ahead) {
            for _ in 0..ahead {
                self.decoder.decode(None, &mut self.piece)?;
            }
        }
        self.decoder.decode(Some(&p.data), &mut self.piece)?;
        self.next = Some(p.seq.wrapping_add(1));
        self.ready.extend(&self.piece);
        if self.ready.len() > self.start + SPARE {
            self.ready.drain(..self.ready.len() - self.start);
        }
        Ok(())
    }

    /// 틀 소리로 `out` 을 채운다. 모자라면 조용히 하고 다시 쌓일 때까지 기다린다
    pub fn pull(&mut self, out: &mut [f32]) {
        if !self.playing && self.ready.len() >= self.start {
            self.playing = true;
        }
        let n = if self.playing { out.len().min(self.ready.len()) } else { 0 };
        for (o, s) in out.iter_mut().zip(self.ready.drain(..n)) {
            *o = s;
        }
        out[n..].fill(0.0);
        if n < out.len() && self.playing {
            self.playing = false;
            self.start = (self.start + PIECE).min(START_MOST);
        }
    }
}

/// 소리 장치의 표본율이 다르면 이어서 바꾼다 (선형 보간)
pub struct Resampler {
    step: f64,
    at: f64,
    last: [f32; CHANNELS],
    now: [f32; CHANNELS],
}

impl Resampler {
    pub fn new(to: u32) -> Self {
        Self { step: AUDIO_RATE as f64 / to as f64, at: 1.0, last: [0.0; CHANNELS], now: [0.0; CHANNELS] }
    }

    /// 다음 표본 한 쌍. `pull` 은 원래 표본율의 다음 한 쌍을 준다
    pub fn next(&mut self, mut pull: impl FnMut() -> [f32; CHANNELS]) -> [f32; CHANNELS] {
        while self.at >= 1.0 {
            self.last = self.now;
            self.now = pull();
            self.at -= 1.0;
        }
        let f = self.at as f32;
        self.at += self.step;
        std::array::from_fn(|c| self.last[c] + (self.now[c] - self.last[c]) * f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 조각의 첫 바이트를 그 값의 소리로 푼다. 메운 조각은 -1
    struct Fake;

    impl AudioDecoder for Fake {
        fn decode(&mut self, data: Option<&[u8]>, out: &mut Vec<f32>) -> Result<()> {
            out.extend(std::iter::repeat_n(data.map_or(-1.0, |d| d[0] as f32), FRAME * CHANNELS));
            Ok(())
        }
    }

    fn p(seq: u32) -> Packet {
        Packet { seq, data: vec![seq as u8] }
    }

    fn pieces(j: &mut Jitter, n: usize) -> Vec<f32> {
        (0..n)
            .map(|_| {
                let mut out = vec![9.0; FRAME * CHANNELS];
                j.pull(&mut out);
                out[0]
            })
            .collect()
    }

    #[test]
    fn packets_round_trip_and_moves_are_not_sound() {
        let x = Packet { seq: 7, data: vec![1, 2, 3] };
        assert_eq!(Packet::decode(&x.encode()), Some(x));
        assert_eq!(Packet::decode(&[1; 21]), None);
        assert_eq!(Packet::decode(&[2, 1, 0, 0, 0, 0]), None);
    }

    #[test]
    fn waits_fills_gaps_and_drops_late_ones() {
        let mut j = Jitter::new(Box::new(Fake));
        j.push(&p(1)).unwrap();
        assert_eq!(pieces(&mut j, 1), [0.0], "쌓이기 전에는 조용하다");
        // 2 를 잃고, 늦게 온 1 은 버린다
        j.push(&p(3)).unwrap();
        j.push(&p(1)).unwrap();
        j.push(&p(4)).unwrap();
        assert_eq!(pieces(&mut j, 5), [1.0, -1.0, 3.0, 4.0, 0.0]);
        // 끊겼으니 이제 세 조각을 기다린다. 한참 쉬었다 오면 메우지 않는다
        j.push(&p(100)).unwrap();
        j.push(&p(101)).unwrap();
        assert_eq!(pieces(&mut j, 1), [0.0]);
        for s in 102..103 {
            j.push(&p(s)).unwrap();
        }
        assert_eq!(pieces(&mut j, 3), [100.0, 101.0, 102.0]);
        // 너무 쌓이면 새것만 남긴다
        for s in 103..130 {
            j.push(&p(s)).unwrap();
        }
        assert!(j.ready.len() <= START_MOST + SPARE);
        // 보내는 쪽이 소리를 껐다 켜면 번호가 처음부터다
        j.push(&p(0)).unwrap();
        assert_eq!(j.next, Some(1));
    }

    #[test]
    fn silence_stops_after_a_while() {
        let mut c = Cutter::default();
        let mut n = 0;
        c.push(&vec![0.5; FRAME * CHANNELS * 3 + 10], |_| n += 1);
        assert_eq!(n, 3);
        c.push(&vec![0.0; FRAME * CHANNELS * 100], |_| n += 1);
        assert!((3 + HUSH..=4 + HUSH).contains(&n), "{n}");
        c.push(&vec![0.5; FRAME * CHANNELS], |_| n += 1);
        assert!(n > 3 + HUSH);
    }

    #[test]
    fn resampler_keeps_pitch() {
        // 48kHz 로 1초에 100번 떠는 톱니를 44.1kHz 로 바꿔도 1초에 100번이다
        let mut i = 0;
        let mut r = Resampler::new(44_100);
        let out: Vec<f32> = (0..44_100)
            .map(|_| {
                r.next(|| {
                    i += 1;
                    let v = (std::f32::consts::TAU * 100.0 * i as f32 / 48_000.0).sin();
                    [v, -v]
                })[0]
            })
            .collect();
        let rises = out.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
        assert!((99..=101).contains(&rises), "{rises}");
        assert!((47_990..=48_010).contains(&i), "{i}");
    }
}
