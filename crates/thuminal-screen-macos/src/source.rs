//! 입력 소스(한/영)와 그것을 바꾸는 단축키 설정.
//!
//! 다른 앱이 앞에 있을 때 `TISSelectInputSource` 로 한글을 고르면 메뉴 막대만 바뀌고 글자는 옛 소스로 들어간다 (CI 의 TextEdit 에서 15번 모두).
//! 그래서 이 맥의 전환 단축키(보통 ⌃Space)를 그대로 누른다. 사용자가 꺼 뒀으면 한 번 누를 동안만 켠다([`Lent`]). 그래도 바뀌지 않을 때만 API 로 고른다.

use std::ffi::CStr;
use std::ptr::NonNull;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use objc2_core_foundation::{CFArray, CFBoolean, CFDictionary, CFRetained, CFString, CFType};
use objc2_core_graphics::CGEventFlags;
use thuminal_screen_core::Result;
use thuminal_screen_core::nap::nap;

use crate::cf::{as_dict, as_int, dict, get, preference, refresh};
use crate::app;
use crate::keys::{Keyboard, modifier_flag, virtual_key};

/// 단축키를 누른 뒤 입력 소스가 바뀌기를 기다리는 한도. 보통 0.1초 안에 바뀌고, 한글 입력기가 처음 뜰 때는 0.6초까지 걸렸다
const SETTLE: Duration = Duration::from_secs(1);
/// 직접 고른 뒤 바뀌기를 기다리는 한도
const PICKED: Duration = Duration::from_millis(300);
/// 다시 눌러 바뀐 뒤, 앞의 것이 늦게 들어 도로 뒤집혔는지 보기까지
const TWICE: Duration = Duration::from_millis(150);
/// 한/영을 이만큼 잇달아 눌러도 듣지 않은 단축키는 다른 앱이 가로챈 것으로 보고, 한동안 누르지 않는다
const GIVE_UP: u32 = 2;
const REST: Duration = Duration::from_secs(60);
/// 직접 고른 뒤, 늦게 들은 단축키가 도로 뒤집었는지 보기까지
const LATE: Duration = Duration::from_millis(60);

const HOT_KEYS: &str = "com.apple.symbolichotkeys";
const TOOLBOX: &str = "com.apple.HIToolbox";
/// 이전 입력 소스 선택, 다음 입력 소스 선택
const SWITCH_KEYS: [i64; 2] = [60, 61];
/// 단축키에 쓰는 보조 키
const HELD: CGEventFlags = CGEventFlags::from_bits_retain(
    CGEventFlags::MaskControl.bits() | CGEventFlags::MaskShift.bits() | CGEventFlags::MaskAlternate.bits() | CGEventFlags::MaskCommand.bits(),
);

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C-unwind" {
    // `HIToolbox/TextInputSources.h`. 바인딩 크레이트에 없다. 모두 주 스레드에서만 부른다
    fn TISCopyCurrentKeyboardInputSource() -> Option<NonNull<CFType>>;
    fn TISCreateInputSourceList(properties: Option<&CFDictionary>, all: u8) -> Option<NonNull<CFArray>>;
    fn TISGetInputSourceProperty(source: &CFType, key: &CFString) -> Option<NonNull<CFType>>;
    fn TISSelectInputSource(source: &CFType) -> i32;
    fn TISEnableInputSource(source: &CFType) -> i32;
    static kTISPropertyInputSourceID: &'static CFString;
    static kTISPropertyInputSourceCategory: &'static CFString;
    static kTISCategoryKeyboardInputSource: &'static CFString;
    static kTISPropertyInputSourceIsSelectCapable: &'static CFString;
}

/// 단축키 하나
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shortcut {
    pub flags: CGEventFlags,
    /// 가상 키 코드
    pub key: u16,
}

impl Shortcut {
    /// 방금 누른 키와, 눌려 있는 키들(HID 번호)이 이 단축키인가
    pub fn is(&self, hid: u16, held: impl Iterator<Item = u16>) -> bool {
        virtual_key(hid) == Some(self.key) && held.filter_map(modifier_flag).fold(CGEventFlags::empty(), |f, m| f | m) == self.flags
    }
}

/// 이 맥에서 한/영을 바꾸는 방법들
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Switching {
    /// 시스템 설정 > 키보드 > 단축키 > 입력 소스. 켜진 것만, 이전 · 다음 차례
    pub shortcuts: Vec<Shortcut>,
    /// "Caps Lock 키로 ABC 입력 소스 전환"
    pub caps_lock: bool,
    /// Fn(🌐) 키로 입력 소스 변경
    pub function: bool,
}

/// 지금 설정을 읽는다. 사용자가 언제든 바꿀 수 있어 그때그때 다시 읽는다
pub fn switching() -> Switching {
    refresh(HOT_KEYS);
    refresh(TOOLBOX);
    let table = preference(HOT_KEYS, "AppleSymbolicHotKeys");
    let table = table.as_deref().and_then(as_dict);
    let on = |key| preference(TOOLBOX, key).and_then(|v| as_int(&v));
    Switching {
        shortcuts: SWITCH_KEYS.iter().filter_map(|&n| shortcut(table, n)).collect(),
        caps_lock: on("TISRomanSwitchState") == Some(1),
        function: on("AppleFnUsageType") == Some(1),
    }
}

/// 설정 파일에 없으면 macOS 의 기본값(⌃Space, ⌃⌥Space)이고, 껐으면 `None`
fn shortcut(table: Option<&CFDictionary>, number: i64) -> Option<Shortcut> {
    let default = Shortcut { flags: if number == 60 { CGEventFlags::MaskControl } else { CGEventFlags::MaskControl | CGEventFlags::MaskAlternate }, key: 0x31 };
    let Some(entry) = table.and_then(|t| get(t, &number.to_string())) else { return Some(default) };
    let entry = as_dict(&entry)?;
    if get(entry, "enabled").and_then(|v| as_int(&v)) == Some(0) {
        return None;
    }
    let Some(value) = get(entry, "value") else { return Some(default) };
    let list = get(as_dict(&value)?, "parameters")?;
    // SAFETY: 설정 파일의 배열이다. 값은 CF 객체다
    let list = unsafe { CFRetained::cast_unchecked::<CFArray<CFType>>(list.downcast::<CFArray>().ok()?) };
    let at = |i| list.get(i).and_then(|v| as_int(&v));
    // [글자, 가상 키 코드, 보조 키]. 키가 없으면 65535 다
    let (key, flags) = (at(1).filter(|k| *k != 0xffff)? as u16, at(2)? as u64);
    Some(Shortcut { flags: CGEventFlags::from_bits_retain(flags) & HELD, key })
}

/// 지금 입력 소스의 id (예: `com.apple.inputmethod.Korean.2SetKorean`). 앱 루프가 없는 프로세스에서는 `None`
pub fn current() -> Option<String> {
    // SAFETY: 주 스레드에서 부르고, 받은 것은 우리가 놓는다 (Copy 규칙)
    app::on_main(|_| unsafe { TISCopyCurrentKeyboardInputSource().map(|s| CFRetained::from_raw(s)).and_then(|s| id(&s)) }).flatten()
}

fn id(source: &CFType) -> Option<String> {
    // SAFETY: 살아 있는 입력 소스와 상수 글이다. 받은 글은 소스가 살아 있는 동안 유효해 바로 베낀다
    unsafe { TISGetInputSourceProperty(source, kTISPropertyInputSourceID).and_then(|s| s.as_ref().downcast_ref::<CFString>().map(|s| s.to_string())) }
}

/// 한글 입력 소스인지. macOS 의 것(`…Korean.2SetKorean`)과 구름(`…Gureum.han2`)을 안다
pub fn is_korean(id: &str) -> bool {
    let id = id.to_lowercase();
    ["korean", "hangul", "gureum.han"].iter().any(|k| id.contains(k))
}

/// 켜 둔(`all` 이면 이 맥에 있는 모든) 자판 입력 소스의 id
pub fn enabled(all: bool) -> Vec<String> {
    app::on_main(|_| list(all).iter().filter_map(|s| id(s)).collect()).unwrap_or_default()
}

/// 주 스레드에서만 부른다
fn list(all: bool) -> Vec<CFRetained<CFType>> {
    // SAFETY: 주 스레드에서 부르고, 살아 있는 상수 글로 만든 사전을 넘긴다. 배열에는 입력 소스만 들어 있다
    unsafe {
        let mut want: Vec<(&CFString, &CFType)> = Vec::new();
        want.push((kTISPropertyInputSourceCategory, kTISCategoryKeyboardInputSource));
        if !all {
            // 두벌식 · 세벌식을 묶은 입력기 자체는 고를 수 없다
            want.push((kTISPropertyInputSourceIsSelectCapable, CFBoolean::new(true)));
        }
        let want = dict(&want);
        let found = TISCreateInputSourceList(Some(want.as_opaque()), all as u8).map(|l| CFRetained::cast_unchecked::<CFArray<CFType>>(CFRetained::from_raw(l)));
        found.map(|l| l.iter().collect()).unwrap_or_default()
    }
}

/// 이 id 의 입력 소스를 고른다
pub fn select(want: &str) -> bool {
    app::on_main(|_| {
        let found = list(false).into_iter().find(|s| id(s).as_deref() == Some(want));
        // SAFETY: 주 스레드에서 살아 있는 입력 소스를 넘긴다
        found.is_some_and(|s| unsafe { TISSelectInputSource(&s) } == 0)
    })
    .unwrap_or(false)
}

/// 이 맥에 있지만 꺼 둔 입력 소스를 켠다 (시험용)
pub fn enable(want: &str) -> bool {
    app::on_main(|_| {
        let found = list(true).into_iter().find(|s| id(s).as_deref() == Some(want));
        // SAFETY: 주 스레드에서 살아 있는 입력 소스를 넘긴다
        found.is_some_and(|s| unsafe { TISEnableInputSource(&s) } == 0)
    })
    .unwrap_or(false)
}

/// 사용자가 꺼 둔 "이전 입력 소스 선택" 단축키를 한 번 누를 동안만 켠 것. 버리면 다시 끈다
struct Lent {
    shortcut: Shortcut,
    enable: SetEnabled,
}

/// SkyLight 의 `CGSSetSymbolicHotKeyEnabled` · `CGSGetSymbolicHotKeyValue`. 헤더에 없어(AltTab 등이 ⌘Tab 을 끌 때 쓴다) 실행할 때 찾는다
type SetEnabled = unsafe extern "C" fn(i32, bool) -> i32;
type GetValue = unsafe extern "C" fn(i32, *mut u16, *mut u16, *mut u64) -> i32;

impl Lent {
    fn take() -> Option<Self> {
        let number = SWITCH_KEYS[0] as i32;
        // SAFETY: 이름으로 찾은 함수를 알려진 서명으로 부르고, 값을 받을 자리들을 넘긴다. 보조 키 자리는 넉넉히 0 으로 채워 둔다
        unsafe {
            let find = |name: &CStr| Some(libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr())).filter(|p| !p.is_null());
            let enable = std::mem::transmute::<*mut libc::c_void, SetEnabled>(find(c"CGSSetSymbolicHotKeyEnabled")?);
            let value = std::mem::transmute::<*mut libc::c_void, GetValue>(find(c"CGSGetSymbolicHotKeyValue")?);
            let (mut letter, mut key, mut flags) = (0, 0xffff, 0);
            if value(number, &mut letter, &mut key, &mut flags) != 0 || key == 0xffff || enable(number, true) != 0 {
                return None;
            }
            Some(Self { shortcut: Shortcut { flags: CGEventFlags::from_bits_retain(flags) & HELD, key }, enable })
        }
    }
}

impl Drop for Lent {
    fn drop(&mut self) {
        // SAFETY: 켤 때 쓴 함수다
        let e = unsafe { (self.enable)(SWITCH_KEYS[0] as i32, false) };
        if e != 0 {
            tracing::warn!(event = "shortcut_restore_failed", code = e);
        }
    }
}

/// 한/영 키 하나를 이 맥의 방식으로 바꿔 누른다
#[derive(Default)]
pub struct Switcher {
    /// 눌러도 바뀌지 않은 단축키, 잇달아 그런 횟수, 마지막으로 그런 때. 설정이 바뀌면 다시 센다
    missed: Option<(Shortcut, u32, Instant)>,
    /// 한글이 아닌 것 가운데 마지막으로 쓴 것
    other: Option<String>,
}

/// 소스를 바꾸는 일은 한 번에 하나만. 두 사람이 함께 보고 있으면 자판이 둘일 수 있다
static ONE: Mutex<()> = Mutex::new(());

impl Switcher {
    pub fn press(&mut self, keyboard: &Keyboard) -> Result<()> {
        let _one = ONE.lock().unwrap();
        let before = current();
        // 이전 소스(60)와 다음 소스(61)를 둘 다 누르지 않는다. 앞의 것이 늦게 들으면 두 번 뒤집힌다
        let shortcut = switching().shortcuts.first().copied();
        let lent = if shortcut.is_none() { Lent::take() } else { None };
        let shortcut = shortcut.or(lent.as_ref().map(|l| l.shortcut));
        let missed = self.missed.filter(|(s, ..)| Some(*s) == shortcut);
        let resting = missed.is_some_and(|(_, n, at)| n >= GIVE_UP && at.elapsed() < REST);
        if let Some(s) = shortcut.filter(|_| !resting) {
            let Some(before) = &before else { return keyboard.chord(s.flags, s.key) };
            let gone = missed.map_or(0, |(_, n, _)| n);
            if strike(keyboard, s, before, gone < GIVE_UP)? {
                self.missed = None;
                self.remember(before);
                return Ok(());
            }
            self.missed = Some((s, gone + 1, Instant::now()));
        }
        drop(lent);
        let Some(before) = before else { return Ok(()) };
        let sources = enabled(false);
        let target = if is_korean(&before) {
            self.other.clone().filter(|o| sources.contains(o)).or_else(|| sources.iter().find(|s| !is_korean(s)).cloned())
        } else {
            sources.iter().find(|s| is_korean(s)).cloned()
        };
        let Some(target) = target else {
            tracing::info!(event = "no_input_source_to_switch", count = sources.len());
            return Ok(());
        };
        self.remember(&before);
        let mut ok = select(&target) && wait_change(&before, PICKED);
        if shortcut.is_some() && !resting {
            nap(LATE);
            if current().as_ref() != Some(&target) {
                ok = select(&target) && wait_change(&before, PICKED);
            }
        }
        tracing::warn!(event = "input_source_selected", ok, "단축키로 바뀌지 않아 직접 골랐다. 앞에 있는 앱에는 옛 소스로 들어갈 수 있다");
        Ok(())
    }

    fn remember(&mut self, before: &str) {
        if !is_korean(before) {
            self.other = Some(before.into());
        }
    }
}

/// 단축키를 누르고 바뀔 때까지 기다린다. macOS 는 키를 뗀 뒤에 바꾼다. 바뀌기 전에 다음 글자를 넣으면 옛 소스로 들어가므로
/// 이 스레드(입력 전부)를 세운다. macOS 가 드물게 단축키를 흘려(CI 의 TextEdit 에서 수백 번에 한 번) `again` 이면 다시 누른다
fn strike(keyboard: &Keyboard, s: Shortcut, before: &str, again: bool) -> Result<bool> {
    let mut lost = false;
    for _ in 0..if again { 3 } else { 1 } {
        keyboard.chord(s.flags, s.key)?;
        if !wait_change(before, SETTLE) {
            if lost {
                return Ok(false);
            }
            lost = true;
            continue;
        }
        if !lost {
            return Ok(true);
        }
        nap(TWICE);
        if current().is_some_and(|now| now != before) {
            tracing::info!(event = "shortcut_struck_again");
            return Ok(true);
        }
    }
    Ok(false)
}

fn wait_change(before: &str, limit: Duration) -> bool {
    let until = Instant::now() + limit;
    loop {
        if current().is_some_and(|now| now != before) {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
        nap(Duration::from_millis(8));
    }
}

#[cfg(test)]
mod tests {
    use objc2_core_foundation::CFNumber;

    use super::*;

    fn entry(enabled: bool, parameters: [i64; 3]) -> CFRetained<CFDictionary<CFString, CFType>> {
        let numbers = parameters.map(CFNumber::new_i64);
        let list = CFArray::from_retained_objects(&numbers);
        let value = dict(&[(&CFString::from_str("parameters"), &list), (&CFString::from_str("type"), &CFString::from_str("standard"))]);
        dict(&[(&CFString::from_str("enabled"), CFBoolean::new(enabled)), (&CFString::from_str("value"), &value)])
    }

    #[test]
    fn reads_the_users_shortcuts() {
        // 다음 입력 소스를 ⇧⌘Space 로 바꾸고, 이전 입력 소스는 껐다
        let table = dict(&[(&CFString::from_str("60"), &entry(false, [32, 49, 262_144])), (&CFString::from_str("61"), &entry(true, [32, 49, 1_179_648]))]);
        let table = Some(table.as_opaque());
        assert_eq!(shortcut(table, 60), None);
        assert_eq!(shortcut(table, 61), Some(Shortcut { flags: CGEventFlags::MaskShift | CGEventFlags::MaskCommand, key: 49 }));
        // 한 번도 바꾸지 않은 맥
        assert_eq!(shortcut(None, 60), Some(Shortcut { flags: CGEventFlags::MaskControl, key: 49 }));
        // 키가 없는 조합
        let table = dict(&[(&CFString::from_str("60"), &entry(true, [65535, 65535, 0]))]);
        assert_eq!(shortcut(Some(table.as_opaque()), 60), None);
        eprintln!("이 맥의 설정: {:?}", switching());
        // 왼쪽 ⌃ 를 누른 채 Space
        let s = Shortcut { flags: CGEventFlags::MaskControl, key: 49 };
        assert!(s.is(0x2c, [0xe0, 0x2c].into_iter()) && s.is(0x2c, [0xe4, 0x2c].into_iter()));
        assert!(!s.is(0x2c, [0x2c].into_iter()) && !s.is(0x2c, [0xe0, 0xe2, 0x2c].into_iter()) && !s.is(0x04, [0xe0].into_iter()));
    }

    #[test]
    fn knows_korean_sources() {
        assert!(is_korean("com.apple.inputmethod.Korean.2SetKorean") && is_korean("org.youknowone.inputmethod.Gureum.han2"));
        assert!(!is_korean("com.apple.keylayout.ABC") && !is_korean("org.youknowone.inputmethod.Gureum.system"));
    }
}
