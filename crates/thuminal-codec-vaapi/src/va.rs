//! libva (VA-API) 를 실행 중에 불러와 부르는 얇은 층. 값과 배치는 공식 헤더(`va.h` · `va_enc_h264.h`, VA-API 1.14)의 것이다.

use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use std::fs::File;
use std::os::fd::AsRawFd;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

use libloading::Library;
use thuminal_screen_core::{Result, ScreenError};

type Dpy = *mut c_void;
type Status = c_int;
pub type Id = c_uint;

pub const INVALID: Id = u32::MAX;
pub const PROFILE_MAIN: c_int = 6;
pub const PROFILE_HIGH: c_int = 7;
pub const PROFILE_BASELINE: c_int = 13;
pub const ENC_SLICE: c_int = 6;
/// 전력을 덜 쓰는 고정 회로. 요즘 인텔은 이것만 된다
pub const ENC_SLICE_LP: c_int = 8;

pub const ATTRIB_FORMAT: c_int = 0;
pub const ATTRIB_RATE_CONTROL: c_int = 5;
pub const ATTRIB_PACKED_HEADERS: c_int = 10;
pub const ATTRIB_MAX_WIDTH: c_int = 18;
pub const ATTRIB_MAX_HEIGHT: c_int = 19;
pub const NOT_SUPPORTED: u32 = 0x8000_0000;
pub const FORMAT_YUV420: u32 = 1;
pub const RATE_CQP: u32 = 0x10;

pub const PACKED_SEQUENCE: u32 = 1;
pub const PACKED_PICTURE: u32 = 2;
pub const PACKED_SLICE: u32 = 4;
/// 헤더 버퍼의 종류 (위 비트와 번호가 다르다)
pub const HEADER_SEQUENCE: u32 = 1;
pub const HEADER_SLICE: u32 = 3;

pub const BUF_CODED: c_int = 21;
pub const BUF_SEQUENCE: c_int = 22;
pub const BUF_PICTURE: c_int = 23;
pub const BUF_SLICE: c_int = 24;
pub const BUF_HEADER: c_int = 25;
pub const BUF_HEADER_DATA: c_int = 26;

pub const PICTURE_INVALID: u32 = 1;
pub const PICTURE_SHORT_TERM: u32 = 8;
const FOURCC_NV12: u32 = 0x3231_564e;
/// 버퍼가 모자라거나 결과가 깨졌다
const CODED_BAD: u32 = 0x200 | 0x8000;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Attrib {
    pub kind: c_int,
    pub value: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ImageFormat {
    fourcc: u32,
    byte_order: u32,
    bits_per_pixel: u32,
    rest: [u32; 9],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Image {
    pub id: Id,
    format: ImageFormat,
    pub buf: Id,
    width: u16,
    height: u16,
    pub size: u32,
    planes: u32,
    pub pitches: [u32; 3],
    pub offsets: [u32; 3],
    rest: [u32; 7],
}

#[repr(C)]
struct Coded {
    size: u32,
    bit_offset: u32,
    status: u32,
    reserved: u32,
    buf: *const u8,
    next: *const Coded,
    rest: [u32; 4],
}

#[repr(C)]
pub struct Header {
    pub kind: u32,
    pub bits: u32,
    pub escaped: u8,
    pub rest: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Reference {
    pub surface: Id,
    pub frame_num: u32,
    pub flags: u32,
    pub top: i32,
    pub bottom: i32,
    pub rest: [u32; 4],
}

impl Reference {
    pub const NONE: Self = Self { surface: INVALID, frame_num: 0, flags: PICTURE_INVALID, top: 0, bottom: 0, rest: [0; 4] };
}

#[repr(C)]
pub struct Sequence {
    pub id: u8,
    pub level: u8,
    pub intra_period: u32,
    pub idr_period: u32,
    pub ip_period: u32,
    pub bitrate: u32,
    pub max_refs: u32,
    pub mbs_wide: u16,
    pub mbs_high: u16,
    pub fields: u32,
    pub luma_depth: u8,
    pub chroma_depth: u8,
    pub cycle: u8,
    pub offsets: [i32; 258],
    pub cropping: u8,
    /// 왼쪽 · 오른쪽 · 위 · 아래
    pub crop: [u32; 4],
    pub vui: u8,
    pub vui_fields: u32,
    pub aspect: u8,
    pub sar: [u32; 2],
    pub tick: u32,
    pub time_scale: u32,
    pub rest: [u32; 4],
}

#[repr(C)]
pub struct Pic {
    pub current: Reference,
    pub refs: [Reference; 16],
    pub coded: Id,
    pub id: u8,
    pub sequence: u8,
    pub last: u8,
    pub frame_num: u16,
    pub init_qp: u8,
    pub l0: u8,
    pub l1: u8,
    pub chroma_qp: [i8; 2],
    pub fields: u32,
    pub rest: [u32; 4],
}

#[repr(C)]
pub struct Slice {
    pub first_mb: u32,
    pub mbs: u32,
    pub mb_info: Id,
    pub kind: u8,
    pub picture: u8,
    pub idr_id: u16,
    pub poc_lsb: u16,
    pub poc_delta: [i32; 3],
    pub direct_spatial: u8,
    pub override_refs: u8,
    pub l0: u8,
    pub l1: u8,
    pub list0: [Reference; 32],
    pub list1: [Reference; 32],
    pub weights: [u16; 389],
    pub cabac_init: u8,
    pub qp_delta: i8,
    pub no_deblock: u8,
    pub alpha: i8,
    pub beta: i8,
    pub rest: [u32; 4],
}

const _: () = {
    assert!(size_of::<Image>() == 120 && size_of::<Coded>() == 48 && size_of::<Header>() == 28 && size_of::<Reference>() == 36);
    assert!(size_of::<Sequence>() == 1132 && std::mem::offset_of!(Sequence, cropping) == 1068 && std::mem::offset_of!(Sequence, rest) == 1116);
    assert!(size_of::<Pic>() == 648 && std::mem::offset_of!(Pic, coded) == 612 && std::mem::offset_of!(Pic, fields) == 628);
    assert!(size_of::<Slice>() == 3140 && std::mem::offset_of!(Slice, list0) == 36 && std::mem::offset_of!(Slice, qp_delta) == 3119);
};

macro_rules! library {
    ($($name:ident: $symbol:literal ($($arg:ty),*) -> $ret:ty;)*) => {
        struct Lib {
            $($name: unsafe extern "C" fn($($arg),*) -> $ret,)*
            _keep: [Library; 2],
        }

        impl Lib {
            fn load() -> std::result::Result<Self, libloading::Error> {
                // SAFETY: 배포판의 libva 를 부른다. 불러올 때 도는 코드는 없고, 형은 공식 헤더의 것이다
                unsafe {
                    let (va, drm) = (Library::new("libva.so.2")?, Library::new("libva-drm.so.2")?);
                    $(let $name = match va.get($symbol) {
                        Ok(f) => *f,
                        Err(_) => *drm.get($symbol)?,
                    };)*
                    Ok(Self { $($name,)* _keep: [va, drm] })
                }
            }
        }
    };
}

library! {
    display: b"vaGetDisplayDRM\0" (c_int) -> Dpy;
    info: b"vaSetInfoCallback\0" (Dpy, *const c_void, *const c_void) -> *const c_void;
    error: b"vaSetErrorCallback\0" (Dpy, *const c_void, *const c_void) -> *const c_void;
    initialize: b"vaInitialize\0" (Dpy, *mut c_int, *mut c_int) -> Status;
    terminate: b"vaTerminate\0" (Dpy) -> Status;
    vendor: b"vaQueryVendorString\0" (Dpy) -> *const c_char;
    error_text: b"vaErrorStr\0" (Status) -> *const c_char;
    max_entrypoints: b"vaMaxNumEntrypoints\0" (Dpy) -> c_int;
    entrypoints: b"vaQueryConfigEntrypoints\0" (Dpy, c_int, *mut c_int, *mut c_int) -> Status;
    attributes: b"vaGetConfigAttributes\0" (Dpy, c_int, c_int, *mut Attrib, c_int) -> Status;
    create_config: b"vaCreateConfig\0" (Dpy, c_int, c_int, *const Attrib, c_int, *mut Id) -> Status;
    create_surfaces: b"vaCreateSurfaces\0" (Dpy, c_uint, c_uint, c_uint, *mut Id, c_uint, *const c_void, c_uint) -> Status;
    create_context: b"vaCreateContext\0" (Dpy, Id, c_int, c_int, c_int, *const Id, c_int, *mut Id) -> Status;
    destroy_context: b"vaDestroyContext\0" (Dpy, Id) -> Status;
    destroy_surfaces: b"vaDestroySurfaces\0" (Dpy, *const Id, c_int) -> Status;
    destroy_config: b"vaDestroyConfig\0" (Dpy, Id) -> Status;
    create_buffer: b"vaCreateBuffer\0" (Dpy, Id, c_int, c_uint, c_uint, *const c_void, *mut Id) -> Status;
    destroy_buffer: b"vaDestroyBuffer\0" (Dpy, Id) -> Status;
    map: b"vaMapBuffer\0" (Dpy, Id, *mut *mut c_void) -> Status;
    unmap: b"vaUnmapBuffer\0" (Dpy, Id) -> Status;
    create_image: b"vaCreateImage\0" (Dpy, *const ImageFormat, c_int, c_int, *mut Image) -> Status;
    destroy_image: b"vaDestroyImage\0" (Dpy, Id) -> Status;
    put_image: b"vaPutImage\0" (Dpy, Id, Id, c_int, c_int, c_uint, c_uint, c_int, c_int, c_uint, c_uint) -> Status;
    begin: b"vaBeginPicture\0" (Dpy, Id, Id) -> Status;
    render: b"vaRenderPicture\0" (Dpy, Id, *const Id, c_int) -> Status;
    end: b"vaEndPicture\0" (Dpy, Id) -> Status;
    sync: b"vaSyncSurface\0" (Dpy, Id) -> Status;
}

fn lib() -> Result<&'static Lib> {
    static LIB: OnceLock<std::result::Result<Lib, String>> = OnceLock::new();
    LIB.get_or_init(|| Lib::load().map_err(|e| e.to_string())).as_ref().map_err(ScreenError::other)
}

/// 그래픽 카드 하나와의 연결
pub struct Display {
    lib: &'static Lib,
    dpy: Dpy,
    /// 연결이 쓰는 동안 닫지 않는다
    _device: File,
    pub vendor: String,
}

/// 한 인코더가 만든 것들. 버리면 함께 없어진다
pub struct Encoder {
    display: Display,
    config: Id,
    context: Id,
    surfaces: Vec<Id>,
    image: Image,
    coded: Id,
}

// SAFETY: libva 는 한 번에 한 스레드가 부르면 된다. Display 와 Encoder 는 `&mut` 로만 쓰고 복제하지 않는다
unsafe impl Send for Encoder {}

impl Display {
    pub fn open(device: File) -> Result<Self> {
        let lib = lib()?;
        // SAFETY: 열린 장치를 넘기고, 받은 연결은 Drop 에서 닫는다
        unsafe {
            let dpy = (lib.display)(device.as_raw_fd());
            if dpy.is_null() {
                return Err(ScreenError::other("vaGetDisplayDRM"));
            }
            // libva 가 표준 오류에 찍는 안내를 끈다
            (lib.info)(dpy, null(), null());
            (lib.error)(dpy, null(), null());
            let mut me = Self { lib, dpy, _device: device, vendor: String::new() };
            let (mut major, mut minor) = (0, 0);
            me.ok("vaInitialize", (lib.initialize)(dpy, &mut major, &mut minor))?;
            let v = (lib.vendor)(dpy);
            if !v.is_null() {
                me.vendor = CStr::from_ptr(v).to_string_lossy().into_owned();
            }
            Ok(me)
        }
    }

    fn ok(&self, what: &str, status: Status) -> Result<()> {
        if status == 0 {
            return Ok(());
        }
        // SAFETY: 늘 고정된 글을 준다
        let text = unsafe { CStr::from_ptr((self.lib.error_text)(status)) }.to_string_lossy();
        Err(ScreenError::Other(format!("{what}: {text} ({status})")))
    }

    pub fn entrypoints(&self, profile: c_int) -> Vec<c_int> {
        // SAFETY: 드라이버가 말한 최대 수만큼 자리를 준다
        unsafe {
            let mut out = vec![0; (self.lib.max_entrypoints)(self.dpy).max(0) as usize];
            let mut n = 0;
            if (self.lib.entrypoints)(self.dpy, profile, out.as_mut_ptr(), &mut n) != 0 {
                return Vec::new();
            }
            out.truncate(n.max(0) as usize);
            out
        }
    }

    /// 모르는 값은 `None`
    pub fn attribute(&self, profile: c_int, entrypoint: c_int, kind: c_int) -> Option<u32> {
        let mut a = Attrib { kind, value: 0 };
        // SAFETY: 하나를 묻고 하나를 받는다
        let status = unsafe { (self.lib.attributes)(self.dpy, profile, entrypoint, &mut a, 1) };
        (status == 0 && a.value != NOT_SUPPORTED).then_some(a.value)
    }

    /// `width` · `height` 는 16의 배수. `surfaces` 는 만들 그림판 수, `coded` 는 결과를 받을 바이트 수
    pub fn encoder(self, profile: c_int, entrypoint: c_int, attribs: &[Attrib], (width, height): (u32, u32), surfaces: usize, coded: u32) -> Result<Encoder> {
        // SAFETY: 비어 있는 것부터 만들어, 중간에 실패해도 Drop 이 만든 것만 지운다
        unsafe {
            let mut e = Encoder { config: INVALID, context: INVALID, surfaces: Vec::new(), image: std::mem::zeroed(), coded: INVALID, display: self };
            e.image.id = INVALID;
            let (lib, dpy) = (e.display.lib, e.display.dpy);
            let status = (lib.create_config)(dpy, profile, entrypoint, attribs.as_ptr(), attribs.len() as c_int, &mut e.config);
            e.display.ok("vaCreateConfig", status)?;
            let mut made = vec![INVALID; surfaces];
            let status = (lib.create_surfaces)(dpy, FORMAT_YUV420, width, height, made.as_mut_ptr(), surfaces as c_uint, null(), 0);
            e.display.ok("vaCreateSurfaces", status)?;
            e.surfaces = made;
            let status = (lib.create_context)(dpy, e.config, width as c_int, height as c_int, 1, e.surfaces.as_ptr(), surfaces as c_int, &mut e.context);
            e.display.ok("vaCreateContext", status)?;
            let format = ImageFormat { fourcc: FOURCC_NV12, byte_order: 1, bits_per_pixel: 12, ..Default::default() };
            let status = (lib.create_image)(dpy, &format, width as c_int, height as c_int, &mut e.image);
            e.display.ok("vaCreateImage", status)?;
            let status = (lib.create_buffer)(dpy, e.context, BUF_CODED, coded, 1, null(), &mut e.coded);
            e.display.ok("vaCreateBuffer", status)?;
            Ok(e)
        }
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        // SAFETY: 이 연결로 만든 것은 Encoder 가 먼저 지운다
        unsafe { (self.lib.terminate)(self.dpy) };
    }
}

impl Encoder {
    pub fn vendor(&self) -> &str {
        &self.display.vendor
    }

    pub fn surface(&self, i: usize) -> Id {
        self.surfaces[i]
    }

    pub fn coded(&self) -> Id {
        self.coded
    }

    /// 그림판 `i` 를 채운다. `fill` 은 그림 메모리와, 밝기 · 색 판의 자리와 한 줄 바이트 수를 받는다
    pub fn upload(&mut self, i: usize, (width, height): (u32, u32), fill: impl FnOnce(&mut [u8], [(usize, usize); 2])) -> Result<()> {
        let (lib, dpy, image) = (self.display.lib, self.display.dpy, self.image);
        // SAFETY: 드라이버가 준 메모리를 그 크기 안에서만 쓰고, 넘기기 전에 놓는다
        unsafe {
            let mut at = null_mut();
            self.display.ok("vaMapBuffer", (lib.map)(dpy, image.buf, &mut at))?;
            let plane = |p: usize| (image.offsets[p] as usize, image.pitches[p] as usize);
            fill(std::slice::from_raw_parts_mut(at.cast(), image.size as usize), [plane(0), plane(1)]);
            self.display.ok("vaUnmapBuffer", (lib.unmap)(dpy, image.buf))?;
            let status = (lib.put_image)(dpy, self.surfaces[i], image.id, 0, 0, width, height, 0, 0, width, height);
            self.display.ok("vaPutImage", status)
        }
    }

    /// 버퍼를 하나 만든다. `T` 는 `kind` 에 맞는 형이어야 한다
    fn buffer<T>(&self, kind: c_int, data: &[T]) -> Result<Id> {
        let mut id = INVALID;
        // SAFETY: 드라이버가 부르는 동안 `data` 를 복사해 간다
        let status = unsafe { (self.display.lib.create_buffer)(self.display.dpy, self.context, kind, size_of_val(data) as c_uint, 1, data.as_ptr().cast(), &mut id) };
        self.display.ok("vaCreateBuffer", status).map(|()| id)
    }

    /// 그림판 `input` 을 인코딩한다. `parts` 는 넘길 차례대로의 버퍼
    pub fn run(&mut self, input: usize, parts: &[Part<'_>]) -> Result<Vec<u8>> {
        let mut buffers = Vec::with_capacity(parts.len() + 2);
        let made = parts.iter().try_for_each(|p| {
            match p {
                Part::Sequence(s) => buffers.push(self.buffer(BUF_SEQUENCE, std::slice::from_ref(*s))?),
                Part::Picture(p) => buffers.push(self.buffer(BUF_PICTURE, std::slice::from_ref(*p))?),
                Part::Slice(s) => buffers.push(self.buffer(BUF_SLICE, std::slice::from_ref(*s))?),
                Part::Header(kind, bytes, bits) => {
                    buffers.push(self.buffer(BUF_HEADER, &[Header { kind: *kind, bits: *bits as u32, escaped: 1, rest: [0; 4] }])?);
                    buffers.push(self.buffer(BUF_HEADER_DATA, bytes)?);
                }
            }
            Ok(())
        });
        let done = made.and_then(|()| self.submit(input, &buffers));
        for b in buffers {
            // SAFETY: 위에서 만든 버퍼다. 인코딩이 끝났거나 넘기지 않았다
            unsafe { (self.display.lib.destroy_buffer)(self.display.dpy, b) };
        }
        done?;
        self.collect()
    }

    fn submit(&self, input: usize, buffers: &[Id]) -> Result<()> {
        let (lib, dpy) = (self.display.lib, self.display.dpy);
        // SAFETY: 이 연결로 만든 것만 넘긴다
        unsafe {
            self.display.ok("vaBeginPicture", (lib.begin)(dpy, self.context, self.surfaces[input]))?;
            let rendered = self.display.ok("vaRenderPicture", (lib.render)(dpy, self.context, buffers.as_ptr(), buffers.len() as c_int));
            // 시작한 것은 실패해도 끝내야 다음을 시작할 수 있다
            let ended = self.display.ok("vaEndPicture", (lib.end)(dpy, self.context));
            rendered.and(ended)?;
            self.display.ok("vaSyncSurface", (lib.sync)(dpy, self.surfaces[input]))
        }
    }

    fn collect(&self) -> Result<Vec<u8>> {
        let (lib, dpy) = (self.display.lib, self.display.dpy);
        let mut out = Vec::new();
        // SAFETY: 드라이버가 준 조각 목록을 놓기 전에 복사한다
        unsafe {
            let mut at = null_mut();
            self.display.ok("vaMapBuffer", (lib.map)(dpy, self.coded, &mut at))?;
            let mut next = at.cast::<Coded>().cast_const();
            let mut bad = false;
            while let Some(c) = next.as_ref() {
                bad |= c.status & CODED_BAD != 0;
                if !c.buf.is_null() {
                    out.extend_from_slice(std::slice::from_raw_parts(c.buf, c.size as usize));
                }
                next = c.next;
            }
            self.display.ok("vaUnmapBuffer", (lib.unmap)(dpy, self.coded))?;
            if bad || out.is_empty() {
                return Err(ScreenError::other("그래픽 카드가 인코딩하지 못했어요"));
            }
        }
        Ok(out)
    }
}

/// 드라이버에 넘기는 것
pub enum Part<'a> {
    Sequence(&'a Sequence),
    Picture(&'a Pic),
    Slice(&'a Slice),
    /// 종류 · 바이트 · 비트 수
    Header(u32, &'a [u8], usize),
}

impl Drop for Encoder {
    fn drop(&mut self) {
        let (lib, dpy) = (self.display.lib, self.display.dpy);
        // SAFETY: 이 연결로 만든 것을 만든 차례의 반대로 한 번씩 지운다
        unsafe {
            if self.coded != INVALID {
                (lib.destroy_buffer)(dpy, self.coded);
            }
            if self.image.id != INVALID {
                (lib.destroy_image)(dpy, self.image.id);
            }
            if self.context != INVALID {
                (lib.destroy_context)(dpy, self.context);
            }
            if !self.surfaces.is_empty() {
                (lib.destroy_surfaces)(dpy, self.surfaces.as_ptr(), self.surfaces.len() as c_int);
            }
            if self.config != INVALID {
                (lib.destroy_config)(dpy, self.config);
            }
        }
    }
}
