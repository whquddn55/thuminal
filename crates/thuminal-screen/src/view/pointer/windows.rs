use winit::window::Window;

#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn GetCursorPos(point: *mut Point) -> i32;
}

pub fn inside(window: &Window) -> Option<(f64, f64)> {
    let mut p = Point { x: 0, y: 0 };
    // SAFETY: 값 하나를 채워 줄 뿐이다
    if unsafe { GetCursorPos(&mut p) } == 0 {
        return None;
    }
    let at = window.inner_position().ok()?;
    Some((f64::from(p.x - at.x), f64::from(p.y - at.y)))
}
