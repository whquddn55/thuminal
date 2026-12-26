//! 폰의 하드웨어 디코더(`MediaCodec`). 푼 그림은 앱을 거치지 않고 바로 화면(`Surface`)으로 간다.

use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use ndk::media::media_codec::{DequeuedInputBufferResult, DequeuedOutputBufferInfoResult, MediaCodec, MediaCodecDirection};
use ndk::media::media_format::MediaFormat;
use ndk::native_window::NativeWindow;
use thuminal_screen_core::{Codec, Codecs, Decoded, EncoderConfig, Result, ScreenError, VideoDecoder, VideoEncoder};

/// 디코더가 이만큼 자리를 내주지 않으면 고장으로 본다
const STUCK: Duration = Duration::from_millis(500);

/// 그릴 곳과 지금 거기 그리는 디코더. 화면 하나에는 디코더가 하나만 붙을 수 있는데, 연결은 모니터마다 디코더를 끝까지 들고 있으므로
/// 도는 것은 여기 하나만 두고 모니터를 바꾸면 넘겨받는다
#[derive(Default)]
pub struct Screen(Mutex<Showing>);

#[derive(Default)]
struct Showing {
    window: Option<NativeWindow>,
    /// 도는 디코더와 그 주인 ([`Decoder::id`])
    running: Option<(u64, Running)>,
}

impl Screen {
    pub fn set(&self, window: Option<NativeWindow>) {
        let mut s = self.0.lock().unwrap();
        // 옛 화면을 놓은 뒤에 바꾼다
        s.running = None;
        s.window = window;
    }
}

pub struct Phone(pub Arc<Screen>);

fn mime(codec: Codec) -> &'static str {
    match codec {
        Codec::H264 => "video/avc",
        Codec::Hevc => "video/hevc",
    }
}

impl Codecs for Phone {
    fn decodes(&self) -> Vec<Codec> {
        [Codec::Hevc, Codec::H264].into_iter().filter(|c| MediaCodec::from_decoder_type(mime(*c)).is_some()).collect()
    }

    fn encoder(&self, _: &[Codec], _: EncoderConfig) -> Result<(Codec, Box<dyn VideoEncoder>)> {
        Err(ScreenError::Unavailable("폰 화면은 내보내지 않아요".into()))
    }

    fn decoder(&self, codec: Codec) -> Result<Box<dyn VideoDecoder>> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Ok(Box::new(Decoder { screen: self.0.clone(), codec, id: NEXT.fetch_add(1, Ordering::Relaxed) }))
    }
}

struct Decoder {
    screen: Arc<Screen>,
    codec: Codec,
    id: u64,
}

impl Drop for Decoder {
    fn drop(&mut self) {
        let mut s = self.screen.0.lock().unwrap();
        if s.running.as_ref().is_some_and(|(id, _)| *id == self.id) {
            s.running = None;
        }
    }
}

/// 넣는 스레드와 그리는 스레드가 함께 쓴다
struct Shared(MediaCodec);

// SAFETY: AMediaCodec 은 안에서 자기 스레드 하나로 일을 모아 하므로 여러 스레드에서 불러도 된다. `ndk` 가 표시하지 않았을 뿐이고,
// 되부름은 등록하지 않는다
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

struct Running {
    codec: Arc<Shared>,
    stop: Arc<AtomicBool>,
    /// 푼 그림의 크기 (가로 << 32 | 세로)
    size: Arc<AtomicU64>,
    drawing: Option<JoinHandle<()>>,
    count: u64,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.drawing.take() {
            let _ = t.join();
        }
        let _ = self.codec.0.stop();
    }
}

fn failed(e: impl std::fmt::Display) -> ScreenError {
    ScreenError::Other(format!("영상을 풀지 못했다: {e}"))
}

/// 앞 프레임 없이 풀리는 프레임인가 (Annex B)
fn is_key(codec: Codec, data: &[u8]) -> bool {
    data.windows(4).any(|w| {
        w[..3] == [0, 0, 1]
            && match codec {
                Codec::H264 => matches!(w[3] & 0x1f, 5 | 7),
                Codec::Hevc => matches!(w[3] >> 1 & 0x3f, 16..=21 | 32..=34),
            }
    })
}

impl Decoder {
    fn start(&self, window: &NativeWindow) -> Result<Running> {
        let codec = MediaCodec::from_decoder_type(mime(self.codec)).ok_or_else(|| failed("디코더가 없다"))?;
        let mut format = MediaFormat::new();
        format.set_str("mime", mime(self.codec));
        // 진짜 크기는 스트림 머리에 있다. 여기 것은 버퍼를 잡는 어림이다
        format.set_i32("width", 1920);
        format.set_i32("height", 1080);
        format.set_i32("max-input-size", 8 << 20);
        format.set_i32("low-latency", 1);
        format.set_i32("priority", 0);
        codec.configure(&format, Some(window), MediaCodecDirection::Decoder).map_err(failed)?;
        codec.start().map_err(failed)?;
        let codec = Arc::new(Shared(codec));
        let (stop, size) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicU64::new(0)));
        let drawing = std::thread::Builder::new()
            .name("draw".into())
            .spawn({
                let (codec, stop, size) = (codec.clone(), stop.clone(), size.clone());
                move || draw(&codec, &stop, &size)
            })
            .map_err(failed)?;
        Ok(Running { codec, stop, size, drawing: Some(drawing), count: 0 })
    }
}

/// 풀리는 대로 화면에 올린다. 디코더가 한 장을 쥐고 있어도 받는 쪽이 멈추지 않게 스레드를 따로 둔다
fn draw(Shared(codec): &Shared, stop: &AtomicBool, size: &AtomicU64) {
    while !stop.load(Ordering::Relaxed) {
        match codec.dequeue_output_buffer(Duration::from_millis(50)) {
            Ok(DequeuedOutputBufferInfoResult::Buffer(b)) => {
                if codec.release_output_buffer(b, true).is_err() {
                    return;
                }
            }
            Ok(DequeuedOutputBufferInfoResult::OutputFormatChanged) => {
                let f = codec.output_format();
                let edge = |a, b, whole| match (f.i32(a), f.i32(b)) {
                    (Some(a), Some(b)) => b - a + 1,
                    _ => f.i32(whole).unwrap_or(0),
                };
                let (w, h) = (edge("crop-left", "crop-right", "width"), edge("crop-top", "crop-bottom", "height"));
                size.store((w.max(0) as u64) << 32 | h.max(0) as u64, Ordering::Relaxed);
            }
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(event = "screen_draw_failed", error = %e);
                return;
            }
        }
    }
}

impl VideoDecoder for Decoder {
    fn decode(&mut self, data: &[u8]) -> Result<Option<Decoded>> {
        let mut s = self.screen.0.lock().unwrap();
        let Some(window) = s.window.clone() else { return Ok(None) };
        // 그리다 멈춘 디코더도 새로 만든다
        if !s.running.as_ref().is_some_and(|(id, r)| *id == self.id && r.drawing.as_ref().is_some_and(|d| !d.is_finished())) {
            // 오류를 주면 부른 쪽이 키 프레임을 청한다. 그때까지는 앞 모니터의 디코더를 둔다
            if !is_key(self.codec, data) {
                return Err(failed("키 프레임을 기다린다"));
            }
            s.running = None;
            s.running = Some((self.id, self.start(&window)?));
        }
        let (_, r) = s.running.as_mut().unwrap();
        let fed = feed(&r.codec.0, data, r.count * 16_667);
        r.count += 1;
        let size = r.size.load(Ordering::Relaxed);
        if let Err(e) = fed {
            s.running = None;
            return Err(e);
        }
        Ok((size != 0).then(|| Decoded { width: (size >> 32) as u32, height: size as u32, ..Decoded::default() }))
    }

    fn name(&self) -> String {
        "MediaCodec".into()
    }
}

fn feed(codec: &MediaCodec, data: &[u8], at_us: u64) -> Result<()> {
    let DequeuedInputBufferResult::Buffer(mut b) = codec.dequeue_input_buffer(STUCK).map_err(failed)? else {
        return Err(failed("디코더가 멈췄다"));
    };
    let room = b.buffer_mut();
    if room.len() < data.len() {
        return Err(failed(format!("프레임이 너무 크다 ({} > {})", data.len(), room.len())));
    }
    for (to, from) in room.iter_mut().zip(data) {
        *to = MaybeUninit::new(*from);
    }
    codec.queue_input_buffer(b, 0, data.len(), at_us, 0).map_err(failed)
}
