//! Media Foundation 을 여는 곳과 여기저기서 쓰는 것들.
//!
//! `mfplat.dll` 은 실행 중에 연다. 미디어 기능이 없는 Windows(N 판, Server)에서도 도우미가 떠야 한다.

use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::mpsc::Sender;

use thuminal_screen_core::Codec;
use tracing::info;
use windows::Win32::Foundation::{E_NOTIMPL, LUID};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::core::{BOOL, Error, GUID, HRESULT, IUnknown, IUnknownImpl, Interface, PCSTR, PWSTR, Ref, Result, implement, s, w};

use crate::gpu::Gpu;
use crate::system::com;

type Make = unsafe extern "system" fn(*mut *mut c_void) -> HRESULT;
type MakeBuffer = unsafe extern "system" fn(u32, *mut *mut c_void) -> HRESULT;
type MakeSurfaceBuffer = unsafe extern "system" fn(*const GUID, *mut c_void, u32, BOOL, *mut *mut c_void) -> HRESULT;
type MakeManager = unsafe extern "system" fn(*mut u32, *mut *mut c_void) -> HRESULT;
type MakeAttributes = unsafe extern "system" fn(*mut *mut c_void, u32) -> HRESULT;
type Enumerate = unsafe extern "system" fn(GUID, u32, *const MFT_REGISTER_TYPE_INFO, *const MFT_REGISTER_TYPE_INFO, *mut c_void, *mut *mut Option<IMFActivate>, *mut u32) -> HRESULT;

pub struct Mf {
    media_type: Make,
    sample: Make,
    buffer: MakeBuffer,
    surface_buffer: MakeSurfaceBuffer,
    manager: MakeManager,
    attributes: MakeAttributes,
    enumerate: Enumerate,
}

/// 이 Windows 에 없으면 `None`
pub fn mf() -> Option<&'static Mf> {
    static MF: OnceLock<Option<Mf>> = OnceLock::new();
    MF.get_or_init(|| {
        com();
        load().inspect_err(|e| info!(event = "media_foundation_missing", error = %e)).ok()
    })
    .as_ref()
}

fn load() -> Result<Mf> {
    // SAFETY: 시스템 폴더의 것만 연다. 함수들의 모양은 mfapi.h 그대로다. 닫지 않으므로 주소는 끝까지 산다
    unsafe {
        let lib = LoadLibraryExW(w!("mfplat.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)?;
        let find = |name: PCSTR| GetProcAddress(lib, name).ok_or_else(Error::from_thread);
        macro_rules! get {
            ($name:literal as $kind:ty) => {
                std::mem::transmute::<unsafe extern "system" fn() -> isize, $kind>(find(s!($name))?)
            };
        }
        let startup = get!("MFStartup" as unsafe extern "system" fn(u32, u32) -> HRESULT);
        startup(MF_VERSION, MFSTARTUP_LITE).ok()?;
        Ok(Mf {
            media_type: get!("MFCreateMediaType" as Make),
            sample: get!("MFCreateSample" as Make),
            buffer: get!("MFCreateMemoryBuffer" as MakeBuffer),
            surface_buffer: get!("MFCreateDXGISurfaceBuffer" as MakeSurfaceBuffer),
            manager: get!("MFCreateDXGIDeviceManager" as MakeManager),
            attributes: get!("MFCreateAttributes" as MakeAttributes),
            enumerate: get!("MFTEnum2" as Enumerate),
        })
    }
}

/// 만드는 함수가 준 것을 받는다
fn made<T: Interface>(f: impl FnOnce(*mut *mut c_void) -> HRESULT) -> Result<T> {
    let mut out = std::ptr::null_mut();
    f(&mut out).ok()?;
    // SAFETY: 성공했으므로 그 인터페이스의 참조 하나를 받았다
    Ok(unsafe { T::from_raw(out) })
}

pub fn subtype(codec: Codec) -> GUID {
    match codec {
        Codec::H264 => MFVideoFormat_H264,
        Codec::Hevc => MFVideoFormat_HEVC,
    }
}

impl Mf {
    /// 영상 형식 하나
    pub fn video_type(&self, subtype: &GUID) -> Result<IMFMediaType> {
        // SAFETY: `made` 가 준 자리에 받고, 막 만든 개체를 채운다
        unsafe {
            let t: IMFMediaType = made(|out| (self.media_type)(out))?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
            t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            Ok(t)
        }
    }

    pub fn sample_of(&self, buffer: &IMFMediaBuffer) -> Result<IMFSample> {
        // SAFETY: 위와 같다
        unsafe {
            let s: IMFSample = made(|out| (self.sample)(out))?;
            s.AddBuffer(buffer)?;
            Ok(s)
        }
    }

    pub fn buffer(&self, len: u32) -> Result<IMFMediaBuffer> {
        // SAFETY: 위와 같다
        made(|out| unsafe { (self.buffer)(len, out) })
    }

    pub fn buffer_of(&self, data: &[u8]) -> Result<IMFMediaBuffer> {
        let b = self.buffer(data.len() as u32)?;
        // SAFETY: 그만큼의 자리로 만든 버퍼를 열어 그만큼만 쓰고 닫는다
        unsafe {
            let mut to = std::ptr::null_mut();
            b.Lock(&mut to, None, None)?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), to, data.len());
            b.Unlock()?;
            b.SetCurrentLength(data.len() as u32)?;
        }
        Ok(b)
    }

    /// GPU 그림을 내려받지 않고 넘기는 버퍼
    pub fn surface_buffer(&self, texture: &ID3D11Texture2D) -> Result<IMFMediaBuffer> {
        // SAFETY: 살아 있는 그림이고, 버퍼가 참조를 하나 더 가진다
        unsafe {
            let b: IMFMediaBuffer = made(|out| (self.surface_buffer)(&ID3D11Texture2D::IID, texture.as_raw(), 0, false.into(), out))?;
            b.SetCurrentLength(b.cast::<IMF2DBuffer>()?.GetContiguousLength()?)?;
            Ok(b)
        }
    }

    pub fn manager(&self, gpu: &Gpu) -> Result<IMFDXGIDeviceManager> {
        let mut token = 0;
        // SAFETY: 위와 같다. 번호는 바로 돌려주는 데만 쓴다
        unsafe {
            let m: IMFDXGIDeviceManager = made(|out| (self.manager)(&mut token, out))?;
            m.ResetDevice(&gpu.device, token)?;
            Ok(m)
        }
    }

    /// 조건에 맞는 코덱들. `adapter` 를 주면 그 GPU 의 것만
    pub fn find(&self, category: GUID, flags: MFT_ENUM_FLAG, input: Option<GUID>, output: Option<GUID>, adapter: Option<LUID>) -> Result<Vec<IMFActivate>> {
        let info = |subtype: GUID| MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: subtype };
        let (input, output) = (input.map(info), output.map(info));
        let pointer = |i: &Option<MFT_REGISTER_TYPE_INFO>| i.as_ref().map_or(std::ptr::null(), |i| i as *const _);
        // SAFETY: 조건들은 호출이 끝날 때까지 산다. 받은 배열은 `count` 개이고, 하나씩 꺼낸 뒤 배열만 돌려준다
        unsafe {
            let filter: Option<IMFAttributes> = match adapter {
                Some(luid) => {
                    let a: IMFAttributes = made(|out| (self.attributes)(out, 1))?;
                    a.SetBlob(&MFT_ENUM_ADAPTER_LUID, &[luid.LowPart.to_ne_bytes(), luid.HighPart.to_ne_bytes()].concat())?;
                    Some(a)
                }
                None => None,
            };
            let (mut list, mut count) = (std::ptr::null_mut(), 0);
            (self.enumerate)(category, flags.0 as u32, pointer(&input), pointer(&output), filter.as_ref().map_or(std::ptr::null_mut(), |f| f.as_raw()), &mut list, &mut count).ok()?;
            let out = (0..count as usize).filter_map(|i| list.add(i).read()).collect();
            CoTaskMemFree(Some(list.cast()));
            Ok(out)
        }
    }
}

/// 코덱의 이름 ("NVIDIA H.264 Encoder MFT")
pub fn name(activate: &IMFActivate) -> String {
    // SAFETY: 받은 글은 읽은 뒤 돌려준다
    unsafe {
        let (mut text, mut len) = (PWSTR::null(), 0);
        if activate.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut text, &mut len).is_err() {
            return "이름 없는 코덱".into();
        }
        let out = text.to_string().unwrap_or_default();
        CoTaskMemFree(Some(text.0.cast()));
        out
    }
}

/// 가로 · 세로(또는 분자 · 분모)를 한 수로
pub fn pair(high: u32, low: u32) -> u64 {
    u64::from(high) << 32 | u64::from(low)
}

/// 하드웨어 코덱이 알리는 일을 차례대로 넘긴다. 코덱이 닫히면(`IMFShutdown`) 끝난다
#[implement(IMFAsyncCallback)]
pub struct Listener {
    pub from: IMFMediaEventGenerator,
    pub to: Sender<windows::core::Result<MF_EVENT_TYPE>>,
}

impl Listener {
    pub fn start(from: IMFMediaEventGenerator, to: Sender<Result<MF_EVENT_TYPE>>) -> Result<()> {
        let callback: IMFAsyncCallback = Self { from: from.clone(), to }.into();
        // SAFETY: 부를 것의 참조는 코덱이 가진다
        unsafe { from.BeginGetEvent(&callback, None::<&IUnknown>) }
    }
}

impl IMFAsyncCallback_Impl for Listener_Impl {
    fn GetParameters(&self, _: *mut u32, _: *mut u32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn Invoke(&self, result: Ref<IMFAsyncResult>) -> Result<()> {
        // SAFETY: 받은 결과를 바로 그 개체에 돌려주고, 다음 일을 청한다
        let event = unsafe { self.from.EndGetEvent(result.as_ref()).and_then(|e| e.GetStatus()?.ok().and_then(|()| Ok(MF_EVENT_TYPE(e.GetType()? as i32)))) };
        let ended = event.is_err();
        if self.to.send(event).is_err() || ended {
            return Ok(());
        }
        unsafe { self.from.BeginGetEvent(&self.to_interface::<IMFAsyncCallback>(), None::<&IUnknown>) }
    }
}
