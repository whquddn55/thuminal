//! 짧은 기다림. 장 사이 간격처럼 몇 ms 를 맞춰야 할 때 쓴다.

use std::time::Duration;

/// `time` 만큼 쉰다.
///
/// macOS 는 전기를 아끼려고 알람을 묶어 울려서, 뒤에서 도는 프로세스의 짧은 `sleep` 이 몇 배로 늘어진다
/// (CI 의 맥에서 15ms 가 가운데값 45ms, 길면 75ms). 그래서 제때 울리라고 적은 알람(`kqueue` 의 `NOTE_CRITICAL`)을 쓴다: 15.1ms.
/// 스레드 우선순위(QoS) · 지연 등급 · `NSActivityLatencyCritical` 로는 줄지 않았다.
pub fn nap(time: Duration) {
    if time.is_zero() {
        return;
    }
    #[cfg(target_os = "macos")]
    let time = time.saturating_sub(critical(time));
    std::thread::sleep(time);
}

/// 알람으로 쉬고, 쉰 시간을 준다. 알람을 걸지 못했으면 쉬지 않는다
#[cfg(target_os = "macos")]
fn critical(time: Duration) -> Duration {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    thread_local! {
        // SAFETY: 방금 만든 손잡이를 혼자 가진다. 만들지 못하면(-1) 가지지 않는다
        static QUEUE: Option<OwnedFd> = unsafe {
            let q = libc::kqueue();
            (q >= 0).then(|| OwnedFd::from_raw_fd(q))
        };
    }
    let from = std::time::Instant::now();
    QUEUE.with(|q| {
        let Some(q) = q else { return };
        let mut alarm = libc::kevent {
            ident: 1,
            filter: libc::EVFILT_TIMER,
            flags: libc::EV_ADD | libc::EV_ONESHOT,
            fflags: libc::NOTE_NSECONDS | libc::NOTE_CRITICAL,
            data: isize::try_from(time.as_nanos()).unwrap_or(isize::MAX),
            udata: std::ptr::null_mut(),
        };
        // SAFETY: 살아 있는 손잡이이고, 하나씩 주고받는 자리는 이 함수가 가진 값이다
        unsafe { libc::kevent(q.as_raw_fd(), &raw const alarm, 1, &raw mut alarm, 1, std::ptr::null()) };
    });
    from.elapsed()
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    /// 가운데값이 바란 시간의 두 배 안이다. 바쁜 컴퓨터를 생각해 몇 번 해 본다
    #[test]
    fn short_waits_stay_short() {
        for ms in [2, 8, 15] {
            let want = Duration::from_millis(ms);
            let middle = || {
                let mut took: Vec<_> = (0..21).map(|_| Instant::now()).map(|at| { nap(want); at.elapsed() }).collect();
                assert!(took.iter().all(|t| *t >= want), "일찍 깼다: {took:?}");
                took.sort();
                took[10]
            };
            let got: Vec<_> = std::iter::repeat_with(middle).take(4).collect();
            println!("{ms}ms: {got:?}");
            assert!(got.iter().any(|t| *t < want * 2), "{ms}ms: {got:?}");
        }
    }
}
