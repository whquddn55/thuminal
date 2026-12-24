//! 모니터 하나를 잡는다 (ScreenCaptureKit). 화소 그대로, 포인터 없이 받는다.

use std::time::{Duration, Instant};

use objc2::rc::{Retained, autoreleasepool};
use objc2_core_graphics::{CGDisplayBounds, CGDisplayCopyDisplayMode, kCGColorSpaceSRGB, kCGDisplayStreamYCbCrMatrix_ITU_R_709_2};
use objc2_core_media::CMTime;
use objc2_core_video::{kCVPixelFormatType_32BGRA, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange};
use objc2_screen_capture_kit::{SCStreamConfiguration, SCStreamOutputType};
use thuminal_screen_core::{Capture, Cursor, Picture, Result, ScreenError, host::cursor_changed};

use crate::display::{Display, find, pixels};
use crate::pointer::pointer;
use crate::stream::{Stopped, Stream, supported};
use crate::surface::Frame;

/// 해상도 · 모니터가 바뀌었는지 보는 간격
const CHECK: Duration = Duration::from_millis(250);
/// 멈춘 흐름을 다시 여는 간격과, 그만두는 한도. 잠자기 · 모니터 바꾸기 동안에는 몇 초 동안 열리지 않는다
const RETRY: Duration = Duration::from_millis(500);
const GIVE_UP: Duration = Duration::from_secs(10);
/// 포인터 그림을 보는 간격. 바뀌었다고 알려 주는 길이 없다
const POINTER: Duration = Duration::from_millis(33);
/// 이보다 빠른 화면은 줄여 받는다
const MAX_FPS: f32 = 120.0;

pub struct MacCapture {
    display: Display,
    /// 하드웨어 인코더가 있으면 그 입력 형식(NV12)으로 바로 받는다. 없으면 소프트웨어 인코더가 읽는 BGRA
    yuv: bool,
    stream: Option<Stream>,
    frame: Option<Frame>,
    checked: Instant,
    /// 흐름이 멈춘 때와 마지막으로 다시 연 때
    lost: Option<(Instant, Instant)>,
    cursor: Option<Cursor>,
    looked: Option<Instant>,
}

impl MacCapture {
    pub fn new(display: Display) -> Result<Self> {
        if !supported() {
            return Err(ScreenError::Unavailable("그 맥의 macOS가 낮아 화면을 보낼 수 없어요. macOS 12.3 이상이 필요해요".into()));
        }
        let yuv = crate::codec::hardware_encoder();
        let stream = autoreleasepool(|_| start(&display, yuv))?;
        Ok(Self { display, yuv, stream: Some(stream), frame: None, checked: Instant::now(), lost: None, cursor: None, looked: None })
    }

    /// 해상도 · 주사율이 바뀌었으면 흐름도 바꾼다
    fn follow(&mut self) -> Result<()> {
        self.checked = Instant::now();
        let id = self.display.id;
        let same = CGDisplayCopyDisplayMode(id).is_some_and(|m| {
            let bounds = CGDisplayBounds(id);
            pixels(&m, &bounds) == (self.display.monitor.width, self.display.monitor.height) && bounds.size == self.display.bounds.size
        });
        if same {
            return Ok(());
        }
        // 꽂고 빼면 macOS 의 번호가 바뀐다. 우리 번호로 다시 찾는다
        let now = find(self.display.monitor.id)?;
        let moved = now.id != self.display.id;
        self.display = now;
        match &self.stream {
            Some(s) if !moved => s.update(&config(&self.display, self.yuv)),
            _ => self.stream = None,
        }
        Ok(())
    }

    /// 새 그림이 왔으면 `true`
    fn advance(&mut self, timeout: Duration) -> Result<bool> {
        if self.checked.elapsed() >= CHECK
            && let Err(e) = self.follow()
        {
            // 자는 동안에는 모니터가 사라졌다가 돌아온다
            self.lose(e)?;
        }
        let Some(stream) = &self.stream else {
            let (since, tried) = *self.lost.get_or_insert((Instant::now(), Instant::now() - RETRY));
            if tried.elapsed() < RETRY {
                std::thread::sleep(timeout.min(RETRY - tried.elapsed()));
                return Ok(false);
            }
            self.lost = Some((since, Instant::now()));
            match start(&self.display, self.yuv) {
                Ok(s) => self.stream = Some(s),
                Err(e) => self.stop(e)?,
            }
            return Ok(false);
        };
        match stream.frame(timeout) {
            Ok(None) => Ok(false),
            Ok(Some(b)) => {
                self.lost = None;
                self.frame = Some(Frame(b));
                Ok(true)
            }
            Err(e) => self.stop(e).map(|_| false),
        }
    }

    fn stop(&mut self, why: Stopped) -> Result<()> {
        tracing::warn!(event = "capture_stopped", monitor = self.display.monitor.id, why = ?why);
        if why.is_final() {
            return Err(why.into());
        }
        self.lose(why.into())
    }

    /// 잠깐 끊긴 것은 넘기고, 오래가면 까닭을 돌려준다
    fn lose(&mut self, why: ScreenError) -> Result<()> {
        self.stream = None;
        let (since, _) = *self.lost.get_or_insert((Instant::now(), Instant::now()));
        if since.elapsed() < GIVE_UP { Ok(()) } else { Err(why) }
    }
}

fn start(display: &Display, yuv: bool) -> std::result::Result<Stream, Stopped> {
    Stream::start(display.id, &config(display, yuv), SCStreamOutputType::Screen)
}

fn config(display: &Display, yuv: bool) -> Retained<SCStreamConfiguration> {
    let m = &display.monitor;
    // SAFETY: 살아 있는 설정 객체에 문서가 정한 범위의 값을 넣는다. 상수 글은 프로그램이 도는 내내 살아 있다
    unsafe {
        let c = SCStreamConfiguration::new();
        c.setWidth(m.width as usize);
        c.setHeight(m.height as usize);
        // 0 이면 화면 주사율 그대로다. 1/60 처럼 주기와 똑같이 주면 조금만 흔들려도 한 장씩 빠진다
        c.setMinimumFrameInterval(if m.refresh > MAX_FPS + 1.0 { CMTime::new(1, MAX_FPS as i32) } else { CMTime::new(0, 1) });
        c.setShowsCursor(false);
        // 인코더가 쥔 그림이 있어도 다음 그림을 담을 자리가 남게 한다
        c.setQueueDepth(5);
        // 넓은 색(P3) 화면도 sRGB 로 바꿔 받는다. sRGB 와 BT.709 는 원색이 같다
        c.setColorSpaceName(kCGColorSpaceSRGB);
        if yuv {
            c.setPixelFormat(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange);
            c.setColorMatrix(kCGDisplayStreamYCbCrMatrix_ITU_R_709_2);
        } else {
            c.setPixelFormat(kCVPixelFormatType_32BGRA);
        }
        c
    }
}

impl Capture for MacCapture {
    fn next(&mut self, timeout: Duration) -> Result<Option<Picture<'_>>> {
        Ok(if autoreleasepool(|_| self.advance(timeout))? { self.last() } else { None })
    }

    fn last(&mut self) -> Option<Picture<'_>> {
        self.frame.as_ref().map(|f| {
            let (w, h) = f.size();
            Picture::on_gpu(w, h, f)
        })
    }

    fn cursor(&mut self) -> Option<Cursor> {
        if self.looked.is_some_and(|t| t.elapsed() < POINTER) {
            return None;
        }
        self.looked = Some(Instant::now());
        let now = autoreleasepool(|_| pointer(self.display.monitor.scale))?;
        cursor_changed(&mut self.cursor, now)
    }

    fn name(&self) -> String {
        format!("ScreenCaptureKit ({})", if self.yuv { "NV12" } else { "BGRA" })
    }
}
