//! 메뉴 막대 아이콘. 가상 모니터가 있는 동안만 보인다.
//!
//! 가상 모니터는 맥 앞에서는 보이지 않는다. 창이 그리로 넘어가도, thuminal 창까지 넘어갔어도 여기서 모두 지울 수 있다.

use std::cell::RefCell;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem, NSVariableStatusItemLength};
use objc2_foundation::{NSString, ns_string};
use thuminal_screen_core::ExtraMonitors;

use crate::app;
use crate::virtuals::Virtuals;

define_class!(
    // SAFETY: NSObject 는 하위 클래스에 거는 조건이 없고, 이 클래스는 Drop 을 구현하지 않는다
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ThuminalMonitorMenu"]
    struct Target;

    // SAFETY: 조건이 없는 프로토콜이다
    unsafe impl NSObjectProtocol for Target {}

    impl Target {
        #[unsafe(method(removeAll:))]
        fn remove_all(&self, _sender: Option<&AnyObject>) {
            // 지우는 동안 주 스레드에 물어보는 것이 있어 여기서 기다리면 멈춘다
            std::thread::spawn(|| {
                let _ = Virtuals.remove(None);
            });
        }
    }
);

struct Shown {
    item: Retained<NSStatusItem>,
    /// 메뉴는 누를 때 부를 것을 붙들지 않는다
    _target: Retained<Target>,
}

thread_local! {
    static SHOWN: RefCell<Option<Shown>> = const { RefCell::new(None) };
}

/// 가상 모니터 수에 맞춰 보이거나 숨긴다. 앱 루프가 없는 프로세스면 아무 일도 하지 않는다
pub fn show(count: usize) {
    app::on_main(|mtm| {
        SHOWN.with_borrow_mut(|shown| {
            if let Some(old) = shown.take() {
                NSStatusBar::systemStatusBar().removeStatusItem(&old.item);
            }
            if count > 0 {
                *shown = Some(build(count, mtm));
            }
        })
    });
}

fn build(count: usize, mtm: MainThreadMarker) -> Shown {
    let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    let says = NSString::from_str(&format!("thuminal 가상 모니터 {count}개"));
    if let Some(button) = item.button(mtm) {
        match NSImage::imageWithSystemSymbolName_accessibilityDescription(ns_string!("display.2"), Some(&says)) {
            Some(image) => button.setImage(Some(&image)),
            None => button.setTitle(&says),
        }
        button.setToolTip(Some(&says));
    }
    // SAFETY: NSObject 의 init 이다
    let target: Retained<Target> = unsafe { msg_send![Target::alloc(mtm), init] };
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    let line = |text: &str| {
        let i = NSMenuItem::new(mtm);
        i.setTitle(&NSString::from_str(text));
        i.setEnabled(false);
        menu.addItem(&i);
    };
    line(&format!("다른 컴퓨터에서 더한 모니터 {count}개가 켜져 있어요"));
    line("이 맥에서는 보이지 않아요. 지우면 그 위의 창이 이 화면으로 와요");
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    let remove = NSMenuItem::new(mtm);
    remove.setTitle(ns_string!("가상 모니터 모두 지우기"));
    // SAFETY: 위 클래스에 있는 메서드이고, 대상은 메뉴와 함께 산다
    unsafe {
        remove.setTarget(Some(&target));
        remove.setAction(Some(sel!(removeAll:)));
    }
    menu.addItem(&remove);
    item.setMenu(Some(&menu));
    Shown { item, _target: target }
}
