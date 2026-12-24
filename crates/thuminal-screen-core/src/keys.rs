//! 물리 키 번호. 글자가 아니라 자판의 자리를 보내고, 받는 쪽 입력기가 글자를 만든다.
//!
//! 와이어의 번호는 USB HID 사용 표(Usage Page 0x07)다. OS 마다 다른 번호는 여기 표 하나로 바꾼다.

/// 자판의 키 하나
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    /// W3C UI Events `code` 이름 (창 라이브러리가 주는 이름)
    pub code: &'static str,
    pub hid: u16,
    /// Linux 입력 이벤트 번호 (`linux/input-event-codes.h`). X11 키 번호는 여기에 8 을 더한 것이다
    pub evdev: u16,
}

macro_rules! keys {
    ($($code:literal $hid:literal $evdev:literal)*) => {
        pub const KEYS: &[Key] = &[$(Key { code: $code, hid: $hid, evdev: $evdev }),*];
    };
}

keys! {
    "KeyA" 0x04 30   "KeyB" 0x05 48   "KeyC" 0x06 46   "KeyD" 0x07 32   "KeyE" 0x08 18   "KeyF" 0x09 33
    "KeyG" 0x0a 34   "KeyH" 0x0b 35   "KeyI" 0x0c 23   "KeyJ" 0x0d 36   "KeyK" 0x0e 37   "KeyL" 0x0f 38
    "KeyM" 0x10 50   "KeyN" 0x11 49   "KeyO" 0x12 24   "KeyP" 0x13 25   "KeyQ" 0x14 16   "KeyR" 0x15 19
    "KeyS" 0x16 31   "KeyT" 0x17 20   "KeyU" 0x18 22   "KeyV" 0x19 47   "KeyW" 0x1a 17   "KeyX" 0x1b 45
    "KeyY" 0x1c 21   "KeyZ" 0x1d 44
    "Digit1" 0x1e 2  "Digit2" 0x1f 3  "Digit3" 0x20 4  "Digit4" 0x21 5  "Digit5" 0x22 6
    "Digit6" 0x23 7  "Digit7" 0x24 8  "Digit8" 0x25 9  "Digit9" 0x26 10 "Digit0" 0x27 11
    "Enter" 0x28 28  "Escape" 0x29 1  "Backspace" 0x2a 14 "Tab" 0x2b 15 "Space" 0x2c 57
    "Minus" 0x2d 12  "Equal" 0x2e 13  "BracketLeft" 0x2f 26 "BracketRight" 0x30 27 "Backslash" 0x31 43
    "Semicolon" 0x33 39 "Quote" 0x34 40 "Backquote" 0x35 41 "Comma" 0x36 51 "Period" 0x37 52 "Slash" 0x38 53
    "CapsLock" 0x39 58
    "F1" 0x3a 59     "F2" 0x3b 60     "F3" 0x3c 61     "F4" 0x3d 62     "F5" 0x3e 63     "F6" 0x3f 64
    "F7" 0x40 65     "F8" 0x41 66     "F9" 0x42 67     "F10" 0x43 68    "F11" 0x44 87    "F12" 0x45 88
    "PrintScreen" 0x46 99 "ScrollLock" 0x47 70 "Pause" 0x48 119
    "Insert" 0x49 110 "Home" 0x4a 102 "PageUp" 0x4b 104 "Delete" 0x4c 111 "End" 0x4d 107 "PageDown" 0x4e 109
    "ArrowRight" 0x4f 106 "ArrowLeft" 0x50 105 "ArrowDown" 0x51 108 "ArrowUp" 0x52 103
    "NumLock" 0x53 69 "NumpadDivide" 0x54 98 "NumpadMultiply" 0x55 55 "NumpadSubtract" 0x56 74 "NumpadAdd" 0x57 78
    "NumpadEnter" 0x58 96 "Numpad1" 0x59 79 "Numpad2" 0x5a 80 "Numpad3" 0x5b 81 "Numpad4" 0x5c 75 "Numpad5" 0x5d 76
    "Numpad6" 0x5e 77 "Numpad7" 0x5f 71 "Numpad8" 0x60 72 "Numpad9" 0x61 73 "Numpad0" 0x62 82 "NumpadDecimal" 0x63 83
    "IntlBackslash" 0x64 86 "ContextMenu" 0x65 127 "NumpadEqual" 0x67 117
    "F13" 0x68 183   "F14" 0x69 184   "F15" 0x6a 185   "F16" 0x6b 186   "F17" 0x6c 187   "F18" 0x6d 188
    "F19" 0x6e 189   "F20" 0x6f 190   "F21" 0x70 191   "F22" 0x71 192   "F23" 0x72 193   "F24" 0x73 194
    "AudioVolumeMute" 0x7f 113 "AudioVolumeUp" 0x80 115 "AudioVolumeDown" 0x81 114
    "NumpadComma" 0x85 121 "IntlRo" 0x87 89 "KanaMode" 0x88 93 "IntlYen" 0x89 124 "Convert" 0x8a 92 "NonConvert" 0x8b 94
    "Lang1" 0x90 122 "Lang2" 0x91 123
    "ControlLeft" 0xe0 29 "ShiftLeft" 0xe1 42 "AltLeft" 0xe2 56 "SuperLeft" 0xe3 125
    "ControlRight" 0xe4 97 "ShiftRight" 0xe5 54 "AltRight" 0xe6 100 "SuperRight" 0xe7 126
}

/// 한/영 키 (HID LANG1)
pub const HANGUL: u16 = 0x90;
/// 한자 키 (HID LANG2)
pub const HANJA: u16 = 0x91;

pub fn by_code(code: &str) -> Option<&'static Key> {
    // 표준 이름은 Meta, winit 은 Super 라 부른다
    let code = match code {
        "MetaLeft" => "SuperLeft",
        "MetaRight" => "SuperRight",
        c => c,
    };
    KEYS.iter().find(|k| k.code == code)
}

pub fn by_hid(hid: u16) -> Option<&'static Key> {
    KEYS.iter().find(|k| k.hid == hid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_has_no_duplicates() {
        for (i, a) in KEYS.iter().enumerate() {
            for b in &KEYS[i + 1..] {
                assert!(a.code != b.code && a.hid != b.hid && a.evdev != b.evdev, "{a:?} {b:?}");
            }
        }
        assert_eq!(by_code("MetaLeft").unwrap().hid, 0xe3);
        assert_eq!(by_hid(HANGUL).unwrap().evdev, 122);
    }
}
