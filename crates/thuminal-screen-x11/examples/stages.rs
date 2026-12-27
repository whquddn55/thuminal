//! 단계마다 걸리는 시간을 잰다: `cargo run --release --example stages -- <화면 번호>`
#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
fn main() {
    use std::time::{Duration, Instant};
    use thuminal_screen_core::{Codec, Codecs, Decoded, EncoderConfig, ScreenSource, convert};
    let number = std::env::args().nth(1).and_then(|a| a.parse().ok()).expect("화면 번호");
    let x = thuminal_screen_x11::X11::only(vec![number]);
    let m = x.monitors().unwrap().remove(0);
    let mut cap = x.open(m.id).unwrap();
    let c = thuminal_codec_openh264::OpenH264;
    let (_, mut enc) = c.encoder(&[Codec::H264], EncoderConfig { width: m.width, height: m.height, fps: 60.0, bitrate: 12_000_000 }).unwrap();
    let mut dec = c.decoder(Codec::H264).unwrap();
    let mut yuv = Decoded::default();
    let mut sum = [Duration::ZERO; 4];
    let (mut n, mut bytes, mut skipped) = (0u32, 0, 0);
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until {
        let t = Instant::now();
        let Some(p) = cap.next(Duration::from_millis(100)).unwrap() else { continue };
        let grabbed = Instant::now();
        convert::bgra_to_i420(&p, &mut yuv);
        let converted = Instant::now();
        let packet = enc.encode(&p, false).unwrap();
        let encoded = Instant::now();
        let Some(packet) = packet else { skipped += 1; continue };
        dec.decode(&packet.data).unwrap();
        for (s, d) in sum.iter_mut().zip([grabbed - t, converted - grabbed, encoded - converted, encoded.elapsed()]) {
            *s += d;
        }
        bytes += packet.data.len();
        n += 1;
    }
    let ms = |i: usize| sum[i].as_secs_f64() * 1e3 / n.max(1) as f64;
    println!("{n}장 (건너뜀 {skipped}) · 잡기(기다림 포함) {:.1}ms · 색 변환 {:.1}ms · 인코딩(색 변환 포함) {:.1}ms · 풀기 {:.1}ms · 장마다 {}KB", ms(0), ms(1), ms(2), ms(3), bytes / 1024 / n.max(1) as usize);
}
