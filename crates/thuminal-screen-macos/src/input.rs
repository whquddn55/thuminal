//! 입력 넣기 (CGEvent). 손쉬운 사용 권한이 있어야 듣는다. 없으면 macOS 는 오류 없이 버린다.

use std::time::{Duration, Instant};

use objc2_app_kit::NSEvent;
use objc2_core_foundation::{CFDictionary, CFRetained, CGPoint};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventSource, CGEventTapLocation, CGEventType, CGMouseButton, CGScrollEventUnit,
};
use objc2_io_kit::{IOHIDGetModifierLockState, IOHIDSetModifierLockState, IOObjectRelease, IOServiceClose, IOServiceGetMatchingService, IOServiceMatching, IOServiceOpen, kIOHIDCapsLockState, kIOHIDParamConnectType};
use thuminal_screen_core::{InputSink, MouseButton, Result, ScreenError, keys as hid};

use crate::cf::Carry;
use crate::display::{Display, displays};
use crate::keys::{Keyboard, VK_RETURN, event_source};
use crate::source::{Switcher, switching};
use crate::access;

/// 모니터 자리를 다시 읽는 간격 (해상도 · 배치를 바꾸면 자리가 바뀐다)
const REFRESH: Duration = Duration::from_secs(1);
/// 휠 한 칸에 움직이는 점. 맥 앱은 휠을 화소로 받아 부드럽게 넘긴다
const NOTCH: f32 = 40.0;
/// 이만큼 움직이면 더블 클릭으로 세지 않는다 (pt)
const SAME_PLACE: f64 = 5.0;
const CAPS_LOCK: u16 = 0x39;

struct Click {
    button: MouseButton,
    at: CGPoint,
    when: Instant,
    count: i64,
}

pub struct MacInput {
    source: Carry<CFRetained<CGEventSource>>,
    keyboard: Keyboard,
    switcher: Switcher,
    displays: Vec<Display>,
    read_at: Instant,
    /// 포인터가 있는 자리 (화면 공간의 pt)
    at: CGPoint,
    held: Vec<MouseButton>,
    click: Option<Click>,
    /// 1pt 가 되지 못하고 남은 휠
    wheel: (f32, f32),
    /// 권한이 있었는지와 마지막으로 본 때
    trusted: Option<(bool, Instant)>,
}

impl MacInput {
    /// 권한이 없어도 만든다. 보는 동안 켜면 그때부터 듣는다
    pub fn new() -> Result<Self> {
        let source = event_source()?;
        let at = CGEvent::location(CGEvent::new(Some(&source)).as_deref());
        let _ = access::need_input();
        Ok(Self {
            source: Carry(source),
            keyboard: Keyboard::new()?,
            switcher: Switcher::default(),
            displays: displays()?,
            read_at: Instant::now(),
            at,
            held: Vec::new(),
            click: None,
            wheel: (0.0, 0.0),
            trusted: None,
        })
    }

    /// 권한이 없으면 까닭을 돌려준다. 이벤트마다 묻기에는 느려 가끔만 본다
    fn allowed(&mut self) -> Result<()> {
        let fresh = |(ok, at): &(bool, Instant)| at.elapsed() < Duration::from_secs(if *ok { 5 } else { 1 });
        let (ok, _) = match self.trusted.filter(fresh) {
            Some(t) => t,
            None => *self.trusted.insert((access::trusted(), Instant::now())),
        };
        if ok { Ok(()) } else { access::need_input() }
    }

    fn find(&mut self, monitor: u32) -> Result<&Display> {
        if self.read_at.elapsed() > REFRESH || !self.displays.iter().any(|d| d.monitor.id == monitor) {
            self.read_at = Instant::now();
            self.displays = displays()?;
        }
        self.displays.iter().find(|d| d.monitor.id == monitor).ok_or_else(|| ScreenError::Unavailable("그 모니터를 찾지 못했어요".into()))
    }

    fn mouse(&self, kind: CGEventType, button: MouseButton, delta: (f64, f64)) -> Result<()> {
        let n = number(button);
        // 셋째 단추부터는 모두 Center 로 만들고 번호를 따로 적는다
        let event = CGEvent::new_mouse_event(Some(&self.source.0), kind, self.at, CGMouseButton(n.min(2) as u32)).ok_or_else(|| ScreenError::Other("마우스 이벤트를 만들지 못했다".into()))?;
        let e = Some(&*event);
        CGEvent::set_integer_value_field(e, CGEventField::MouseEventButtonNumber, n);
        // 누른 채 끄는 동안에도 누를 때의 횟수를 붙인다 (더블 클릭한 채 끌면 낱말 단위로 고른다)
        let count = self.click.as_ref().filter(|c| c.button == button && kind != CGEventType::MouseMoved).map_or(0, |c| c.count);
        CGEvent::set_integer_value_field(e, CGEventField::MouseEventClickState, count);
        CGEvent::set_integer_value_field(e, CGEventField::MouseEventDeltaX, delta.0.round() as i64);
        CGEvent::set_integer_value_field(e, CGEventField::MouseEventDeltaY, delta.1.round() as i64);
        CGEvent::set_flags(e, self.keyboard.flags());
        CGEvent::post(CGEventTapLocation::HIDEventTap, e);
        Ok(())
    }

    /// CapsLock. 한/영 전환에 쓰는 맥이면 한/영으로, 아니면 켜고 끈다. 키 이벤트로는 상태가 바뀌지 않는다
    fn caps_lock(&mut self) -> Result<()> {
        if switching().caps_lock {
            return self.switcher.press(&self.keyboard);
        }
        toggle_caps_lock()
    }
}

fn number(button: MouseButton) -> i64 {
    match button {
        MouseButton::Left => 0,
        MouseButton::Right => 1,
        MouseButton::Middle => 2,
        MouseButton::Back => 3,
        MouseButton::Forward => 4,
    }
}

/// 모니터 안 자리(0~1)를 화면 공간의 점으로. 오른쪽 · 아래 끝은 마지막 화소다
fn place(d: &Display, x: f32, y: f32) -> CGPoint {
    let one = 1.0 / d.monitor.scale.max(1.0) as f64;
    let along = |start: f64, size: f64, f: f32| start + (f as f64 * size).clamp(0.0, size - one);
    CGPoint::new(along(d.bounds.origin.x, d.bounds.size.width, x), along(d.bounds.origin.y, d.bounds.size.height, y))
}

/// 움직인 거리. 화면 끝에 닿아 있으면 바깥으로 계속 민 것으로 한다. 그래야 숨은 Dock · 메뉴 막대가 나온다
fn push(d: &Display, from: CGPoint, to: CGPoint) -> (f64, f64) {
    let along = |from: f64, to: f64, start: f64, size: f64| match to - from {
        d if to <= start && d <= 0.0 => d.min(-1.0),
        d if to >= start + size - 1.0 && d >= 0.0 => d.max(1.0),
        d => d,
    };
    (along(from.x, to.x, d.bounds.origin.x, d.bounds.size.width), along(from.y, to.y, d.bounds.origin.y, d.bounds.size.height))
}

impl InputSink for MacInput {
    fn move_to(&mut self, monitor: u32, x: f32, y: f32) -> Result<()> {
        self.allowed()?;
        let from = self.at;
        let d = self.find(monitor)?;
        let to = place(d, x, y);
        let delta = push(d, from, to);
        self.at = to;
        match self.held.last() {
            None => self.mouse(CGEventType::MouseMoved, MouseButton::Left, delta),
            Some(b @ MouseButton::Left) => self.mouse(CGEventType::LeftMouseDragged, *b, delta),
            Some(b @ MouseButton::Right) => self.mouse(CGEventType::RightMouseDragged, *b, delta),
            Some(b) => self.mouse(CGEventType::OtherMouseDragged, *b, delta),
        }
    }

    fn button(&mut self, button: MouseButton, down: bool) -> Result<()> {
        self.allowed()?;
        self.held.retain(|b| *b != button);
        if down {
            self.held.push(button);
            let again = self.click.as_ref().filter(|c| {
                let far = (c.at.x - self.at.x).hypot(c.at.y - self.at.y);
                c.button == button && c.when.elapsed().as_secs_f64() <= NSEvent::doubleClickInterval() && far <= SAME_PLACE
            });
            let count = again.map_or(1, |c| c.count + 1);
            self.click = Some(Click { button, at: self.at, when: Instant::now(), count });
        }
        let kind = match (button, down) {
            (MouseButton::Left, true) => CGEventType::LeftMouseDown,
            (MouseButton::Left, false) => CGEventType::LeftMouseUp,
            (MouseButton::Right, true) => CGEventType::RightMouseDown,
            (MouseButton::Right, false) => CGEventType::RightMouseUp,
            (_, true) => CGEventType::OtherMouseDown,
            (_, false) => CGEventType::OtherMouseUp,
        };
        self.mouse(kind, button, (0.0, 0.0))
    }

    fn wheel(&mut self, dx: f32, dy: f32) -> Result<()> {
        self.allowed()?;
        self.wheel.0 += dx * NOTCH;
        self.wheel.1 += dy * NOTCH;
        let (x, y) = (self.wheel.0.trunc(), self.wheel.1.trunc());
        if x == 0.0 && y == 0.0 {
            return Ok(());
        }
        self.wheel.0 -= x;
        self.wheel.1 -= y;
        // macOS 는 위 · 왼쪽이 양수다
        let event = CGEvent::new_scroll_wheel_event2(Some(&self.source.0), CGScrollEventUnit::Pixel, 2, -y as i32, -x as i32, 0).ok_or_else(|| ScreenError::Other("휠 이벤트를 만들지 못했다".into()))?;
        CGEvent::set_flags(Some(&event), self.keyboard.flags());
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
        Ok(())
    }

    fn text(&mut self, text: &str) -> Result<()> {
        self.allowed()?;
        self.keyboard.text(text)
    }

    fn key(&mut self, key: u16, down: bool) -> Result<()> {
        self.allowed()?;
        match key {
            hid::HANGUL | hid::HANJA | CAPS_LOCK if !down => Ok(()),
            hid::HANGUL => self.switcher.press(&self.keyboard),
            // 맥의 한국어 입력기는 ⌥Return 이 한자 변환이다
            hid::HANJA => self.keyboard.chord(CGEventFlags::MaskAlternate, VK_RETURN),
            CAPS_LOCK => self.caps_lock(),
            _ => self.keyboard.key(key, down),
        }
    }
}

fn toggle_caps_lock() -> Result<()> {
    let failed = |code: i32| ScreenError::Other(format!("CapsLock 을 바꾸지 못했다 ({code})"));
    // SAFETY: 이름이 끝난 글과 받을 자리들을 넘기고, 연 것은 끝에서 닫는다
    unsafe {
        let matching = IOServiceMatching(c"IOHIDSystem".as_ptr()).map(|m| CFRetained::cast_unchecked::<CFDictionary>(m));
        let service = IOServiceGetMatchingService(0, matching);
        if service == 0 {
            return Err(failed(0));
        }
        let mut connect = 0;
        #[expect(deprecated)]
        let opened = IOServiceOpen(service, libc::mach_task_self(), kIOHIDParamConnectType, &mut connect);
        IOObjectRelease(service);
        if opened != 0 {
            return Err(failed(opened));
        }
        let mut on = false;
        let mut done = IOHIDGetModifierLockState(connect, kIOHIDCapsLockState as i32, &mut on);
        if done == 0 {
            done = IOHIDSetModifierLockState(connect, kIOHIDCapsLockState as i32, !on);
        }
        IOServiceClose(connect);
        if done == 0 { Ok(()) } else { Err(failed(done)) }
    }
}
