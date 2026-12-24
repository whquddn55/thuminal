//! 하드웨어 코덱을 먼저 쓰고, 없거나 제대로 되지 않으면 다음 것으로 간다. 끝은 받은 소프트웨어 코덱이다.
//!
//! 드라이버가 된다고 하는 것을 믿지 않는다. 인코더는 진짜 화면 몇 장으로, 디코더는 내장 견본으로 써 보고 고른다.

mod decoder;
mod encoder;
mod mf;
mod nal;

use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use thuminal_screen_core::{Codec, Codecs, EncoderConfig, Packet, Picture, Result, ScreenError, Surface, VideoDecoder, VideoEncoder};
use tracing::{info, warn};
use windows::Win32::Foundation::LUID;
use windows::Win32::Media::MediaFoundation::{IMFActivate, MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER, MFVideoFormat_NV12};

use crate::gpu::{Gpu, Texture, adapters, luid};
use decoder::{MfDecoder, accelerates};
use encoder::MfEncoder;
use mf::{Mf, mf, name, subtype};

/// 안 되던 인코더를 이만큼 뒤에 다시 써 본다. 다른 프로그램이 인코더를 다 쓰고 있던 것일 수 있다
const FORGIVE: Duration = Duration::from_secs(300);
/// 이만큼 잇달아 풀지 못하면 디코더를 바꾼다
const MISSES: u32 = 3;

/// 하드웨어 코덱 → 소프트웨어 코덱
pub struct HardwareFirst {
    software: Arc<dyn Codecs>,
}

impl HardwareFirst {
    pub fn new(software: Arc<dyn Codecs>) -> Self {
        Self { software }
    }

    fn choose(&self, picture: Option<&Picture<'_>>, accepts: &[Codec], config: EncoderConfig) -> Result<(Codec, Box<dyn VideoEncoder>)> {
        let here = picture.and_then(|p| p.surface).and_then(|s| s.any().downcast_ref::<Texture>()).map(|t| t.gpu.clone()).filter(|g| !g.software);
        let hardware = mf().and_then(|mf| {
            if let Some(found) = here.iter().find_map(|gpu| on(mf, gpu, true, picture, accepts, config)) {
                return Some(found);
            }
            // 화면이 있는 GPU 에 인코더가 없으면 다른 GPU 로 옮겨서 한다. 옮기는 값을 치러도 CPU 로 인코딩하는 것보다 싸다
            adapters().iter().filter(|a| here.as_ref().is_none_or(|g| luid(a) != Some(g.luid))).find_map(|a| on(mf, &Gpu::new(Some(a)).ok()?, false, picture, accepts, config))
        });
        match hardware {
            Some(found) => Ok(found),
            None => self.software.encoder(accepts, config),
        }
    }
}

fn encoders(mf: &Mf, codec: Codec, luid: LUID) -> Vec<IMFActivate> {
    mf.find(MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER, Some(MFVideoFormat_NV12), Some(subtype(codec)), Some(luid)).unwrap_or_default()
}

/// 이 GPU 의 인코더 가운데 되는 것
fn on(mf: &'static Mf, gpu: &Rc<Gpu>, here: bool, picture: Option<&Picture<'_>>, accepts: &[Codec], config: EncoderConfig) -> Option<(Codec, Box<dyn VideoEncoder>)> {
    for codec in accepts {
        for activate in encoders(mf, *codec, gpu.luid) {
            let key = format!("{} {}×{} {}", name(&activate), config.width, config.height, gpu.name);
            if blamed(&key) {
                continue;
            }
            let from = Instant::now();
            let made = MfEncoder::new(mf, &activate, *codec, gpu.clone(), here, config).and_then(|mut e| {
                match picture {
                    Some(p) => e.check(p)?,
                    None => {
                        let blank = Texture::new(gpu, config.width, config.height)?;
                        e.check(&Picture::on_gpu(blank.width, blank.height, &blank))?;
                    }
                }
                Ok(e)
            });
            match made {
                Ok(inner) => {
                    info!(event = "screen_encoder", name = inner.name(), ?codec, ready_ms = from.elapsed().as_millis() as u64);
                    return Some((*codec, Box::new(Watched { inner, key })));
                }
                Err(e) => {
                    warn!(event = "screen_encoder_rejected", name = key, ?codec, error = %e);
                    blame(key);
                }
            }
        }
    }
    None
}

static BLAMED: Mutex<Vec<(String, Instant)>> = Mutex::new(Vec::new());

fn blame(key: String) {
    BLAMED.lock().unwrap().push((key, Instant::now()));
}

fn blamed(key: &str) -> bool {
    let mut list = BLAMED.lock().unwrap();
    list.retain(|(_, at)| at.elapsed() < FORGIVE);
    list.iter().any(|(k, _)| k == key)
}

/// 쓰다가 멈춘 인코더를 적어 두어, 다시 만들 때 다음 것을 고르게 한다
struct Watched {
    inner: MfEncoder,
    key: String,
}

impl Watched {
    fn note<T>(&self, done: Result<T>) -> Result<T> {
        // GPU 가 통째로 다시 시작된 것은 인코더 탓이 아니다
        if done.is_err() && !self.inner.lost() {
            blame(self.key.clone());
        }
        done
    }
}

impl VideoEncoder for Watched {
    fn encode(&mut self, picture: &Picture<'_>, key: bool) -> Result<Option<Packet>> {
        self.inner.fits(picture)?;
        let done = self.inner.encode(picture, key);
        self.note(done)
    }

    fn set_bitrate(&mut self, bitrate: u32) -> Result<()> {
        let done = self.inner.set_bitrate(bitrate);
        self.note(done)
    }

    fn name(&self) -> String {
        self.inner.name()
    }
}

/// 그 코덱을 견본까지 풀어 본 GPU. 한 번만 찾는다
fn decodes_on(codec: Codec) -> Option<LUID> {
    static FOUND: [OnceLock<Option<LUID>>; 2] = [OnceLock::new(), OnceLock::new()];
    *FOUND[codec as usize].get_or_init(|| {
        let mf = mf()?;
        adapters().iter().find_map(|a| {
            let gpu = Gpu::new(Some(a)).ok()?;
            if !accelerates(&gpu, codec) {
                return None;
            }
            let from = Instant::now();
            let tried = MfDecoder::new(mf, codec, Some(gpu.clone())).and_then(|mut d| d.check(codec).map(|()| d.name()));
            match tried {
                Ok(name) => {
                    info!(event = "screen_decoder", name, ?codec, ready_ms = from.elapsed().as_millis() as u64);
                    Some(gpu.luid)
                }
                Err(e) => {
                    info!(event = "screen_decoder_rejected", gpu = gpu.name, ?codec, error = %e);
                    None
                }
            }
        })
    })
}

fn hardware_decoder(codec: Codec) -> Result<Box<dyn VideoDecoder>> {
    let none = || ScreenError::Unavailable(format!("{codec:?} 를 풀 수 있는 그래픽 카드가 없어요"));
    let (mf, at) = (mf().ok_or_else(none)?, decodes_on(codec).ok_or_else(none)?);
    let adapter = adapters().into_iter().find(|a| luid(a) == Some(at)).ok_or_else(none)?;
    Ok(Box::new(MfDecoder::new(mf, codec, Some(Gpu::new(Some(&adapter))?))?))
}

/// 하드웨어 디코더가 멈추면 한 번 다시 열고, 그래도 안 되면 소프트웨어로 바꾼다
struct Careful {
    now: Box<dyn VideoDecoder>,
    codec: Codec,
    software: Arc<dyn Codecs>,
    misses: u32,
    reopened: bool,
}

impl VideoDecoder for Careful {
    fn decode(&mut self, data: &[u8]) -> Result<Option<thuminal_screen_core::Decoded>> {
        let out = self.now.decode(data);
        if matches!(out, Ok(Some(_))) {
            self.misses = 0;
            return out;
        }
        self.misses += 1;
        if self.misses < MISSES {
            return out;
        }
        self.misses = 0;
        let next = if self.reopened { self.software.decoder(self.codec) } else { hardware_decoder(self.codec).or_else(|_| self.software.decoder(self.codec)) };
        self.reopened = true;
        if let Ok(next) = next {
            warn!(event = "screen_decoder_replaced", from = self.now.name(), to = next.name());
            self.now = next;
        }
        // 새 디코더는 키 프레임부터 풀 수 있다. 오류를 주면 보는 쪽이 청한다
        Err(out.err().unwrap_or_else(|| ScreenError::Other("디코더가 그림을 내놓지 않는다".into())))
    }

    fn name(&self) -> String {
        self.now.name()
    }
}

impl Codecs for HardwareFirst {
    fn decodes(&self) -> Vec<Codec> {
        let mut out: Vec<Codec> = [Codec::Hevc, Codec::H264].into_iter().filter(|c| decodes_on(*c).is_some()).collect();
        out.extend(self.software.decodes().into_iter().filter(|c| !out.contains(c)).collect::<Vec<_>>());
        out
    }

    fn encoder(&self, accepts: &[Codec], config: EncoderConfig) -> Result<(Codec, Box<dyn VideoEncoder>)> {
        self.choose(None, accepts, config)
    }

    fn encoder_for(&self, picture: &Picture<'_>, accepts: &[Codec], config: EncoderConfig) -> Result<(Codec, Box<dyn VideoEncoder>)> {
        self.choose(Some(picture), accepts, config)
    }

    fn decoder(&self, codec: Codec) -> Result<Box<dyn VideoDecoder>> {
        match hardware_decoder(codec) {
            Ok(now) => Ok(Box::new(Careful { now, codec, software: self.software.clone(), misses: 0, reopened: false })),
            Err(_) => self.software.decoder(codec),
        }
    }

    fn upload(&self, picture: &Picture<'_>) -> Option<Box<dyn Surface>> {
        let gpu = Gpu::new(adapters().first()).ok().filter(|g| !g.software)?;
        let texture = Texture::new(&gpu, picture.width, picture.height).ok()?;
        texture.write(picture);
        Some(Box::new(texture))
    }

    fn list(&self) -> Vec<String> {
        let mut out = Vec::new();
        match mf() {
            None => out.push("이 Windows 에는 Media Foundation 이 없다".into()),
            Some(mf) => {
                let gpus: Vec<_> = adapters().iter().filter_map(|a| Gpu::new(Some(a)).ok()).collect();
                if gpus.is_empty() {
                    out.push("그래픽 카드가 없다".into());
                }
                for gpu in gpus {
                    for codec in [Codec::Hevc, Codec::H264] {
                        let names: Vec<_> = encoders(mf, codec, gpu.luid).iter().map(name).collect();
                        let decodes = match (accelerates(&gpu, codec), decodes_on(codec) == Some(gpu.luid)) {
                            (true, true) => "된다",
                            (true, false) => "GPU 는 되는데 Windows 에 디코더가 없거나 다른 GPU 를 쓴다",
                            _ => "안 된다",
                        };
                        out.push(format!("{} {codec:?}: 인코더 {} · 풀기 {decodes}", gpu.name, if names.is_empty() { "없음".into() } else { names.join(", ") }));
                    }
                }
            }
        }
        out.extend(self.software.list());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use thuminal_codec_openh264::OpenH264;
    use thuminal_screen_core::convert::rgb_at;
    use windows::Win32::Media::MediaFoundation::MFT_ENUM_FLAG_SYNCMFT;

    /// 색 띠가 옆으로 움직이는 화면
    fn stripes(w: usize, h: usize, shift: usize) -> Vec<u8> {
        (0..w * h).flat_map(|i| if (((i % w) + shift) / 32).is_multiple_of(2) { [200, 60, 30, 0] } else { [20, 220, 240, 0] }).collect()
    }

    fn check_stripes(d: &thuminal_screen_core::Decoded, data: &[u8], w: usize, h: usize, shift: usize) {
        assert_eq!((d.width, d.height), (w as u32, h as u32));
        for x in (0..w).filter(|x| (x + shift) % 32 == 16) {
            let want = &data[(h / 2 * w + x) * 4..][..3];
            let got = rgb_at(d, x, h / 2);
            assert!(got.iter().zip([want[2], want[1], want[0]]).all(|(a, b)| a.abs_diff(b) < 24), "{shift} {x} {got:?} {want:?}");
        }
    }

    /// GPU 가 없는 컴퓨터에서도 도는 시험. Windows 의 CPU 인코더로, 하드웨어 인코더와 같은 길(GPU 그림 → NV12 → MFT → Annex B)을 지난다.
    /// 알림으로 움직이는 부분만 하드웨어가 있어야 볼 수 있다
    #[test]
    fn media_foundation_round_trip() {
        let mf = mf().expect("Media Foundation 이 있어야 한다");
        let list = mf.find(MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER, Some(MFVideoFormat_NV12), Some(subtype(Codec::H264)), None).unwrap();
        let (w, h) = (640usize, 360usize);
        let gpu = Gpu::new(None).unwrap();
        let config = EncoderConfig { width: w as u32, height: h as u32, fps: 60.0, bitrate: 6_000_000 };
        let mut enc = MfEncoder::new(mf, list.first().expect("Windows 에 H.264 인코더가 있다"), Codec::H264, gpu.clone(), true, config).unwrap();
        println!("인코더 {}", enc.name());
        let mut decoders: [Box<dyn VideoDecoder>; 2] = [OpenH264.decoder(Codec::H264).unwrap(), Box::new(MfDecoder::new(mf, Codec::H264, None).unwrap())];
        let texture = Texture::new(&gpu, w as u32, h as u32).unwrap();
        for n in 0..20 {
            if n == 6 {
                enc.set_bitrate(3_000_000).unwrap();
            }
            let data = stripes(w, h, n * 4);
            texture.write(&Picture::new(w as u32, h as u32, w * 4, &data));
            let from = Instant::now();
            let packet = enc.encode(&Picture::on_gpu(w as u32, h as u32, &texture), n == 0 || n == 9).unwrap().unwrap();
            let took = from.elapsed();
            assert_eq!(packet.key, n == 0 || n == 9, "프레임 {n}");
            for d in &mut decoders {
                let from = Instant::now();
                let picture = d.decode(&packet.data).unwrap().unwrap_or_else(|| panic!("{} 이 프레임 {n} 을 바로 풀지 않는다", d.name()));
                check_stripes(&picture, &data, w, h, n * 4);
                if n == 19 {
                    println!("프레임 {}바이트, 인코딩 {took:?}, {} 풀기 {:?}", packet.data.len(), d.name(), from.elapsed());
                }
            }
        }
        // 화면이 있는 GPU 라서 고른 인코더는 그림이 다른 장치로 옮겨 가면 그만둔다
        let other = Texture::new(&Gpu::new(None).unwrap(), w as u32, h as u32).unwrap();
        assert!(enc.fits(&Picture::on_gpu(w as u32, h as u32, &other)).is_err());
    }

    /// (임시 실험) 견본이 늦게 풀리는 일이 얼마나 잦나
    #[test]
    fn lab_late_samples() {
        let all: Vec<_> = (0..4).map(|_| std::thread::spawn(|| (0..40).filter_map(|_| MfDecoder::new(mf().unwrap(), Codec::H264, None).unwrap().check(Codec::H264).err().map(|e| e.to_string())).collect::<Vec<_>>())).collect();
        let bad: Vec<_> = all.into_iter().flat_map(|t| t.join().unwrap()).collect();
        println!("[lab] 견본 160번 가운데 안 풀린 것 {}: {:?}", bad.len(), bad.first());
    }

    #[test]
    fn sample_decodes_with_the_right_colors() {
        let mut d = MfDecoder::new(mf().unwrap(), Codec::H264, None).unwrap();
        d.check(Codec::H264).unwrap();
        // HEVC 디코더는 Microsoft Store 의 확장이라 없을 수 있다
        match MfDecoder::new(mf().unwrap(), Codec::Hevc, None) {
            Ok(mut d) => d.check(Codec::Hevc).unwrap(),
            Err(e) => println!("HEVC 는 시험하지 못했다: {e}"),
        }
    }

    #[test]
    fn falls_back_to_software_and_names_what_it_found() {
        let codecs = HardwareFirst::new(Arc::new(OpenH264));
        println!("{:#?}", codecs.list());
        let accepts = codecs.decodes();
        assert!(accepts.contains(&Codec::H264));
        let (w, h) = (1280usize, 720usize);
        let data = stripes(w, h, 0);
        let picture = Picture::new(w as u32, h as u32, w * 4, &data);
        let (codec, mut enc) = codecs.encoder_for(&picture, &accepts, EncoderConfig { width: w as u32, height: h as u32, fps: 60.0, bitrate: 10_000_000 }).unwrap();
        let mut dec = codecs.decoder(codec).unwrap();
        println!("{codec:?}: {} → {}", enc.name(), dec.name());
        let packet = enc.encode(&picture, true).unwrap().unwrap();
        check_stripes(&dec.decode(&packet.data).unwrap().unwrap(), &data, w, h, 0);
    }

    #[test]
    fn a_blamed_encoder_is_skipped() {
        assert!(!blamed("시험"));
        blame("시험".into());
        assert!(blamed("시험"));
    }
}
