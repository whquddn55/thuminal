//! OpenH264 (BSD-2-Clause) 소프트웨어 코덱. 하드웨어 코덱이 없는 컴퓨터가 쓴다.

use openh264::OpenH264API;
use openh264::encoder::{self, BitRate, Complexity, Encoder, FrameRate, FrameType, IntraFramePeriod, RateControlMode, UsageType, VuiConfig};
use openh264::formats::YUVSource;
use openh264_sys2::{ENCODER_OPTION_BITRATE, ENCODER_OPTION_SVC_ENCODE_PARAM_EXT, SBitrateInfo, SEncParamExt, SM_FIXEDSLCNUM_SLICE, SPATIAL_LAYER_ALL};
use thuminal_screen_core::convert::bgra_to_i420;
use thuminal_screen_core::{Codec, Codecs, Decoded, EncoderConfig, Packet, Picture, Result, ScreenError, VideoDecoder, VideoEncoder};

const NAME: &str = "OpenH264 (CPU)";

/// OpenH264 만 쓰는 코덱 묶음
pub struct OpenH264;

impl Codecs for OpenH264 {
    fn decodes(&self) -> Vec<Codec> {
        vec![Codec::H264]
    }

    fn encoder(&self, accepts: &[Codec], config: EncoderConfig) -> Result<(Codec, Box<dyn VideoEncoder>)> {
        if !accepts.contains(&Codec::H264) {
            return Err(ScreenError::Unavailable("두 컴퓨터가 함께 쓸 수 있는 코덱이 없어요".into()));
        }
        Ok((Codec::H264, Box::new(SoftEncoder::new(config)?)))
    }

    fn decoder(&self, codec: Codec) -> Result<Box<dyn VideoDecoder>> {
        match codec {
            Codec::H264 => Ok(Box::new(SoftDecoder(openh264::decoder::Decoder::new().map_err(ScreenError::other)?))),
            Codec::Hevc => Err(ScreenError::Unavailable("HEVC 를 풀 수 없어요".into())),
        }
    }

    fn list(&self) -> Vec<String> {
        vec![format!("H.264 인코더 · 디코더: {NAME}")]
    }
}

struct SoftEncoder {
    inner: Encoder,
    yuv: Yuv,
    /// GPU 에 있는 그림을 내려받는 곳
    pixels: Vec<u8>,
}

impl SoftEncoder {
    fn new(c: EncoderConfig) -> Result<Self> {
        let threads = std::thread::available_parallelism().map_or(2, |n| (n.get() / 2).clamp(1, 4)) as u16;
        let config = encoder::EncoderConfig::new()
            .bitrate(BitRate::from_bps(c.bitrate))
            .max_frame_rate(FrameRate::from_hz(c.fps))
            .usage_type(UsageType::ScreenContentRealTime)
            .rate_control_mode(RateControlMode::Bitrate)
            // 끄면 비트레이트가 지켜지지 않는다. 건너뛴 장은 host 가 조금 뒤에 다시 보낸다
            .skip_frames(true)
            // 화면용(ScreenContent)에서는 되지 않는 것들
            .adaptive_quantization(false)
            .background_detection(false)
            .complexity(Complexity::Low)
            // 키 프레임은 달라고 할 때만 만든다
            .intra_frame_period(IntraFramePeriod::from_num_frames(0))
            .num_threads(threads)
            .vui(VuiConfig::bt709());
        let inner = Encoder::with_api_config(OpenH264API::from_source(), config).map_err(ScreenError::other)?;
        let mut me = Self { inner, yuv: Yuv(Decoded::default()), pixels: Vec::new() };
        if threads > 1 {
            me.slice(c, threads)?;
        }
        Ok(me)
    }

    /// 화면을 스레드 수만큼 조각으로 나눈다. OpenH264 는 조각이 하나면 스레드도 하나만 쓴다.
    /// 크레이트에 이 설정이 없어, 빈 화면 한 장으로 인코더를 준비시킨 뒤 설정을 읽어 조각만 바꿔 되돌려 준다.
    /// 인코더가 다시 준비되므로 다음 장(진짜 첫 장)은 키 프레임이다
    fn slice(&mut self, c: EncoderConfig, threads: u16) -> Result<()> {
        let (w, h) = ((c.width & !1) as usize, (c.height & !1) as usize);
        self.yuv = Yuv(Decoded { width: w as u32, height: h as u32, y: vec![16; w * h], u: vec![128; w * h / 4], v: vec![128; w * h / 4] });
        self.inner.encode(&self.yuv).map_err(ScreenError::other)?;
        let mut p = SEncParamExt::default();
        // SAFETY: 초기화한 인코더에 이 옵션이 읽고 쓰는 SEncParamExt 하나를 넘긴다
        unsafe {
            let api = self.inner.raw_api();
            if api.get_option(ENCODER_OPTION_SVC_ENCODE_PARAM_EXT, (&raw mut p).cast()) != 0 {
                return Ok(());
            }
            // 처음 준비할 때 조각이 하나라 스레드 수도 1 로 줄어 있다
            p.iMultipleThreadIdc = threads;
            let s = &mut p.sSpatialLayers[0].sSliceArgument;
            s.uiSliceMode = SM_FIXEDSLCNUM_SLICE;
            s.uiSliceNum = threads as u32;
            api.set_option(ENCODER_OPTION_SVC_ENCODE_PARAM_EXT, (&raw mut p).cast());
        }
        Ok(())
    }
}

impl VideoEncoder for SoftEncoder {
    fn encode(&mut self, picture: &Picture<'_>, key: bool) -> Result<Option<Packet>> {
        bgra_to_i420(&picture.pixels(&mut self.pixels)?, &mut self.yuv.0);
        if key {
            self.inner.force_intra_frame();
        }
        let out = self.inner.encode(&self.yuv).map_err(ScreenError::other)?;
        let key = match out.frame_type() {
            FrameType::IDR => true,
            FrameType::Skip | FrameType::Invalid => return Ok(None),
            _ => false,
        };
        let data = out.to_vec();
        Ok((!data.is_empty()).then_some(Packet { key, data }))
    }

    fn set_bitrate(&mut self, bitrate: u32) -> Result<()> {
        let mut info = SBitrateInfo { iLayer: SPATIAL_LAYER_ALL, iBitrate: bitrate as i32 };
        // SAFETY: 인코더가 살아 있고, 이 옵션은 SBitrateInfo 하나를 읽기만 한다. 첫 프레임 앞에서는 아직 초기화 전이라
        // 오류를 돌려주는데, 그때는 설정에 넣은 비트레이트로 시작하므로 무시한다
        unsafe { self.inner.raw_api().set_option(ENCODER_OPTION_BITRATE, (&raw mut info).cast()) };
        Ok(())
    }

    fn name(&self) -> String {
        NAME.into()
    }
}

struct Yuv(Decoded);

impl YUVSource for Yuv {
    fn dimensions(&self) -> (usize, usize) {
        (self.0.width as usize, self.0.height as usize)
    }

    fn strides(&self) -> (usize, usize, usize) {
        let w = self.0.width as usize;
        (w, w / 2, w / 2)
    }

    fn y(&self) -> &[u8] {
        &self.0.y
    }

    fn u(&self) -> &[u8] {
        &self.0.u
    }

    fn v(&self) -> &[u8] {
        &self.0.v
    }
}

struct SoftDecoder(openh264::decoder::Decoder);

impl VideoDecoder for SoftDecoder {
    fn decode(&mut self, data: &[u8]) -> Result<Option<Decoded>> {
        let Some(yuv) = self.0.decode(data).map_err(ScreenError::other)? else { return Ok(None) };
        let (w, h) = yuv.dimensions();
        let (sy, su, sv) = yuv.strides();
        let rows = |src: &[u8], stride: usize, w: usize, h: usize| {
            let mut out = Vec::with_capacity(w * h);
            src.chunks(stride).take(h).for_each(|r| out.extend_from_slice(&r[..w]));
            out
        };
        Ok(Some(Decoded {
            width: w as u32,
            height: h as u32,
            y: rows(yuv.y(), sy, w, h),
            u: rows(yuv.u(), su, w / 2, h / 2),
            v: rows(yuv.v(), sv, w / 2, h / 2),
        }))
    }

    fn name(&self) -> String {
        NAME.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use thuminal_screen_core::convert::rgb_at;

    /// 색 띠가 옆으로 움직이는 화면
    fn picture(w: usize, h: usize, shift: usize) -> Vec<u8> {
        (0..w * h).flat_map(|i| if (((i % w) + shift) / 32).is_multiple_of(2) { [200, 60, 30, 0] } else { [20, 220, 240, 0] }).collect()
    }

    #[test]
    fn decoded_frames_match_the_screen() {
        let (w, h) = (640usize, 360usize);
        let config = EncoderConfig { width: w as u32, height: h as u32, fps: 60.0, bitrate: 6_000_000 };
        let (codec, mut enc) = OpenH264.encoder(&[Codec::Hevc, Codec::H264], config).unwrap();
        let mut dec = OpenH264.decoder(codec).unwrap();
        for n in 0..12 {
            if n == 6 {
                enc.set_bitrate(3_000_000).unwrap();
            }
            let data = picture(w, h, n * 4);
            let p = Picture::new(w as u32, h as u32, w * 4, &data);
            let packet = enc.encode(&p, n == 9).unwrap().expect("건너뛰지 않는다");
            assert_eq!(packet.key, n == 0 || n == 9, "프레임 {n}");
            let d = dec.decode(&packet.data).unwrap().expect("바로 풀린다");
            assert_eq!((d.width, d.height), (w as u32, h as u32));
            // 띠 가운데의 색을 견준다
            for x in (0..w).filter(|x| (x + n * 4) % 32 == 16) {
                let want = &data[(180 * w + x) * 4..][..3];
                let got = rgb_at(&d, x, 180);
                assert!(got.iter().zip([want[2], want[1], want[0]]).all(|(a, b)| a.abs_diff(b) < 24), "{n} {x} {got:?} {want:?}");
            }
        }
        assert!(OpenH264.encoder(&[Codec::Hevc], config).is_err());
    }
}
