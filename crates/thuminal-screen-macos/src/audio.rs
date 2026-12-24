//! 이 맥에서 나는 소리 (ScreenCaptureKit, macOS 13 부터). 가상 소리 장치를 깔지 않아도 되고, 출력 장치가 바뀌어도 이어진다.

use std::time::{Duration, Instant};

use objc2::rc::autoreleasepool;
use objc2::runtime::NSObjectProtocol;
use objc2::sel;
use objc2_core_graphics::CGMainDisplayID;
use objc2_core_media::CMTime;
use objc2_screen_capture_kit::{SCStreamConfiguration, SCStreamOutputType};
use thuminal_screen_core::{AUDIO_RATE, AudioCapture, AudioSource, Result, ScreenError};

use crate::access;
use crate::stream::{Stopped, Stream, supported};

/// 멈춘 소리를 다시 여는 간격
const RETRY: Duration = Duration::from_secs(1);

/// 이 컴퓨터의 소리
#[derive(Default)]
pub struct Sounds;

impl AudioSource for Sounds {
    fn open(&self) -> Result<Box<dyn AudioCapture>> {
        let old = || ScreenError::Unavailable("그 맥의 macOS가 낮아 소리를 보낼 수 없어요. macOS 13 이상이 필요해요".into());
        if !supported() {
            return Err(old());
        }
        access::need_screen()?;
        autoreleasepool(|_| {
            // SAFETY: 새 설정 객체를 만들고 그 메서드가 있는지만 본다
            if !unsafe { SCStreamConfiguration::new() }.respondsToSelector(sel!(setCapturesAudio:)) {
                return Err(old());
            }
            Ok(Box::new(MacSound { stream: Some(start()?), tried: Instant::now(), samples: Vec::new() }) as Box<dyn AudioCapture>)
        })
    }
}

struct MacSound {
    stream: Option<Stream>,
    tried: Instant,
    samples: Vec<f32>,
}

/// 소리만 받는 흐름. 화면 흐름과 따로 두면 모니터를 바꿔도 소리가 끊기지 않는다
fn start() -> std::result::Result<Stream, Stopped> {
    // SAFETY: 살아 있는 설정 객체에 문서가 정한 범위의 값을 넣는다
    let config = unsafe {
        let c = SCStreamConfiguration::new();
        c.setCapturesAudio(true);
        c.setSampleRate(AUDIO_RATE as isize);
        c.setChannelCount(2);
        c.setExcludesCurrentProcessAudio(true);
        // 화면은 받지 않는다. 끌 수는 없어 가장 작고 드물게 한다
        c.setWidth(2);
        c.setHeight(2);
        c.setMinimumFrameInterval(CMTime::new(1, 1));
        c
    };
    Stream::start(CGMainDisplayID(), &config, SCStreamOutputType::Audio)
}

impl AudioCapture for MacSound {
    fn next(&mut self, timeout: Duration) -> Result<Option<&[f32]>> {
        let got = autoreleasepool(|_| {
            let Some(stream) = &self.stream else {
                if self.tried.elapsed() < RETRY {
                    std::thread::sleep(timeout.min(RETRY));
                    return Ok(false);
                }
                self.tried = Instant::now();
                self.stream = start().inspect_err(|e| tracing::warn!(event = "sound_restart_failed", why = ?e)).ok();
                return Ok(false);
            };
            match stream.sound(timeout, &mut self.samples) {
                Ok(got) => Ok(got),
                Err(e) if e.is_final() => Err(ScreenError::from(e)),
                Err(e) => {
                    tracing::warn!(event = "sound_stopped", why = ?e);
                    self.stream = None;
                    Ok(false)
                }
            }
        })?;
        Ok(got.then_some(&self.samples))
    }
}
