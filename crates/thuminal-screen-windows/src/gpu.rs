//! Direct3D 11 장치와 GPU 그림. 색을 바꾸는 셰이더도 여기 있다.

use std::cell::RefCell;
use std::rc::Rc;

use thuminal_screen_core::{Picture, Result, ScreenError, Surface};
use windows::Win32::Foundation::{HMODULE, LUID};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_UNKNOWN, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob, ID3DInclude};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ADAPTER_DESC1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIAdapter, IDXGIAdapter1, IDXGIDevice, IDXGIFactory4};
use windows::core::{Interface, PCSTR, s};

use crate::system::{failed, text};

/// GPU 하나의 장치. 스트림마다 하나씩 만들어 스레드 하나가 쓴다. 하드웨어 인코더가 안에서 함께 써서 잠금은 켠다
pub struct Gpu {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    lock: ID3D11Multithread,
    pub name: String,
    pub luid: LUID,
    /// CPU 가 그리는 가짜 GPU 다 (GPU 없는 VM)
    pub software: bool,
}

impl Gpu {
    /// 이 GPU 의 장치. `None` 이면 CPU 가 그리는 장치(WARP)다
    pub fn new(adapter: Option<&IDXGIAdapter1>) -> Result<Rc<Self>> {
        let make = |flags: D3D11_CREATE_DEVICE_FLAG| -> windows::core::Result<(ID3D11Device, ID3D11DeviceContext)> {
            let (mut device, mut context) = (None, None);
            let kind: D3D_DRIVER_TYPE = if adapter.is_some() { D3D_DRIVER_TYPE_UNKNOWN } else { D3D_DRIVER_TYPE_WARP };
            let adapter: Option<IDXGIAdapter> = adapter.map(|a| a.cast()).transpose()?;
            // SAFETY: 돌려받을 자리는 이 함수의 지역 변수다. 성공하면 둘 다 채워진다
            unsafe {
                D3D11CreateDevice(
                    adapter.as_ref(),
                    kind,
                    HMODULE::default(),
                    flags,
                    Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                )?
            };
            Ok((device.expect("성공하면 채워진다"), context.expect("성공하면 채워진다")))
        };
        // 영상 처리를 못 하는 드라이버(VM 등)는 VIDEO_SUPPORT 를 주면 거절한다
        let (device, context) = make(D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT)
            .or_else(|_| make(D3D11_CREATE_DEVICE_BGRA_SUPPORT))
            .map_err(failed("GPU 를 열지 못했다"))?;
        Self::wrap(device, context)
    }

    fn wrap(device: ID3D11Device, context: ID3D11DeviceContext) -> Result<Rc<Self>> {
        let f = failed("GPU 를 읽지 못했다");
        let lock: ID3D11Multithread = context.cast().map_err(&f)?;
        // SAFETY: 살아 있는 COM 개체들의 읽기 함수다
        let desc = unsafe {
            let _ = lock.SetMultithreadProtected(true);
            device.cast::<IDXGIDevice>().and_then(|d| d.GetAdapter()).and_then(|a| a.cast::<IDXGIAdapter1>()).and_then(|a| a.GetDesc1()).map_err(&f)?
        };
        let software = imitates(&desc);
        Ok(Rc::new(Self { device, context, lock, name: text(&desc.Description), luid: desc.AdapterLuid, software }))
    }

    pub fn is(&self, other: &Gpu) -> bool {
        self.device == other.device
    }

    /// 여러 번 부르는 그리기 하나를 다른 스레드(인코더)가 사이에 끼어들지 못하게 묶는다
    fn alone<T>(&self, f: impl FnOnce() -> T) -> T {
        // SAFETY: 들어간 만큼 나온다. `f` 가 죽으면 프로세스가 장치를 버린다
        unsafe { self.lock.Enter() };
        let out = f();
        // SAFETY: 위와 짝이다
        unsafe { self.lock.Leave() };
        out
    }

    pub fn texture(self: &Rc<Self>, width: u32, height: u32, format: DXGI_FORMAT, bind: D3D11_BIND_FLAG) -> Result<ID3D11Texture2D> {
        self.make(width, height, format, bind, D3D11_USAGE_DEFAULT, 0)
    }

    fn make(&self, width: u32, height: u32, format: DXGI_FORMAT, bind: D3D11_BIND_FLAG, usage: D3D11_USAGE, cpu: u32) -> Result<ID3D11Texture2D> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage,
            BindFlags: bind.0 as u32,
            CPUAccessFlags: cpu,
            MiscFlags: 0,
        };
        let mut out = None;
        // SAFETY: 지역 변수에 받는다
        unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut out)) }.map_err(failed("GPU 그림을 만들지 못했다"))?;
        Ok(out.expect("성공하면 채워진다"))
    }

    pub fn staging(&self, width: u32, height: u32, format: DXGI_FORMAT) -> Result<ID3D11Texture2D> {
        self.make(width, height, format, D3D11_BIND_FLAG(0), D3D11_USAGE_STAGING, D3D11_CPU_ACCESS_READ.0 as u32)
    }

    /// CPU 에서 읽게 만든 그림을 연다. `f` 는 첫 바이트와 한 줄의 바이트 수를 받는다
    pub fn read<T>(&self, staging: &ID3D11Texture2D, f: impl FnOnce(*const u8, usize) -> T) -> Result<T> {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: STAGING 으로 만든 그림이고, 다 읽은 뒤 닫는다. `f` 는 그 사이에만 주소를 쓴다
        unsafe {
            self.context.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).map_err(failed("GPU 그림을 읽지 못했다"))?;
            let out = f(mapped.pData.cast(), mapped.RowPitch as usize);
            self.context.Unmap(staging, 0);
            Ok(out)
        }
    }

    /// 장치가 떨어져 나갔으면(드라이버 업데이트 · GPU 멈춤) 그 까닭
    pub fn lost(&self) -> Option<windows::core::Error> {
        // SAFETY: 읽기만 한다
        unsafe { self.device.GetDeviceRemovedReason() }.err()
    }
}

/// CPU 가 흉내 내는 GPU 다. 모니터가 달린 것(Basic Render Driver)에는 소프트웨어라는 표시가 없어 번호로 안다
fn imitates(desc: &DXGI_ADAPTER_DESC1) -> bool {
    desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 || (desc.VendorId, desc.DeviceId) == (0x1414, 0x8c)
}

pub fn is_software(adapter: &IDXGIAdapter1) -> bool {
    // SAFETY: 읽기만 한다
    unsafe { adapter.GetDesc1() }.is_ok_and(|d| imitates(&d))
}

/// 이 컴퓨터의 GPU 들. CPU 가 흉내 내는 것은 모니터가 달린 때만 있다
pub fn adapters() -> Vec<IDXGIAdapter1> {
    // SAFETY: 목록을 읽기만 한다
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory4>() }) else { return Vec::new() };
    (0..)
        // SAFETY: 끝을 넘으면 오류를 주고, 거기서 멈춘다
        .map_while(|n| unsafe { factory.EnumAdapters1(n) }.ok())
        // SAFETY: 읽기만 한다
        .filter(|a| unsafe { a.GetDesc1() }.is_ok_and(|d| d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0))
        .collect()
}

/// GPU 를 가리키는 번호 (다시 켜면 바뀐다)
pub fn luid(adapter: &IDXGIAdapter1) -> Option<LUID> {
    // SAFETY: 읽기만 한다
    unsafe { adapter.GetDesc1() }.ok().map(|d| d.AdapterLuid)
}

/// GPU 에 있는 BGRA 그림 한 장. 하드웨어 인코더는 이것을 내려받지 않고 쓴다
pub struct Texture {
    pub gpu: Rc<Gpu>,
    pub texture: ID3D11Texture2D,
    pub width: u32,
    pub height: u32,
    staging: RefCell<Option<ID3D11Texture2D>>,
}

impl std::fmt::Debug for Texture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Texture({}×{} {})", self.width, self.height, self.gpu.name)
    }
}

impl Texture {
    pub fn new(gpu: &Rc<Gpu>, width: u32, height: u32) -> Result<Self> {
        let texture = gpu.texture(width, height, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET)?;
        Ok(Self { gpu: gpu.clone(), texture, width, height, staging: RefCell::new(None) })
    }

    /// CPU 그림으로 채운다
    pub fn write(&self, p: &Picture<'_>) {
        let rows = self.height.min(p.height) as usize;
        assert!(p.width >= self.width && p.stride >= self.width as usize * 4 && p.data.len() >= p.stride * rows, "그림이 모자라다");
        let area = D3D11_BOX { left: 0, top: 0, front: 0, right: self.width, bottom: rows as u32, back: 1 };
        // SAFETY: 읽을 만큼의 바이트가 있는 것을 위에서 확인했다
        unsafe { self.gpu.context.UpdateSubresource(&self.texture, 0, Some(&area), p.data.as_ptr().cast(), p.stride as u32, 0) };
    }

    /// 같은 크기 · 형식의 그림을 옮겨 담는다
    pub fn copy_from(&self, source: &ID3D11Texture2D) {
        let area = D3D11_BOX { left: 0, top: 0, front: 0, right: self.width, bottom: self.height, back: 1 };
        // SAFETY: 같은 장치의 그림들이다. 범위를 넘으면 D3D 가 아무것도 하지 않는다
        unsafe { self.gpu.context.CopySubresourceRegion(&self.texture, 0, 0, 0, 0, source, 0, Some(&area)) };
    }
}

impl Surface for Texture {
    fn any(&self) -> &dyn std::any::Any {
        self
    }

    fn read(&self, out: &mut Vec<u8>) -> Result<usize> {
        let mut staging = self.staging.borrow_mut();
        if staging.is_none() {
            *staging = Some(self.gpu.staging(self.width, self.height, DXGI_FORMAT_B8G8R8A8_UNORM)?);
        }
        let staging = staging.as_ref().expect("바로 위에서 만들었다");
        // SAFETY: 크기와 형식이 같은 그림들이다
        unsafe { self.gpu.context.CopyResource(staging, &self.texture) };
        let row = self.width as usize * 4;
        out.resize(row * self.height as usize, 0);
        self.gpu.read(staging, |src, pitch| {
            for (y, line) in out.chunks_exact_mut(row).enumerate() {
                // SAFETY: 열린 그림의 `y` 번째 줄에는 `pitch` 바이트가 있고 `row` 는 그보다 크지 않다
                line.copy_from_slice(unsafe { std::slice::from_raw_parts(src.add(y * pitch), row) });
            }
        })?;
        Ok(row)
    }
}

const SHADERS: &str = r#"
Texture2D<float4> src : register(t0);
cbuffer Turn : register(b0) {
    uint turn;     // 시계 방향 90도의 배수
    float gain;    // HDR(scRGB) 이면 SDR 흰색을 1 로 만드는 배수, 아니면 0
    uint2 size;    // src 의 크기
};

float4 vs(uint id : SV_VertexID) : SV_Position {
    float2 p = float2((id << 1) & 2, id & 2);
    return float4(p * float2(2, -2) + float2(-1, 1), 0, 1);
}

// 화면을 그대로 옮긴다. 돌아간 모니터는 바로 세우고, HDR 은 SDR 로 바꾼다
float4 plain(float4 at : SV_Position) : SV_Target {
    uint2 p = uint2(at.xy);
    if (turn == 1) p = uint2(p.y, size.y - 1 - p.x);
    else if (turn == 2) p = size - 1 - p;
    else if (turn == 3) p = uint2(size.x - 1 - p.y, p.x);
    float3 c = src.Load(int3(p, 0)).rgb;
    if (gain > 0) {
        c = max(c * gain, 0);
        // SDR 흰색까지는 그대로 두고, 더 밝은 곳은 색조를 지킨 채 가장 밝은 값으로 낮춘다
        c /= max(1, max(c.r, max(c.g, c.b)));
        c = c <= 0.0031308 ? c * 12.92 : 1.055 * pow(c, 1 / 2.4) - 0.055;
    }
    return float4(c, 1);
}

// BT.709 좁은 범위 (thuminal-screen-core 의 convert.rs 와 같다)
float luma(float4 at : SV_Position) : SV_Target {
    float3 c = src.Load(int3(at.xy, 0)).rgb;
    return 16 / 255.0 + dot(c, float3(0.2126, 0.7152, 0.0722)) * 219 / 255.0;
}

float2 chroma(float4 at : SV_Position) : SV_Target {
    int2 p = int2(at.xy) * 2;
    float3 c = (src.Load(int3(p, 0)).rgb + src.Load(int3(p + int2(1, 0), 0)).rgb + src.Load(int3(p + int2(0, 1), 0)).rgb + src.Load(int3(p + int2(1, 1), 0)).rgb) / 4;
    float y = dot(c, float3(0.2126, 0.7152, 0.0722));
    return 128 / 255.0 + float2((c.b - y) / 1.8556, (c.r - y) / 1.5748) * 224 / 255.0;
}
"#;

fn compile(entry: PCSTR, target: PCSTR) -> Result<ID3DBlob> {
    let (mut code, mut errors) = (None, None);
    // SAFETY: 글의 주소와 길이를 함께 주고, 결과는 지역 변수에 받는다
    let done = unsafe { D3DCompile(SHADERS.as_ptr().cast(), SHADERS.len(), PCSTR::null(), None, None::<&ID3DInclude>, entry, target, 0, 0, &mut code, Some(&mut errors)) };
    done.map_err(|e| {
        let why = errors.map(|b| String::from_utf8_lossy(bytes(&b)).into_owned()).unwrap_or_default();
        ScreenError::Other(format!("셰이더를 만들지 못했다: {e} {why}"))
    })?;
    Ok(code.expect("성공하면 채워진다"))
}

fn bytes(blob: &ID3DBlob) -> &[u8] {
    // SAFETY: 주소와 길이는 그 개체의 것이고, 돌려준 조각은 개체보다 오래 살지 못한다
    unsafe { std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize()) }
}

/// `src` 에서 읽어 그리는 셰이더들
pub struct Painter {
    gpu: Rc<Gpu>,
    vertex: ID3D11VertexShader,
    plain: ID3D11PixelShader,
    luma: ID3D11PixelShader,
    chroma: ID3D11PixelShader,
    settings: ID3D11Buffer,
}

impl Painter {
    pub fn new(gpu: &Rc<Gpu>) -> Result<Self> {
        let f = failed("셰이더를 올리지 못했다");
        let pixel = |entry| -> Result<ID3D11PixelShader> {
            let mut out = None;
            // SAFETY: 막 컴파일한 코드를 준다
            unsafe { gpu.device.CreatePixelShader(bytes(&compile(entry, s!("ps_5_0"))?), None::<&ID3D11ClassLinkage>, Some(&mut out)) }.map_err(&f)?;
            Ok(out.expect("성공하면 채워진다"))
        };
        let mut vertex = None;
        // SAFETY: 위와 같다
        unsafe { gpu.device.CreateVertexShader(bytes(&compile(s!("vs"), s!("vs_5_0"))?), None::<&ID3D11ClassLinkage>, Some(&mut vertex)) }.map_err(&f)?;
        let desc = D3D11_BUFFER_DESC { ByteWidth: 16, Usage: D3D11_USAGE_DEFAULT, BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32, ..Default::default() };
        let mut settings = None;
        // SAFETY: 지역 변수에 받는다
        unsafe { gpu.device.CreateBuffer(&desc, None, Some(&mut settings)) }.map_err(&f)?;
        Ok(Self {
            gpu: gpu.clone(),
            vertex: vertex.expect("성공하면 채워진다"),
            plain: pixel(s!("plain"))?,
            luma: pixel(s!("luma"))?,
            chroma: pixel(s!("chroma"))?,
            settings: settings.expect("성공하면 채워진다"),
        })
    }

    /// 잡은 화면을 바로 세운 SDR BGRA 로 옮긴다. `turn` 은 시계 방향 90도의 배수, `gain` 은 HDR 일 때만 0 보다 크다
    pub fn plain(&self, source: &ID3D11Texture2D, target: &Texture, turn: u32, gain: f32) -> Result<()> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: 읽기만 한다
        unsafe { source.GetDesc(&mut desc) };
        let settings = [turn, gain.to_bits(), desc.Width, desc.Height];
        let view = self.target(&target.texture, None)?;
        self.draw(source, &[(&self.plain, view, target.width, target.height)], &settings)
    }

    /// BGRA 를 NV12 로 바꾼다. `target` 은 RENDER_TARGET 으로 만든 NV12 그림이고 가로 · 세로가 짝수다
    pub fn nv12(&self, source: &ID3D11Texture2D, target: &ID3D11Texture2D, width: u32, height: u32) -> Result<()> {
        let y = self.target(target, Some(DXGI_FORMAT_R8_UNORM))?;
        let uv = self.target(target, Some(DXGI_FORMAT_R8G8_UNORM))?;
        self.draw(source, &[(&self.luma, y, width, height), (&self.chroma, uv, width / 2, height / 2)], &[0; 4])
    }

    /// 이 GPU 가 NV12 에 바로 그릴 수 있다
    pub fn can_nv12(&self) -> bool {
        // SAFETY: 읽기만 한다
        unsafe { self.gpu.device.CheckFormatSupport(DXGI_FORMAT_NV12) }.is_ok_and(|s| s & D3D11_FORMAT_SUPPORT_RENDER_TARGET.0 as u32 != 0)
    }

    fn target(&self, texture: &ID3D11Texture2D, plane: Option<DXGI_FORMAT>) -> Result<ID3D11RenderTargetView> {
        let desc = plane.map(|format| D3D11_RENDER_TARGET_VIEW_DESC { Format: format, ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D, ..Default::default() });
        let mut out = None;
        // SAFETY: 설명과 결과 자리는 지역 변수다
        unsafe { self.gpu.device.CreateRenderTargetView(texture, desc.as_ref().map(|d| d as *const _), Some(&mut out)) }.map_err(failed("그릴 곳을 만들지 못했다"))?;
        Ok(out.expect("성공하면 채워진다"))
    }

    fn draw(&self, source: &ID3D11Texture2D, passes: &[(&ID3D11PixelShader, ID3D11RenderTargetView, u32, u32)], settings: &[u32; 4]) -> Result<()> {
        let mut view = None;
        // SAFETY: 지역 변수에 받는다
        unsafe { self.gpu.device.CreateShaderResourceView(source, None, Some(&mut view)) }.map_err(failed("그림을 셰이더에 넣지 못했다"))?;
        let c = &self.gpu.context;
        // SAFETY: 넣는 것은 모두 이 장치의 살아 있는 개체다. `settings` 는 버퍼와 같은 16바이트다. 다 그린 뒤 그림을 빼서 다음에 그릴 곳으로 쓸 수 있게 한다
        self.gpu.alone(|| unsafe {
            c.UpdateSubresource(&self.settings, 0, None, settings.as_ptr().cast(), 0, 0);
            c.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            c.IASetInputLayout(None::<&ID3D11InputLayout>);
            c.VSSetShader(&self.vertex, None);
            c.PSSetConstantBuffers(0, Some(&[Some(self.settings.clone())]));
            c.PSSetShaderResources(0, Some(&[view]));
            for (shader, target, width, height) in passes {
                c.OMSetRenderTargets(Some(&[Some(target.clone())]), None::<&ID3D11DepthStencilView>);
                c.RSSetViewports(Some(&[D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: *width as f32, Height: *height as f32, MinDepth: 0.0, MaxDepth: 1.0 }]));
                c.PSSetShader(*shader, None);
                c.Draw(3, 0);
            }
            c.OMSetRenderTargets(None, None::<&ID3D11DepthStencilView>);
            c.PSSetShaderResources(0, Some(&[None]));
        });
        Ok(())
    }
}
