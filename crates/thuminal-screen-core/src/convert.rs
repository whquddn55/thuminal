//! 색 변환: 화면(BGRA) → 코덱(I420, BT.709 좁은 범위).
//!
//! 색 차(U · V)는 2×2 픽셀 평균이다. 정수 고정소수점(8비트)으로 계산한다.

use crate::{Decoded, Picture};

/// `out` 을 다시 써서 채운다. 가로 · 세로가 홀수면 마지막 줄 · 칸을 버린다 (4:2:0 은 짝수만 된다)
pub fn bgra_to_i420(p: &Picture<'_>, out: &mut Decoded) {
    let (w, h) = ((p.width & !1) as usize, (p.height & !1) as usize);
    out.width = w as u32;
    out.height = h as u32;
    out.y.resize(w * h, 0);
    out.u.resize(w * h / 4, 0);
    out.v.resize(w * h / 4, 0);
    if w == 0 || h == 0 {
        return;
    }
    // 큰 화면은 가로로 나눠 함께 한다. 나눈 띠마다 줄 수는 짝수다
    let parts = if w * h > 1_000_000 { std::thread::available_parallelism().map_or(1, |n| n.get()).min(4) } else { 1 };
    let rows = (h / 2).div_ceil(parts);
    let stride = p.stride;
    let bands = p.data.chunks(rows * 2 * stride).zip(out.y.chunks_mut(rows * 2 * w)).zip(out.u.chunks_mut(rows * w / 2).zip(out.v.chunks_mut(rows * w / 2)));
    if parts == 1 {
        bands.for_each(|((src, y), (u, v))| band(src, stride, w, y, u, v));
    } else {
        std::thread::scope(|s| {
            for ((src, y), (u, v)) in bands {
                s.spawn(move || band(src, stride, w, y, u, v));
            }
        });
    }
}

/// 두 줄씩 바꾼다
fn band(src: &[u8], stride: usize, w: usize, y: &mut [u8], u: &mut [u8], v: &mut [u8]) {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") {
        // SAFETY: 이 CPU 에 AVX2 가 있는 것을 바로 위에서 봤다
        return unsafe { band_avx2(src, stride, w, y, u, v) };
    }
    rows(src, stride, w, y, u, v);
}

/// 같은 코드를 AVX2 로 컴파일한 것. 기본 명령(SSE2)에는 32비트 곱셈이 없어 몇 배 느리다
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn band_avx2(src: &[u8], stride: usize, w: usize, y: &mut [u8], u: &mut [u8], v: &mut [u8]) {
    rows(src, stride, w, y, u, v);
}

#[inline(always)]
fn rows(src: &[u8], stride: usize, w: usize, y: &mut [u8], u: &mut [u8], v: &mut [u8]) {
    for (row, ((y, u), v)) in y.chunks_exact_mut(w * 2).zip(u.chunks_exact_mut(w / 2)).zip(v.chunks_exact_mut(w / 2)).enumerate() {
        let top = &src[row * 2 * stride..][..w * 4];
        let bottom = &src[(row * 2 + 1) * stride..][..w * 4];
        let (y0, y1) = y.split_at_mut(w);
        luma(top, y0);
        luma(bottom, y1);
        chroma(top, bottom, u, v);
    }
}

// 픽셀 하나를 u32 로 읽는다. 바이트로 갈라 읽으면 컴파일러가 여러 픽셀을 묶어 셈하지 못한다
#[inline(always)]
fn luma(src: &[u8], dst: &mut [u8]) {
    for (px, y) in src.as_chunks::<4>().0.iter().zip(dst) {
        let p = u32::from_le_bytes(*px);
        let (b, g, r) = (p & 0xff, p >> 8 & 0xff, p >> 16 & 0xff);
        // 0.2126 · 0.7152 · 0.0722 에 219/255 를 곱한 값 (×65536)
        *y = ((11966 * r + 40254 * g + 4064 * b + (16 << 16) + (1 << 15)) >> 16) as u8;
    }
}

#[inline(always)]
fn chroma(top: &[u8], bottom: &[u8], u: &mut [u8], v: &mut [u8]) {
    let pairs = top.as_chunks::<4>().0.as_chunks::<2>().0.iter().zip(bottom.as_chunks::<4>().0.as_chunks::<2>().0);
    for ((t, b), (u, v)) in pairs.zip(u.iter_mut().zip(v)) {
        let px = [u32::from_le_bytes(t[0]), u32::from_le_bytes(t[1]), u32::from_le_bytes(b[0]), u32::from_le_bytes(b[1])];
        // 파랑과 빨강은 16비트씩 떨어져 있어 넷을 더해도 섞이지 않는다
        let br = (px[0] & 0xff00ff) + (px[1] & 0xff00ff) + (px[2] & 0xff00ff) + (px[3] & 0xff00ff);
        let g = ((px[0] >> 8 & 0xff) + (px[1] >> 8 & 0xff) + (px[2] >> 8 & 0xff) + (px[3] >> 8 & 0xff)) as i32;
        let (bl, r) = ((br & 0xffff) as i32, (br >> 16) as i32);
        // 네 픽셀 합이라 ×65536 / 4
        *u = ((-1649 * r - 5547 * g + 7196 * bl + (128 << 16) + (1 << 15)) >> 16) as u8;
        *v = ((7196 * r - 6536 * g - 660 * bl + (128 << 16) + (1 << 15)) >> 16) as u8;
    }
}

/// I420 → RGB 한 픽셀 (시험과 그림 저장용. 창은 GPU 가 한다)
pub fn rgb_at(d: &Decoded, x: usize, y: usize) -> [u8; 3] {
    let w = d.width as usize;
    let c = (y / 2) * (w / 2) + x / 2;
    let l = 1.164_384 * (d.y[y * w + x] as f32 - 16.0);
    let (u, v) = (d.u[c] as f32 - 128.0, d.v[c] as f32 - 128.0);
    let clamp = |f: f32| f.round().clamp(0.0, 255.0) as u8;
    [clamp(l + 1.792_741 * v), clamp(l - 0.213_249 * u - 0.532_909 * v), clamp(l + 2.112_402 * u)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_survive_round_trip() {
        for (r, g, b) in [(0, 0, 0), (255, 255, 255), (255, 0, 0), (0, 255, 0), (0, 0, 255), (120, 60, 200), (17, 180, 90)] {
            // 줄 끝에 남는 바이트가 있는 버퍼 (stride > 가로 × 4)
            let mut data = vec![9u8; 5 * 4 * 4];
            for y in 0..4 {
                for x in 0..4 {
                    data[y * 20 + x * 4..][..4].copy_from_slice(&[b, g, r, 0]);
                }
            }
            let mut out = Decoded::default();
            bgra_to_i420(&Picture::new(4, 4, 20, &data), &mut out);
            let got = rgb_at(&out, 3, 2);
            for (a, e) in got.iter().zip([r, g, b]) {
                assert!(a.abs_diff(e) <= 3, "{got:?} != {:?}", [r, g, b]);
            }
        }
    }

    #[test]
    fn large_pictures_match_small_ones() {
        // 나눠서 바꾼 큰 그림이 한 줄씩 바꾼 것과 같다
        let (w, h) = (1366usize, 770usize);
        let data: Vec<u8> = (0..w * h * 4).map(|i| (i * 31 % 251) as u8).collect();
        let mut whole = Decoded::default();
        bgra_to_i420(&Picture::new(w as u32, h as u32, w * 4, &data), &mut whole);
        for row in (0..h / 2).step_by(37).chain([h / 2 - 1]) {
            let mut two = Decoded::default();
            bgra_to_i420(&Picture::new(w as u32, 2, w * 4, &data[row * 2 * w * 4..]), &mut two);
            assert_eq!(two.y, whole.y[row * 2 * w..][..w * 2], "{row}");
            assert_eq!((&two.u[..], &two.v[..]), (&whole.u[row * w / 2..][..w / 2], &whole.v[row * w / 2..][..w / 2]), "{row}");
        }
    }

    /// `cargo test -p thuminal-screen-core -- --ignored --nocapture speed`
    #[test]
    #[ignore = "빠르기를 재기만 한다"]
    fn speed() {
        let (w, h) = (2560usize, 1440usize);
        let data: Vec<u8> = (0..w * h * 4).map(|i| (i * 31 % 251) as u8).collect();
        let (mut y, mut u, mut v) = (vec![0; w * h], vec![0; w * h / 4], vec![0; w * h / 4]);
        for (name, f) in [("기본", rows as fn(&[u8], usize, usize, &mut [u8], &mut [u8], &mut [u8])), ("고른 것", band)] {
            let at = std::time::Instant::now();
            (0..40).for_each(|_| f(&data, w * 4, w, &mut y, &mut u, &mut v));
            println!("{name}: 1440p 한 장에 {:.2}ms", at.elapsed().as_secs_f64() * 1000.0 / 40.0);
        }
    }

    #[test]
    fn odd_sizes_drop_the_last_line() {
        let data = vec![255u8; 5 * 3 * 4];
        let mut out = Decoded::default();
        bgra_to_i420(&Picture::new(5, 3, 20, &data), &mut out);
        assert_eq!((out.width, out.height, out.y.len(), out.u.len()), (4, 2, 8, 2));
        assert!(out.y.iter().all(|y| *y == 235));
    }
}
