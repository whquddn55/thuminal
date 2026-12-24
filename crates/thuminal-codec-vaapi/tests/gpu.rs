//! 이 컴퓨터의 그래픽 카드로 인코딩해 본다. CI 와 그래픽 카드가 없는 컴퓨터에서는 건너뛴다.
#![cfg(target_os = "linux")]

use std::sync::Arc;
use std::time::{Duration, Instant};

use thuminal_codec_openh264::OpenH264;
use thuminal_codec_vaapi::{Vaapi, check};
use thuminal_screen_core::{Codec, Codecs, EncoderConfig, Picture};

#[test]
fn falls_back_to_software_when_the_check_fails() {
    let codecs = Vaapi::new(Arc::new(OpenH264), || false);
    let config = EncoderConfig { width: 320, height: 240, fps: 30.0, bitrate: 1_000_000 };
    let (codec, mut enc) = codecs.encoder(&[Codec::H264], config).unwrap();
    let data = vec![90u8; 320 * 240 * 4];
    let p = enc.encode(&Picture::new(320, 240, 320 * 4, &data), true).unwrap().unwrap();
    assert!(p.key && codecs.decoder(codec).unwrap().decode(&p.data).unwrap().is_some());
}

/// 화면 글처럼 잔 무늬를 `shift` 줄만큼 밀어 올린 그림
fn text(w: usize, h: usize, shift: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let (row, line) = ((y + shift) / 18, (y + shift) % 18);
            let ink = line < 12 && x > 40 && (x / 9 * 7919 + row * 104_729 + line / 2 * 31 + x % 9 / 2 * 17) % 5 < 2 && (x / 9 + row * 3) % 7 != 0;
            out.extend_from_slice(if ink { &[30, 30, 30, 0] } else { &[250, 248, 245, 0] });
        }
    }
    out
}

#[test]
fn encodes_on_the_graphics_card() {
    if let Err(e) = check(&OpenH264) {
        eprintln!("그래픽 카드로 인코딩할 수 없어 건너뛴다: {e}");
        return;
    }
    let codecs = Vaapi::new(Arc::new(OpenH264), || true);
    let (w, h, fps) = (1920usize, 1080usize, 60.0f32);
    let (codec, mut enc) = codecs.encoder(&[Codec::H264], EncoderConfig { width: w as u32, height: h as u32, fps, bitrate: 12_000_000 }).unwrap();
    let mut dec = codecs.decoder(codec).unwrap();
    // 글이 한 장에 24픽셀씩 흐른다. 300장이면 frame_num 이 한 바퀴 넘게 돈다
    let pictures: Vec<_> = (0..6).map(|n| text(w, h, n * 24)).collect();
    let (gap, start) = (Duration::from_secs_f32(1.0 / fps), Instant::now());
    let (mut bytes, mut busy) = (0, Duration::ZERO);
    for n in 0..300usize {
        std::thread::sleep((start + gap * n as u32).saturating_duration_since(Instant::now()));
        let i = [0, 1, 2, 3, 4, 5, 4, 3, 2, 1][n % 10];
        let at = Instant::now();
        let p = enc.encode(&Picture::new(w as u32, h as u32, w * 4, &pictures[i]), false).unwrap().unwrap();
        busy += at.elapsed();
        assert_eq!(p.key, n == 0);
        bytes += p.data.len();
        let d = dec.decode(&p.data).unwrap().expect("바로 풀린다");
        assert_eq!((d.width as usize, d.height as usize), (w, h));
        // 멀리 흘러간 뒤에도 앞 그림이 어긋나 쌓이지 않는다
        if n % 50 == 49 {
            let off: u64 = (0..w * h).step_by(97).map(|i2| {
                let px = &pictures[i][i2 * 4..];
                let want = (4064 * px[0] as u32 + 40254 * px[1] as u32 + 11966 * px[2] as u32 + (16 << 16)) >> 16;
                u64::from(d.y[i2].abs_diff(want as u8))
            }).sum();
            let off = off as f64 / (w * h / 97) as f64;
            println!("{n}번째 장: 평균 {off:.1} 만큼 다르다");
            assert!(off < 25.0, "{n}: {off}");
        }
    }
    // 길에 싣는 양은 흐른 시간으로, 화질을 아끼지 않았는지는 장 수로 본다. 바쁜 컴퓨터는 60장을 따라가지 못해 흐른 시간이 길다
    let mbps = |seconds: f64| bytes as f64 * 8.0 / seconds / 1e6;
    let (sent, drawn) = (mbps(start.elapsed().as_secs_f64()), mbps(300.0 / f64::from(fps)));
    println!("{sent:.1}Mbps (60장이면 {drawn:.1}Mbps), 한 장에 {:.1}ms", busy.as_secs_f64() * 1000.0 / 300.0);
    assert!(sent < 16.0 && drawn > 4.0, "{sent} {drawn}");
}
