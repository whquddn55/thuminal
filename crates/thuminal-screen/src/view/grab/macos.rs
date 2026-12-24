use std::cell::RefCell;

use thuminal_screen_macos::hotkeys::Grab;
use winit::window::Window;

/// 창마다가 아니라 앱마다 하나를 잡는다. 포커스는 한 창에만 있다
pub struct Grabber(RefCell<Option<Grab>>);

impl Grabber {
    pub fn new() -> Self {
        Self(RefCell::new(None))
    }

    /// 손쉬운 사용 권한이 없으면 ⌘Q 같은 이 앱의 단축키만 넘어간다. 다시 해도 같으므로 잡은 것으로 친다
    pub fn grab(&self, _: &Window) -> bool {
        let mut held = self.0.borrow_mut();
        if held.is_none() {
            *held = Grab::new();
            tracing::debug!(event = "system_keys_grabbed", whole = held.as_ref().is_some_and(Grab::whole));
        }
        true
    }

    pub fn release(&self, _: &Window) {
        self.0.borrow_mut().take();
    }
}
