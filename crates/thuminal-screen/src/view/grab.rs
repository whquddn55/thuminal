//! 시스템 단축키(Alt+Tab · Super 등)를 창 관리자보다 먼저 받는다.

use winit::window::Window;

#[cfg(target_os = "linux")]
mod os {
    use winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
    use x11_dl::xlib::{CurrentTime, Display, GrabModeAsync, GrabSuccess, True, Xlib};

    use super::Window;

    pub struct Grabber(Option<Xlib>);

    impl Grabber {
        pub fn new() -> Self {
            Self(Xlib::open().ok())
        }

        /// 잡았으면(또는 이 화면에서는 잡을 수 없으면) 참. 다른 프로그램이 잡고 있으면 거짓이니 조금 뒤 다시 한다
        pub fn grab(&self, window: &Window) -> bool {
            let (Some(x), Some((display, id))) = (&self.0, handles(window)) else { return true };
            // SAFETY: 창 라이브러리가 쓰는 X 연결과 살아 있는 창이다. 그 연결로 잡아야 키가 창 라이브러리로 온다
            unsafe { (x.XGrabKeyboard)(display, id, True, GrabModeAsync, GrabModeAsync, CurrentTime) == GrabSuccess }
        }

        pub fn release(&self, window: &Window) {
            if let (Some(x), Some((display, _))) = (&self.0, handles(window)) {
                // SAFETY: 위와 같다
                unsafe {
                    (x.XUngrabKeyboard)(display, CurrentTime);
                    (x.XFlush)(display);
                }
            }
        }
    }

    /// X11 창이 아니면(Wayland) `None`
    fn handles(window: &Window) -> Option<(*mut Display, u64)> {
        match (window.display_handle().ok()?.as_raw(), window.window_handle().ok()?.as_raw()) {
            (RawDisplayHandle::Xlib(d), RawWindowHandle::Xlib(w)) => Some((d.display?.as_ptr().cast(), w.window)),
            _ => None,
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod os {
    use super::Window;

    /// 이 OS 의 시스템 단축키는 아직 잡지 않는다
    pub struct Grabber;

    impl Grabber {
        pub fn new() -> Self {
            Self
        }

        pub fn grab(&self, _: &Window) -> bool {
            true
        }

        pub fn release(&self, _: &Window) {}
    }
}

pub use os::Grabber;
