//! VideoToolbox 하드웨어 코덱 (H.264 · HEVC). 와이어는 Annex B 이고 VideoToolbox 는 길이 머리를 쓰므로 여기서 바꾼다.

use std::ptr::NonNull;
use std::sync::{Arc, OnceLock, mpsc};
use std::time::Instant;

use block2::RcBlock;
use objc2::rc::autoreleasepool;
use objc2_core_foundation::{CFArray, CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, kCFAllocatorDefault};
use objc2_core_media::{
    CMBlockBuffer, CMFormatDescription, CMSampleBuffer, CMTime, CMVideoFormatDescriptionCreateFromH264ParameterSets, CMVideoFormatDescriptionCreateFromHEVCParameterSets,
    CMVideoFormatDescriptionGetH264ParameterSetAtIndex, CMVideoFormatDescriptionGetHEVCParameterSetAtIndex, kCMBlockBufferAssureMemoryNowFlag, kCMSampleAttachmentKey_NotSync,
    kCMVideoCodecType_H264, kCMVideoCodecType_HEVC,
};
use objc2_core_video::{
    CVImageBuffer, CVPixelBuffer, CVPixelBufferCreate, CVPixelBufferGetBaseAddressOfPlane, CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress, kCVImageBufferColorPrimaries_ITU_R_709_2, kCVImageBufferTransferFunction_ITU_R_709_2, kCVImageBufferYCbCrMatrix_ITU_R_709_2,
    kCVPixelBufferIOSurfacePropertiesKey, kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
};
use objc2_video_toolbox::{
    VTCompressionSession, VTDecodeFrameFlags, VTDecodeInfoFlags, VTDecompressionSession, VTEncodeInfoFlags, VTIsHardwareDecodeSupported, VTSessionSetProperty,
    kVTCompressionPropertyKey_AllowFrameReordering, kVTCompressionPropertyKey_AverageBitRate, kVTCompressionPropertyKey_ColorPrimaries, kVTCompressionPropertyKey_DataRateLimits,
    kVTCompressionPropertyKey_ExpectedFrameRate, kVTCompressionPropertyKey_MaxKeyFrameInterval, kVTCompressionPropertyKey_ProfileLevel, kVTCompressionPropertyKey_RealTime,
    kVTCompressionPropertyKey_TransferFunction, kVTCompressionPropertyKey_YCbCrMatrix, kVTDecompressionPropertyKey_RealTime, kVTEncodeFrameOptionKey_ForceKeyFrame,
    kVTProfileLevel_H264_High_AutoLevel, kVTProfileLevel_HEVC_Main_AutoLevel, kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder,
};
use thuminal_screen_core::convert::bgra_to_i420;
use thuminal_screen_core::{Codec, Codecs, Decoded, EncoderConfig, Packet, Picture, Result, ScreenError, Surface, VideoDecoder, VideoEncoder};
use tracing::{info, warn};

use crate::cf::{as_int, constant, dict};
use crate::surface::Frame;

/// 하드웨어 코덱. 안 되는 것은 `fallback`(소프트웨어)이 맡는다
pub struct VideoToolbox {
    fallback: Arc<dyn Codecs>,
}

impl VideoToolbox {
    pub fn new(fallback: Arc<dyn Codecs>) -> Self {
        Self { fallback }
    }
}

impl Codecs for VideoToolbox {
    fn decodes(&self) -> Vec<Codec> {
        // 같은 비트레이트면 HEVC 가 글씨를 더 또렷하게 보낸다. H.264 는 하드웨어가 없어도 macOS 가 푼다
        // SAFETY: 값 하나를 넘기는 질의다
        let hevc = unsafe { VTIsHardwareDecodeSupported(kCMVideoCodecType_HEVC) };
        if hevc { vec![Codec::Hevc, Codec::H264] } else { vec![Codec::H264] }
    }

    fn encoder(&self, accepts: &[Codec], config: EncoderConfig) -> Result<(Codec, Box<dyn VideoEncoder>)> {
        for &codec in accepts {
            match Encoder::new(codec, config, true) {
                Ok(e) => return Ok((codec, Box::new(e))),
                Err(e) => info!(event = "hardware_encoder_unavailable", ?codec, error = %e),
            }
        }
        self.fallback.encoder(accepts, config)
    }

    fn decoder(&self, codec: Codec) -> Result<Box<dyn VideoDecoder>> {
        Ok(Box::new(Decoder { codec, sets: Vec::new(), format: None, session: None }))
    }

    fn upload(&self, picture: &Picture<'_>) -> Option<Box<dyn Surface>> {
        upload(picture).ok().map(|b| Box::new(Frame(b)) as Box<dyn Surface>)
    }

    fn list(&self) -> Vec<String> {
        let config = EncoderConfig { width: 1920, height: 1080, fps: 60.0, bitrate: 8_000_000 };
        [Codec::Hevc, Codec::H264]
            .into_iter()
            .flat_map(|c| {
                let encoder = match Encoder::new(c, config, true) {
                    Ok(e) => e.name(),
                    Err(e) => format!("없다: {e}"),
                };
                // SAFETY: 값 하나를 넘기는 질의다
                let decoder = if unsafe { VTIsHardwareDecodeSupported(kind(c)) } { "하드웨어" } else { "소프트웨어" };
                [format!("{c:?} 인코더: {encoder}"), format!("{c:?} 디코더: VideoToolbox ({decoder})")]
            })
            .chain(self.fallback.list())
            .collect()
    }
}

/// 하드웨어 인코더가 하나라도 있는지. 화면을 어떤 형식으로 받을지 정할 때 쓴다
pub fn hardware_encoder() -> bool {
    static FOUND: OnceLock<bool> = OnceLock::new();
    *FOUND.get_or_init(|| {
        let config = EncoderConfig { width: 1280, height: 720, fps: 60.0, bitrate: 8_000_000 };
        [Codec::H264, Codec::Hevc].into_iter().any(|c| Encoder::new(c, config, true).is_ok())
    })
}

fn kind(codec: Codec) -> u32 {
    match codec {
        Codec::H264 => kCMVideoCodecType_H264,
        Codec::Hevc => kCMVideoCodecType_HEVC,
    }
}

fn failed(what: &str, status: i32) -> ScreenError {
    ScreenError::Other(format!("{what} ({status})"))
}

/// H.264 레벨 5.2 가 담는 크기. 넘는 화면은 줄여 보낸다 (HEVC 는 그대로 보낸다)
const H264_LIMIT: (u32, u32) = (4096, 2304);

/// 두 변이 짝수인, 이 코덱으로 보낼 크기
fn encoded_size(codec: Codec, width: u32, height: u32) -> (u32, u32) {
    let (w, h) = (width as f64, height as f64);
    let shrink = match codec {
        Codec::H264 => (H264_LIMIT.0 as f64 / w.max(h)).min(((H264_LIMIT.0 * H264_LIMIT.1) as f64 / (w * h)).sqrt()).min(1.0),
        Codec::Hevc => 1.0,
    };
    (((w * shrink) as u32 & !1).max(2), ((h * shrink) as u32 & !1).max(2))
}

struct Encoder {
    codec: Codec,
    config: EncoderConfig,
    hardware: bool,
    low_latency: bool,
    session: CFRetained<VTCompressionSession>,
    started: Instant,
    /// 마지막으로 넣은 때 (마이크로초). 늘 커져야 한다
    at: i64,
}

impl Encoder {
    fn new(codec: Codec, config: EncoderConfig, hardware: bool) -> Result<Self> {
        // 저지연 비트레이트 조절은 macOS 11.3 부터이고, HEVC 는 더 새 macOS 에서만 된다. 안 되면 보통 실시간 설정으로 만든다
        let (session, low_latency) = match open(codec, config, hardware, true) {
            Ok(s) => (s, true),
            Err(_) => (open(codec, config, hardware, false)?, false),
        };
        info!(event = "encoder_opened", ?codec, width = config.width, height = config.height, hardware, low_latency);
        Ok(Self { codec, config, hardware, low_latency, session, started: Instant::now(), at: -1 })
    }

    fn encode_one(&mut self, image: &CVImageBuffer, key: bool) -> std::result::Result<Option<Packet>, i32> {
        let (tell, told) = mpsc::channel();
        let codec = self.codec;
        let done = RcBlock::new(move |status: i32, flags: VTEncodeInfoFlags, sample: *mut CMSampleBuffer| {
            // SAFETY: 콜백 동안 살아 있는 표본이거나 null 이다
            let sample = unsafe { sample.as_ref() };
            let _ = tell.send(match sample {
                _ if status != 0 => Err(status),
                Some(s) if !flags.contains(VTEncodeInfoFlags::FrameDropped) => annex_b(codec, s).map(Some),
                _ => Ok(None),
            });
        });
        self.at = (self.started.elapsed().as_micros() as i64).max(self.at + 1);
        // SAFETY: 상수 글과 살아 있는 그림 · 사전을 넘긴다. 블록은 복사돼 답이 올 때까지 살아 있다
        let status = unsafe {
            let options = key.then(|| dict(&[(kVTEncodeFrameOptionKey_ForceKeyFrame, CFBoolean::new(true))]));
            let at = CMTime::new(self.at, 1_000_000);
            let status = self.session.encode_frame_with_output_handler(
                image,
                at,
                CMTime::new(0, 0),
                options.as_deref().map(|d| d.as_opaque()),
                std::ptr::null_mut(),
                RcBlock::as_ptr(&done),
            );
            // 다음 장을 기다리지 않고 이 장을 바로 내게 한다
            if status == 0 { self.session.complete_frames(at) } else { status }
        };
        if status != 0 {
            return Err(status);
        }
        told.try_recv().unwrap_or(Ok(None))
    }
}

/// 인코더 세션을 만들고 화면용으로 맞춘다
fn open(codec: Codec, c: EncoderConfig, hardware: bool, low_latency: bool) -> Result<CFRetained<VTCompressionSession>> {
    let (width, height) = encoded_size(codec, c.width, c.height);
    let yes = CFBoolean::new(true);
    let mut spec: Vec<(&CFString, &CFType)> = Vec::new();
    if hardware {
        // SAFETY: 살아 있는 상수 글이다
        spec.push((unsafe { kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder }, yes));
    }
    if low_latency {
        let key = constant(c"kVTVideoEncoderSpecification_EnableLowLatencyRateControl").ok_or_else(|| failed("저지연 인코더가 없다", 0))?;
        spec.push((key, yes));
    }
    let spec = dict(&spec);
    let mut out = std::ptr::null_mut();
    // SAFETY: 살아 있는 사전과 결과를 받을 자리를 넘긴다. 콜백은 장마다 따로 준다
    let status = unsafe {
        VTCompressionSession::create(None, width as i32, height as i32, kind(codec), Some(spec.as_opaque()), None, None, None, std::ptr::null_mut(), NonNull::from(&mut out))
    };
    // SAFETY: 성공하면 참조를 하나 넘겨받는다
    let session = NonNull::new(out).filter(|_| status == 0).map(|s| unsafe { CFRetained::from_raw(s) }).ok_or_else(|| failed("인코더를 만들지 못했다", status))?;
    // SAFETY: 살아 있는 상수 글들이다
    unsafe {
        let set = |key: &CFString, value: &CFType| set(&session, key, value);
        set(kVTCompressionPropertyKey_RealTime, yes)?;
        set(kVTCompressionPropertyKey_AllowFrameReordering, CFBoolean::new(false))?;
        set(
            kVTCompressionPropertyKey_ProfileLevel,
            match codec {
                Codec::H264 => kVTProfileLevel_H264_High_AutoLevel,
                Codec::Hevc => kVTProfileLevel_HEVC_Main_AutoLevel,
            },
        )?;
        // 여기부터는 인코더가 받아 주지 않아도 화면은 나간다
        let _ = set(kVTCompressionPropertyKey_ExpectedFrameRate, &CFNumber::new_f32(c.fps));
        // 키 프레임은 달라고 할 때만 만든다
        let _ = set(kVTCompressionPropertyKey_MaxKeyFrameInterval, &CFNumber::new_i32(1_000_000));
        let _ = set(kVTCompressionPropertyKey_ColorPrimaries, kCVImageBufferColorPrimaries_ITU_R_709_2);
        let _ = set(kVTCompressionPropertyKey_TransferFunction, kCVImageBufferTransferFunction_ITU_R_709_2);
        let _ = set(kVTCompressionPropertyKey_YCbCrMatrix, kCVImageBufferYCbCrMatrix_ITU_R_709_2);
    }
    limit(&session, c.bitrate, low_latency)?;
    // SAFETY: 살아 있는 세션이다
    let status = unsafe { session.prepare_to_encode_frames() };
    if status != 0 {
        return Err(failed("인코더를 준비하지 못했다", status));
    }
    Ok(session)
}

fn set(session: &VTCompressionSession, key: &CFString, value: &CFType) -> Result<()> {
    // SAFETY: 살아 있는 세션과 문서가 정한 형의 값을 넘긴다
    let status = unsafe { VTSessionSetProperty(session, key, Some(value)) };
    if status == 0 {
        return Ok(());
    }
    tracing::debug!(event = "encoder_property_refused", key = %key, status);
    Err(failed(&format!("인코더가 {key} 를 받지 않았다"), status))
}

fn limit(session: &VTCompressionSession, bitrate: u32, low_latency: bool) -> Result<()> {
    // SAFETY: 살아 있는 상수 글들이다
    unsafe {
        set(session, kVTCompressionPropertyKey_AverageBitRate, &CFNumber::new_i32(bitrate.min(i32::MAX as u32) as i32))?;
        if !low_latency {
            // 평균만 정하면 몇 초에 걸쳐 맞춰 화면이 크게 바뀔 때 몇 배로 튄다. 한순간(0.25초)의 바이트도 막는다
            let window = [CFNumber::new_i64(bitrate as i64 / 8 / 4 * 3 / 2), CFNumber::new_f64(0.25)];
            let _ = set(session, kVTCompressionPropertyKey_DataRateLimits, &CFArray::from_retained_objects(&window));
        }
    }
    Ok(())
}

impl VideoEncoder for Encoder {
    fn encode(&mut self, picture: &Picture<'_>, key: bool) -> Result<Option<Packet>> {
        autoreleasepool(|_| {
            let image = match picture.surface.and_then(|s| s.any().downcast_ref::<Frame>()) {
                Some(f) => f.0.clone(),
                None => upload(picture)?,
            };
            match self.encode_one(&image, key) {
                Ok(p) => Ok(p),
                Err(status) => {
                    // 잠자기에서 깨거나 GPU 가 바뀌면 세션이 못 쓰게 된다. 한 번 새로 만든다
                    warn!(event = "encode_failed", status, "인코더를 다시 연다");
                    self.session = open(self.codec, self.config, self.hardware, self.low_latency)?;
                    self.encode_one(&image, true).map_err(|s| failed("화면을 인코딩하지 못했다", s))
                }
            }
        })
    }

    fn set_bitrate(&mut self, bitrate: u32) -> Result<()> {
        self.config.bitrate = bitrate;
        limit(&self.session, bitrate, self.low_latency)
    }

    fn fast(&self) -> bool {
        self.hardware
    }

    fn name(&self) -> String {
        let how = if self.hardware { "하드웨어" } else { "아무거나" };
        format!("VideoToolbox ({how}, {})", if self.low_latency { "저지연" } else { "실시간" })
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: 우리만 쓰는 세션을 닫는다
        unsafe { self.session.invalidate() };
    }
}

/// CPU 에 있는 그림(BGRA)을 인코더가 받는 버퍼(NV12)로 옮긴다. BGRA 를 그대로 주면 VideoToolbox 가 넓은 범위(0~255)로 인코딩하는데,
/// 그 표시를 읽지 않는 디코더(OpenH264 등)에서는 색이 진해진다. 그래서 여기서 좁은 범위로 바꿔 넣는다
fn upload(picture: &Picture<'_>) -> Result<CFRetained<CVPixelBuffer>> {
    let mut own = Vec::new();
    let mut yuv = Decoded::default();
    bgra_to_i420(&picture.pixels(&mut own)?, &mut yuv);
    let (w, h) = (yuv.width as usize, yuv.height as usize);
    let mut out = std::ptr::null_mut();
    let empty = dict(&[]);
    // SAFETY: 살아 있는 상수 글과 사전, 결과를 받을 자리를 넘긴다
    let status = unsafe {
        let options = dict(&[(kCVPixelBufferIOSurfacePropertiesKey, &empty)]);
        CVPixelBufferCreate(None, w, h, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, Some(options.as_opaque()), NonNull::from(&mut out))
    };
    // SAFETY: 성공하면 참조를 하나 넘겨받는다
    let buffer = NonNull::new(out).filter(|_| status == 0).map(|b| unsafe { CFRetained::from_raw(b) }).ok_or_else(|| failed("그림을 담을 자리를 만들지 못했다", status))?;
    let colors: Vec<u8> = yuv.u.iter().zip(&yuv.v).flat_map(|(u, v)| [*u, *v]).collect();
    // SAFETY: 우리만 가진 버퍼를 잠그고 판마다 그 줄 길이 안에서만 쓴 뒤 같은 옵션으로 푼다. 색 판의 한 줄도 w 바이트다
    unsafe {
        let status = CVPixelBufferLockBaseAddress(&buffer, CVPixelBufferLockFlags::empty());
        if status != 0 {
            return Err(failed("그림을 담지 못했다", status));
        }
        for (i, plane) in [&yuv.y, &colors].into_iter().enumerate() {
            let (base, stride) = (CVPixelBufferGetBaseAddressOfPlane(&buffer, i).cast::<u8>(), CVPixelBufferGetBytesPerRowOfPlane(&buffer, i));
            for (y, row) in plane.chunks_exact(w).enumerate() {
                std::ptr::copy_nonoverlapping(row.as_ptr(), base.add(y * stride), w);
            }
        }
        CVPixelBufferUnlockBaseAddress(&buffer, CVPixelBufferLockFlags::empty());
    }
    Ok(buffer)
}

const START: [u8; 4] = [0, 0, 0, 1];

/// 인코딩한 한 장을 Annex B 로. 키 프레임 앞에는 매개변수 묶음(VPS · SPS · PPS)을 붙인다
fn annex_b(codec: Codec, sample: &CMSampleBuffer) -> std::result::Result<Packet, i32> {
    // SAFETY: 살아 있는 표본의 속성을 읽는다. 첨부 배열에는 글을 열쇠로 하는 사전만 들어 있다
    let (block, format, notes) = unsafe {
        let notes = sample.sample_attachments_array(false).map(|l| CFRetained::cast_unchecked::<CFArray<CFDictionary<CFString, CFType>>>(l));
        (sample.data_buffer().ok_or(-1)?, sample.format_description().ok_or(-1)?, notes)
    };
    // SAFETY: 살아 있는 상수 글이다
    let not_sync = notes.and_then(|n| n.get(0)).and_then(|d| d.get(unsafe { kCMSampleAttachmentKey_NotSync })).and_then(|v| as_int(&v));
    let key = not_sync.unwrap_or(0) == 0;
    // SAFETY: 살아 있는 버퍼의 길이다
    let mut raw = vec![0u8; unsafe { block.data_length() }];
    if let Some(to) = NonNull::new(raw.as_mut_ptr()).filter(|_| !raw.is_empty()) {
        // SAFETY: 읽을 길이만큼 자리를 잡아 뒀다
        let status = unsafe { block.copy_data_bytes(0, raw.len(), to.cast()) };
        if status != 0 {
            return Err(status);
        }
    }
    let (first, count, header) = parameter_set(codec, &format, 0)?;
    let mut data = Vec::with_capacity(raw.len() + 256);
    if key {
        for i in 0..count {
            let set = if i == 0 { first.clone() } else { parameter_set(codec, &format, i)?.0 };
            data.extend_from_slice(&START);
            data.extend_from_slice(&set);
        }
    }
    let mut rest = &raw[..];
    while rest.len() > header {
        let n = rest[..header].iter().fold(0usize, |n, b| n << 8 | *b as usize);
        let Some(unit) = rest.get(header..header + n) else { break };
        data.extend_from_slice(&START);
        data.extend_from_slice(unit);
        rest = &rest[header + n..];
    }
    Ok(Packet { key, data })
}

/// 매개변수 묶음 하나와, 모두 몇인지, 길이 머리가 몇 바이트인지
fn parameter_set(codec: Codec, format: &CMFormatDescription, i: usize) -> std::result::Result<(Vec<u8>, usize, usize), i32> {
    let (mut data, mut len, mut count, mut header) = (std::ptr::null(), 0, 0, 0);
    let get = match codec {
        Codec::H264 => CMVideoFormatDescriptionGetH264ParameterSetAtIndex,
        Codec::Hevc => CMVideoFormatDescriptionGetHEVCParameterSetAtIndex,
    };
    // SAFETY: 결과를 받을 자리들을 넘긴다. 받은 주소는 format 이 살아 있는 동안 유효해 바로 베낀다
    unsafe {
        let status = get(format, i, &mut data, &mut len, &mut count, &mut header);
        if status != 0 || data.is_null() {
            return Err(if status != 0 { status } else { -1 });
        }
        Ok((std::slice::from_raw_parts(data, len).to_vec(), count, header as usize))
    }
}

struct Decoder {
    codec: Codec,
    /// 지금 세션을 만든 매개변수 묶음
    sets: Vec<Vec<u8>>,
    format: Option<CFRetained<CMFormatDescription>>,
    session: Option<CFRetained<VTDecompressionSession>>,
}

// SAFETY: VideoToolbox 세션은 스레드에 매이지 않고, 한 번에 한 스레드만 쓴다 (`&mut self`)
unsafe impl Send for Decoder {}

/// 매개변수 묶음이면 몇 번째 자리인지
fn set_slot(codec: Codec, unit: &[u8]) -> Option<usize> {
    let first = *unit.first()?;
    match codec {
        Codec::H264 => match first & 0x1f {
            7 => Some(0),
            8 => Some(1),
            _ => None,
        },
        Codec::Hevc => match first >> 1 & 0x3f {
            32 => Some(0),
            33 => Some(1),
            34 => Some(2),
            _ => None,
        },
    }
}

/// Annex B 를 NAL 로 가른다
fn units(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i..i + 3] == [0, 0, 1] {
            starts.push((i, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    let ends = starts.iter().skip(1).map(|s| s.0).chain([data.len()]);
    let mut out = Vec::new();
    for (&(_, from), to) in starts.iter().zip(ends) {
        // 네 바이트 시작 코드의 첫 0 과 끝에 붙은 0 은 NAL 이 아니다
        let unit = &data[from..to];
        let len = unit.iter().rposition(|b| *b != 0).map_or(0, |p| p + 1);
        if len > 0 {
            out.push(&unit[..len]);
        }
    }
    out
}

impl Decoder {
    /// 새 매개변수 묶음으로 세션을 만든다
    fn open(&mut self, sets: Vec<Vec<u8>>) -> Result<()> {
        let pointers: Vec<NonNull<u8>> = sets.iter().map(|s| NonNull::from(&s[0])).collect();
        let sizes: Vec<usize> = sets.iter().map(Vec::len).collect();
        let (at, lens) = (NonNull::from(&pointers[0]), NonNull::from(&sizes[0]));
        let mut out: *const CMFormatDescription = std::ptr::null();
        // SAFETY: 묶음 수만큼의 주소 · 길이 배열과 결과를 받을 자리를 넘긴다
        let status = unsafe {
            match self.codec {
                Codec::H264 => CMVideoFormatDescriptionCreateFromH264ParameterSets(None, sets.len(), at, lens, 4, NonNull::from(&mut out)),
                Codec::Hevc => CMVideoFormatDescriptionCreateFromHEVCParameterSets(None, sets.len(), at, lens, 4, None, NonNull::from(&mut out)),
            }
        };
        // SAFETY: 성공하면 참조를 하나 넘겨받는다
        let format =
            NonNull::new(out.cast_mut()).filter(|_| status == 0).map(|f| unsafe { CFRetained::from_raw(f) }).ok_or_else(|| failed("영상 정보를 읽지 못했다", status))?;
        // SAFETY: 살아 있는 세션 · 정보를 넘긴다
        let keep = self.session.as_ref().is_some_and(|s| unsafe { s.can_accept_format_description(&format) });
        if !keep {
            self.close();
            let empty = dict(&[]);
            let format_type = CFNumber::new_i32(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange as i32);
            let mut out = std::ptr::null_mut();
            // SAFETY: 살아 있는 상수 글과 사전, 결과를 받을 자리를 넘긴다. 콜백은 장마다 따로 준다
            let status = unsafe {
                let to = dict(&[(kCVPixelBufferPixelFormatTypeKey, &format_type), (kCVPixelBufferIOSurfacePropertiesKey, &empty)]);
                VTDecompressionSession::create(None, &format, None, Some(to.as_opaque()), std::ptr::null(), NonNull::from(&mut out))
            };
            // SAFETY: 성공하면 참조를 하나 넘겨받는다
            let session =
                NonNull::new(out).filter(|_| status == 0).map(|s| unsafe { CFRetained::from_raw(s) }).ok_or_else(|| failed("디코더를 만들지 못했다", status))?;
            // SAFETY: 살아 있는 세션과 상수 글이다. 받아 주지 않아도 풀리기는 한다
            unsafe { VTSessionSetProperty(&session, kVTDecompressionPropertyKey_RealTime, Some(CFBoolean::new(true))) };
            self.session = Some(session);
        }
        self.format = Some(format);
        self.sets = sets;
        Ok(())
    }

    fn close(&mut self) {
        if let Some(s) = self.session.take() {
            // SAFETY: 우리만 쓰는 세션을 닫는다
            unsafe { s.invalidate() };
        }
    }

    fn decode_one(&mut self, data: &[u8]) -> Result<Option<Decoded>> {
        let mut sets: Vec<Option<&[u8]>> = vec![None; if self.codec == Codec::H264 { 2 } else { 3 }];
        // 길이 머리를 붙인 것
        let mut body = Vec::with_capacity(data.len() + 16);
        for unit in units(data) {
            match set_slot(self.codec, unit) {
                Some(i) => sets[i] = Some(unit),
                None => {
                    body.extend_from_slice(&(unit.len() as u32).to_be_bytes());
                    body.extend_from_slice(unit);
                }
            }
        }
        if let Some(sets) = sets.into_iter().collect::<Option<Vec<_>>>()
            && (self.session.is_none() || !sets.iter().eq(self.sets.iter()))
        {
            self.open(sets.into_iter().map(<[u8]>::to_vec).collect())?;
        }
        let (Some(session), Some(format)) = (&self.session, &self.format) else {
            return Err(ScreenError::Other("키 프레임이 아직 오지 않았다".into()));
        };
        if body.is_empty() {
            return Ok(None);
        }
        let sample = sample(&body, format)?;
        let (tell, told) = mpsc::channel();
        let done = RcBlock::new(move |status: i32, _: VTDecodeInfoFlags, image: *mut CVImageBuffer, _: CMTime, _: CMTime| {
            // SAFETY: 콜백 동안 살아 있는 그림의 참조를 하나 올린다
            let image = NonNull::new(image).map(|i| Frame(unsafe { CFRetained::retain(i) }));
            let _ = tell.send((status, image));
        });
        // SAFETY: 살아 있는 표본을 넘긴다. 비동기 옵션을 주지 않아 돌아오기 전에 블록이 불린다
        let status = unsafe { session.decode_frame_with_output_handler(&sample, VTDecodeFrameFlags::empty(), std::ptr::null_mut(), RcBlock::as_ptr(&done)) };
        let (status, image) = if status == 0 { told.try_recv().unwrap_or((0, None)) } else { (status, None) };
        if status != 0 {
            // 다음 키 프레임에서 세션을 새로 만든다
            self.close();
            return Err(failed("화면을 풀지 못했다", status));
        }
        image.map(|f| f.planes()).transpose()
    }
}

/// 디코더에 넣을 표본 한 장
fn sample(body: &[u8], format: &CMFormatDescription) -> Result<CFRetained<CMSampleBuffer>> {
    let mut block = std::ptr::null_mut();
    // SAFETY: 길이만큼 새로 잡은 버퍼를 만들고 그 안에 베낀다. 받은 것들은 참조를 하나 넘겨받는다
    unsafe {
        let mut status = CMBlockBuffer::create_with_memory_block(
            None,
            std::ptr::null_mut(),
            body.len(),
            kCFAllocatorDefault,
            std::ptr::null(),
            0,
            body.len(),
            kCMBlockBufferAssureMemoryNowFlag,
            NonNull::from(&mut block),
        );
        let block = NonNull::new(block).filter(|_| status == 0).map(|b| CFRetained::from_raw(b)).ok_or_else(|| failed("영상 버퍼를 만들지 못했다", status))?;
        status = CMBlockBuffer::replace_data_bytes(NonNull::from(&body[0]).cast(), &block, 0, body.len());
        let mut out = std::ptr::null_mut();
        if status == 0 {
            let size = body.len();
            status = CMSampleBuffer::create_ready(None, Some(&block), Some(format), 1, 0, std::ptr::null(), 1, &size, NonNull::from(&mut out));
        }
        NonNull::new(out).filter(|_| status == 0).map(|s| CFRetained::from_raw(s)).ok_or_else(|| failed("영상 표본을 만들지 못했다", status))
    }
}

impl VideoDecoder for Decoder {
    fn decode(&mut self, data: &[u8]) -> Result<Option<Decoded>> {
        autoreleasepool(|_| self.decode_one(data))
    }

    fn name(&self) -> String {
        "VideoToolbox".into()
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use thuminal_codec_openh264::OpenH264;

    use super::*;

    const SIZE: (u32, u32) = (640, 360);
    /// 네 구역의 색 (BGRA)
    const COLORS: [[u8; 4]; 4] = [[0, 0, 255, 255], [0, 255, 0, 255], [255, 0, 0, 255], [200, 200, 200, 255]];

    fn picture(shift: u32) -> Vec<u8> {
        let (w, h) = SIZE;
        (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .flat_map(|(x, y)| {
                let mut c = COLORS[(x * 2 / w + y * 2 / h * 2) as usize];
                // 가운데에 움직이는 줄무늬
                if (h / 3..h * 2 / 3).contains(&y) && (x + shift) % 16 < 8 {
                    c = [20, 20, 20, 255];
                }
                c
            })
            .collect()
    }

    fn near(d: &Decoded, i: usize) -> bool {
        let (w, h) = (d.width as usize, d.height as usize);
        let (x, y) = ([w / 8, w * 7 / 8][i % 2], [h / 8, h * 7 / 8][i / 2]);
        let (y0, u, v) = (d.y[y * w + x] as f32 - 16.0, d.u[y / 2 * w.div_ceil(2) + x / 2] as f32 - 128.0, d.v[y / 2 * w.div_ceil(2) + x / 2] as f32 - 128.0);
        let rgb = [1.164 * y0 + 1.793 * v, 1.164 * y0 - 0.213 * u - 0.533 * v, 1.164 * y0 + 2.112 * u];
        let want = COLORS[i];
        eprintln!("색 {i}: {rgb:?} (넣은 것 {:?})", [want[2], want[1], want[0]]);
        rgb.iter().zip([want[2], want[1], want[0]]).all(|(a, b)| (a - b as f32).abs() < 14.0)
    }

    /// CI 의 가상 맥에는 하드웨어 인코더가 없을 수 있어 소프트웨어도 받는다
    fn round_trip(codec: Codec, decoders: Vec<(&str, Box<dyn VideoDecoder>)>) {
        let config = EncoderConfig { width: SIZE.0, height: SIZE.1, fps: 60.0, bitrate: 4_000_000 };
        eprintln!("{codec:?} 하드웨어 인코더: {}", Encoder::new(codec, config, true).is_ok());
        let mut enc = Encoder::new(codec, config, false).unwrap();
        eprintln!("{codec:?} 저지연: {}", enc.low_latency);
        let (mut packets, mut spent) = (Vec::new(), Vec::new());
        for i in 0..30 {
            if i == 10 {
                enc.set_bitrate(1_000_000).unwrap();
            }
            let data = picture(i);
            let at = Instant::now();
            let p = enc.encode(&Picture::new(SIZE.0, SIZE.1, SIZE.0 as usize * 4, &data), i == 0 || i == 20).unwrap();
            spent.push(at.elapsed().as_micros());
            std::thread::sleep(std::time::Duration::from_millis(5));
            packets.extend(p.map(|p| (i, p)));
        }
        spent.sort();
        eprintln!("{codec:?} {}장, 인코딩 가운데값 {}us, 바이트 {:?}", packets.len(), spent[15], packets.iter().map(|(_, p)| p.data.len()).collect::<Vec<_>>());
        assert!(packets[0].1.key && packets[0].0 == 0);
        assert!(packets.iter().any(|(i, p)| *i == 20 && p.key), "달라고 한 키 프레임이 없다");
        assert!(packets.iter().all(|(i, p)| p.key == (*i == 0 || *i == 20)), "달라고 하지 않은 키 프레임이 있다");
        assert!(packets.iter().all(|(_, p)| p.data.starts_with(&START)));
        for (name, mut dec) in decoders {
            assert!(packets[1].1.key || dec.decode(&packets[1].1.data).is_err() || name == "openh264", "키 프레임 없이 풀렸다");
            let mut last = None;
            for (_, p) in &packets {
                last = dec.decode(&p.data).unwrap().or(last);
            }
            let last = last.unwrap();
            eprintln!("{codec:?} → {name}");
            assert_eq!((last.width, last.height), SIZE);
            assert!((0..4).all(|i| near(&last, i)), "{name} 의 색이 다르다");
        }
    }

    #[test]
    fn h264_is_readable_by_both_decoders() {
        let vt = VideoToolbox::new(Arc::new(OpenH264));
        round_trip(Codec::H264, vec![("videotoolbox", vt.decoder(Codec::H264).unwrap()), ("openh264", OpenH264.decoder(Codec::H264).unwrap())]);
    }

    #[test]
    fn hevc_round_trips() {
        let vt = VideoToolbox::new(Arc::new(OpenH264));
        round_trip(Codec::Hevc, vec![("videotoolbox", vt.decoder(Codec::Hevc).unwrap())]);
    }

    #[test]
    fn reads_openh264_streams() {
        let config = EncoderConfig { width: SIZE.0, height: SIZE.1, fps: 60.0, bitrate: 8_000_000 };
        let (_, mut enc) = OpenH264.encoder(&[Codec::H264], config).unwrap();
        let mut dec = VideoToolbox::new(Arc::new(OpenH264)).decoder(Codec::H264).unwrap();
        let mut last = None;
        for i in 0..10 {
            if let Some(p) = enc.encode(&Picture::new(SIZE.0, SIZE.1, SIZE.0 as usize * 4, &picture(i)), i == 0).unwrap() {
                last = dec.decode(&p.data).unwrap().or(last);
            }
        }
        let last = last.unwrap();
        assert!((0..4).all(|i| near(&last, i)));
    }

    #[test]
    fn always_gives_an_encoder() {
        let vt = VideoToolbox::new(Arc::new(OpenH264));
        let config = EncoderConfig { width: 1920, height: 1080, fps: 60.0, bitrate: 8_000_000 };
        let (codec, _) = vt.encoder(&[Codec::Hevc, Codec::H264], config).unwrap();
        eprintln!("고른 코덱 {codec:?}, 푸는 코덱 {:?}", vt.decodes());
        assert_eq!(vt.encoder(&[Codec::H264], config).unwrap().0, Codec::H264);
    }

    #[test]
    fn splits_units() {
        assert_eq!(units(&[0, 0, 0, 1, 7, 1, 0, 0, 1, 8, 2, 0, 0, 0, 1, 5, 0, 3]), [&[7u8, 1][..], &[8, 2], &[5, 0, 3]]);
        assert!(units(&[]).is_empty() && units(&[0, 0, 1]).is_empty());
    }

    #[test]
    fn keeps_h264_within_its_level() {
        assert_eq!(encoded_size(Codec::H264, 2880, 1800), (2880, 1800));
        assert_eq!(encoded_size(Codec::Hevc, 5120, 2880), (5120, 2880));
        for (w, h) in [(5120, 2880), (6016, 3384), (2880, 5120), (5120, 1440)] {
            let (a, b) = encoded_size(Codec::H264, w, h);
            assert!(a.max(b) <= 4096 && a * b <= 4096 * 2304 && a % 2 == 0 && b % 2 == 0, "{a}x{b}");
            assert!((a as f64 / b as f64 - w as f64 / h as f64).abs() < 0.01, "{a}x{b}");
        }
    }
}
