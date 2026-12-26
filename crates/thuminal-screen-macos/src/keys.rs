//! 키 넣기. HID 번호를 맥의 가상 키 코드로 바꾸고, 진짜 자판이 붙이는 플래그까지 맞춘다.
//!
//! macOS 는 받은 키 이벤트를 있는 그대로 믿는다. 화살표에 숫자판 · Fn 플래그가 없으면 Mission Control 단축키(⌃↑ 등)가 듣지 않고,
//! 누르고 있어도 되풀이를 만들어 주지 않는다. 그래서 둘 다 여기서 한다.

use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType};
use objc2_core_foundation::{CFRetained, CGPoint};
use objc2_core_graphics::{CGEvent, CGEventField, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation, CGEventType};
use thuminal_screen_core::nap::nap;
use thuminal_screen_core::{Result, ScreenError};

use crate::cf::Carry;

/// 가상 키 코드 (`HIToolbox/Events.h` 의 `kVK_*`)
pub const VK_RETURN: u16 = 0x24;
pub const VK_CONTROL: u16 = 0x3b;
pub const VK_SHIFT: u16 = 0x38;
pub const VK_OPTION: u16 = 0x3a;
pub const VK_COMMAND: u16 = 0x37;

/// 단축키를 이루는 이벤트 사이의 틈. 몰아서 넣으면 ⌃Space 로 바뀐 입력 소스가 0.1초 안에 저절로 되돌아간다
/// (틈이 없으면 80번에 7~29번, 10ms 면 1번, 20ms 면 0번)
const APART: Duration = Duration::from_millis(20);
/// 되풀이까지 이만큼 남으면 제때 깨는 기다림으로 바꾼다. 맥의 보통 기다림은 수십 ms 씩 늘어지기도 한다
const NEAR: Duration = Duration::from_millis(100);

/// HID 번호와 가상 키 코드. 맥 자판에 없는 키는 같은 자리의 키로 보낸다 (PrintScreen 은 F13, Insert 는 Help, NumLock 은 Clear)
#[rustfmt::skip]
const KEYS: &[(u16, u16)] = &[
    (0x04, 0x00), (0x05, 0x0b), (0x06, 0x08), (0x07, 0x02), (0x08, 0x0e), (0x09, 0x03), (0x0a, 0x05), (0x0b, 0x04), (0x0c, 0x22),
    (0x0d, 0x26), (0x0e, 0x28), (0x0f, 0x25), (0x10, 0x2e), (0x11, 0x2d), (0x12, 0x1f), (0x13, 0x23), (0x14, 0x0c), (0x15, 0x0f),
    (0x16, 0x01), (0x17, 0x11), (0x18, 0x20), (0x19, 0x09), (0x1a, 0x0d), (0x1b, 0x07), (0x1c, 0x10), (0x1d, 0x06),
    (0x1e, 0x12), (0x1f, 0x13), (0x20, 0x14), (0x21, 0x15), (0x22, 0x17), (0x23, 0x16), (0x24, 0x1a), (0x25, 0x1c), (0x26, 0x19), (0x27, 0x1d),
    (0x28, VK_RETURN), (0x29, 0x35), (0x2a, 0x33), (0x2b, 0x30), (0x2c, 0x31),
    (0x2d, 0x1b), (0x2e, 0x18), (0x2f, 0x21), (0x30, 0x1e), (0x31, 0x2a), (0x33, 0x29), (0x34, 0x27), (0x35, 0x32), (0x36, 0x2b), (0x37, 0x2f), (0x38, 0x2c),
    (0x3a, 0x7a), (0x3b, 0x78), (0x3c, 0x63), (0x3d, 0x76), (0x3e, 0x60), (0x3f, 0x61), (0x40, 0x62), (0x41, 0x64), (0x42, 0x65), (0x43, 0x6d),
    (0x44, 0x67), (0x45, 0x6f), (0x46, 0x69), (0x47, 0x6b), (0x48, 0x71),
    (0x49, 0x72), (0x4a, 0x73), (0x4b, 0x74), (0x4c, 0x75), (0x4d, 0x77), (0x4e, 0x79), (0x4f, 0x7c), (0x50, 0x7b), (0x51, 0x7d), (0x52, 0x7e),
    (0x53, 0x47), (0x54, 0x4b), (0x55, 0x43), (0x56, 0x4e), (0x57, 0x45), (0x58, 0x4c), (0x59, 0x53), (0x5a, 0x54), (0x5b, 0x55), (0x5c, 0x56),
    (0x5d, 0x57), (0x5e, 0x58), (0x5f, 0x59), (0x60, 0x5b), (0x61, 0x5c), (0x62, 0x52), (0x63, 0x41), (0x64, 0x0a), (0x65, 0x6e), (0x67, 0x51),
    (0x68, 0x69), (0x69, 0x6b), (0x6a, 0x71), (0x6b, 0x6a), (0x6c, 0x40), (0x6d, 0x4f), (0x6e, 0x50), (0x6f, 0x5a),
    (0x85, 0x5f), (0x87, 0x5e), (0x88, 0x68), (0x89, 0x5d),
];

pub fn virtual_key(hid: u16) -> Option<u16> {
    KEYS.iter().find(|k| k.0 == hid).map(|k| k.1)
}

/// 소리 키. 보통 키가 아니라 시스템 이벤트로 넣어야 듣는다 (`IOKit/hidsystem/ev_keymap.h` 의 `NX_KEYTYPE_*`)
pub fn media_key(hid: u16) -> Option<isize> {
    match hid {
        0x80 => Some(0),
        0x81 => Some(1),
        0x7f => Some(7),
        _ => None,
    }
}

/// 보조 키: 가상 키 코드, 플래그, 왼쪽 · 오른쪽을 가르는 비트 (`IOKit/hidsystem/IOLLEvent.h` 의 `NX_DEVICE*KEYMASK`). HID 0xe0 부터의 차례다
const MODIFIERS: [(u16, CGEventFlags, u64); 8] = [
    (VK_CONTROL, CGEventFlags::MaskControl, 0x1),
    (VK_SHIFT, CGEventFlags::MaskShift, 0x2),
    (VK_OPTION, CGEventFlags::MaskAlternate, 0x20),
    (VK_COMMAND, CGEventFlags::MaskCommand, 0x8),
    (0x3e, CGEventFlags::MaskControl, 0x2000),
    (0x3c, CGEventFlags::MaskShift, 0x4),
    (0x3d, CGEventFlags::MaskAlternate, 0x40),
    (0x36, CGEventFlags::MaskCommand, 0x10),
];

/// 보조 키면 `MODIFIERS` 의 몇 번째인지
fn modifier(hid: u16) -> Option<usize> {
    (0xe0..=0xe7).contains(&hid).then(|| (hid - 0xe0) as usize)
}

/// 보조 키의 플래그 (왼쪽 · 오른쪽을 가리지 않는다)
pub fn modifier_flag(hid: u16) -> Option<CGEventFlags> {
    modifier(hid).map(|i| MODIFIERS[i].1)
}

/// 눌린 보조 키들(비트)의 플래그
fn held_flags(held: u8) -> CGEventFlags {
    MODIFIERS.iter().enumerate().filter(|(i, _)| held & 1 << i != 0).fold(CGEventFlags::MaskNonCoalesced, |f, (_, m)| f | m.1 | CGEventFlags::from_bits_retain(m.2))
}

/// 진짜 자판이 이 키에 붙이는 플래그
fn key_flags(vk: u16) -> CGEventFlags {
    match vk {
        // 화살표
        0x7b..=0x7e => CGEventFlags::MaskNumericPad | CGEventFlags::MaskSecondaryFn,
        // 숫자판
        0x41 | 0x43 | 0x45 | 0x47 | 0x4b | 0x4c | 0x4e | 0x51..=0x59 | 0x5b | 0x5c | 0x5f => CGEventFlags::MaskNumericPad,
        // Help, Home, PageUp, ⌦, End, PageDown, F1~F20
        0x72..=0x75 | 0x77 | 0x79 => CGEventFlags::MaskSecondaryFn,
        0x7a | 0x78 | 0x63 | 0x76 | 0x60 | 0x61 | 0x62 | 0x64 | 0x65 | 0x6d | 0x67 | 0x6f | 0x69 | 0x6b | 0x71 | 0x6a | 0x40 | 0x4f | 0x50 | 0x5a => CGEventFlags::MaskSecondaryFn,
        _ => CGEventFlags::empty(),
    }
}

/// 이벤트를 만드는 원천. 진짜 자판 · 마우스의 상태에 이어 붙는다
pub fn event_source() -> Result<CFRetained<CGEventSource>> {
    let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState).ok_or_else(|| ScreenError::Unavailable("그 맥에 입력을 넣을 수 없어요".into()))?;
    // 기본값이면 우리가 넣은 직후 0.25초 동안 그 맥 앞에 앉은 사람의 입력이 막힌다
    CGEventSource::set_local_events_suppression_interval(Some(&source), 0.0);
    Ok(source)
}

struct Held {
    source: Carry<CFRetained<CGEventSource>>,
    modifiers: u8,
    /// 되풀이하고 있는 키
    repeat: Option<u16>,
    /// 되풀이할 키가 바뀔 때마다 하나씩 커진다
    turn: u64,
    /// 마지막으로 넣은 때
    last: Instant,
    closed: bool,
}

impl Held {
    /// ⌃ · ⌥ · ⌘ 가 끼면 앞 이벤트와 틈을 둔다. 사람이 띄워 눌러도 길이 막히면 뭉쳐 온다
    fn space_out(&mut self, before: u8) {
        const SHIFTS: u8 = 1 << 1 | 1 << 5;
        if (before | self.modifiers) & !SHIFTS != 0 {
            nap(APART.saturating_sub(self.last.elapsed()));
        }
        self.last = Instant::now();
    }
}

/// 자판 하나
pub struct Keyboard(Arc<(Mutex<Held>, Condvar)>);

impl Keyboard {
    pub fn new() -> Result<Self> {
        let held = Held { source: Carry(event_source()?), modifiers: 0, repeat: None, turn: 0, last: Instant::now(), closed: false };
        let shared = Arc::new((Mutex::new(held), Condvar::new()));
        let mine = shared.clone();
        std::thread::Builder::new().name("key-repeat".into()).spawn(move || repeat(&mine.0, &mine.1)).map_err(ScreenError::other)?;
        Ok(Self(shared))
    }

    fn lock(&self) -> MutexGuard<'_, Held> {
        self.0.0.lock().unwrap()
    }

    /// 지금 눌린 보조 키의 플래그. 마우스 이벤트에도 붙여야 ⌘클릭 · ⌃클릭이 된다
    pub fn flags(&self) -> CGEventFlags {
        held_flags(self.lock().modifiers) | caps_flag()
    }

    pub fn key(&self, hid: u16, down: bool) -> Result<()> {
        let mut held = self.lock();
        let before = held.modifiers;
        if let Some(i) = modifier(hid) {
            held.modifiers = if down { held.modifiers | 1 << i } else { held.modifiers & !(1 << i) };
            held.space_out(before);
            return post(&held.source.0, MODIFIERS[i].0, down, held_flags(held.modifiers) | caps_flag(), Kind::Modifier);
        }
        if let Some(code) = media_key(hid) {
            return media(code, down);
        }
        let Some(vk) = virtual_key(hid) else {
            tracing::debug!(event = "unknown_key", hid);
            return Ok(());
        };
        if down {
            held.repeat = Some(vk);
        } else if held.repeat == Some(vk) {
            held.repeat = None;
        }
        held.turn += 1;
        held.space_out(before);
        self.0.1.notify_all();
        // 잠근 채로 넣어야 뗀 뒤에 되풀이가 하나 더 들어가지 않는다
        post(&held.source.0, vk, down, held_flags(held.modifiers) | caps_flag() | key_flags(vk), Kind::Key)
    }

    /// 글자를 그대로 싣는 키 이벤트. 가상 키는 0(A)이지만 앱은 실린 글자를 받는다
    pub fn text(&self, text: &str) -> Result<()> {
        let mut held = self.lock();
        for c in text.chars() {
            let vk = match c {
                '\n' => VK_RETURN,
                '\t' => 0x30,
                c if c.is_control() => continue,
                _ => 0,
            };
            let units = c.encode_utf16(&mut [0; 2]).to_vec();
            for down in [true, false] {
                let event = CGEvent::new_keyboard_event(Some(&held.source.0), vk, down).ok_or_else(|| ScreenError::Other("키 이벤트를 만들지 못했다".into()))?;
                CGEvent::set_flags(Some(&event), CGEventFlags::MaskNonCoalesced);
                if vk == 0 {
                    // SAFETY: 글자 배열과 그 길이를 넘긴다. 부르는 동안만 읽는다
                    unsafe { CGEvent::keyboard_set_unicode_string(Some(&event), units.len() as _, units.as_ptr()) };
                }
                CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
            }
        }
        held.last = Instant::now();
        Ok(())
    }

    /// 눌러 둔 것과 상관없이 이 조합만 한 번 누른다. 보조 키도 진짜로 눌렀다 뗀 것처럼 넣어야 시스템 단축키가 듣는다
    pub fn chord(&self, flags: CGEventFlags, vk: u16) -> Result<()> {
        let mut held = self.lock();
        let source = &held.source.0;
        let mods: Vec<_> = MODIFIERS[..4].iter().filter(|m| flags.contains(m.1)).collect();
        let mut now = held_flags(held.modifiers) | caps_flag();
        let before = now;
        for m in &mods {
            now |= m.1 | CGEventFlags::from_bits_retain(m.2);
            post(source, m.0, true, now, Kind::Modifier)?;
        }
        nap(APART);
        post(source, vk, true, now | key_flags(vk), Kind::Key)?;
        nap(APART);
        post(source, vk, false, now | key_flags(vk), Kind::Key)?;
        nap(APART);
        for (i, m) in mods.iter().enumerate().rev() {
            let left = mods[..i].iter().fold(before, |f, m| f | m.1 | CGEventFlags::from_bits_retain(m.2));
            post(source, m.0, false, left, Kind::Modifier)?;
        }
        held.last = Instant::now();
        Ok(())
    }
}

impl Drop for Keyboard {
    fn drop(&mut self) {
        self.lock().closed = true;
        self.0.1.notify_all();
    }
}

/// 누르고 있는 키를 이 맥의 설정(시스템 설정 > 키보드)대로 되풀이한다
fn repeat(held: &Mutex<Held>, changed: &Condvar) {
    let mut h = held.lock().unwrap();
    while !h.closed {
        let Some(vk) = h.repeat else {
            h = changed.wait(h).unwrap();
            continue;
        };
        let turn = h.turn;
        // 되풀이를 끄면 아주 큰 값이 온다
        let after = |seconds: f64| Duration::from_secs_f64(seconds.clamp(0.01, 3600.0));
        let mut due = h.last + after(NSEvent::keyRepeatDelay());
        loop {
            // 멀면 떼자마자 깨는 쪽으로, 가까우면 제때 깨는 쪽으로 기다린다
            let left = due.saturating_duration_since(Instant::now());
            if left > NEAR {
                h = changed.wait_timeout_while(h, left - NEAR, |h| h.turn == turn && !h.closed).unwrap().0;
            } else {
                drop(h);
                nap(left);
                h = held.lock().unwrap();
            }
            if h.turn != turn || h.closed {
                break;
            }
            if Instant::now() < due {
                continue;
            }
            let _ = post(&h.source.0, vk, true, held_flags(h.modifiers) | caps_flag() | key_flags(vk), Kind::Repeat);
            // 늦은 만큼 당겨, 화면에 보이는 빠르기를 설정과 같게 한다
            due = (due + after(NSEvent::keyRepeatInterval())).max(Instant::now());
        }
    }
}

/// CapsLock 은 이벤트가 아니라 시스템이 상태를 든다. 켜져 있는데 플래그를 빼면 소문자가 들어간다
fn caps_flag() -> CGEventFlags {
    CGEventSource::flags_state(CGEventSourceStateID::HIDSystemState) & CGEventFlags::MaskAlphaShift
}

enum Kind {
    Key,
    Repeat,
    Modifier,
}

fn post(source: &CGEventSource, vk: u16, down: bool, flags: CGEventFlags, kind: Kind) -> Result<()> {
    let event = CGEvent::new_keyboard_event(Some(source), vk, down).ok_or_else(|| ScreenError::Other("키 이벤트를 만들지 못했다".into()))?;
    let e = Some(&*event);
    match kind {
        Kind::Modifier => CGEvent::set_type(e, CGEventType::FlagsChanged),
        Kind::Repeat => CGEvent::set_integer_value_field(e, CGEventField::KeyboardEventAutorepeat, 1),
        Kind::Key => {}
    }
    CGEvent::set_flags(e, flags);
    CGEvent::post(CGEventTapLocation::HIDEventTap, e);
    Ok(())
}

fn media(code: isize, down: bool) -> Result<()> {
    let state = if down { 0xa } else { 0xb };
    // NX_SUBTYPE_AUX_CONTROL_BUTTONS
    let event = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
        NSEventType::SystemDefined,
        CGPoint::new(0.0, 0.0),
        NSEventModifierFlags(state << 8),
        0.0,
        0,
        None,
        8,
        code << 16 | (state as isize) << 8,
        -1,
    );
    let event = event.and_then(|e| e.CGEvent()).ok_or_else(|| ScreenError::Other("소리 키를 만들지 못했다".into()))?;
    CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
    Ok(())
}

#[cfg(test)]
mod tests {
    use thuminal_screen_core::keys;

    use super::*;

    #[test]
    fn every_key_goes_somewhere() {
        // 맥에 없거나(F21~F24, 일본어 변환 키) 따로 다루는 것(한/영 · 한자 · CapsLock)
        let special = |h: u16| (0x70..=0x73).contains(&h) || [0x39, 0x8a, 0x8b, keys::HANGUL, keys::HANJA].contains(&h);
        for k in keys::KEYS {
            let known = virtual_key(k.hid).is_some() || media_key(k.hid).is_some() || modifier(k.hid).is_some();
            assert_eq!(known, !special(k.hid), "{}", k.code);
        }
        assert_eq!((virtual_key(0x04), virtual_key(0x52), virtual_key(0x2c)), (Some(0), Some(0x7e), Some(0x31)));
    }

    #[test]
    fn flags_look_like_a_real_keyboard() {
        // 왼쪽 ⌘ + 오른쪽 ⇧
        assert_eq!(held_flags(1 << 3 | 1 << 5).bits(), 0x100 | 0x10_0000 | 0x8 | 0x2_0000 | 0x4);
        assert_eq!(held_flags(0).bits(), 0x100);
        assert_eq!(key_flags(0x7e).bits(), 0xa0_0000);
        assert_eq!(key_flags(0x00).bits(), 0);
    }
}
