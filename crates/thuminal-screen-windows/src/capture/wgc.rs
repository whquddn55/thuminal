//! Windows Graphics Capture. 화면이 바뀐 때만 새 장이 온다.

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use thuminal_screen_core::{Picture, Result, ScreenError};
use tracing::debug;
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Graphics::Capture::{Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureAccess, GraphicsCaptureAccessKind, GraphicsCaptureItem, GraphicsCaptureSession};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::WAIT_OBJECT_0;
use windows::Win32::Graphics::Direct3D11::{ID3D11Device4, ID3D11Texture2D};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::Threading::{INFINITE, WaitForMultipleObjects};
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::core::{IInspectable, Interface};

use super::{Grab, Output};
use crate::display::Display;
use crate::gpu::{Gpu, Painter, Texture};
use crate::system::{Signal, failed};

/// 돌려 쓰는 버퍼 수. 하나를 옮겨 담는 동안 다음 것이 온다
const BUFFERS: i32 = 2;

pub struct Wgc {
    gpu: Rc<Gpu>,
    painter: Painter,
    device: IDirect3DDevice,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    /// 버리면 모니터가 빠진 소식이 오지 않는다
    _item: GraphicsCaptureItem,
    arrived: Arc<Signal>,
    closed: Arc<AtomicBool>,
    format: DirectXPixelFormat,
    size: SizeInt32,
    gain: f32,
    picture: Option<Texture>,
    _guard: Option<Guard>,
}

impl Wgc {
    pub fn new(display: &Display, output: Option<&Output>) -> Result<Self> {
        let f = failed("Windows Graphics Capture 를 열지 못했다");
        let gpu = Gpu::new(output.map(|o| &o.adapter))?;
        let gain = output.map_or(0.0, |o| o.light.gain());
        let format = if gain > 0.0 { DirectXPixelFormat::R16G16B16A16Float } else { DirectXPixelFormat::B8G8R8A8UIntNormalized };
        // SAFETY: 살아 있는 D3D 장치를 WinRT 것으로 감싼다
        let device: IDirect3DDevice = gpu.device.cast::<IDXGIDevice>().and_then(|d| unsafe { CreateDirect3D11DeviceFromDXGIDevice(&d) }).and_then(|d| d.cast()).map_err(&f)?;
        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().map_err(&f)?;
        // SAFETY: 막 목록에서 읽은 모니터다. 그 사이 빠졌으면 오류를 준다
        let item: GraphicsCaptureItem = unsafe { interop.CreateForMonitor(display.handle) }.map_err(&f)?;
        let size = item.Size().map_err(&f)?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&device, format, BUFFERS, size).map_err(&f)?;
        let session = pool.CreateCaptureSession(&item).map_err(&f)?;
        session.SetIsCursorCaptureEnabled(false).map_err(failed("포인터를 뺄 수 없다"))?;
        allow_borderless();
        session.SetIsBorderRequired(false).map_err(failed("노란 테두리를 끌 수 없다"))?;
        // Windows 11 24H2 부터는 정하지 않으면 1초에 60장으로 묶는다
        let _ = session.SetMinUpdateInterval(TimeSpan { Duration: 10_000 });

        let arrived = Arc::new(Signal::new().map_err(&f)?);
        let closed = Arc::new(AtomicBool::new(false));
        let ring = arrived.clone();
        pool.FrameArrived(&TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(move |_, _| {
            ring.set();
            Ok(())
        }))
        .map_err(&f)?;
        let (ring, gone) = (arrived.clone(), closed.clone());
        item.Closed(&TypedEventHandler::<GraphicsCaptureItem, IInspectable>::new(move |_, _| {
            gone.store(true, Ordering::Relaxed);
            ring.set();
            Ok(())
        }))
        .map_err(&f)?;
        let _guard = Guard::new(&gpu, &pool, &arrived);
        session.StartCapture().map_err(&f)?;
        Ok(Self { painter: Painter::new(&gpu)?, gpu, device, pool, session, _item: item, arrived, closed, format, size, gain, picture: None, _guard })
    }

    /// 쌓인 것 가운데 가장 새 장. 앞의 것은 버린다
    fn newest(&self) -> Option<Direct3D11CaptureFrame> {
        // 없으면 오류(S_OK 인 빈 값)로 온다
        std::iter::from_fn(|| self.pool.TryGetNextFrame().ok()).last()
    }

    fn take(&mut self, frame: &Direct3D11CaptureFrame) -> Result<bool> {
        let f = failed("잡은 화면을 읽지 못했다");
        let size = frame.ContentSize().map_err(&f)?;
        if size != self.size {
            // 해상도가 바뀌었다. 버퍼를 새 크기로 만들고 다음 장을 기다린다
            self.pool.Recreate(&self.device, self.format, BUFFERS, size).map_err(&f)?;
            self.size = size;
            return Ok(false);
        }
        let access: IDirect3DDxgiInterfaceAccess = frame.Surface().and_then(|s| s.cast()).map_err(&f)?;
        // SAFETY: 이 장치로 만든 버퍼의 그림이다. `frame` 이 사는 동안만 쓴다
        let source: ID3D11Texture2D = unsafe { access.GetInterface() }.map_err(&f)?;
        let (width, height) = (size.Width as u32, size.Height as u32);
        if self.picture.as_ref().is_none_or(|p| (p.width, p.height) != (width, height)) {
            self.picture = Some(Texture::new(&self.gpu, width, height)?);
        }
        let Some(target) = &self.picture else { return Ok(false) };
        if self.gain > 0.0 {
            self.painter.plain(&source, target, 0, self.gain)?;
        } else {
            target.copy_from(&source);
        }
        Ok(true)
    }
}

impl Grab for Wgc {
    fn poll(&mut self, timeout: Duration) -> Result<bool> {
        let until = Instant::now() + timeout;
        loop {
            if self.closed.load(Ordering::Relaxed) {
                return Err(ScreenError::Unavailable("모니터가 꺼졌거나 빠졌어요".into()));
            }
            if let Some(e) = self.gpu.lost() {
                return Err(ScreenError::Other(format!("GPU 가 다시 시작됐다: {e}")));
            }
            if let Some(frame) = self.newest() {
                let new = self.take(&frame);
                // 버퍼를 바로 돌려준다. 들고 있으면 다음 장이 오지 않는다
                let _ = frame.Close();
                if new? {
                    return Ok(true);
                }
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() || !self.arrived.wait(left) {
                return Ok(false);
            }
        }
    }

    fn picture(&self) -> Option<Picture<'_>> {
        self.picture.as_ref().map(|t| Picture::on_gpu(t.width, t.height, t))
    }
}

impl Drop for Wgc {
    fn drop(&mut self) {
        // 버퍼를 먼저 닫는다. GPU 를 잃었을 때 까닭은 `Guard` 에 적었다
        let _ = self.pool.Close();
        let _ = self.session.Close();
    }
}

/// GPU 를 잃으면(드라이버 업데이트 · 다시 시작 · VM 의 해상도 변경) 바로 버퍼를 닫는다.
///
/// 닫지 않으면 다음 장이 올 때 GraphicsCapture.dll 이 자기 스레드에서 잡지 않은 예외를 던져 프로세스가 통째로 죽는다
/// (Windows Server 2022 · 2025 에서 확인했다). 잡는 스레드는 인코딩하느라 한 장만큼 늦을 수 있어 따로 지켜본다
struct Guard {
    /// 장치가 알림을 거둘 때까지 살아 있어야 한다
    _removed: Arc<Signal>,
    stop: Arc<Signal>,
    thread: Option<JoinHandle<()>>,
    device: ID3D11Device4,
    cookie: u32,
}

impl Guard {
    /// 옛 Windows 라 알림을 받지 못하면 `None`. 그때는 잡는 스레드가 보고 닫는다
    fn new(gpu: &Gpu, pool: &Direct3D11CaptureFramePool, arrived: &Arc<Signal>) -> Option<Self> {
        let device: ID3D11Device4 = gpu.device.cast().ok()?;
        let (stop, removed) = (Arc::new(Signal::new().ok()?), Arc::new(Signal::new().ok()?));
        // SAFETY: 알림 개체는 이 값이 들고 있고, 버릴 때 알림부터 거둔다
        let cookie = unsafe { device.RegisterDeviceRemovedEvent(removed.raw()) }.ok()?;
        let (gone, ended, pool, arrived) = (removed.clone(), stop.clone(), pool.clone(), arrived.clone());
        let lab = std::env::var("THUMINAL_LAB").unwrap_or_default();
        let probe = gpu.device.clone();
        let from = Instant::now();
        let thread = std::thread::Builder::new().name("screen-gpu".into()).spawn(move || {
            if lab.contains("poll") {
                loop {
                    // SAFETY: 이 스레드가 든 손잡이들이다
                    let r = unsafe { WaitForMultipleObjects(&[gone.raw(), ended.raw()], false, 1) };
                    // SAFETY: 읽기만 한다
                    let lost = unsafe { probe.GetDeviceRemovedReason() }.is_err();
                    if r == WAIT_OBJECT_0 || lost {
                        eprintln!("[lab] 지킴이 {}ms 알림 {} 물어봄 {lost}", from.elapsed().as_millis(), r == WAIT_OBJECT_0);
                        let c = pool.Close();
                        eprintln!("[lab] 닫음 {}ms {c:?}", from.elapsed().as_millis());
                        arrived.set();
                        return;
                    }
                    if r.0 == WAIT_OBJECT_0.0 + 1 {
                        return;
                    }
                }
            }
            // SAFETY: 이 스레드가 든 손잡이들이다. 0 번은 GPU 를 잃은 것, 나머지는 그만두라는 것이다
            if unsafe { WaitForMultipleObjects(&[gone.raw(), ended.raw()], false, INFINITE) } == WAIT_OBJECT_0 {
                eprintln!("[lab] 지킴이 {}ms 알림", from.elapsed().as_millis());
                let c = pool.Close();
                eprintln!("[lab] 닫음 {}ms {c:?}", from.elapsed().as_millis());
                arrived.set();
            }
        });
        // 스레드를 만들지 못하면 여기서 버려지며 알림도 거둔다
        let mut me = Self { _removed: removed, stop, thread: None, device, cookie };
        me.thread = Some(thread.ok()?);
        Some(me)
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        // SAFETY: 이 장치에서 받은 번호다
        unsafe { self.device.UnregisterDeviceRemoved(self.cookie) };
        self.stop.set();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// 테두리 없이 잡게 해 달라고 한 번 청한다. 설치본(패키지 아닌 앱)에는 묻지 않고 허락한다. 답이 없어도 이어 간다
fn allow_borderless() {
    static ASKED: std::sync::Once = std::sync::Once::new();
    ASKED.call_once(|| {
        let asked = GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless);
        let until = Instant::now() + Duration::from_millis(500);
        match asked {
            Ok(op) => {
                while Instant::now() < until && op.GetResults().is_err() {
                    std::thread::sleep(Duration::from_millis(5));
                }
                debug!(event = "screen_borderless", result = ?op.GetResults());
            }
            Err(e) => debug!(event = "screen_borderless", error = %e),
        }
    });
}
