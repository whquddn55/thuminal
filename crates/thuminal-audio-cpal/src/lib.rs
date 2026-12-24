//! macOS · Windows 의 소리 틀기. Linux 는 시스템 라이브러리 없이 되는 `thuminal-audio-pulse` 를 쓴다.
#![cfg(not(target_os = "linux"))]

use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cpal::ErrorKind;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use thuminal_screen_core::sound::{AudioOutput, CHANNELS, Fill, Resampler};
use tracing::{debug, info};

/// 장치가 없거나 사라졌으면 이만큼 뒤에 다시 연다
const RETRY: Duration = Duration::from_secs(1);
/// 한 번에 받아 두는 소리 (5ms)
const BLOCK: usize = 240 * CHANNELS;

/// 기본 출력 장치
pub struct Speakers;

enum Tell {
    Broken,
    Stop,
}

/// 버리면 멈춘다
struct Playing(mpsc::Sender<Tell>);

impl Drop for Playing {
    fn drop(&mut self) {
        let _ = self.0.send(Tell::Stop);
    }
}

impl AudioOutput for Speakers {
    fn play(&self, fill: Fill) -> Box<dyn Send> {
        let (tell, told) = mpsc::channel();
        let (fill, broken) = (Arc::new(Mutex::new(fill)), tell.clone());
        // 스트림은 만든 스레드에 둔다 (macOS 에서는 스레드를 옮기지 못한다)
        std::thread::spawn(move || {
            loop {
                let stream = open(fill.clone(), broken.clone()).inspect_err(|e| debug!(event = "audio_play_failed", error = %e)).ok();
                let next = if stream.is_some() { told.recv().map_err(|_| RecvTimeoutError::Disconnected) } else { told.recv_timeout(RETRY) };
                match next {
                    Ok(Tell::Broken) => std::thread::sleep(RETRY / 4),
                    Err(RecvTimeoutError::Timeout) => {}
                    Ok(Tell::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        });
        Box::new(Playing(tell))
    }
}

fn open(fill: Arc<Mutex<Fill>>, broken: mpsc::Sender<Tell>) -> Result<cpal::Stream, cpal::Error> {
    let device = cpal::default_host().default_output_device().ok_or(ErrorKind::DeviceNotAvailable)?;
    let config = device.default_output_config()?.config();
    let channels = usize::from(config.channels).max(1);
    info!(event = "audio_play", rate = config.sample_rate, channels);
    let mut resampler = Resampler::new(config.sample_rate);
    let (mut block, mut at) = ([0f32; BLOCK], BLOCK);
    let data = move |out: &mut [f32], _: &cpal::OutputCallbackInfo| {
        let mut fill = fill.lock().unwrap();
        for frame in out.chunks_mut(channels) {
            let [l, r] = resampler.next(|| {
                if at == BLOCK {
                    fill(&mut block);
                    at = 0;
                }
                at += CHANNELS;
                [block[at - 2], block[at - 1]]
            });
            match frame {
                [one] => *one = (l + r) / 2.0,
                [a, b, rest @ ..] => {
                    (*a, *b) = (l, r);
                    rest.fill(0.0);
                }
                [] => {}
            }
        }
    };
    let error = move |e: cpal::Error| {
        debug!(event = "audio_play_error", error = %e);
        // 기본 장치를 따라 스스로 옮긴 것은 고장이 아니다
        if e.kind() != ErrorKind::DeviceChanged {
            let _ = broken.send(Tell::Broken);
        }
    };
    let stream = device.build_output_stream(config, data, error, None)?;
    stream.play()?;
    Ok(stream)
}
