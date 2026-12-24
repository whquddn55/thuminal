//! 비트레이트 조절. 프레임이 상대에 닿기까지 걸린 시간만 보고 올리고 내린다.
//!
//! 길이 막히면 프레임이 줄을 서서 닿는 시간이 늘어난다. 그러면 바로 낮추고, 한가하면 천천히 올린다.

use std::time::{Duration, Instant};

/// 가장 빠른 왕복보다 이만큼 넘게 걸리면 길이 막힌 것으로 본다
const LATE: Duration = Duration::from_millis(60);
/// 낮춘 뒤 다시 볼 때까지. 앞서 보낸 프레임이 아직 줄에 있는 동안 거듭 낮추지 않는다
const CUT_EVERY: Duration = Duration::from_millis(400);
const RAISE_EVERY: Duration = Duration::from_millis(500);

#[derive(Debug)]
pub struct Rate {
    now: u32,
    min: u32,
    max: u32,
    limit: u32,
    cut_at: Option<Instant>,
    raised_at: Option<Instant>,
}

impl Rate {
    /// 화면 크기에 맞춰 시작한다 (1080p 는 12Mbps 에서 시작해 40Mbps 까지). 60장보다 많이 보내면 장마다 바뀌는 것이 적어 조금만 더 쓴다
    pub fn for_size(width: u32, height: u32, fps: f32) -> Self {
        let scale = (width as f64 * height as f64 / (1920.0 * 1080.0)).clamp(0.25, 6.0) * if fps > 60.0 { 1.4 } else { 1.0 };
        let mbps = |m: f64| (m * scale * 1e6) as u32;
        Self { now: mbps(12.0), min: 500_000, max: mbps(40.0), limit: 0, cut_at: None, raised_at: None }
    }

    pub fn current(&self) -> u32 {
        self.now
    }

    /// 보는 쪽이 정한 한도 (0 이면 없음)
    pub fn set_limit(&mut self, limit: u32) -> u32 {
        self.limit = limit;
        self.now = self.now.min(self.ceiling());
        self.now
    }

    fn ceiling(&self) -> u32 {
        if self.limit == 0 { self.max } else { self.limit.clamp(self.min, self.max) }
    }

    /// 프레임 하나가 보낸 지 `took` 만에 닿았다. 비트레이트를 바꿔야 하면 새 값을 준다
    pub fn delivered(&mut self, took: Duration, min_rtt: Duration, now: Instant) -> Option<u32> {
        let since = |t: Option<Instant>| t.map_or(Duration::MAX, |t| now.saturating_duration_since(t));
        if took > min_rtt + LATE {
            if since(self.cut_at) < CUT_EVERY {
                return None;
            }
            self.cut_at = Some(now);
            return self.set((self.now as f64 * 0.75) as u32);
        }
        // 막 낮춘 뒤에는 잠깐 두고 본다
        if took > min_rtt + LATE / 2 || since(self.cut_at) < CUT_EVERY * 4 || since(self.raised_at) < RAISE_EVERY {
            return None;
        }
        self.raised_at = Some(now);
        self.set((self.now as f64 * 1.08) as u32)
    }

    fn set(&mut self, to: u32) -> Option<u32> {
        let to = to.clamp(self.min, self.ceiling());
        (to != self.now).then(|| {
            self.now = to;
            to
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_fast_when_late_and_climbs_slowly() {
        let mut r = Rate::for_size(1920, 1080, 60.0);
        let start = r.current();
        let rtt = Duration::from_millis(5);
        let mut t = Instant::now();
        // 막힌 길: 1초 동안 150ms 씩 늦게 닿는다
        for _ in 0..60 {
            r.delivered(Duration::from_millis(150), rtt, t);
            t += Duration::from_millis(16);
        }
        let low = r.current();
        assert!(low < start / 2 + start / 10, "{low} / {start}");
        // 풀린 길: 낮춘 직후에는 올리지 않고, 시간이 지나면 한도까지 오른다
        assert_eq!(r.delivered(Duration::from_millis(8), rtt, t), None);
        for _ in 0..60 * 60 {
            r.delivered(Duration::from_millis(8), rtt, t);
            t += Duration::from_millis(16);
        }
        assert_eq!(r.current(), 40_000_000);
        assert_eq!(r.set_limit(3_000_000), 3_000_000);
        assert_eq!(r.delivered(Duration::from_millis(8), rtt, t + Duration::from_secs(9)), None);
    }
}
