//! 이 컴퓨터에서 나는 소리 잡기 (WASAPI loopback).
//!
//! 기본 출력 장치가 내는 소리를 그대로 엿듣는다. 표본율과 채널은 Windows 가 48kHz 스테레오로 바꿔 준다.
//! 장치가 없거나 사라져도 오류로 끝내지 않고, 생기면 그 장치에 붙는다. 이어폰을 꽂으면 소리도 그리로 옮겨 간다.

use std::time::{Duration, Instant};

use thuminal_screen_core::sound::CHANNELS;
use thuminal_screen_core::{AUDIO_RATE, AudioCapture, AudioSource, Result};
use tracing::{debug, info};
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree};

use crate::system::{Signal, com, failed};

/// 기본 출력 장치가 바뀌었는지 보고, 끊겼으면 다시 여는 간격
const FOLLOW: Duration = Duration::from_secs(1);
/// Windows 가 모아 두는 소리의 길이 (100ns 단위). 우리가 늦어도 이만큼은 잃지 않는다
const HOLD: i64 = 200 * 10_000;

/// 기본 출력 장치의 소리
pub struct Loopback;

impl AudioSource for Loopback {
    fn open(&self) -> Result<Box<dyn AudioCapture>> {
        com();
        // SAFETY: 시스템이 주는 개체를 만든다
        let devices = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.map_err(failed("소리 장치를 찾지 못했다"))?;
        let mut me = Listening { devices, tap: None, looked_at: Instant::now(), pcm: Vec::new() };
        me.follow();
        Ok(Box::new(me))
    }
}

/// 장치 하나를 엿듣는 것
struct Tap {
    device: String,
    client: IAudioClient,
    capture: IAudioCaptureClient,
    heard: Signal,
}

impl Drop for Tap {
    fn drop(&mut self) {
        // SAFETY: 이 값이 시작한 것을 멈춘다
        let _ = unsafe { self.client.Stop() };
    }
}

impl Tap {
    fn open(device: &IMMDevice, id: String) -> windows::core::Result<Self> {
        let frame = (CHANNELS * size_of::<f32>()) as u16;
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_IEEE_FLOAT as u16,
            nChannels: CHANNELS as u16,
            nSamplesPerSec: AUDIO_RATE,
            nAvgBytesPerSec: AUDIO_RATE * u32::from(frame),
            nBlockAlign: frame,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let heard = Signal::new()?;
        let flags = AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        // SAFETY: 형식은 부르는 동안 살아 있다. 알림 개체는 `client` 보다 오래 산다 (필드가 적힌 차례로 버려진다)
        unsafe {
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, HOLD, 0, &format, None)?;
            client.SetEventHandle(heard.raw())?;
            let capture = client.GetService()?;
            client.Start()?;
            Ok(Self { device: id, client, capture, heard })
        }
    }

    /// 쌓인 소리를 모두 꺼낸다
    fn take(&self, out: &mut Vec<f32>) -> windows::core::Result<()> {
        // SAFETY: 받은 조각은 돌려주기 전까지 `frames × 채널` 개의 f32 다. 조용한 조각은 내용이 뜻이 없어 0 으로 친다
        unsafe {
            while self.capture.GetNextPacketSize()? > 0 {
                let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
                self.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                let len = frames as usize * CHANNELS;
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    out.resize(out.len() + len, 0.0);
                } else {
                    out.extend_from_slice(std::slice::from_raw_parts(data.cast::<f32>(), len));
                }
                self.capture.ReleaseBuffer(frames)?;
            }
        }
        Ok(())
    }
}

struct Listening {
    devices: IMMDeviceEnumerator,
    tap: Option<Tap>,
    looked_at: Instant,
    pcm: Vec<f32>,
}

impl Listening {
    /// 지금 기본 출력 장치에 붙는다. 이미 붙어 있으면 그대로 둔다
    fn follow(&mut self) {
        self.looked_at = Instant::now();
        // SAFETY: 받은 이름은 읽은 뒤 돌려준다
        let now = unsafe {
            self.devices.GetDefaultAudioEndpoint(eRender, eConsole).and_then(|d| {
                let id = d.GetId()?;
                let name = id.to_string().unwrap_or_default();
                CoTaskMemFree(Some(id.0.cast()));
                Ok((d, name))
            })
        };
        let Ok((device, id)) = now else {
            // 출력 장치가 하나도 없다
            self.tap = None;
            return;
        };
        if self.tap.as_ref().is_some_and(|t| t.device == id) {
            return;
        }
        self.tap = None;
        match Tap::open(&device, id) {
            Ok(t) => {
                info!(event = "audio_tap", device = t.device);
                self.tap = Some(t);
            }
            Err(e) => debug!(event = "audio_tap_failed", error = %e),
        }
    }
}

impl AudioCapture for Listening {
    fn next(&mut self, timeout: Duration) -> Result<Option<&[f32]>> {
        let until = Instant::now() + timeout;
        self.pcm.clear();
        loop {
            if self.looked_at.elapsed() > FOLLOW {
                self.follow();
            }
            let left = until.saturating_duration_since(Instant::now());
            match &self.tap {
                Some(t) => {
                    t.heard.wait(left);
                    if let Err(e) = t.take(&mut self.pcm) {
                        // 장치가 빠졌거나 설정이 바뀌었다
                        debug!(event = "audio_tap_lost", error = %e);
                        self.tap = None;
                        self.follow();
                    }
                }
                None => std::thread::sleep(left.min(FOLLOW / 4)),
            }
            if !self.pcm.is_empty() {
                return Ok(Some(&self.pcm));
            }
            if Instant::now() >= until {
                return Ok(None);
            }
        }
    }
}
