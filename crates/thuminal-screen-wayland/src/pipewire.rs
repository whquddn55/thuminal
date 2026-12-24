//! PipeWire 스트림에서 화면과 포인터 그림을 받는다.
//!
//! `libpipewire-0.3.so.0` 을 실행 중에 불러온다. 구조체 모양은 0.3 의 공개 헤더(`pipewire/stream.h` · `spa/buffer`)를 따른다.
//! 콜백은 PipeWire 가 만든 스레드에서 불리고, 받은 그림을 [`Shared`] 에 옮겨 놓는다.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::os::fd::{IntoRawFd, OwnedFd};
use std::ptr::null_mut;
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use thuminal_screen_core::host::cursor_changed;
use thuminal_screen_core::{Capture, Cursor, Picture, Result, ScreenError};
use tracing::{debug, info};

use crate::pod;

type Ptr = *mut c_void;

macro_rules! functions {
    ($($name:ident: fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        /// 불러온 함수들
        struct Pw {
            $($name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)*
            _lib: libloading::Library,
        }

        impl Pw {
            fn load() -> std::result::Result<Self, libloading::Error> {
                // SAFETY: 아래 서명은 PipeWire 0.3 공개 헤더와 같다. 라이브러리는 이 구조체와 함께 끝까지 산다
                unsafe {
                    let lib = libloading::Library::new("libpipewire-0.3.so.0")?;
                    Ok(Self { $($name: *lib.get(concat!(stringify!($name), "\0").as_bytes())?,)* _lib: lib })
                }
            }
        }
    };
}

functions! {
    pw_init: fn(*mut c_int, *mut *mut *mut c_char);
    pw_thread_loop_new: fn(*const c_char, *const c_void) -> Ptr;
    pw_thread_loop_get_loop: fn(Ptr) -> Ptr;
    pw_thread_loop_start: fn(Ptr) -> c_int;
    pw_thread_loop_stop: fn(Ptr);
    pw_thread_loop_destroy: fn(Ptr);
    pw_context_new: fn(Ptr, Ptr, usize) -> Ptr;
    pw_context_connect_fd: fn(Ptr, c_int, Ptr, usize) -> Ptr;
    pw_context_destroy: fn(Ptr);
    pw_core_disconnect: fn(Ptr) -> c_int;
    pw_properties_new_string: fn(*const c_char) -> Ptr;
    pw_stream_new: fn(Ptr, *const c_char, Ptr) -> Ptr;
    pw_stream_add_listener: fn(Ptr, *mut Hook, *const Events, Ptr);
    pw_stream_connect: fn(Ptr, c_int, u32, c_int, *mut *const c_void, u32) -> c_int;
    pw_stream_update_params: fn(Ptr, *mut *const c_void, u32) -> c_int;
    pw_stream_dequeue_buffer: fn(Ptr) -> *mut Buffer;
    pw_stream_queue_buffer: fn(Ptr, *mut Buffer) -> c_int;
    pw_stream_destroy: fn(Ptr);
}

fn pw() -> Result<&'static Pw> {
    static PW: OnceLock<std::result::Result<Pw, String>> = OnceLock::new();
    PW.get_or_init(|| {
        let pw = Pw::load().map_err(|e| e.to_string())?;
        // SAFETY: 인자를 주지 않아도 되는 초기화 함수다. OnceLock 이라 한 번만 부른다
        unsafe { (pw.pw_init)(null_mut(), null_mut()) };
        Ok(pw)
    })
    .as_ref()
    .map_err(|e| ScreenError::Unavailable(format!("PipeWire가 없어 화면을 보낼 수 없어요: {e}")))
}

/// `struct spa_hook` (포인터 여섯). 내용은 PipeWire 가 쓴다
#[repr(C)]
struct Hook([usize; 6]);

/// `struct pw_stream_events`
#[repr(C)]
struct Events {
    version: u32,
    destroy: Option<unsafe extern "C" fn(Ptr)>,
    state_changed: Option<unsafe extern "C" fn(Ptr, c_int, c_int, *const c_char)>,
    control_info: Option<unsafe extern "C" fn(Ptr, u32, *const c_void)>,
    io_changed: Option<unsafe extern "C" fn(Ptr, u32, Ptr, u32)>,
    param_changed: Option<unsafe extern "C" fn(Ptr, u32, *const c_void)>,
    add_buffer: Option<unsafe extern "C" fn(Ptr, *mut Buffer)>,
    remove_buffer: Option<unsafe extern "C" fn(Ptr, *mut Buffer)>,
    process: Option<unsafe extern "C" fn(Ptr)>,
    drained: Option<unsafe extern "C" fn(Ptr)>,
    command: Option<unsafe extern "C" fn(Ptr, *const c_void)>,
    trigger_done: Option<unsafe extern "C" fn(Ptr)>,
}

/// `struct pw_buffer`. 뒤에 판마다 다른 값이 더 있지만 쓰지 않는다
#[repr(C)]
struct Buffer {
    buffer: *mut SpaBuffer,
    user_data: Ptr,
    size: u64,
}

#[repr(C)]
struct SpaBuffer {
    n_metas: u32,
    n_datas: u32,
    metas: *mut Meta,
    datas: *mut Data,
}

#[repr(C)]
struct Meta {
    kind: u32,
    size: u32,
    data: Ptr,
}

#[repr(C)]
struct Data {
    kind: u32,
    flags: u32,
    fd: i64,
    mapoffset: u32,
    maxsize: u32,
    data: Ptr,
    chunk: *mut Chunk,
}

#[repr(C)]
struct Chunk {
    offset: u32,
    size: u32,
    stride: i32,
    flags: i32,
}

/// `struct spa_meta_cursor`
#[repr(C)]
#[derive(Clone, Copy)]
struct MetaCursor {
    id: u32,
    flags: u32,
    x: i32,
    y: i32,
    hot_x: i32,
    hot_y: i32,
    bitmap_offset: u32,
}

/// `struct spa_meta_bitmap`
#[repr(C)]
#[derive(Clone, Copy)]
struct MetaBitmap {
    format: u32,
    width: u32,
    height: u32,
    stride: i32,
    offset: u32,
}

const DIRECTION_INPUT: c_int = 0;
/// `AUTOCONNECT` · `MAP_BUFFERS` · `DONT_RECONNECT`. 마지막 것이 없으면 화면이 없어져도 다른 것에 이어 주려고 말없이 기다린다
const FLAGS: c_int = 1 | 1 << 2 | 1 << 7;
const CHUNK_CORRUPTED: i32 = 1;
const STATE_ERROR: c_int = -1;
const STATE_UNCONNECTED: c_int = 0;
const FORMAT_BGRA: u32 = 12;

#[derive(Default)]
struct Slot {
    /// 정해진 그림 크기
    size: (u32, u32),
    /// 가장 최근 그림과 그 크기 · 한 줄 바이트 수
    data: Vec<u8>,
    width: u32,
    height: u32,
    stride: usize,
    /// 새 그림이 들어올 때마다 는다
    seq: u64,
    cursor: Option<Cursor>,
    error: Option<String>,
}

/// 콜백 스레드와 잡기 스레드가 함께 보는 것
struct Shared {
    pw: &'static Pw,
    /// 스트림. 콜백이 불리기 전에 채운다
    stream: Mutex<usize>,
    slot: Mutex<Slot>,
    changed: Condvar,
}

impl Shared {
    fn slot(&self) -> MutexGuard<'_, Slot> {
        self.slot.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn fail(&self, why: String) {
        self.slot().error.get_or_insert(why);
        self.changed.notify_all();
    }
}

static EVENTS: Events = Events {
    version: 0,
    destroy: None,
    state_changed: Some(on_state),
    control_info: None,
    io_changed: None,
    param_changed: Some(on_param),
    add_buffer: None,
    remove_buffer: None,
    process: Some(on_process),
    drained: None,
    command: None,
    trigger_done: None,
};

unsafe extern "C" fn on_state(data: Ptr, old: c_int, state: c_int, error: *const c_char) {
    // SAFETY: data 는 스트림보다 오래 사는 Shared 다. error 는 비었거나 널로 끝나는 글이다
    let (shared, error) = unsafe { (&*data.cast::<Shared>(), (!error.is_null()).then(|| CStr::from_ptr(error).to_string_lossy().into_owned())) };
    debug!(event = "pipewire_state", old, state, error);
    if state == STATE_ERROR {
        shared.fail(format!("화면 스트림이 끊겼어요: {}", error.unwrap_or_default()));
    } else if state == STATE_UNCONNECTED && old > STATE_UNCONNECTED {
        shared.fail("그 컴퓨터에서 화면 공유를 멈췄어요".into());
    }
}

unsafe extern "C" fn on_param(data: Ptr, id: u32, param: *const c_void) {
    if id != pod::PARAM_FORMAT || param.is_null() {
        return;
    }
    // SAFETY: POD 의 첫 네 바이트는 머리(8바이트)를 뺀 크기다
    let (shared, bytes) = unsafe {
        let len = param.cast::<u32>().read() as usize + 8;
        (&*data.cast::<Shared>(), std::slice::from_raw_parts(param.cast::<u8>(), len))
    };
    let Some(size) = pod::size_of_format(bytes) else { return shared.fail("모르는 화면 형식이에요".into()) };
    info!(event = "pipewire_format", width = size.0, height = size.1);
    shared.slot().size = size;
    let (buffers, cursor) = (pod::wanted_buffers(), pod::wanted_cursor());
    let mut params = [buffers.as_ptr(), cursor.as_ptr()];
    let stream = *shared.stream.lock().unwrap_or_else(|e| e.into_inner()) as Ptr;
    // SAFETY: 콜백 스레드라 스트림을 바로 써도 된다. 값은 부르는 동안만 읽는다
    unsafe { (shared.pw.pw_stream_update_params)(stream, params.as_mut_ptr(), params.len() as u32) };
}

unsafe extern "C" fn on_process(data: Ptr) {
    // SAFETY: data 는 스트림보다 오래 사는 Shared 다. 꺼낸 버퍼는 돌려줄 때까지 우리 것이다
    unsafe {
        let shared = &*data.cast::<Shared>();
        let stream = *shared.stream.lock().unwrap_or_else(|e| e.into_inner()) as Ptr;
        let mut newest: *mut Buffer = null_mut();
        loop {
            let b = (shared.pw.pw_stream_dequeue_buffer)(stream);
            if b.is_null() {
                break;
            }
            if let Some(cursor) = read_cursor((*b).buffer) {
                shared.slot().cursor = Some(cursor);
                shared.changed.notify_all();
            }
            // 포인터만 움직였으면 그림이 비어 있다. 밀린 그림은 마지막 것만 쓴다
            let back = if picture((*b).buffer).is_some() { std::mem::replace(&mut newest, b) } else { b };
            if !back.is_null() {
                (shared.pw.pw_stream_queue_buffer)(stream, back);
            }
        }
        if newest.is_null() {
            return;
        }
        if let Some((bytes, stride)) = picture((*newest).buffer) {
            let mut slot = shared.slot();
            let (width, height) = slot.size;
            let need = (stride * height as usize).min(bytes.len());
            if width > 0 && stride >= width as usize * 4 && need >= stride * height.saturating_sub(1) as usize + width as usize * 4 {
                slot.data.clear();
                slot.data.extend_from_slice(&bytes[..need]);
                slot.data.resize(stride * height as usize, 0);
                (slot.width, slot.height, slot.stride) = (width, height, stride);
                slot.seq += 1;
                shared.changed.notify_all();
            }
        }
        (shared.pw.pw_stream_queue_buffer)(stream, newest);
    }
}

/// 버퍼에 든 그림과 한 줄 바이트 수. 그림이 없거나 깨졌으면 `None`
unsafe fn picture<'a>(b: *const SpaBuffer) -> Option<(&'a [u8], usize)> {
    // SAFETY: PipeWire 가 준 버퍼다. 배열 길이와 메모리 크기(maxsize)를 넘지 않게 읽는다
    unsafe {
        let b = b.as_ref()?;
        if b.n_datas == 0 {
            return None;
        }
        let d = b.datas.as_ref()?;
        let c = d.chunk.as_ref()?;
        if d.data.is_null() || c.size == 0 || c.flags & CHUNK_CORRUPTED != 0 || c.stride <= 0 {
            return None;
        }
        let offset = c.offset.min(d.maxsize);
        let len = c.size.min(d.maxsize - offset) as usize;
        Some((std::slice::from_raw_parts(d.data.cast::<u8>().add(offset as usize), len), c.stride as usize))
    }
}

/// 버퍼에 딸려 온 새 포인터 그림
unsafe fn read_cursor(b: *const SpaBuffer) -> Option<Cursor> {
    // SAFETY: PipeWire 가 준 버퍼다. 메타 하나의 크기(size)를 넘지 않게 읽는다
    let bytes = unsafe {
        let b = b.as_ref()?;
        let metas = if b.n_metas == 0 { &[] } else { std::slice::from_raw_parts(b.metas, b.n_metas as usize) };
        let m = metas.iter().find(|m| m.kind == pod::META_CURSOR && !m.data.is_null())?;
        std::slice::from_raw_parts(m.data.cast::<u8>(), m.size as usize)
    };
    parse_cursor(bytes)
}

fn take<T: Copy>(bytes: &[u8], at: usize) -> Option<T> {
    let part = bytes.get(at..at.checked_add(size_of::<T>())?)?;
    // SAFETY: 크기를 확인했고, 여기서 읽는 것은 정수만 든 repr(C) 구조체다
    Some(unsafe { part.as_ptr().cast::<T>().read_unaligned() })
}

fn parse_cursor(bytes: &[u8]) -> Option<Cursor> {
    let head: MetaCursor = take(bytes, 0)?;
    // 0 은 이 모니터에 포인터가 없거나 바뀐 것이 없다는 뜻이다
    if head.id == 0 || head.bitmap_offset == 0 {
        return None;
    }
    let at = head.bitmap_offset as usize;
    let map: MetaBitmap = take(bytes, at)?;
    if map.offset == 0 || map.width == 0 || map.height == 0 {
        return Some(Cursor::default());
    }
    let (width, height, stride) = (map.width as usize, map.height as usize, usize::try_from(map.stride).ok()?);
    if width > 1024 || height > 1024 || stride < width * 4 {
        return None;
    }
    let pixels = bytes.get(at + map.offset as usize..)?;
    let mut rgba = Vec::with_capacity(width * height * 4);
    for y in 0..height {
        for p in pixels.get(y * stride..y * stride + width * 4)?.chunks_exact(4) {
            let (r, g, b, a) = if map.format == FORMAT_BGRA { (p[2], p[1], p[0], p[3]) } else { (p[0], p[1], p[2], p[3]) };
            // 알파가 곱해진 값이다
            let plain = |c: u8| if a == 0 { 0 } else { (u32::from(c) * 255 / u32::from(a)).min(255) as u8 };
            rgba.extend([plain(r), plain(g), plain(b), a]);
        }
    }
    Some(Cursor { width: width as u16, height: height as u16, hot_x: head.hot_x.clamp(0, 1024) as u16, hot_y: head.hot_y.clamp(0, 1024) as u16, rgba })
}

/// 스트림에 생긴 일을 알린다
pub struct On {
    /// 그림 크기가 정해졌다
    pub size: Box<dyn Fn(u32, u32) + Send>,
    /// 스트림이 끊겼다
    pub lost: Box<dyn Fn() + Send>,
}

/// PipeWire 스트림 하나
pub struct PipeWire {
    shared: Box<Shared>,
    /// PipeWire 가 들고 있는 목록에 이어져 있어 자리를 옮기지 않는다
    _hook: Box<Hook>,
    thread: Ptr,
    context: Ptr,
    core: Ptr,
    stream: Ptr,
    /// 마지막으로 준 그림
    front: Slot,
    cursor: Option<Cursor>,
    on: On,
    told: (u32, u32),
}

impl PipeWire {
    /// 포털이 준 연결(`fd`)에서 화면 스트림 `node` 를 받는다
    pub fn open(fd: OwnedFd, node: u32, on: On) -> Result<Self> {
        let pw = pw()?;
        let fail = |what: &str| ScreenError::Unavailable(format!("PipeWire에 연결하지 못했어요 ({what})"));
        let shared = Box::new(Shared { pw, stream: Mutex::new(0), slot: Default::default(), changed: Condvar::new() });
        let mut me = Self {
            shared,
            _hook: Box::new(Hook([0; 6])),
            thread: null_mut(),
            context: null_mut(),
            core: null_mut(),
            stream: null_mut(),
            front: Slot::default(),
            cursor: None,
            on,
            told: (0, 0),
        };
        // SAFETY: 헤더에 적힌 차례대로 만든다. 스레드는 모두 이은 뒤에 켜므로 그 전에는 잠그지 않아도 된다.
        // 중간에 실패하면 Drop 이 만든 것까지만 거둔다
        unsafe {
            me.thread = (pw.pw_thread_loop_new)(c"thuminal-screen".as_ptr(), null_mut());
            if me.thread.is_null() {
                return Err(fail("thread"));
            }
            me.context = (pw.pw_context_new)((pw.pw_thread_loop_get_loop)(me.thread), null_mut(), 0);
            if me.context.is_null() {
                return Err(fail("context"));
            }
            // fd 는 PipeWire 가 닫는다
            me.core = (pw.pw_context_connect_fd)(me.context, fd.into_raw_fd(), null_mut(), 0);
            if me.core.is_null() {
                return Err(fail("core"));
            }
            let props = (pw.pw_properties_new_string)(c"media.type=Video media.category=Capture media.role=Screen".as_ptr());
            me.stream = (pw.pw_stream_new)(me.core, c"thuminal".as_ptr(), props);
            if me.stream.is_null() {
                return Err(fail("stream"));
            }
            *me.shared.stream.lock().unwrap_or_else(|e| e.into_inner()) = me.stream as usize;
            (pw.pw_stream_add_listener)(me.stream, &mut *me._hook, &EVENTS, (&raw const *me.shared).cast_mut().cast());
            let format = pod::wanted_format();
            let mut params = [format.as_ptr()];
            if (pw.pw_stream_connect)(me.stream, DIRECTION_INPUT, node, FLAGS, params.as_mut_ptr(), 1) < 0 {
                return Err(fail("connect"));
            }
            if (pw.pw_thread_loop_start)(me.thread) < 0 {
                return Err(fail("start"));
            }
        }
        Ok(me)
    }

    fn picture(&self) -> Picture<'_> {
        Picture::new(self.front.width, self.front.height, self.front.stride, &self.front.data)
    }
}

impl Drop for PipeWire {
    fn drop(&mut self) {
        let pw = self.shared.pw;
        // SAFETY: 스레드를 먼저 멈춰 콜백이 더 불리지 않게 한 뒤 만든 차례의 거꾸로 없앤다
        unsafe {
            if !self.thread.is_null() {
                (pw.pw_thread_loop_stop)(self.thread);
            }
            if !self.stream.is_null() {
                (pw.pw_stream_destroy)(self.stream);
            }
            if !self.core.is_null() {
                (pw.pw_core_disconnect)(self.core);
            }
            if !self.context.is_null() {
                (pw.pw_context_destroy)(self.context);
            }
            if !self.thread.is_null() {
                (pw.pw_thread_loop_destroy)(self.thread);
            }
        }
    }
}

impl Capture for PipeWire {
    fn next(&mut self, timeout: Duration) -> Result<Option<Picture<'_>>> {
        let until = Instant::now() + timeout;
        {
            let mut slot = self.shared.slot();
            loop {
                if let Some(e) = &slot.error {
                    let e = e.clone();
                    drop(slot);
                    (self.on.lost)();
                    return Err(ScreenError::Unavailable(e));
                }
                if slot.seq != self.front.seq {
                    break;
                }
                let left = until.saturating_duration_since(Instant::now());
                if left.is_zero() || slot.cursor.is_some() {
                    return Ok(None);
                }
                slot = self.shared.changed.wait_timeout(slot, left).unwrap_or_else(|e| e.into_inner()).0;
            }
            std::mem::swap(&mut slot.data, &mut self.front.data);
            (self.front.width, self.front.height, self.front.stride, self.front.seq) = (slot.width, slot.height, slot.stride, slot.seq);
        }
        let size = (self.front.width, self.front.height);
        if size != self.told {
            self.told = size;
            (self.on.size)(size.0, size.1);
        }
        Ok(Some(self.picture()))
    }

    fn last(&mut self) -> Option<Picture<'_>> {
        (self.front.seq > 0).then(|| self.picture())
    }

    fn cursor(&mut self) -> Option<Cursor> {
        let now = self.shared.slot().cursor.take()?;
        cursor_changed(&mut self.cursor, now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 크기는 PipeWire 0.3.48 헤더를 C 로 재어 본 값이다
    #[test]
    #[cfg(target_pointer_width = "64")]
    fn same_layout_as_the_headers() {
        assert_eq!(size_of::<Hook>(), 48);
        assert_eq!(size_of::<Events>(), 96);
        assert_eq!(size_of::<Buffer>(), 24);
        assert_eq!(size_of::<SpaBuffer>(), 24);
        assert_eq!(size_of::<Meta>(), 16);
        assert_eq!((size_of::<Data>(), std::mem::offset_of!(Data, chunk)), (40, 32));
        assert_eq!(size_of::<Chunk>(), 16);
        assert_eq!((size_of::<MetaCursor>(), size_of::<MetaBitmap>()), (28, 20));
    }

    fn cursor_bytes(id: u32, bitmap_offset: u32, map: [u32; 5], pixels: &[u8]) -> Vec<u8> {
        let head = [id, 0, 5, 6, 1, 2, bitmap_offset];
        head.iter().chain(&map).flat_map(|w| w.to_ne_bytes()).chain(pixels.iter().copied()).collect()
    }

    #[test]
    fn cursor_pictures() {
        // BGRA 두 점: 반투명 빨강(알파가 곱해져 0x80), 투명
        let px = [0, 0, 0x80, 0x80, 0, 0, 0, 0];
        let c = parse_cursor(&cursor_bytes(1, 28, [FORMAT_BGRA, 2, 1, 8, 20], &px)).unwrap();
        assert_eq!((c.width, c.height, c.hot_x, c.hot_y), (2, 1, 1, 2));
        assert_eq!(c.rgba, [255, 0, 0, 0x80, 0, 0, 0, 0]);
        assert_eq!(parse_cursor(&cursor_bytes(0, 28, [FORMAT_BGRA, 2, 1, 8, 20], &px)), None, "번호 0 은 바뀐 것이 없다");
        assert_eq!(parse_cursor(&cursor_bytes(1, 0, [0; 5], &[])), None, "자리만 바뀌었다");
        assert_eq!(parse_cursor(&cursor_bytes(1, 28, [0, 0, 0, 0, 0], &[])), Some(Cursor::default()), "숨긴 포인터");
        assert_eq!(parse_cursor(&cursor_bytes(1, 28, [FORMAT_BGRA, 2, 9, 8, 20], &px)), None, "모자란 그림은 읽지 않는다");
        assert_eq!(parse_cursor(&[1, 0, 0]), None);
    }
}
