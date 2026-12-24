//! Media Foundation 인코더.
//!
//! NVIDIA · AMD · Intel 드라이버가 함께 까는 하드웨어 인코더를 쓴다. 그림은 GPU 안에서 NV12 로 바꿔 그대로 넘긴다.
//! 한 장을 넣으면 그 장이 바로 나와야 한다. 다음 장을 넣어야 나오는 인코더는 [`MfEncoder::check`] 에서 거른다.

use std::mem::ManuallyDrop;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use thuminal_screen_core::{Codec, EncoderConfig, Packet, Picture, Result, ScreenError, VideoEncoder};
use windows::Win32::Graphics::Direct3D11::{D3D11_BIND_FLAG, D3D11_BIND_RENDER_TARGET, D3D11_BIND_VIDEO_ENCODER, ID3D11Texture2D};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Variant::VARIANT;
use windows::core::{GUID, Interface};

use super::mf::{Listener, Mf, name, pair, subtype};
use super::nal::{has_header, is_annex_b, is_key};
use crate::gpu::{Gpu, Painter, Texture};
use crate::system::failed;

/// 드라이버를 깨우는 첫 장은 오래 걸린다
const FIRST: Duration = Duration::from_secs(3);
/// 써 볼 때 두 번째 장부터 이보다 늦으면 쓰지 않는다
const LATE: Duration = Duration::from_millis(300);
/// 쓰는 동안 이만큼 답이 없으면 멈춘 것으로 본다. 게임이 GPU 를 다 쓰는 동안은 느려질 수 있다
const STUCK: Duration = Duration::from_secs(2);
/// 번갈아 쓰는 NV12 그림 수
const RING: usize = 3;

/// 연 코덱. 버리면 드라이버의 자원까지 닫는다
pub struct Open {
    activate: IMFActivate,
    pub transform: IMFTransform,
}

impl Open {
    pub fn new(activate: &IMFActivate) -> windows::core::Result<Self> {
        // SAFETY: 목록에서 받은 것을 연다
        Ok(Self { activate: activate.clone(), transform: unsafe { activate.ActivateObject() }? })
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: 이 값이 연 것이다. 닫아야 하드웨어 코덱이 알림을 멈추고 서로 물린 참조를 놓는다
        unsafe {
            if let Ok(s) = self.transform.cast::<IMFShutdown>() {
                let _ = s.Shutdown();
            }
            let _ = self.activate.ShutdownObject();
        }
    }
}

/// 꺼낸 결과
pub enum Out {
    Sample(IMFSample),
    /// 형식이 바뀌었다. 다시 정하고 또 꺼낸다
    Changed,
    Empty,
}

/// 결과 하나를 꺼낸다. 코덱이 담을 곳을 주지 않으면 `own` 에 담는다
pub fn pull(transform: &IMFTransform, stream: u32, own: Option<IMFSample>) -> windows::core::Result<Out> {
    let mut out = [MFT_OUTPUT_DATA_BUFFER { dwStreamID: stream, pSample: ManuallyDrop::new(own), ..Default::default() }];
    let mut status = 0;
    // SAFETY: 결과 칸 하나를 넘긴다. 그 안의 참조 둘은 바로 아래에서 넘겨받는다
    let done = unsafe { transform.ProcessOutput(0, &mut out, &mut status) };
    let [out] = out;
    let sample = ManuallyDrop::into_inner(out.pSample);
    drop(ManuallyDrop::into_inner(out.pEvents));
    match done {
        Ok(()) => Ok(sample.map_or(Out::Empty, Out::Sample)),
        Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => Ok(Out::Changed),
        Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(Out::Empty),
        Err(e) => Err(e),
    }
}

pub struct MfEncoder {
    mf: &'static Mf,
    codec: Codec,
    name: String,
    gpu: Rc<Gpu>,
    painter: Painter,
    /// 그림이 있는 GPU 라서 골랐다. 그림이 다른 GPU 로 옮겨 가면 다시 골라야 한다
    here: bool,
    /// 다른 곳에 있는 그림을 올려 두는 곳
    uploaded: Option<Texture>,
    pixels: Vec<u8>,
    ring: Vec<ID3D11Texture2D>,
    at: usize,
    open: Open,
    settings: ICodecAPI,
    /// 하드웨어 인코더는 할 일을 알림으로 준다. CPU 인코더는 부른 자리에서 끝난다
    events: Option<Receiver<windows::core::Result<MF_EVENT_TYPE>>>,
    /// 더 받겠다고 한 장 수와 꺼낼 수 있는 장 수
    wants: u32,
    ready: u32,
    input: u32,
    output: u32,
    size: (u32, u32),
    duration: i64,
    started: Instant,
    last: i64,
}

impl MfEncoder {
    pub fn new(mf: &'static Mf, activate: &IMFActivate, codec: Codec, gpu: Rc<Gpu>, here: bool, c: EncoderConfig) -> Result<Self> {
        let f = failed("하드웨어 인코더를 열지 못했다");
        let painter = Painter::new(&gpu)?;
        if !painter.can_nv12() {
            return Err(ScreenError::Other("이 GPU 는 NV12 에 그리지 못한다".into()));
        }
        let size = (c.width & !1, c.height & !1);
        let open = Open::new(activate).map_err(&f)?;
        let t = &open.transform;
        // SAFETY: 모두 살아 있는 COM 개체이고, 넘기는 형식과 값은 부르는 동안 산다. 장치 관리자는 코덱이 참조를 가진다
        let (settings, is_async, input, output, bind) = unsafe {
            let attributes = t.GetAttributes().ok();
            let has = |key: &GUID| attributes.as_ref().is_some_and(|a| a.GetUINT32(key).is_ok_and(|v| v != 0));
            let is_async = has(&MF_TRANSFORM_ASYNC);
            if let Some(a) = &attributes {
                if is_async {
                    a.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1).map_err(&f)?;
                }
                let _ = a.SetUINT32(&MF_LOW_LATENCY, 1);
            }
            if has(&MF_SA_D3D11_AWARE) {
                let manager = mf.manager(&gpu).map_err(&f)?;
                t.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize).map_err(&f)?;
            }
            let (mut input, mut output) = ([0], [0]);
            if t.GetStreamIDs(&mut input, &mut output).is_err() {
                (input, output) = ([0], [0]);
            }
            let settings: ICodecAPI = t.cast().map_err(&f)?;
            // 형식을 정하기 전에 정해야 하는 드라이버와 뒤에 정해야 하는 드라이버가 있어 두 번 한다
            tune(&settings, &c);
            let describe = |subtype: &GUID| -> windows::core::Result<IMFMediaType> {
                let m = mf.video_type(subtype)?;
                m.SetUINT64(&MF_MT_FRAME_SIZE, pair(size.0, size.1))?;
                m.SetUINT64(&MF_MT_FRAME_RATE, pair((c.fps * 1000.0).round() as u32, 1000))?;
                m.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
                m.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
                m.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
                m.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
                m.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
                Ok(m)
            };
            let profiles: &[i32] = match codec {
                Codec::H264 => &[eAVEncH264VProfile_High.0, eAVEncH264VProfile_Main.0],
                Codec::Hevc => &[eAVEncH265VProfile_Main_420_8.0],
            };
            let mut set = Ok(());
            for profile in profiles {
                let m = describe(&subtype(codec)).map_err(&f)?;
                m.SetUINT32(&MF_MT_AVG_BITRATE, c.bitrate).map_err(&f)?;
                m.SetUINT32(&MF_MT_VIDEO_PROFILE, *profile as u32).map_err(&f)?;
                set = t.SetOutputType(output[0], &m, 0);
                if set.is_ok() {
                    break;
                }
            }
            set.map_err(failed("이 크기로 인코딩하지 못한다"))?;
            t.SetInputType(input[0], &describe(&MFVideoFormat_NV12).map_err(&f)?, 0).map_err(failed("NV12 를 받지 않는다"))?;
            tune(&settings, &c);
            let asked = t.GetInputStreamAttributes(input[0]).and_then(|a| a.GetUINT32(&MF_SA_D3D11_BINDFLAGS)).unwrap_or(0);
            (settings, is_async, input[0], output[0], D3D11_BIND_FLAG(asked as i32))
        };
        let make = |bind| (0..RING).map(|_| gpu.texture(size.0, size.1, DXGI_FORMAT_NV12, bind)).collect::<Result<Vec<_>>>();
        let ring = make(D3D11_BIND_RENDER_TARGET | bind).or_else(|_| make(D3D11_BIND_RENDER_TARGET | D3D11_BIND_VIDEO_ENCODER)).or_else(|_| make(D3D11_BIND_RENDER_TARGET))?;
        let events = if is_async {
            let (tx, rx) = channel();
            t.cast().and_then(|from| Listener::start(from, tx)).map_err(&f)?;
            Some(rx)
        } else {
            None
        };
        // SAFETY: 형식을 정한 코덱에 시작을 알린다
        unsafe {
            t.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0).map_err(&f)?;
            t.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).map_err(&f)?;
        }
        Ok(Self {
            mf,
            codec,
            name: name(activate),
            gpu,
            painter,
            here,
            uploaded: None,
            pixels: Vec::new(),
            ring,
            at: 0,
            open,
            settings,
            events,
            wants: 0,
            ready: 0,
            input,
            output,
            size,
            duration: (10_000_000.0 / f64::from(c.fps.max(1.0))) as i64,
            started: Instant::now(),
            last: -1,
        })
    }

    /// 진짜 화면으로 몇 장 만들어 본다. 첫 장이 키 프레임이고, 넣는 대로 나오고, 달라고 할 때 키 프레임을 줘야 한다
    pub fn check(&mut self, picture: &Picture<'_>) -> Result<()> {
        let bad = |why: &str| Err(ScreenError::Other(why.into()));
        if !self.one(picture, true, FIRST)?.key {
            return bad("첫 장이 키 프레임이 아니다");
        }
        self.one(picture, false, LATE)?;
        if !self.one(picture, true, LATE)?.key {
            return bad("키 프레임을 달라고 해도 주지 않는다");
        }
        Ok(())
    }

    /// 이 그림을 넣을 수 있다. 아니면 인코더를 새로 골라야 한다
    pub fn fits(&self, picture: &Picture<'_>) -> Result<()> {
        if (picture.width & !1, picture.height & !1) != self.size {
            return Err(ScreenError::Other("그림의 크기가 바뀌었다".into()));
        }
        let moved = picture.surface.and_then(|s| s.any().downcast_ref::<Texture>()).is_some_and(|t| !t.gpu.is(&self.gpu));
        if self.here && moved { Err(ScreenError::Other("그림이 다른 GPU 장치로 옮겨 갔다".into())) } else { Ok(()) }
    }

    pub fn lost(&self) -> bool {
        self.gpu.lost().is_some()
    }

    /// 인코더의 GPU 에 있는 BGRA 그림
    fn source(&mut self, picture: &Picture<'_>) -> Result<ID3D11Texture2D> {
        if let Some(t) = picture.surface.and_then(|s| s.any().downcast_ref::<Texture>()).filter(|t| t.gpu.is(&self.gpu)) {
            return Ok(t.texture.clone());
        }
        let p = picture.pixels(&mut self.pixels)?;
        if self.uploaded.as_ref().is_none_or(|t| (t.width, t.height) != (p.width, p.height)) {
            self.uploaded = Some(Texture::new(&self.gpu, p.width, p.height)?);
        }
        let Some(t) = &self.uploaded else { unreachable!("바로 위에서 만들었다") };
        t.write(&p);
        Ok(t.texture.clone())
    }

    fn sample(&mut self, picture: &Picture<'_>) -> Result<IMFSample> {
        let source = self.source(picture)?;
        self.at = (self.at + 1) % self.ring.len();
        let target = &self.ring[self.at];
        self.painter.nv12(&source, target, self.size.0, self.size.1)?;
        let f = failed("인코더에 줄 그림을 만들지 못했다");
        let sample = self.mf.surface_buffer(target).and_then(|b| self.mf.sample_of(&b)).map_err(&f)?;
        // 시각은 진짜 흐른 시간이고 늘 앞으로 간다. 멈춰 있던 화면 다음 장에 비트를 더 쓰게 한다
        self.last = (self.started.elapsed().as_nanos() as i64 / 100).max(self.last + 1);
        // SAFETY: 막 만든 개체에 값을 적는다. 그린 것을 GPU 에 바로 보낸다
        unsafe {
            sample.SetSampleTime(self.last).map_err(&f)?;
            sample.SetSampleDuration(self.duration).map_err(&f)?;
            self.gpu.context.Flush();
        }
        Ok(sample)
    }

    /// 알림을 `done` 이 될 때까지 받는다
    #[allow(non_upper_case_globals)]
    fn listen(&mut self, until: Instant, done: impl Fn(&Self) -> bool) -> Result<()> {
        while !done(self) {
            let Some(events) = &self.events else { return Ok(()) };
            match events.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(Ok(METransformNeedInput)) => self.wants += 1,
                Ok(Ok(METransformHaveOutput)) => self.ready += 1,
                Ok(Ok(_)) => {}
                Ok(Err(e)) => return Err(failed("하드웨어 인코더가 멈췄다")(e)),
                Err(RecvTimeoutError::Timeout) => return Err(ScreenError::Other("하드웨어 인코더가 제때 답하지 않는다".into())),
                Err(RecvTimeoutError::Disconnected) => return Err(ScreenError::Other("하드웨어 인코더가 닫혔다".into())),
            }
        }
        Ok(())
    }

    /// 한 장을 넣고 그 장이 나올 때까지 기다린다
    fn one(&mut self, picture: &Picture<'_>, key: bool, limit: Duration) -> Result<Packet> {
        let until = Instant::now() + limit;
        let sample = self.sample(picture)?;
        if key {
            set(&self.settings, &CODECAPI_AVEncVideoForceKeyFrame, 1u32).map_err(failed("키 프레임을 만들 수 없다"))?;
        }
        if self.events.is_some() {
            self.listen(until, |me| me.wants > 0)?;
            self.wants -= 1;
        }
        // SAFETY: 살아 있는 코덱과 그림이다. 코덱이 참조를 하나 더 가진다
        unsafe { self.open.transform.ProcessInput(self.input, &sample, 0) }.map_err(failed("인코더가 그림을 받지 않는다"))?;
        let mut data = loop {
            if self.events.is_some() {
                self.listen(until, |me| me.ready > 0)?;
                self.ready -= 1;
            }
            match self.pull()? {
                Out::Sample(s) => {
                    let data = bytes(&s).map_err(failed("인코딩한 것을 읽지 못했다"))?;
                    if !data.is_empty() {
                        break data;
                    }
                }
                Out::Changed => {}
                Out::Empty if self.events.is_some() => {}
                Out::Empty => return Err(ScreenError::Other("인코더가 프레임을 내놓지 않았다".into())),
            }
        };
        if !is_annex_b(&data) {
            return Err(ScreenError::Other("인코더의 출력이 Annex B 가 아니다".into()));
        }
        let key = is_key(self.codec, &data);
        if key && !has_header(self.codec, &data) {
            let mut whole = self.header()?;
            whole.append(&mut data);
            data = whole;
        }
        Ok(Packet { key, data })
    }

    fn pull(&self) -> Result<Out> {
        let f = failed("인코딩하지 못했다");
        let t = &self.open.transform;
        // SAFETY: 읽기와, 코덱이 준 형식을 그대로 돌려주는 것이다
        unsafe {
            let info = t.GetOutputStreamInfo(self.output).map_err(&f)?;
            let provides = info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32 != 0;
            let own = if provides { None } else { Some(self.mf.buffer(info.cbSize.max(1 << 20)).and_then(|b| self.mf.sample_of(&b)).map_err(&f)?) };
            let out = pull(t, self.output, own).map_err(&f)?;
            if matches!(out, Out::Changed) {
                let next = t.GetOutputAvailableType(self.output, 0).map_err(&f)?;
                t.SetOutputType(self.output, &next, 0).map_err(&f)?;
            }
            Ok(out)
        }
    }

    /// 스트림에 넣지 않는 드라이버를 위해, 형식에 적힌 머리말(SPS · PPS)을 읽는다
    fn header(&self) -> Result<Vec<u8>> {
        // SAFETY: 크기를 물어 그만큼의 자리에 받는다
        unsafe {
            let t = self.open.transform.GetOutputCurrentType(self.output).map_err(failed("형식을 읽지 못했다"))?;
            let mut out = vec![0; t.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER).map_err(failed("머리말이 없다"))? as usize];
            t.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut out, None).map_err(failed("머리말이 없다"))?;
            if is_annex_b(&out) { Ok(out) } else { Err(ScreenError::Other("머리말이 Annex B 가 아니다".into())) }
        }
    }
}

impl VideoEncoder for MfEncoder {
    fn encode(&mut self, picture: &Picture<'_>, key: bool) -> Result<Option<Packet>> {
        self.one(picture, key, STUCK).map(Some)
    }

    fn set_bitrate(&mut self, bitrate: u32) -> Result<()> {
        set(&self.settings, &CODECAPI_AVEncCommonMeanBitRate, bitrate).map_err(failed("비트레이트를 바꾸지 못한다"))?;
        let _ = set(&self.settings, &CODECAPI_AVEncCommonBufferSize, bucket(bitrate));
        Ok(())
    }

    fn name(&self) -> String {
        format!("{} ({})", self.name, self.gpu.name)
    }
}

/// 한꺼번에 써도 되는 비트. 4분의 1초치면 창이 통째로 바뀌는 장은 크게 쓰고, 길을 오래 막지는 않는다
fn bucket(bitrate: u32) -> u32 {
    bitrate / 4
}

fn set(settings: &ICodecAPI, key: &GUID, value: impl Into<VARIANT>) -> windows::core::Result<()> {
    // SAFETY: 값은 부르는 동안 산다
    unsafe { settings.SetValue(key, &value.into()) }
}

/// 저지연 설정. 드라이버마다 되는 것이 달라 안 되는 것은 지나간다. 꼭 돼야 하는 것은 [`MfEncoder::check`] 가 결과로 본다
fn tune(settings: &ICodecAPI, c: &EncoderConfig) {
    let _ = set(settings, &CODECAPI_AVEncCommonRateControlMode, eAVEncCommonRateControlMode_CBR.0 as u32);
    let _ = set(settings, &CODECAPI_AVEncCommonMeanBitRate, c.bitrate);
    let _ = set(settings, &CODECAPI_AVEncCommonBufferSize, bucket(c.bitrate));
    let _ = set(settings, &CODECAPI_AVLowLatencyMode, true);
    let _ = set(settings, &CODECAPI_AVEncMPVDefaultBPictureCount, 0u32);
    let _ = set(settings, &CODECAPI_AVEncCommonAllowFrameDrops, false);
    // 키 프레임은 달라고 할 때만 만든다
    let _ = set(settings, &CODECAPI_AVEncMPVGOPSize, 60 * 60 * 10u32);
}

fn bytes(sample: &IMFSample) -> windows::core::Result<Vec<u8>> {
    // SAFETY: 연 버퍼에서 알려 준 길이만큼 베끼고 닫는다
    unsafe {
        let b = sample.ConvertToContiguousBuffer()?;
        let (mut from, mut len) = (std::ptr::null_mut(), 0);
        b.Lock(&mut from, None, Some(&mut len))?;
        let out = if len == 0 { Vec::new() } else { std::slice::from_raw_parts(from, len as usize).to_vec() };
        b.Unlock()?;
        Ok(out)
    }
}
