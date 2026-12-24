use std::ffi::c_void;

use winit::window::Window;

#[repr(C)]
struct Point {
    x: f64,
    y: f64,
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventCreate(source: *const c_void) -> *const c_void;
    fn CGEventGetLocation(event: *const c_void) -> Point;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(object: *const c_void);
}

pub fn inside(window: &Window) -> Option<(f64, f64)> {
    // SAFETY: 빈 이벤트를 만들어 지금 포인터 자리(주 모니터 왼쪽 위가 0, 포인트)만 읽고 버린다
    let p = unsafe {
        let event = CGEventCreate(std::ptr::null());
        if event.is_null() {
            return None;
        }
        let p = CGEventGetLocation(event);
        CFRelease(event);
        p
    };
    let (at, scale) = (window.inner_position().ok()?, window.scale_factor());
    Some((p.x * scale - f64::from(at.x), p.y * scale - f64::from(at.y)))
}
