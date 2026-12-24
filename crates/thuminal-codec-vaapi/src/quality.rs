//! 장마다 화질(QP)을 고른다. 드라이버마다 비트레이트 맞추기가 되기도 안 되기도 해서(인텔 무료 드라이버는 안 된다) 직접 한다.
//!
//! QP 를 6 올리면 크기가 반쯤 된다. 앞 장의 크기로 다음 장을 짐작하고, 짐작이 크게 빗나가 너무 커지면 같은 장을 다시 인코딩한다.
//! 바뀐 때만 보내므로 장마다의 몫이 아니라 시간으로 센다: 쉬는 동안 아낀 몫을 갑자기 바뀐 화면에 몰아 쓴다.

use std::time::Instant;

/// 이보다 낮추면 눈에 띄지 않고 크기만 는다
const MIN: f64 = 18.0;
const MAX: f64 = 46.0;
/// 아껴 둘 수 있는 시간
const SAVE: f64 = 0.1;
/// 키 프레임 하나가 쓸 수 있는 시간
const KEY: f64 = 0.15;

pub struct Quality {
    bitrate: f64,
    fps: f64,
    /// 몫보다 더 보낸 비트 (모자라면 음수)
    debt: f64,
    at: Option<Instant>,
    /// QP 가 0 이라면 썼을 비트. 키 프레임과 아닌 것
    weight: [f64; 2],
    qp: f64,
    allowed: f64,
}

impl Quality {
    pub fn new(pixels: u32, fps: f32, bitrate: u32) -> Self {
        // 화면 글자는 QP 26 에서 한 픽셀에 0.5비트쯤 든다
        let key = f64::from(pixels) * 0.5 * grow(26.0);
        Self { bitrate: f64::from(bitrate), fps: f64::from(fps.max(1.0)), debt: 0.0, at: None, weight: [key / 10.0, key], qp: 26.0, allowed: 0.0 }
    }

    pub fn set_bitrate(&mut self, bitrate: u32) {
        self.bitrate = f64::from(bitrate);
    }

    /// 다음 장의 QP
    pub fn pick(&mut self, key: bool, now: Instant) -> i32 {
        let share = self.bitrate / self.fps;
        if let Some(at) = self.at.replace(now) {
            let drained = now.saturating_duration_since(at).as_secs_f64() * self.bitrate;
            self.debt = (self.debt - drained).max(-SAVE * self.bitrate);
        }
        // 계속 움직이면 두 장 몫쯤 밀린 채로 한 장 몫씩 쓰게 된다
        let steady = (share * 2.0 - self.debt.max(0.0) / 2.0).max(share / 4.0) - self.debt.min(0.0);
        self.allowed = if key { steady.max(KEY * self.bitrate) } else { steady };
        let want = 6.0 * (self.weight[usize::from(key)] / self.allowed).log2();
        // 화질은 조금씩 올린다. 멈춘 화면을 거듭 보낼 때 한 장이 갑자기 커지지 않는다
        self.qp = want.max(self.qp - 8.0).clamp(MIN, MAX).round();
        self.qp as i32
    }

    /// 인코딩한 결과를 듣는다. 너무 크면 다시 인코딩할 QP 를 준다
    pub fn done(&mut self, key: bool, bytes: usize, retry: bool) -> Option<i32> {
        let bits = bytes as f64 * 8.0;
        self.weight[usize::from(key)] = bits.max(1.0) * grow(self.qp);
        let over = bits / self.allowed;
        if retry && over > 2.0 && self.qp < MAX {
            self.qp = (self.qp + (6.0 * over.log2()).ceil()).min(MAX);
            return Some(self.qp as i32);
        }
        self.debt += bits;
        None
    }
}

fn grow(qp: f64) -> f64 {
    (qp / 6.0).exp2()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// `weight` 는 장마다의 복잡한 정도 (QP 26 에서의 비트). 보낸 비트와 QP 를 준다
    fn play(q: &mut Quality, start: Instant, gap: Duration, weights: impl IntoIterator<Item = f64>) -> Vec<(f64, i32)> {
        let size = |w: f64, qp: i32| w * grow(26.0) / grow(f64::from(qp));
        let mut out = Vec::new();
        for (n, w) in weights.into_iter().enumerate() {
            let mut qp = q.pick(false, start + gap * n as u32);
            if let Some(again) = q.done(false, (size(w, qp) / 8.0) as usize, true) {
                qp = again;
                q.done(false, (size(w, qp) / 8.0) as usize, false);
            }
            out.push((size(w, qp), qp));
        }
        out
    }

    #[test]
    fn keeps_the_bitrate_while_moving_and_sharpens_when_still() {
        let gap = Duration::from_micros(16_667);
        let start = Instant::now();
        let mut q = Quality::new(1920 * 1080, 60.0, 12_000_000);
        // 2초 내내 큰 움직임: 평균이 비트레이트에 맞고 한 장이 튀지 않는다
        let sent = play(&mut q, start, gap, vec![1_500_000.0; 120]);
        let rate = sent[30..].iter().map(|s| s.0).sum::<f64>() / 90.0 * 60.0;
        assert!((9e6..14e6).contains(&rate), "{rate}");
        assert!(sent[30..].iter().all(|s| s.0 < 600_000.0));
        // 멈추면 몇 장 안에 또렷해진다
        let still = play(&mut q, start + gap * 120, Duration::from_millis(120), [40_000.0, 20_000.0, 10_000.0, 10_000.0]);
        assert!(still.last().unwrap().1 <= MIN as i32 + 2, "{still:?}");
        // 가만히 있다가 갑자기 바뀌면 아낀 몫(0.1초)을 쓰되 그 두 배를 넘지 않는다
        let burst = play(&mut q, start + Duration::from_secs(10), gap, [9_000_000.0]);
        assert!((400_000.0..3_200_000.0).contains(&burst[0].0), "{burst:?}");
    }
}
