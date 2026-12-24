//! DXGI Desktop Duplication. Windows 가 합성한 화면을 GPU 그림으로 받는다. 화면이 바뀐 때만 온다.

use std::rc::Rc;
use std::time::Duration;

use thuminal_screen_core::{Picture, Result, ScreenError};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_MODE_ROTATION_ROTATE90, DXGI_MODE_ROTATION_ROTATE180, DXGI_MODE_ROTATION_ROTATE270};
use windows::Win32::Graphics::Dxgi::{DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, IDXGIOutput1, IDXGIOutput5, IDXGIOutputDuplication, IDXGIResource};
use windows::core::Interface;

use super::{Grab, Output};
use crate::display::Display;
use crate::gpu::{Gpu, Painter, Texture};
use crate::system::failed;

pub struct Dxgi {
    painter: Painter,
    duplication: IDXGIOutputDuplication,
    /// 받아 둔 장이 있다. 다음 것을 받기 전에 돌려준다
    held: bool,
    turn: u32,
    gain: f32,
    picture: Texture,
    /// 화면이 멈춰 있으면 첫 장은 바뀐 때가 없이 온다
    first: bool,
}

impl Dxgi {
    pub fn new(display: &Display, output: &Output) -> Result<Self> {
        let f = failed("Desktop Duplication 을 열지 못했다");
        let gpu: Rc<Gpu> = Gpu::new(Some(&output.adapter))?;
        let gain = output.light.gain();
        // SAFETY: 이 출력이 달린 GPU 로 만든 장치다. HDR 을 받으려면 부동소수점을 받는다고 알려야 한다 (Windows 10 1703 부터)
        let duplication = unsafe {
            match output.output.cast::<IDXGIOutput5>() {
                Ok(o) if gain > 0.0 => o.DuplicateOutput1(&gpu.device, 0, &[DXGI_FORMAT_R16G16B16A16_FLOAT]),
                Ok(o) => o.DuplicateOutput1(&gpu.device, 0, &[DXGI_FORMAT_B8G8R8A8_UNORM]).or_else(|_| o.DuplicateOutput(&gpu.device)),
                Err(_) => output.output.cast::<IDXGIOutput1>().and_then(|o| o.DuplicateOutput(&gpu.device)),
            }
        }
        .map_err(&f)?;
        // SAFETY: 읽기만 한다
        let turn = match unsafe { duplication.GetDesc() }.Rotation {
            DXGI_MODE_ROTATION_ROTATE90 => 1,
            DXGI_MODE_ROTATION_ROTATE180 => 2,
            DXGI_MODE_ROTATION_ROTATE270 => 3,
            _ => 0,
        };
        let picture = Texture::new(&gpu, display.monitor.width, display.monitor.height)?;
        Ok(Self { painter: Painter::new(&gpu)?, duplication, held: false, turn, gain, picture, first: true })
    }

    fn give_back(&mut self) {
        if std::mem::take(&mut self.held) {
            // SAFETY: 받아 둔 장 하나를 돌려준다
            let _ = unsafe { self.duplication.ReleaseFrame() };
        }
    }
}

impl Grab for Dxgi {
    fn poll(&mut self, timeout: Duration) -> Result<bool> {
        self.give_back();
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource: Option<IDXGIResource> = None;
        // SAFETY: 지역 변수에 받는다. 앞의 장은 위에서 돌려주었다
        match unsafe { self.duplication.AcquireNextFrame(timeout.as_millis() as u32, &mut info, &mut resource) } {
            Ok(()) => self.held = true,
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(false),
            // 해상도가 바뀌었거나 보안 데스크톱으로 넘어갔다 (ACCESS_LOST)
            Err(e) => return Err(failed("화면이 끊겼다")(e)),
        }
        // 포인터만 움직였다
        if info.LastPresentTime == 0 && !self.first {
            return Ok(false);
        }
        let source: ID3D11Texture2D = resource.ok_or_else(|| ScreenError::Other("빈 화면이 왔다".into()))?.cast().map_err(failed("화면을 읽지 못했다"))?;
        self.first = false;
        if self.turn != 0 || self.gain > 0.0 {
            self.painter.plain(&source, &self.picture, self.turn, self.gain)?;
        } else {
            self.picture.copy_from(&source);
        }
        // 옮기는 명령을 GPU 에 보낸 뒤에 돌려준다. 돌려준 그림에는 Windows 가 다음 화면을 그린다
        // SAFETY: 쌓인 명령을 보내기만 한다
        unsafe { self.picture.gpu.context.Flush() };
        self.give_back();
        Ok(true)
    }

    fn picture(&self) -> Option<Picture<'_>> {
        Some(Picture::on_gpu(self.picture.width, self.picture.height, &self.picture))
    }
}

impl Drop for Dxgi {
    fn drop(&mut self) {
        self.give_back();
    }
}
