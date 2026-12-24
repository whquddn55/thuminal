//! Media Foundation 디코더. 그래픽 카드가 풀고(DXVA), 푼 그림을 내려받아 준다.

use std::rc::Rc;
use std::time::{Duration, Instant};

use thuminal_screen_core::{Codec, Decoded, Result, ScreenError, VideoDecoder};
use windows::Win32::Graphics::Direct3D11::{D3D11_BOX, D3D11_DECODER_PROFILE_H264_VLD_NOFGT, D3D11_DECODER_PROFILE_HEVC_VLD_MAIN, D3D11_TEXTURE2D_DESC, D3D11_VIDEO_DECODER_DESC, ID3D11Texture2D, ID3D11VideoDevice};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12;
use windows::Win32::Media::MediaFoundation::*;
use windows::core::Interface;

use super::encoder::{Open, Out, pull};
use super::mf::{Mf, name, subtype};
use super::nal::frames;
use crate::gpu::Gpu;
use crate::system::failed;

/// 이 크기까지 풀 수 있어야 GPU 디코더를 쓴다
const LARGEST: (u32, u32) = (3840, 2160);

/// 바로 달라고 해도 안에서 다른 스레드가 푸느라 한 박자 늦게 내놓는 디코더가 있다. 이만큼은 기다린다
const SETTLE: Duration = Duration::from_millis(12);

/// 이 GPU 가 그 코덱을 4K 까지 푼다
pub fn accelerates(gpu: &Gpu, codec: Codec) -> bool {
    let Ok(device) = gpu.device.cast::<ID3D11VideoDevice>() else { return false };
    let profile = match codec {
        Codec::H264 => D3D11_DECODER_PROFILE_H264_VLD_NOFGT,
        Codec::Hevc => D3D11_DECODER_PROFILE_HEVC_VLD_MAIN,
    };
    let desc = D3D11_VIDEO_DECODER_DESC { Guid: profile, SampleWidth: LARGEST.0, SampleHeight: LARGEST.1, OutputFormat: DXGI_FORMAT_NV12 };
    // SAFETY: 설명을 주고 값을 읽기만 한다
    unsafe { device.CheckVideoDecoderFormat(&profile, DXGI_FORMAT_NV12).is_ok_and(|b| b.as_bool()) && device.GetVideoDecoderConfigCount(&desc).is_ok_and(|n| n > 0) }
}

pub struct MfDecoder {
    mf: &'static Mf,
    name: String,
    /// 없으면 CPU 로 푼다 (시험용)
    gpu: Option<Rc<Gpu>>,
    open: Open,
    /// 내려받는 그림과 그 크기
    staging: Option<(ID3D11Texture2D, u32, u32)>,
    /// 버퍼의 크기(16의 배수로 늘어나 있다)와 그 안에서 보이는 자리
    size: (u32, u32),
    shown: (u32, u32, u32, u32),
    clock: i64,
}

// SAFETY: 안에 든 것은 모두 이 값만 가진 것이고(`Gpu` 의 `Rc` 도 여기서 만들어 밖에 주지 않는다), COM 개체는 MTA 에서 만들어 어느 스레드에서든 부를 수 있다
unsafe impl Send for MfDecoder {}

impl MfDecoder {
    pub fn new(mf: &'static Mf, codec: Codec, gpu: Option<Rc<Gpu>>) -> Result<Self> {
        let f = failed("디코더를 열지 못했다");
        let list = mf.find(MFT_CATEGORY_VIDEO_DECODER, MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER, Some(subtype(codec)), None, None).map_err(&f)?;
        let activate = list.first().ok_or_else(|| ScreenError::Other(format!("이 Windows 에 {codec:?} 디코더가 없다")))?;
        let open = Open::new(activate).map_err(&f)?;
        let t = &open.transform;
        // SAFETY: 살아 있는 개체들이고, 넘기는 것은 부르는 동안 산다. 장치 관리자는 코덱이 참조를 가진다
        unsafe {
            if let Some(gpu) = &gpu {
                let manager = mf.manager(gpu).map_err(&f)?;
                t.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize).map_err(failed("디코더가 GPU 를 쓰지 못한다"))?;
            }
            // 풀린 차례대로 바로 준다. 우리 인코더는 순서를 바꾸지 않는다
            if let Ok(a) = t.GetAttributes() {
                let _ = a.SetUINT32(&MF_LOW_LATENCY, 1);
            }
            if let Ok(api) = t.cast::<ICodecAPI>() {
                let _ = api.SetValue(&CODECAPI_AVLowLatencyMode, &1u32.into());
            }
            t.SetInputType(0, &mf.video_type(&subtype(codec)).map_err(&f)?, 0).map_err(&f)?;
        }
        let mut me = Self { mf, name: name(activate), gpu, open, staging: None, size: (0, 0), shown: (0, 0, 0, 0), clock: 0 };
        // 첫 프레임을 봐야 형식을 아는 디코더도 있다. 그때는 형식이 바뀌었다고 알려 준다
        let _ = me.choose();
        // SAFETY: 시작을 알린다
        unsafe {
            me.open.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0).map_err(&f)?;
            me.open.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).map_err(&f)?;
        }
        Ok(me)
    }

    /// 내장 견본을 풀어 색까지 본다
    pub fn check(&mut self, codec: Codec) -> Result<()> {
        let data: &[u8] = match codec {
            Codec::H264 => include_bytes!("sample.h264"),
            Codec::Hevc => include_bytes!("sample.h265"),
        };
        for (n, frame) in frames(codec, data).into_iter().enumerate() {
            let d = self.decode(frame)?.ok_or_else(|| ScreenError::Other(format!("견본의 {n}번째 프레임이 바로 풀리지 않는다")))?;
            if (d.width, d.height) != (320, 192) {
                return Err(ScreenError::Other(format!("견본의 크기가 {}×{} 로 풀렸다", d.width, d.height)));
            }
            // 왼쪽은 붉은색, 오른쪽은 푸른색이다
            for (x, want) in [(80, [0xd0, 0x30, 0x20]), (240, [0x20, 0x40, 0x80])] {
                let got = thuminal_screen_core::convert::rgb_at(&d, x, 96);
                if got.iter().zip(want).any(|(a, b)| a.abs_diff(b) > 12) {
                    return Err(ScreenError::Other(format!("견본의 색이 {want:?} 가 아니라 {got:?} 다")));
                }
            }
        }
        Ok(())
    }

    /// 나오는 형식을 NV12 로 정하고 크기를 읽는다
    fn choose(&mut self) -> Result<()> {
        let f = failed("디코더의 형식을 정하지 못했다");
        let t = &self.open.transform;
        for n in 0.. {
            // SAFETY: 디코더가 준 형식을 읽고 그대로 돌려준다. 자리 정보는 구조체 하나의 크기만큼 받는다
            unsafe {
                let m = t.GetOutputAvailableType(0, n).map_err(&f)?;
                if m.GetGUID(&MF_MT_SUBTYPE).map_err(&f)? != MFVideoFormat_NV12 {
                    continue;
                }
                t.SetOutputType(0, &m, 0).map_err(&f)?;
                let size = m.GetUINT64(&MF_MT_FRAME_SIZE).map_err(&f)?;
                self.size = ((size >> 32) as u32, size as u32);
                let mut area = [0; size_of::<MFVideoArea>()];
                self.shown = match m.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut area, None) {
                    Ok(()) => {
                        let a: MFVideoArea = std::mem::transmute(area);
                        (a.OffsetX.value.max(0) as u32, a.OffsetY.value.max(0) as u32, a.Area.cx.max(0) as u32, a.Area.cy.max(0) as u32)
                    }
                    Err(_) => (0, 0, self.size.0, self.size.1),
                };
                return Ok(());
            }
        }
        unreachable!("형식이 다 떨어지면 오류를 준다")
    }

    fn drain(&mut self) -> Result<Option<Decoded>> {
        let f = failed("프레임을 풀지 못했다");
        let (mut last, from) = (None, Instant::now());
        loop {
            // SAFETY: 읽기만 한다
            let info = unsafe { self.open.transform.GetOutputStreamInfo(0) }.map_err(&f)?;
            let provides = info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32 != 0;
            let own = if provides { None } else { Some(self.mf.buffer(info.cbSize.max(16)).and_then(|b| self.mf.sample_of(&b)).map_err(&f)?) };
            match pull(&self.open.transform, 0, own).map_err(&f)? {
                Out::Sample(s) => last = Some(self.read(&s)?),
                Out::Changed => self.choose()?,
                Out::Empty if last.is_none() && from.elapsed() < SETTLE => std::thread::sleep(Duration::from_millis(1)),
                Out::Empty => return Ok(last),
            }
        }
    }

    fn read(&mut self, sample: &IMFSample) -> Result<Decoded> {
        let f = failed("푼 그림을 읽지 못했다");
        // SAFETY: 살아 있는 개체들이다. 받은 그림은 참조 하나를 넘겨받은 것이다
        let (buffer, texture) = unsafe {
            let buffer = sample.GetBufferByIndex(0).map_err(&f)?;
            let texture = buffer.cast::<IMFDXGIBuffer>().ok().and_then(|b| {
                let mut raw = std::ptr::null_mut();
                b.GetResource(&ID3D11Texture2D::IID, &mut raw).ok()?;
                Some((ID3D11Texture2D::from_raw(raw), b.GetSubresourceIndex().ok()?))
            });
            (buffer, texture)
        };
        if let (Some(gpu), Some((texture, index))) = (self.gpu.clone(), texture) {
            return self.download(&gpu, &texture, index);
        }
        // SAFETY: 연 동안만 읽는다. NV12 는 밝기 `높이` 줄 뒤에 색 `높이/2` 줄이 같은 폭으로 이어진다
        unsafe {
            let (mut from, mut pitch) = (std::ptr::null_mut(), 0);
            if let Ok(b) = buffer.cast::<IMF2DBuffer>() {
                b.Lock2D(&mut from, &mut pitch).map_err(&f)?;
                let out = self.planes(from, pitch as usize, self.size.1 as usize);
                let _ = b.Unlock2D();
                return Ok(out);
            }
            let mut len = 0;
            buffer.Lock(&mut from, None, Some(&mut len)).map_err(&f)?;
            let (w, h) = (self.size.0 as usize, self.size.1 as usize);
            let out = if len as usize >= w * h * 3 / 2 { Ok(self.planes(from, w, h)) } else { Err(ScreenError::Other("푼 그림이 모자라다".into())) };
            let _ = buffer.Unlock();
            out
        }
    }

    /// GPU 에 있는 NV12 그림을 내려받는다
    fn download(&mut self, gpu: &Gpu, texture: &ID3D11Texture2D, index: u32) -> Result<Decoded> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: 읽기만 한다
        unsafe { texture.GetDesc(&mut desc) };
        let (w, h) = (desc.Width, desc.Height);
        if self.shown.0 + self.shown.2 > w || self.shown.1 + self.shown.3 > h {
            return Err(ScreenError::Other("푼 그림이 모자라다".into()));
        }
        let staging = match &self.staging {
            Some((s, sw, sh)) if (*sw, *sh) == (w, h) => s.clone(),
            _ => {
                let s = gpu.staging(w, h, DXGI_FORMAT_NV12)?;
                self.staging = Some((s.clone(), w, h));
                s
            }
        };
        let all = D3D11_BOX { left: 0, top: 0, front: 0, right: w, bottom: h, back: 1 };
        // SAFETY: 크기와 형식이 같은 그림이다. 푼 그림은 여러 장이 한 묶음이라 `index` 번째만 옮긴다
        unsafe { gpu.context.CopySubresourceRegion(&staging, 0, 0, 0, 0, texture, index, Some(&all)) };
        gpu.read(&staging, |from, pitch| unsafe { self.planes(from, pitch, h as usize) })
    }

    /// NV12 에서 보이는 자리를 I420 으로 꺼낸다
    ///
    /// # Safety
    /// `from` 에서 `pitch × rows × 3/2` 바이트를 읽을 수 있어야 하고, 보이는 자리가 그 안에 있어야 한다
    unsafe fn planes(&self, from: *const u8, pitch: usize, rows: usize) -> Decoded {
        let (x, y, w, h) = (self.shown.0 as usize & !1, self.shown.1 as usize & !1, self.shown.2 as usize & !1, self.shown.3 as usize & !1);
        // SAFETY: 부르는 쪽이 지킨다
        let line = |row: usize, len: usize| unsafe { std::slice::from_raw_parts(from.add(row * pitch + x), len) };
        let mut out = Decoded { width: w as u32, height: h as u32, y: Vec::with_capacity(w * h), u: Vec::with_capacity(w * h / 4), v: Vec::with_capacity(w * h / 4) };
        for row in 0..h {
            out.y.extend_from_slice(line(y + row, w));
        }
        for row in 0..h / 2 {
            let (uv, _) = line(rows + y / 2 + row, w).as_chunks::<2>();
            out.u.extend(uv.iter().map(|c| c[0]));
            out.v.extend(uv.iter().map(|c| c[1]));
        }
        out
    }
}

impl VideoDecoder for MfDecoder {
    fn decode(&mut self, data: &[u8]) -> Result<Option<Decoded>> {
        let f = failed("프레임을 넣지 못했다");
        let sample = self.mf.buffer_of(data).and_then(|b| self.mf.sample_of(&b)).map_err(&f)?;
        self.clock += 166_667;
        // SAFETY: 살아 있는 개체들이다
        unsafe {
            sample.SetSampleTime(self.clock).map_err(&f)?;
            self.open.transform.ProcessInput(0, &sample, 0).map_err(&f)?;
        }
        self.drain().inspect_err(|_| {
            // 반쯤 푼 것을 버려야 다음 키 프레임부터 깨끗이 푼다
            // SAFETY: 살아 있는 개체에 알린다
            let _ = unsafe { self.open.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0) };
        })
    }

    fn name(&self) -> String {
        format!("{} ({})", self.name, self.gpu.as_ref().map_or("CPU", |g| &g.name))
    }
}
