//! ScreenCaptureKit 흐름 하나. 화면과 소리가 함께 쓴다.

use std::collections::VecDeque;
use std::ptr::NonNull;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, mpsc};
use std::time::Duration;

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchQueueAttr};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AllocAnyThread, DefinedClass, define_class, msg_send};
use objc2_core_audio_types::{AudioBuffer, AudioBufferList};
use objc2_core_foundation::{CFArray, CFDictionary, CFRetained, CFString, CFType};
use objc2_core_graphics::CGDirectDisplayID;
use objc2_core_media::{CMBlockBuffer, CMSampleBuffer};
use objc2_core_video::CVPixelBuffer;
use objc2_foundation::{NSArray, NSBundle, NSError};
use objc2_screen_capture_kit::{
    SCContentFilter, SCFrameStatus, SCShareableContent, SCStream, SCStreamConfiguration, SCStreamDelegate, SCStreamFrameInfoStatus, SCStreamOutput, SCStreamOutputType,
};
use thuminal_screen_core::{AUDIO_RATE, ScreenError};

use crate::cf::{Carry, as_int};

/// 시작 · 모니터 묻기의 답을 기다리는 한도
const ANSWER: Duration = Duration::from_secs(10);
/// 받아 가지 않은 소리를 쌓아 두는 한도 (0.5초). 넘으면 옛것부터 버린다
const BACKLOG: usize = AUDIO_RATE as usize;

/// 흐름이 멈춘 까닭
#[derive(Debug, Clone)]
pub struct Stopped {
    code: isize,
    message: String,
}

impl Stopped {
    fn new(message: &str) -> Self {
        Self { code: 0, message: message.into() }
    }

    fn of(error: *mut NSError) -> Self {
        // SAFETY: 콜백이 준 오류는 null 이거나 그동안 살아 있다
        match unsafe { error.as_ref() } {
            Some(e) => Self { code: e.code(), message: e.localizedDescription().to_string() },
            None => Self::new("macOS 가 까닭을 알려 주지 않았어요"),
        }
    }

    /// 다시 시작해도 소용없는 것
    pub fn is_final(&self) -> bool {
        // SCStreamErrorUserDeclined, SCStreamErrorUserStopped
        matches!(self.code, -3801 | -3817)
    }
}

impl From<Stopped> for ScreenError {
    fn from(s: Stopped) -> Self {
        match s.code {
            -3801 => crate::access::denied_screen(),
            -3817 => Self::Unavailable("그 맥에서 화면 공유를 멈췄어요. 다시 보려면 창을 다시 열어 주세요".into()),
            code => Self::Unavailable(format!("그 맥의 화면을 잡지 못했어요: {} ({code})", s.message)),
        }
    }
}

/// ScreenCaptureKit 이 있는지 (macOS 12.3 부터). 없으면 프레임워크를 부르지 않는다
pub fn supported() -> bool {
    AnyClass::get(c"SCStream").is_some()
}

#[derive(Default)]
struct Slot {
    /// 아직 받아 가지 않은 가장 새 그림
    frame: Option<Carry<CFRetained<CVPixelBuffer>>>,
    sound: VecDeque<f32>,
    stopped: Option<Stopped>,
}

#[derive(Default)]
struct Shared {
    slot: Mutex<Slot>,
    ready: Condvar,
}

impl Shared {
    fn put(&self, f: impl FnOnce(&mut Slot)) {
        f(&mut self.slot.lock().unwrap());
        self.ready.notify_all();
    }
}

define_class!(
    // SAFETY: NSObject 는 하위 클래스에 거는 조건이 없고, 이 클래스는 Drop 을 구현하지 않는다
    #[unsafe(super(NSObject))]
    #[name = "ThuminalScreenOutput"]
    #[ivars = Arc<Shared>]
    struct Output;

    // SAFETY: 조건이 없는 프로토콜이다
    unsafe impl NSObjectProtocol for Output {}

    // SAFETY: 메서드 서명이 SCStreamOutput 과 같다
    unsafe impl SCStreamOutput for Output {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn output(&self, _stream: &SCStream, sample: &CMSampleBuffer, kind: SCStreamOutputType) {
            if kind == SCStreamOutputType::Screen {
                // 바뀐 것이 없다는 알림 · 빈 화면은 건너뛴다
                if complete(sample) {
                    // SAFETY: 콜백 동안 살아 있는 표본이다
                    if let Some(b) = unsafe { sample.image_buffer() } {
                        self.ivars().put(|s| s.frame = Some(Carry(b)));
                    }
                }
            } else if kind == SCStreamOutputType::Audio {
                self.ivars().put(|s| {
                    interleave(sample, &mut s.sound);
                    let over = s.sound.len().saturating_sub(BACKLOG);
                    // 왼쪽 · 오른쪽이 뒤바뀌지 않게 짝수로 버린다
                    s.sound.drain(..over.next_multiple_of(2).min(s.sound.len()));
                });
            }
        }
    }

    // SAFETY: 메서드 서명이 SCStreamDelegate 와 같다
    unsafe impl SCStreamDelegate for Output {
        #[unsafe(method(stream:didStopWithError:))]
        fn stopped(&self, _stream: &SCStream, error: *mut NSError) {
            self.ivars().put(|s| s.stopped = Some(Stopped::of(error)));
        }
    }
);

impl Output {
    fn new(shared: Arc<Shared>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(shared);
        // SAFETY: NSObject 의 init 이다
        unsafe { msg_send![super(this), init] }
    }
}

/// 새 그림이 든 표본인지
fn complete(sample: &CMSampleBuffer) -> bool {
    // SAFETY: 살아 있는 표본이고, 이 배열에는 글을 열쇠로 하는 사전만 들어 있다
    let list = unsafe { sample.sample_attachments_array(false).map(|l| CFRetained::cast_unchecked::<CFArray<CFDictionary<CFString, CFType>>>(l)) };
    // SAFETY: 살아 있는 상수 글이다
    let key: &CFString = unsafe { SCStreamFrameInfoStatus }.as_ref();
    list.and_then(|l| l.get(0)).and_then(|d| d.get(key)).and_then(|v| as_int(&v)) == Some(SCFrameStatus::Complete.0 as i64)
}

/// 소리 표본을 왼쪽 · 오른쪽 번갈아 담는다. ScreenCaptureKit 은 채널마다 버퍼를 따로 준다
fn interleave(sample: &CMSampleBuffer, out: &mut VecDeque<f32>) {
    /// 버퍼가 둘까지인 `AudioBufferList`
    #[repr(C)]
    struct Two {
        count: u32,
        buffers: [AudioBuffer; 2],
    }
    let empty = AudioBuffer { mNumberChannels: 0, mDataByteSize: 0, mData: std::ptr::null_mut() };
    let mut list = Two { count: 0, buffers: [empty, empty] };
    let mut block: *mut CMBlockBuffer = std::ptr::null_mut();
    // SAFETY: 목록이 들어갈 자리와 그 크기를 넘긴다. 소리 자료는 block 을 놓을 때까지 살아 있다
    let e = unsafe {
        sample.audio_buffer_list_with_retained_block_buffer(
            std::ptr::null_mut(),
            (&raw mut list).cast::<AudioBufferList>(),
            size_of::<Two>(),
            None,
            None,
            0,
            &mut block,
        )
    };
    // SAFETY: 이 함수가 하나 올려 준 참조를 넘겨받는다
    let _keep = NonNull::new(block).map(|b| unsafe { CFRetained::from_raw(b) });
    if e != 0 {
        return;
    }
    let samples = |b: &AudioBuffer| -> &[f32] {
        if b.mData.is_null() {
            return &[];
        }
        // SAFETY: 32비트 실수로 달라고 했고, 바이트 수는 이 버퍼가 알려 준 것이다
        unsafe { std::slice::from_raw_parts(b.mData.cast(), b.mDataByteSize as usize / size_of::<f32>()) }
    };
    let [a, b] = &list.buffers;
    match (list.count, a.mNumberChannels) {
        (1, 2) => out.extend(samples(a)),
        (1, 1) => out.extend(samples(a).iter().flat_map(|s| [*s, *s])),
        (2.., _) => out.extend(samples(a).iter().zip(samples(b)).flat_map(|(l, r)| [*l, *r])),
        _ => {}
    }
}

/// 도는 흐름. 버리면 멈춘다
pub struct Stream {
    stream: Retained<SCStream>,
    output: Retained<Output>,
}

impl Stream {
    pub fn start(display: CGDirectDisplayID, config: &SCStreamConfiguration, kind: SCStreamOutputType) -> Result<Self, Stopped> {
        let content = shareable()?;
        // SAFETY: 살아 있는 객체의 속성을 읽는다
        let display = unsafe { content.displays() }.iter().find(|d| unsafe { d.displayID() } == display).ok_or_else(|| Stopped::new("모니터가 꺼졌거나 빠졌어요"))?;
        let output = Output::new(Arc::default());
        // SAFETY: 살아 있는 모니터 · 설정을 넘긴다. 흐름이 도는 동안 받는 객체(output)를 우리가 들고 있는다
        let stream = unsafe {
            let filter = if kind == SCStreamOutputType::Audio {
                // 이 맥에서 원격 제어 창으로 보고 있는 컴퓨터의 소리는 되돌려 보내지 않는다 (서로 보고 있으면 끝없이 돈다)
                let me = NSBundle::mainBundle().bundleIdentifier();
                let ours: Vec<_> = content.applications().iter().filter(|a| me.as_ref().is_some_and(|id| a.bundleIdentifier() == *id)).collect();
                SCContentFilter::initWithDisplay_excludingApplications_exceptingWindows(
                    SCContentFilter::alloc(),
                    &display,
                    &NSArray::from_retained_slice(&ours),
                    &NSArray::new(),
                )
            } else {
                SCContentFilter::initWithDisplay_excludingWindows(SCContentFilter::alloc(), &display, &NSArray::new())
            };
            SCStream::initWithFilter_configuration_delegate(SCStream::alloc(), &filter, config, Some(ProtocolObject::from_ref(&*output)))
        };
        let queue = DispatchQueue::new("dev.thuminal.screen.capture", DispatchQueueAttr::SERIAL);
        // SAFETY: 받는 객체의 메서드는 어느 스레드에서나 불러도 된다 (안쪽을 뮤텍스로 지킨다)
        unsafe { stream.addStreamOutput_type_sampleHandlerQueue_error(ProtocolObject::from_ref(&*output), kind, Some(&queue)) }
            .map_err(|e| Stopped::of(Retained::as_ptr(&e).cast_mut()))?;
        let (tell, told) = mpsc::channel();
        let done = RcBlock::new(move |error: *mut NSError| {
            let _ = tell.send(if error.is_null() { Ok(()) } else { Err(Stopped::of(error)) });
        });
        let this = Self { stream, output };
        // SAFETY: 블록은 복사돼 답이 올 때까지 살아 있다
        unsafe { this.stream.startCaptureWithCompletionHandler(Some(&done)) };
        told.recv_timeout(ANSWER).unwrap_or_else(|_| Err(Stopped::new("시작하지 못했어요")))?;
        Ok(this)
    }

    /// 도는 채로 크기 · 간격을 바꾼다. 실패하면 흐름이 멈추므로 그때 알게 된다
    pub fn update(&self, config: &SCStreamConfiguration) {
        // SAFETY: 살아 있는 설정을 넘긴다. 답은 받지 않는다
        unsafe { self.stream.updateConfiguration_completionHandler(config, None) };
    }

    /// 새 그림을 기다린다. 그동안 여럿 왔으면 가장 새것만 준다
    pub fn frame(&self, timeout: Duration) -> Result<Option<CFRetained<CVPixelBuffer>>, Stopped> {
        self.wait(timeout, |s| s.frame.is_none(), |s| s.frame.take().map(|c| c.0))
    }

    /// 새 소리를 `out` 에 담는다. 없으면 `false`
    pub fn sound(&self, timeout: Duration, out: &mut Vec<f32>) -> Result<bool, Stopped> {
        out.clear();
        self.wait(timeout, |s| s.sound.is_empty(), |s| out.extend(s.sound.drain(..)))?;
        Ok(!out.is_empty())
    }

    fn wait<R>(&self, timeout: Duration, empty: impl Fn(&Slot) -> bool, take: impl FnOnce(&mut Slot) -> R) -> Result<R, Stopped> {
        let shared = self.output.ivars();
        let slot: MutexGuard<'_, Slot> = shared.slot.lock().unwrap();
        let (mut slot, _) = shared.ready.wait_timeout_while(slot, timeout, |s| empty(s) && s.stopped.is_none()).unwrap();
        match &slot.stopped {
            Some(s) => Err(s.clone()),
            None => Ok(take(&mut slot)),
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // 멈추는 동안에도 콜백이 올 수 있어 다 멈출 때까지 둘을 붙들어 둔다
        let keep = Carry((self.stream.clone(), self.output.clone()));
        let done = RcBlock::new(move |_: *mut NSError| {
            let _ = &keep;
        });
        // SAFETY: 블록은 복사돼 답이 올 때까지 살아 있다. 이미 멈춘 흐름이면 오류만 돌아온다
        unsafe { self.stream.stopCaptureWithCompletionHandler(Some(&done)) };
    }
}

/// 지금 잡을 수 있는 모니터 · 앱
fn shareable() -> Result<Retained<SCShareableContent>, Stopped> {
    let (tell, told) = mpsc::channel();
    let done = RcBlock::new(move |content: *mut SCShareableContent, error: *mut NSError| {
        // SAFETY: 콜백 동안 살아 있는 객체의 참조를 하나 올린다
        let content = unsafe { Retained::retain(content) };
        let _ = tell.send(content.map(Carry).ok_or_else(|| Stopped::of(error)));
    });
    // SAFETY: 블록은 복사돼 답이 올 때까지 살아 있다
    unsafe { SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(false, true, &done) };
    told.recv_timeout(ANSWER).unwrap_or_else(|_| Err(Stopped::new("모니터 목록이 오지 않았어요"))).map(|c| c.0)
}
