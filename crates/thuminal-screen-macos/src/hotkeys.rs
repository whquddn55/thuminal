//! 보는 창에 포커스가 있는 동안 이 맥의 시스템 단축키(⌘Tab · ⌘Space · Mission Control 등)를 끈다. 끄면 그 키들이 창으로 온다.

use std::ffi::c_void;

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{NSApplication, NSMenuItem};
use objc2_foundation::NSString;

use crate::access;

/// `kHIHotKeyModeAllDisabled`
const ALL_DISABLED: u32 = 1;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C-unwind" {
    // `HIToolbox/CarbonEvents.h`. 손쉬운 사용 권한이 있어야 듣고, 이 앱이 앞에 있는 동안에만 통한다
    fn PushSymbolicHotKeyMode(options: u32) -> *mut c_void;
    fn PopSymbolicHotKeyMode(token: *mut c_void);
}

/// 버리면 되돌린다. 이 프로세스가 죽어도 macOS 가 되돌린다
pub struct Grab {
    token: *mut c_void,
    /// 이 앱의 메뉴 단축키(⌘Q · ⌘H). 그대로 두면 상대에게 가지 않고 이 창이 꺼지거나 숨는다
    menu: Vec<(Retained<NSMenuItem>, Retained<NSString>)>,
}

impl Grab {
    /// 권한이 없으면 메뉴 단축키만 끈다. 주 스레드가 아니면 `None`
    pub fn new() -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        // SAFETY: 주 스레드에서 부른다. 받은 것은 `drop` 에서 한 번 돌려준다
        let token = if access::trusted() { unsafe { PushSymbolicHotKeyMode(ALL_DISABLED) } } else { std::ptr::null_mut() };
        let none = NSString::new();
        let mut menu = Vec::new();
        for top in NSApplication::sharedApplication(mtm).mainMenu().iter().flat_map(|m| m.itemArray().to_vec()) {
            for item in top.submenu().iter().flat_map(|m| m.itemArray().to_vec()) {
                let key = item.keyEquivalent();
                if !key.is_empty() {
                    item.setKeyEquivalent(&none);
                    menu.push((item, key));
                }
            }
        }
        Some(Self { token, menu })
    }

    /// 시스템 단축키까지 껐나
    pub fn whole(&self) -> bool {
        !self.token.is_null()
    }
}

impl Drop for Grab {
    fn drop(&mut self) {
        for (item, key) in &self.menu {
            item.setKeyEquivalent(key);
        }
        if !self.token.is_null() {
            // SAFETY: `new` 에서 받은 것을 주 스레드에서(NSMenuItem 을 든 채로는 다른 스레드로 가지 못한다) 한 번 돌려준다
            unsafe { PopSymbolicHotKeyMode(self.token) };
        }
    }
}
