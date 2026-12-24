//! CoreFoundation 을 다루는 작은 도구.

use std::ffi::CStr;

use objc2_core_foundation::{CFBoolean, CFDictionary, CFNumber, CFPreferencesAppSynchronize, CFPreferencesCopyAppValue, CFRetained, CFString, CFType};

/// 다른 스레드로 넘기려고 싼 값
pub struct Carry<T>(pub T);

// SAFETY: 참조 수가 원자적인 CF · ObjC 객체만 싼다. 한 번에 한 스레드만 쓰고, 넘긴 뒤에는 넘긴 쪽이 건드리지 않는다
unsafe impl<T> Send for Carry<T> {}

pub fn dict(pairs: &[(&CFString, &CFType)]) -> CFRetained<CFDictionary<CFString, CFType>> {
    let (keys, values): (Vec<_>, Vec<_>) = pairs.iter().copied().unzip();
    CFDictionary::from_slices(&keys, &values)
}

pub fn get(d: &CFDictionary, key: &str) -> Option<CFRetained<CFType>> {
    // SAFETY: 설정 파일(plist)의 사전이다. 열쇠는 언제나 글이고 값은 CF 객체다
    let d = unsafe { &*std::ptr::from_ref(d).cast::<CFDictionary<CFString, CFType>>() };
    d.get(&CFString::from_str(key))
}

pub fn as_dict(v: &CFType) -> Option<&CFDictionary> {
    v.downcast_ref()
}

/// 숫자나 참 · 거짓. 손으로 적은 설정은 참을 1 로 두기도 한다
pub fn as_int(v: &CFType) -> Option<i64> {
    v.downcast_ref::<CFNumber>().and_then(|n| n.as_i64()).or_else(|| v.downcast_ref::<CFBoolean>().map(|b| b.as_bool() as i64))
}

/// 사용자 설정 하나. `domain` 이 다른 앱의 것이어도 읽는다 (`defaults read <domain> <key>` 와 같다)
pub fn preference(domain: &str, key: &str) -> Option<CFRetained<CFType>> {
    CFPreferencesCopyAppValue(&CFString::from_str(key), &CFString::from_str(domain))
}

/// 다른 프로그램이 바꾼 값을 다시 읽게 한다
pub fn refresh(domain: &str) {
    CFPreferencesAppSynchronize(&CFString::from_str(domain));
}

/// 새 macOS 에만 있는 상수 글. 바로 쓰면 옛 macOS 에서 실행 파일이 아예 뜨지 않으므로 실행할 때 찾는다
pub fn constant(name: &CStr) -> Option<&'static CFString> {
    // SAFETY: 불러온 프레임워크에서 이름으로 찾는다. 있으면 프로그램이 도는 내내 살아 있는 CFStringRef 변수다
    unsafe {
        let at = libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()).cast::<*const CFString>();
        at.as_ref().and_then(|p| p.as_ref())
    }
}
