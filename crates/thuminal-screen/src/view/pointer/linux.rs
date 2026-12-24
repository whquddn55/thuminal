use std::sync::OnceLock;

use winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use winit::window::Window;
use x11_dl::xlib::Xlib;

pub fn inside(window: &Window) -> Option<(f64, f64)> {
    static X: OnceLock<Option<Xlib>> = OnceLock::new();
    let x = X.get_or_init(|| Xlib::open().ok()).as_ref()?;
    // Wayland 에서는 끌어 놓기 자체가 창 라이브러리에 오지 않는다
    let (RawDisplayHandle::Xlib(d), RawWindowHandle::Xlib(w)) = (window.display_handle().ok()?.as_raw(), window.window_handle().ok()?.as_raw()) else { return None };
    let (mut root, mut child, mut rx, mut ry, mut wx, mut wy, mut mask) = (0, 0, 0, 0, 0, 0, 0);
    // SAFETY: 창 라이브러리가 쓰는 X 연결과 살아 있는 창이다
    let same = unsafe { (x.XQueryPointer)(d.display?.as_ptr().cast(), w.window, &mut root, &mut child, &mut rx, &mut ry, &mut wx, &mut wy, &mut mask) };
    (same != 0).then_some((wx.into(), wy.into()))
}
