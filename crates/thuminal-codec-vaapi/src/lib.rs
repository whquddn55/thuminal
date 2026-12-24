//! Linux 의 그래픽 카드로 인코딩하는 H.264 (VA-API: 인텔 · AMD). 다른 OS 에서는 빈 크레이트다.
//!
//! CPU 를 소프트웨어 코덱의 5분의 1쯤만 쓴다. 푸는 것과 HEVC 는 넘겨받은 코덱에 맡긴다.
//! 드라이버가 틀린 그림을 내거나 프로그램째 죽이기도 하므로, 다른 프로세스에서 [`check`] 를 지난 컴퓨터에서만 쓴다.
#![cfg(target_os = "linux")]

mod bits;
mod quality;
mod va;

use std::ffi::c_int;
use std::fs::File;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use bits::{FRAME_NUM_BITS, INIT_QP, Shape};
use quality::Quality;
use thuminal_screen_core::convert::bgra_to_i420;
use thuminal_screen_core::{Codec, Codecs, Decoded, EncoderConfig, Packet, Picture, Result, ScreenError, VideoDecoder, VideoEncoder};
use tracing::{info, warn};
use va::{Attrib, Display, Part, Reference};

/// 그래픽 카드로 인코딩하고, 안 되면 `soft` 로 한다
pub struct Vaapi {
    soft: Arc<dyn Codecs>,
    /// 이 컴퓨터에서 써도 되는지. 처음 인코딩할 때 한 번 묻는다
    usable: Box<dyn Fn() -> bool + Send + Sync>,
    checked: OnceLock<bool>,
}

impl Vaapi {
    /// `usable` 은 다른 프로세스에서 [`check`] 를 돌려 본 결과를 준다
    pub fn new(soft: Arc<dyn Codecs>, usable: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        Self { soft, usable: Box::new(usable), checked: OnceLock::new() }
    }
}

impl Codecs for Vaapi {
    fn decodes(&self) -> Vec<Codec> {
        self.soft.decodes()
    }

    fn encoder(&self, accepts: &[Codec], config: EncoderConfig) -> Result<(Codec, Box<dyn VideoEncoder>)> {
        if accepts.contains(&Codec::H264) && *self.checked.get_or_init(|| (self.usable)()) {
            match Hardware::new(config) {
                Ok(hard) => return Ok((Codec::H264, Box::new(Either { hard: Some(hard), soft: None, codecs: self.soft.clone(), config }))),
                Err(e) => warn!(event = "vaapi_unavailable", error = %e),
            }
        }
        self.soft.encoder(accepts, config)
    }

    fn decoder(&self, codec: Codec) -> Result<Box<dyn VideoDecoder>> {
        self.soft.decoder(codec)
    }
}

/// 그래픽 카드로 하다가 실패하면 소프트웨어로 이어 간다
struct Either {
    hard: Option<Hardware>,
    soft: Option<Box<dyn VideoEncoder>>,
    codecs: Arc<dyn Codecs>,
    config: EncoderConfig,
}

impl VideoEncoder for Either {
    fn encode(&mut self, picture: &Picture<'_>, key: bool) -> Result<Option<Packet>> {
        if let Some(hard) = &mut self.hard {
            match hard.encode(picture, key) {
                Ok(p) => return Ok(Some(p)),
                Err(e) => {
                    warn!(event = "vaapi_failed", error = %e);
                    self.hard = None;
                }
            }
        }
        let soft = match &mut self.soft {
            Some(s) => s,
            None => self.soft.insert(self.codecs.encoder(&[Codec::H264], self.config)?.1),
        };
        soft.encode(picture, key)
    }

    fn set_bitrate(&mut self, bitrate: u32) -> Result<()> {
        self.config.bitrate = bitrate;
        match (&mut self.hard, &mut self.soft) {
            (Some(h), _) => h.quality.set_bitrate(bitrate),
            (None, Some(s)) => s.set_bitrate(bitrate)?,
            _ => {}
        }
        Ok(())
    }

    fn fast(&self) -> bool {
        self.hard.is_some()
    }
}

/// 그림판 차례: 넣을 그림 하나, 되살린 그림 둘(지금 것과 앞 것을 번갈아)
const INPUT: usize = 0;
const SURFACES: usize = 3;

struct Hardware {
    va: va::Encoder,
    shape: Shape,
    /// 드라이버가 받는 헤더 (`PACKED_*`)
    headers: u32,
    size: (u32, u32),
    fps: f32,
    quality: Quality,
    /// 키 프레임부터 센 장 수. `None` 이면 아직 키 프레임이 없다
    since_key: Option<u32>,
    keys: u16,
    yuv: Decoded,
    pixels: Vec<u8>,
}

impl Hardware {
    fn new(config: EncoderConfig) -> Result<Self> {
        let mut nodes: Vec<PathBuf> = std::fs::read_dir("/dev/dri").map_err(ScreenError::other)?.flatten().map(|e| e.path()).collect();
        nodes.retain(|p| p.file_name().is_some_and(|n| n.as_encoded_bytes().starts_with(b"renderD")));
        nodes.sort();
        let mut why = ScreenError::other("그래픽 카드가 없어요");
        for node in nodes {
            let opened = File::options().read(true).write(true).open(&node).map_err(ScreenError::other).and_then(Display::open);
            match opened.and_then(|d| Self::on(d, config)) {
                Ok(me) => {
                    info!(event = "vaapi", node = %node.display(), driver = me.va.vendor(), profile = me.shape.profile, headers = me.headers);
                    return Ok(me);
                }
                Err(e) => why = e,
            }
        }
        Err(why)
    }

    fn on(display: Display, config: EncoderConfig) -> Result<Self> {
        let size = (config.width & !1, config.height & !1);
        let mbs = (size.0.div_ceil(16), size.1.div_ceil(16));
        let full = (mbs.0 * 16, mbs.1 * 16);
        // 압축이 잘 되는 것부터
        let modes = [(va::PROFILE_HIGH, 100), (va::PROFILE_MAIN, 77), (va::PROFILE_BASELINE, 66)];
        let (profile, idc, entrypoint) = modes
            .into_iter()
            .find_map(|(profile, idc)| {
                let has = display.entrypoints(profile);
                let fits = |e: &c_int| {
                    let get = |kind| display.attribute(profile, *e, kind);
                    has.contains(e)
                        && get(va::ATTRIB_FORMAT).is_some_and(|f| f & va::FORMAT_YUV420 != 0)
                        && get(va::ATTRIB_RATE_CONTROL).is_some_and(|r| r & va::RATE_CQP != 0)
                        && get(va::ATTRIB_MAX_WIDTH).is_none_or(|w| full.0 <= w)
                        && get(va::ATTRIB_MAX_HEIGHT).is_none_or(|h| full.1 <= h)
                };
                [va::ENC_SLICE_LP, va::ENC_SLICE].into_iter().find(fits).map(|e| (profile, idc, e))
            })
            .ok_or_else(|| ScreenError::other("이 그래픽 카드로는 H.264를 만들 수 없어요"))?;
        let headers = display.attribute(profile, entrypoint, va::ATTRIB_PACKED_HEADERS).unwrap_or(0) & (va::PACKED_SEQUENCE | va::PACKED_PICTURE | va::PACKED_SLICE);
        let mut attribs = vec![Attrib { kind: va::ATTRIB_FORMAT, value: va::FORMAT_YUV420 }, Attrib { kind: va::ATTRIB_RATE_CONTROL, value: va::RATE_CQP }];
        if headers != 0 {
            attribs.push(Attrib { kind: va::ATTRIB_PACKED_HEADERS, value: headers });
        }
        let va = display.encoder(profile, entrypoint, &attribs, full, SURFACES, full.0 * full.1 * 3 + (1 << 16))?;
        let shape = Shape { profile: idc, level: bits::level(mbs, config.fps), mbs, crop: (full.0 - size.0, full.1 - size.1) };
        Ok(Self {
            va,
            shape,
            headers,
            size,
            fps: config.fps,
            quality: Quality::new(size.0 * size.1, config.fps, config.bitrate),
            since_key: None,
            keys: 0,
            yuv: Decoded::default(),
            pixels: Vec::new(),
        })
    }

    fn encode(&mut self, picture: &Picture<'_>, key: bool) -> Result<Packet> {
        bgra_to_i420(&picture.pixels(&mut self.pixels)?, &mut self.yuv);
        if (self.yuv.width, self.yuv.height) != self.size {
            return Err(ScreenError::other("그림 크기가 바뀌었어요"));
        }
        self.upload()?;
        let n = self.since_key.filter(|_| !key).map(|n| n + 1);
        let key = n.is_none();
        let mut qp = self.quality.pick(key, Instant::now());
        let mut data = self.run(n, qp)?;
        if let Some(again) = self.quality.done(key, data.len(), true) {
            // 앞 그림은 그대로 있으니 같은 장을 다시 만들면 된다
            qp = again;
            data = self.run(n, qp)?;
            self.quality.done(key, data.len(), false);
        }
        self.since_key = Some(n.unwrap_or(0));
        self.keys = self.keys.wrapping_add(key.into());
        Ok(Packet { key, data })
    }

    fn upload(&mut self) -> Result<()> {
        let yuv = &self.yuv;
        let (w, h) = (self.size.0 as usize, self.size.1 as usize);
        let full = (self.shape.mbs.0 * 16, self.shape.mbs.1 * 16);
        self.va.upload(INPUT, full, |out, [(luma, y_pitch), (chroma, uv_pitch)]| {
            // 잘라 낼 자리는 끝 픽셀로 채워 비트를 쓰지 않게 한다
            for row in 0..full.1 as usize {
                let line = &mut out[luma + row * y_pitch..][..full.0 as usize];
                let src = &yuv.y[row.min(h - 1) * w..][..w];
                line[..w].copy_from_slice(src);
                line[w..].fill(src[w - 1]);
            }
            for row in 0..full.1 as usize / 2 {
                let line = &mut out[chroma + row * uv_pitch..][..full.0 as usize];
                let at = row.min(h / 2 - 1) * (w / 2);
                let (u, v) = (&yuv.u[at..][..w / 2], &yuv.v[at..][..w / 2]);
                for ((d, u), v) in line.as_chunks_mut::<2>().0.iter_mut().zip(u).zip(v) {
                    *d = [*u, *v];
                }
                let last = [u[w / 2 - 1], v[w / 2 - 1]];
                line[w..].as_chunks_mut::<2>().0.fill(last);
            }
        })
    }

    /// `n` 은 키 프레임부터 센 장 번호, 없으면 키 프레임을 만든다
    fn run(&mut self, n: Option<u32>, qp: i32) -> Result<Vec<u8>> {
        let s = self.shape;
        let count = n.unwrap_or(0);
        let frame_num = count % (1 << FRAME_NUM_BITS);
        let at = |count: u32| {
            let poc = count as i32 * 2;
            let surface = self.va.surface(1 + count as usize % 2);
            Reference { surface, frame_num: count % (1 << FRAME_NUM_BITS), flags: va::PICTURE_SHORT_TERM, top: poc, bottom: poc, rest: [0; 4] }
        };
        let now = Reference { flags: 0, ..at(count) };
        let before = n.map(|n| at(n - 1));

        let sequence = va::Sequence {
            id: 0,
            level: s.level,
            intra_period: 0,
            idr_period: 0,
            ip_period: 1,
            bitrate: 0,
            max_refs: 1,
            mbs_wide: s.mbs.0 as u16,
            mbs_high: s.mbs.1 as u16,
            // 4:2:0 · 프레임만 · 8×8 직접 추론 · frame_num 비트 수 · POC 종류 2
            fields: 1 | 1 << 2 | 1 << 5 | (FRAME_NUM_BITS - 4) << 6 | 2 << 10,
            luma_depth: 0,
            chroma_depth: 0,
            cycle: 0,
            offsets: [0; 258],
            cropping: (s.crop != (0, 0)).into(),
            crop: [0, s.crop.0 / 2, 0, s.crop.1 / 2],
            vui: 0,
            vui_fields: 0,
            aspect: 0,
            sar: [0; 2],
            tick: 1,
            time_scale: (self.fps * 2.0) as u32,
            rest: [0; 4],
        };
        let mut refs = [Reference::NONE; 16];
        let mut list0 = [Reference::NONE; 32];
        if let Some(b) = before {
            (refs[0], list0[0]) = (b, b);
        }
        let picture = va::Pic {
            current: now,
            refs,
            coded: self.va.coded(),
            id: 0,
            sequence: 0,
            last: 0,
            frame_num: frame_num as u16,
            init_qp: INIT_QP as u8,
            l0: 0,
            l1: 0,
            chroma_qp: [0; 2],
            // 키 프레임 · 참조로 쓴다 · CABAC · 8×8 변환 · 디블로킹을 조각마다
            fields: u32::from(n.is_none()) | 1 << 1 | u32::from(s.cabac()) << 3 | u32::from(s.transform8()) << 8 | 1 << 9,
            rest: [0; 4],
        };
        let slice = va::Slice {
            first_mb: 0,
            mbs: s.mbs.0 * s.mbs.1,
            mb_info: va::INVALID,
            kind: if n.is_some() { 0 } else { 2 },
            picture: 0,
            idr_id: self.keys,
            poc_lsb: 0,
            poc_delta: [0; 3],
            direct_spatial: 0,
            override_refs: 0,
            l0: 0,
            l1: 0,
            list0,
            list1: [Reference::NONE; 32],
            weights: [0; 389],
            cabac_init: 0,
            qp_delta: (qp - INIT_QP) as i8,
            no_deblock: 0,
            alpha: 0,
            beta: 0,
            rest: [0; 4],
        };
        let parameters = if n.is_none() { bits::parameters(s) } else { Vec::new() };
        let (head, head_bits) = bits::slice(s, n.is_none().then_some(self.keys), frame_num, qp);

        let mut parts = Vec::with_capacity(5);
        if n.is_none() {
            parts.push(Part::Sequence(&sequence));
        }
        parts.push(Part::Picture(&picture));
        if n.is_none() && self.headers & va::PACKED_SEQUENCE != 0 {
            parts.push(Part::Header(va::HEADER_SEQUENCE, &parameters, parameters.len() * 8));
        }
        if self.headers & va::PACKED_SLICE != 0 {
            parts.push(Part::Header(va::HEADER_SLICE, &head, head_bits));
        }
        parts.push(Part::Slice(&slice));
        self.va.run(INPUT, &parts)
    }
}



/// 이 컴퓨터의 그래픽 카드가 만든 것이 `decoder` 로 제대로 풀리는지 본다. 드라이버가 프로세스를 죽일 수 있어 따로 띄운 프로세스에서 부른다
pub fn check(codecs: &dyn Codecs) -> Result<()> {
    // 드라이버가 죽일 때마다 충돌 보고가 쌓이지 않게 한다
    // SAFETY: 이 프로세스의 표시 하나만 바꾼다
    unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) };
    // 16의 배수가 아닌 세로로 잘라 내기도 본다
    let (w, h) = (1280u32, 720u32 - 6);
    let mut hard = Hardware::new(EncoderConfig { width: w, height: h, fps: 60.0, bitrate: 12_000_000 })?;
    let mut decoder = codecs.decoder(Codec::H264)?;
    for n in 0..8usize {
        // 움직이는 색 띠와 글자처럼 잔 무늬
        let color = |x: usize, y: usize| match (x + n * 6) / 40 % 3 {
            _ if y % 90 < 12 => [((x ^ y) & 1) as u8 * 200 + 20; 3],
            0 => [200, 60, 30],
            1 => [20, 220, 240],
            _ => [120, 30, 180],
        };
        let data: Vec<u8> = (0..(w * h) as usize).flat_map(|i| { let [b, g, r] = color(i % w as usize, i / w as usize); [b, g, r, 0] }).collect();
        let picture = Picture::new(w, h, w as usize * 4, &data);
        let packet = hard.encode(&picture, n == 5)?;
        if packet.key != (n == 0 || n == 5) {
            return Err(ScreenError::other("키 프레임이 제자리에 오지 않았어요"));
        }
        let got = decoder.decode(&packet.data)?.ok_or_else(|| ScreenError::other("바로 풀리지 않았어요"))?;
        if (got.width, got.height) != (w, h) {
            return Err(ScreenError::Other(format!("크기가 달라요: {}×{}", got.width, got.height)));
        }
        let mut want = Decoded::default();
        bgra_to_i420(&picture, &mut want);
        for (name, a, b) in [("밝기", &got.y, &want.y), ("색 U", &got.u, &want.u), ("색 V", &got.v, &want.v)] {
            let off = a.iter().zip(b).map(|(a, b)| u64::from(a.abs_diff(*b))).sum::<u64>() as f64 / a.len() as f64;
            if off > 8.0 {
                return Err(ScreenError::Other(format!("{n}번째 장의 {name}이 달라요: 평균 {off:.1}")));
            }
        }
    }
    Ok(())
}
