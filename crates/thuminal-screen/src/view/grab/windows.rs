use thuminal_screen_windows::KeyGrab;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

/// 저수준 키보드 훅. 붙잡은 키는 보통 키로 창에 들어온다
pub struct Grabber(KeyGrab);

impl Grabber {
    pub fn new() -> Self {
        Self(KeyGrab)
    }

    pub fn grab(&self, window: &Window) -> bool {
        handle(window).is_none_or(|w| self.0.grab(w))
    }

    pub fn release(&self, window: &Window) {
        if let Some(w) = handle(window) {
            self.0.release(w);
        }
    }
}

fn handle(window: &Window) -> Option<isize> {
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(w) => Some(w.hwnd.get()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use thuminal_screen_core::keys::{HANGUL, HANJA, KEYS, by_code};
    use thuminal_screen_core::{InputSink, ScreenSource};
    use thuminal_screen_windows::{Screens, WindowsInput};
    use winit::application::ApplicationHandler;
    use winit::event::{ElementState, WindowEvent};
    use winit::event_loop::{ActiveEventLoop, DeviceEvents, EventLoop};
    use winit::platform::pump_events::EventLoopExtPumpEvents;
    use winit::platform::windows::EventLoopBuilderExtWindows;
    use winit::window::{WindowId, WindowLevel};

    use super::*;
    use crate::view::keys::hid;

    #[derive(Default)]
    struct App {
        window: Option<Window>,
        focused: bool,
        closed: bool,
        keys: Vec<(u16, bool)>,
        unknown: Vec<String>,
    }

    impl ApplicationHandler for App {
        fn resumed(&mut self, events: &ActiveEventLoop) {
            // 맨 위에 둔다. 가려져 있으면 아래에서 누르는 것이 남의 창에 간다 (CI 는 제 콘솔이 눌리면 통째로 멈춘다)
            let w = events.create_window(Window::default_attributes().with_title("thuminal 키 시험").with_window_level(WindowLevel::AlwaysOnTop)).unwrap();
            w.focus_window();
            self.window = Some(w);
        }

        fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
            match event {
                WindowEvent::Focused(on) => self.focused = on,
                WindowEvent::CloseRequested => self.closed = true,
                WindowEvent::KeyboardInput { event, is_synthetic: false, .. } => match hid(event.physical_key, &event.logical_key) {
                    Some(k) if !event.repeat => self.keys.push((k, event.state == ElementState::Pressed)),
                    Some(_) => {}
                    None => self.unknown.push(format!("{event:?}")),
                },
                _ => {}
            }
        }
    }

    /// 넣은 키(HID)가 훅 · 창 라이브러리 · 우리 표를 지나 같은 번호로 돌아오나. Windows 가 가로채던 단축키까지 본다.
    /// 사람이 쓰는 컴퓨터에서 돌리면 창이 잠깐 뜬다
    #[test]
    fn every_key_comes_back_even_the_ones_windows_takes() {
        let mut events = EventLoop::builder().with_any_thread(true).build().unwrap();
        // 보는 창(`view::run`)과 같게 한다. 켜 두면 훅이 불리지 않는다
        events.listen_device_events(DeviceEvents::Never);
        let mut app = App::default();
        let mut pump = |app: &mut App, ms: u64, done: &dyn Fn(&App) -> bool| {
            let until = Instant::now() + Duration::from_millis(ms);
            while Instant::now() < until && !done(app) {
                events.pump_app_events(Some(Duration::from_millis(5)), app);
            }
        };
        let mut input = WindowsInput::new().unwrap();
        pump(&mut app, 500, &|a| a.focused);
        if !app.focused {
            // 다른 프로그램의 창을 앞지르지 못했으면 눌러서 포커스를 받는다
            let (at, main) = (app.window.as_ref().unwrap().inner_position().unwrap(), Screens::default().monitors().unwrap().into_iter().find(|m| m.primary).unwrap());
            input.move_to(main.id, (at.x + 50 - main.x) as f32 / main.width as f32, (at.y + 50 - main.y) as f32 / main.height as f32).unwrap();
            for down in [true, false] {
                input.button(thuminal_screen_core::MouseButton::Left, down).unwrap();
            }
            pump(&mut app, 2000, &|a| a.focused);
        }
        assert!(app.focused, "창이 포커스를 받지 못했다");

        // 파일을 끌어 올 때 쓰는 포인터 자리(`view::pointer`)도 창 안의 화소와 맞나. 창 밖은 음수다
        let window = app.window.as_ref().unwrap();
        let (at, main) = (window.inner_position().unwrap(), Screens::default().monitors().unwrap().into_iter().find(|m| m.primary).unwrap());
        for (x, y) in [(0, 0), (37, 53), (-3, 11)] {
            input.move_to(main.id, ((at.x + x - main.x) as f32 + 0.5) / main.width as f32, ((at.y + y - main.y) as f32 + 0.5) / main.height as f32).unwrap();
            std::thread::sleep(Duration::from_millis(50));
            assert_eq!(crate::view::pointer::inside(window), Some((f64::from(x), f64::from(y))));
        }
        let grabber = Grabber::new();
        assert!(grabber.grab(app.window.as_ref().unwrap()));
        std::thread::sleep(Duration::from_millis(200));

        let press = |input: &mut WindowsInput, chord: &[u16]| {
            for k in chord {
                input.key(*k, true).unwrap();
            }
            for k in chord.iter().rev() {
                input.key(*k, false).unwrap();
            }
        };
        let code = |c: &str| by_code(c).unwrap().hid;
        let chords: Vec<Vec<u16>> = KEYS
            .iter()
            .map(|k| vec![k.hid])
            .chain([["AltLeft", "Tab"], ["AltLeft", "F4"], ["AltLeft", "Escape"], ["AltLeft", "Space"], ["ControlLeft", "Escape"], ["SuperLeft", "KeyD"], ["SuperLeft", "Tab"], ["SuperRight", "KeyE"]].map(|c| c.map(code).to_vec()))
            .collect();
        let mut wrong = Vec::new();
        for chord in chords {
            assert!(app.focused, "포커스를 잃었다. 남의 창에 키를 넣지 않는다. 지금까지: {wrong:#?}");
            app.keys.clear();
            press(&mut input, &chord);
            let want: Vec<_> = chord.iter().map(|k| (*k, true)).chain(chord.iter().rev().map(|k| (*k, false))).collect();
            // 한/영 · 한자는 누를 때 눌렀다 뗀 것이 함께 온다
            pump(&mut app, 1000, &|a| a.keys.len() >= want.len());
            if app.keys != want {
                wrong.push(format!("넣은 것 {want:x?}, 온 것 {:x?}, 모르는 것 {:?}", app.keys, std::mem::take(&mut app.unknown)));
            }
        }
        // 놓으면 보통 키는 그대로 온다
        grabber.release(app.window.as_ref().unwrap());
        std::thread::sleep(Duration::from_millis(200));
        app.keys.clear();
        press(&mut input, &[code("ShiftLeft"), code("KeyA")]);
        pump(&mut app, 1000, &|a| a.keys.len() >= 4);
        let plain = app.keys.clone();
        assert!(!app.closed, "Alt+F4 가 창을 닫으려 했다");
        assert!(wrong.is_empty(), "{wrong:#?}");
        assert!(app.focused, "키 하나가 포커스를 가져갔다");
        assert_eq!(plain, [(code("ShiftLeft"), true), (code("KeyA"), true), (code("KeyA"), false), (code("ShiftLeft"), false)]);
        assert!(KEYS.iter().any(|k| k.hid == HANGUL) && KEYS.iter().any(|k| k.hid == HANJA));
    }
}
