//! 보는 창에 포커스가 있는 동안 키를 Windows 보다 먼저 받는다 (저수준 키보드 훅).
//!
//! Alt+Tab · Win · Alt+F4 · Ctrl+Esc 는 창에 오기 전에 Windows 가 쓴다. 훅에서 키를 모두 붙잡아 보통 키 메시지로 창에 넣어 준다.
//! 몇 개만 붙잡으면 붙잡은 키가 그냥 온 키를 앞질러 순서가 뒤바뀐다.
//!
//! 훅은 걸어 둔 스레드가 답할 때까지 컴퓨터의 모든 키 입력을 세우므로, 그리는 스레드가 아니라 따로 둔 스레드에서 돈다.
//! Ctrl+Alt+Del 과 Win+L 은 Windows 가 프로그램에 넘기지 않는다.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc;

use tracing::warn;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const TAKE: u32 = WM_APP;
const LEAVE: u32 = WM_APP + 1;

/// 키를 받는 창. 0 이면 아무것도 붙잡지 않는다
static TARGET: AtomicIsize = AtomicIsize::new(0);

thread_local! {
    /// 훅이 붙잡은 채 눌려 있는 키 (가상 키 → 뗄 때 넣을 메시지). 창에 알리지 않은 것은 `None`
    static HELD: RefCell<HashMap<u32, Option<LPARAM>>> = RefCell::new(HashMap::new());
}

pub struct KeyGrab;

impl KeyGrab {
    /// 이 창이 맨 앞에 있는 동안 키를 모두 이 창에 준다
    pub fn grab(&self, window: isize) -> bool {
        TARGET.store(window, Ordering::Relaxed);
        tell(TAKE)
    }

    pub fn release(&self, window: isize) {
        // 다른 창이 이미 이어받았으면 그대로 둔다
        if TARGET.compare_exchange(window, 0, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
            tell(LEAVE);
        }
    }
}

fn tell(message: u32) -> bool {
    static THREAD: OnceLock<Option<u32>> = OnceLock::new();
    let thread = *THREAD.get_or_init(|| {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new().name("screen-keys".into()).spawn(move || run(&tx)).ok()?;
        rx.recv().ok()
    });
    // SAFETY: 메시지 하나를 넣는다. 그 스레드는 메시지 줄을 만든 뒤에 번호를 알려 주었다
    thread.is_some_and(|t| unsafe { PostThreadMessageW(t, message, WPARAM(0), LPARAM(0)) }.is_ok())
}

fn run(ready: &mpsc::Sender<u32>) {
    // SAFETY: 이 스레드의 메시지 줄과 이 스레드가 건 훅만 다룬다. 훅 함수들은 프로세스가 끝날 때까지 있다
    unsafe {
        let mut m = MSG::default();
        // 처음 들여다볼 때 메시지 줄이 생긴다
        let _ = PeekMessageW(&mut m, None, 0, 0, PM_NOREMOVE);
        // 잠금 화면 · Ctrl+Alt+Del 화면으로 넘어가면 키를 떼는 소식이 오지 않는다
        SetWinEventHook(EVENT_SYSTEM_DESKTOPSWITCH, EVENT_SYSTEM_DESKTOPSWITCH, None, Some(switched), 0, 0, WINEVENT_OUTOFCONTEXT);
        let _ = ready.send(GetCurrentThreadId());
        let mut hooked: Option<HHOOK> = None;
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            match m.message {
                TAKE | LEAVE => {
                    // 늦게 답한 훅은 Windows 가 말없이 뺀다. 포커스를 받을 때마다 새로 걸어 되살린다
                    if let Some(h) = hooked.take() {
                        let _ = UnhookWindowsHookEx(h);
                    }
                    HELD.with_borrow_mut(HashMap::clear);
                    if TARGET.load(Ordering::Relaxed) != 0 {
                        hooked = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), None, 0).inspect_err(|e| warn!(event = "screen_keys_failed", error = %e)).ok();
                    }
                }
                _ => {
                    DispatchMessageW(&m);
                }
            }
        }
    }
}

unsafe extern "system" fn hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: 이 코드로 불리면 `l` 은 이 구조체를 가리킨다
        let key = unsafe { *(l.0 as *const KBDLLHOOKSTRUCT) };
        if take(&key) {
            return LRESULT(1);
        }
    }
    // SAFETY: 받은 것을 그대로 다음 훅에 넘긴다
    unsafe { CallNextHookEx(None, code, w, l) }
}

/// 붙잡았으면 참
fn take(k: &KBDLLHOOKSTRUCT) -> bool {
    let window = TARGET.load(Ordering::Relaxed);
    // SAFETY: 맨 앞 창과 키의 상태를 읽는다
    let (front, already) = unsafe { (GetForegroundWindow().0 as isize, GetAsyncKeyState(k.vkCode as i32) < 0) };
    // 글자를 바로 넣는 프로그램(이모지 창 · 음성 입력)의 것은 자판의 키가 아니다
    if window == 0 || front != window || k.vkCode == u32::from(VK_PACKET.0) {
        return false;
    }
    let up = k.flags.contains(LLKHF_UP);
    // 한국어 자판의 한/영 · 한자 키는 떼는 소식이 없다
    if matches!(k.scanCode, 0x71 | 0x72 | 0xf1 | 0xf2) {
        if !up {
            send(window, k, false);
        }
        return true;
    }
    HELD.with_borrow_mut(|held| {
        let mine = held.contains_key(&k.vkCode);
        // 붙잡기 전에 눌린 키(Alt+Tab 으로 이 창에 온 Alt)는 떼는 것까지 Windows 에 준다. 가로채면 Windows 에는 눌린 채 남는다
        if !mine && (up || already) {
            return false;
        }
        if up {
            if let Some(Some(l)) = held.remove(&k.vkCode) {
                post(window, WM_KEYUP, k.vkCode, l);
            }
        } else {
            // AltGr 앞에 Windows 가 지어내는 왼쪽 Ctrl 은 누른 키가 아니다
            let real = k.scanCode & 0x200 == 0;
            held.insert(k.vkCode, real.then(|| send(window, k, mine)));
        }
        true
    })
}

/// 누른 키를 창에 넣고, 뗄 때 넣을 것을 돌려준다
fn send(window: isize, k: &KBDLLHOOKSTRUCT, repeat: bool) -> LPARAM {
    let vk = VIRTUAL_KEY(k.vkCode as u16);
    let (scan, extended) = match (k.scanCode & 0xff, vk) {
        // 다른 프로그램이 가상 키로만 넣은 것
        (0, VK_HANGUL) => (0x72, false),
        (0, VK_HANJA) => (0x71, false),
        (0, _) => {
            // SAFETY: 번호를 바꾸기만 한다
            let s = unsafe { MapVirtualKeyW(k.vkCode, MAPVK_VK_TO_VSC_EX) };
            (s & 0xff, s >> 8 == 0xe0)
        }
        // 훅에서는 오른쪽 Shift 에도 확장 표시가 붙는다
        (s, VK_RSHIFT) => (s, false),
        // 둘은 스캔 코드가 같고 확장 표시로만 갈린다. 프로그램이 넣은 NumLock 에는 표시가 없다
        (s, VK_NUMLOCK) => (s, true),
        (s, VK_PAUSE) => (s, false),
        (s, _) => (s, k.flags.contains(LLKHF_EXTENDED)),
    };
    let base = 1 | scan << 16 | u32::from(extended) << 24;
    let was = u32::from(repeat) << 30;
    post(window, WM_KEYDOWN, k.vkCode, LPARAM((base | was) as i32 as isize));
    LPARAM((base | 1 << 30 | 1 << 31) as i32 as isize)
}

fn post(window: isize, message: u32, vk: u32, l: LPARAM) {
    // 창이 받는 메시지에는 왼쪽 · 오른쪽을 가르지 않은 번호가 온다
    let vk = match VIRTUAL_KEY(vk as u16) {
        VK_LSHIFT | VK_RSHIFT => VK_SHIFT,
        VK_LCONTROL | VK_RCONTROL => VK_CONTROL,
        VK_LMENU | VK_RMENU => VK_MENU,
        v => v,
    };
    // SAFETY: 이미 닫힌 창이면 실패할 뿐이다. 시스템 키(WM_SYSKEYDOWN)로 넣으면 Alt+F4 가 이 창을 닫는다
    let _ = unsafe { PostMessageW(Some(HWND(window as _)), message, WPARAM(usize::from(vk.0)), l) };
}

/// 다른 데스크톱(잠금 화면 등)으로 넘어갔다. 붙잡고 있던 키를 모두 뗀 것으로 한다
unsafe extern "system" fn switched(_: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
    let window = TARGET.load(Ordering::Relaxed);
    HELD.with_borrow_mut(|held| {
        for (vk, l) in held.drain() {
            if let Some(l) = l {
                post(window, WM_KEYUP, vk, l);
            }
        }
    });
}
