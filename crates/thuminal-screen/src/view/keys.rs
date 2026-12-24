//! 누른 키를 상대에게 보낼 번호로 바꾼다. 글자가 아니라 자판의 자리를 보낸다 ([`thuminal_screen_core::keys`]).

use thuminal_screen_core::keys::{HANGUL, HANJA, by_code};
use winit::keyboard::{Key, NamedKey, NativeKey, NativeKeyCode, PhysicalKey};

pub const CTRL: u16 = 0xe0;
pub const SHIFT: u16 = 0xe1;
pub const ALT: u16 = 0xe2;
const SUPER: u16 = 0xe3;
/// 오른쪽 보조 키는 왼쪽 번호에 이만큼 더한 것이다
const RIGHT: u16 = 4;

/// 창 라이브러리가 이름을 모르는 X 키 기호 (`X11/keysymdef.h`)
const XK_HANGUL: u32 = 0xff31;
const XK_HANJA: u32 = 0xff34;
/// 맥에 꽂은 한국어 PC 자판의 한/영 · 한자 키가 내는 가상 키 코드 (`kVK_JIS_Kana`, `kVK_JIS_Eisu`)
const VK_KANA: u16 = 0x68;
const VK_EISU: u16 = 0x66;
/// 창 라이브러리는 자판 배열이 한국어일 때만 이 가상 키를 한/영 · 한자로 안다 (`winuser.h`)
const VK_HANGUL: u16 = 0x15;
const VK_HANJA: u16 = 0x19;

/// 한/영 전환은 자리가 아니라 뜻을 보낸다: 오른쪽 Alt 를 한/영으로 쓰는 배열이어도 상대는 한/영 키를 받는다
pub fn hid(physical: PhysicalKey, logical: &Key) -> Option<u16> {
    match logical {
        Key::Named(NamedKey::HangulMode) | Key::Unidentified(NativeKey::Xkb(XK_HANGUL) | NativeKey::Windows(VK_HANGUL)) => return Some(HANGUL),
        Key::Named(NamedKey::HanjaMode) | Key::Unidentified(NativeKey::Xkb(XK_HANJA) | NativeKey::Windows(VK_HANJA)) => return Some(HANJA),
        _ => {}
    }
    let code = match physical {
        PhysicalKey::Code(code) => code,
        PhysicalKey::Unidentified(NativeKeyCode::MacOS(VK_KANA)) => return Some(HANGUL),
        PhysicalKey::Unidentified(NativeKeyCode::MacOS(VK_EISU)) => return Some(HANJA),
        PhysicalKey::Unidentified(_) => return None,
    };
    by_code(&format!("{code:?}")).map(|k| k.hid)
}

/// 맥과 다른 OS 사이에서는 복사 · 붙여넣기 손가락이 그대로 통하게 ⌘ 와 Ctrl 을 맞바꾼다
pub fn swapped(hid: u16) -> u16 {
    match hid {
        CTRL => SUPER,
        SUPER => CTRL,
        h if h == CTRL + RIGHT => SUPER + RIGHT,
        h if h == SUPER + RIGHT => CTRL + RIGHT,
        h => h,
    }
}

/// 한쪽만 맥이면 맞바꾼 채로 시작한다
pub fn swap_by_default(other: &str) -> bool {
    (std::env::consts::OS == "macos") != (other == "macos")
}

/// 보조 키인가
pub fn is_modifier(hid: u16) -> bool {
    (CTRL..=SUPER + RIGHT).contains(&hid)
}

/// 홀로 눌렀다 떼면 Windows · Linux 의 시작 메뉴나 메뉴 막대가 열리는 키
pub fn opens_menu(hid: u16) -> bool {
    [ALT, SUPER, ALT + RIGHT, SUPER + RIGHT].contains(&hid)
}

/// 이 창의 단축키(Ctrl+Alt+Shift+F)에 쓰는 보조 키 셋이 다 눌렸나
pub fn own_modifiers(mut down: impl FnMut(u16) -> bool) -> bool {
    [CTRL, SHIFT, ALT].into_iter().all(|m| down(m) || down(m + RIGHT))
}

#[cfg(test)]
mod tests {
    use winit::keyboard::{KeyCode, NativeKeyCode};

    use super::*;

    #[test]
    fn keys_go_by_place_and_hangul_by_meaning() {
        let plain = Key::Character("ㅁ".into());
        assert_eq!(hid(PhysicalKey::Code(KeyCode::KeyA), &plain), Some(0x04));
        assert_eq!(hid(PhysicalKey::Code(KeyCode::SuperLeft), &Key::Named(NamedKey::Super)), Some(0xe3));
        assert_eq!(hid(PhysicalKey::Code(KeyCode::AltRight), &Key::Named(NamedKey::Alt)), Some(0xe6));
        assert_eq!(hid(PhysicalKey::Code(KeyCode::AltRight), &Key::Named(NamedKey::HangulMode)), Some(HANGUL));
        assert_eq!(hid(PhysicalKey::Code(KeyCode::AltRight), &Key::Unidentified(NativeKey::Xkb(0xff31))), Some(HANGUL));
        assert_eq!(hid(PhysicalKey::Code(KeyCode::Lang1), &plain), Some(HANGUL));
        assert_eq!(hid(PhysicalKey::Unidentified(NativeKeyCode::MacOS(0x68)), &plain), Some(HANGUL));
        assert_eq!(hid(PhysicalKey::Unidentified(NativeKeyCode::MacOS(0x01)), &plain), None);
        assert_eq!(hid(PhysicalKey::Unidentified(NativeKeyCode::Unidentified), &Key::Unidentified(NativeKey::Windows(0x19))), Some(HANJA));
    }

    #[test]
    fn swap_is_its_own_inverse_and_leaves_other_keys() {
        for k in thuminal_screen_core::keys::KEYS {
            assert_eq!(swapped(swapped(k.hid)), k.hid);
        }
        assert_eq!((swapped(0xe0), swapped(0xe7), swapped(0x04)), (0xe3, 0xe4, 0x04));
    }
}
