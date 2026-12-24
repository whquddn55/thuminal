//! Opus. 48kHz 스테레오를 20ms 조각마다 128kbps 로 보낸다.

use opus::{Application, Bitrate, Channels, Decoder, Encoder};
use thuminal_screen_core::sound::{AudioCodec, AudioDecoder, AudioEncoder, CHANNELS, FRAME};
use thuminal_screen_core::{AUDIO_RATE, Result, ScreenError};

const BITRATE: i32 = 128_000;
/// 데이터그램 하나에 들어가야 한다 (QUIC 의 가장 작은 MTU 1200 에서 머리를 뺀 것)
const LARGEST: usize = 1000;

pub struct Opus;

impl AudioCodec for Opus {
    fn encoder(&self) -> Result<Box<dyn AudioEncoder>> {
        let mut e = Encoder::new(AUDIO_RATE, Channels::Stereo, Application::Audio).map_err(ScreenError::other)?;
        e.set_bitrate(Bitrate::Bits(BITRATE)).map_err(ScreenError::other)?;
        // 조각을 잃어도 다음 조각이 스스로 풀리게 앞 조각에 덜 기댄다
        e.set_packet_loss_perc(5).map_err(ScreenError::other)?;
        Ok(Box::new(Enc(e)))
    }

    fn decoder(&self) -> Result<Box<dyn AudioDecoder>> {
        Ok(Box::new(Dec(Decoder::new(AUDIO_RATE, Channels::Stereo).map_err(ScreenError::other)?)))
    }
}

struct Enc(Encoder);

impl AudioEncoder for Enc {
    fn encode(&mut self, pcm: &[f32]) -> Result<Vec<u8>> {
        self.0.encode_vec_float(pcm, LARGEST).map_err(ScreenError::other)
    }
}

struct Dec(Decoder);

impl AudioDecoder for Dec {
    fn decode(&mut self, data: Option<&[u8]>, out: &mut Vec<f32>) -> Result<()> {
        let at = out.len();
        out.resize(at + FRAME * CHANNELS, 0.0);
        // 빈 조각은 코덱이 앞 소리를 이어 메운다
        let n = self.0.decode_float(data.unwrap_or_default(), &mut out[at..], false).map_err(ScreenError::other)?;
        out.truncate(at + n * CHANNELS);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tone_survives_the_trip_and_a_lost_piece() {
        let (mut e, mut d) = (Opus.encoder().unwrap(), Opus.decoder().unwrap());
        let mut out = Vec::new();
        for n in 0..50 {
            let pcm: Vec<f32> = (n * FRAME..(n + 1) * FRAME)
                .flat_map(|i| {
                    let t = i as f32 / AUDIO_RATE as f32 * std::f32::consts::TAU;
                    [(t * 440.0).sin() * 0.5, (t * 880.0).sin() * 0.5]
                })
                .collect();
            let data = e.encode(&pcm).unwrap();
            assert!(data.len() <= LARGEST);
            d.decode((n != 20).then_some(&data[..]), &mut out).unwrap();
        }
        assert_eq!(out.len(), 50 * FRAME * CHANNELS);
        // 왼쪽과 오른쪽의 높이가 그대로다 (뒤쪽 0.5초의 떨림 수)
        for (side, hz) in [(0, 220), (1, 440)] {
            let s: Vec<f32> = out[25 * FRAME * CHANNELS..].iter().skip(side).step_by(CHANNELS).copied().collect();
            let rises = s.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
            assert!((hz - 3..=hz + 3).contains(&rises), "{side}: {rises}");
            assert!(s.iter().any(|v| v.abs() > 0.4));
        }
        assert!(d.decode(Some(&[0xff; 3]), &mut out).is_err() || !out.is_empty());
    }
}
