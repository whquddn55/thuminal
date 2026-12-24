use winit::window::Window;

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
