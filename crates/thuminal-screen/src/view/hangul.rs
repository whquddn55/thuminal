//! 이 컴퓨터의 한/영 전환을 상대의 한/영 키로 바꾼다.
//!
//! Linux · Windows 는 한/영 키가 키로 와서 [`super::keys::hid`] 로 충분하다. 맥은 그렇지 않다. ⌃Space 같은 단축키이거나,
//! macOS 가 먼저 먹고 입력 소스만 바뀐다(CapsLock · 🌐, 시스템 단축키를 잡지 못한 창의 ⌃Space). 그래서 둘 다 본다.

#[cfg(target_os = "macos")]
pub use mac::Hangul;
#[cfg(not(target_os = "macos"))]
pub use plain::Hangul;

#[cfg(target_os = "macos")]
mod mac {
    use std::collections::HashSet;
    use std::time::{Duration, Instant};

    use thuminal_screen_macos::source::{self, Shortcut};

    /// 전환 단축키 설정을 다시 읽는 간격
    const READ: Duration = Duration::from_secs(5);
    /// 포커스를 받은 직후에는 macOS 가 문서마다 기억한 입력 소스로 스스로 바꾸기도 한다. 방금 우리가 보낸 것이 뒤늦게 반영되기도 한다
    const CALM: Duration = Duration::from_millis(400);
    const POLL: Duration = Duration::from_millis(100);

    #[derive(Default)]
    pub struct Hangul {
        shortcuts: Vec<Shortcut>,
        read_at: Option<Instant>,
        /// 지금 입력 소스가 한글인가
        korean: Option<bool>,
        /// 포커스를 받은 때나 마지막으로 전환을 보낸 때. 포커스가 없으면 `None`
        calm: Option<Instant>,
    }

    impl Hangul {
        pub fn focus(&mut self, on: bool) {
            self.calm = on.then(Instant::now);
        }

        /// 한/영을 상대에게 보냈다
        pub fn sent(&mut self) {
            self.calm = Some(Instant::now());
        }

        /// 입력 소스가 한글과 다른 것 사이에서 바뀌었나
        pub fn changed(&mut self) -> bool {
            let Some(calm) = self.calm else { return false };
            let now = source::current().map(|s| source::is_korean(&s));
            let before = std::mem::replace(&mut self.korean, now);
            calm.elapsed() > CALM && before.is_some() && now.is_some() && before != now
        }

        /// 방금 누른 키(`held` 에 들어 있다)가 이 맥의 전환 단축키인가
        pub fn is_shortcut(&mut self, hid: u16, held: &HashSet<u16>) -> bool {
            if self.read_at.is_none_or(|t| t.elapsed() > READ) {
                self.read_at = Some(Instant::now());
                // 한글을 쓰지 않는 맥의 ⌃Space 는 그대로 보낸다 (편집기의 자동 완성 등)
                let korean = source::enabled(false).iter().any(|s| source::is_korean(s));
                self.shortcuts = if korean { source::switching().shortcuts } else { Vec::new() };
            }
            self.shortcuts.iter().any(|s| s.is(hid, held.iter().copied()))
        }

        /// 이만큼 뒤에 [`Hangul::changed`] 를 다시 본다
        pub fn poll(&self) -> Option<Duration> {
            self.calm.map(|_| POLL)
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod plain {
    use std::collections::HashSet;
    use std::time::Duration;

    #[derive(Default)]
    pub struct Hangul;

    impl Hangul {
        pub fn focus(&mut self, _on: bool) {}
        pub fn sent(&mut self) {}
        pub fn changed(&mut self) -> bool {
            false
        }
        pub fn is_shortcut(&mut self, _hid: u16, _held: &HashSet<u16>) -> bool {
            false
        }
        pub fn poll(&self) -> Option<Duration> {
            None
        }
    }
}
