//! 이 컴퓨터의 화면 잡기 · 코덱 · 소리를 한 번에 재는 진단. OS 와 상관없이 어댑터의 인터페이스만 쓴다.
//!
//! 하드웨어 인코더는 CI 에 없으므로 실기기에서 이것 하나로 확인한다. 결과는 붙여 넣기 좋은 글로 찍는다.
//! 창을 띄우거나 입력을 넣거나 해상도를 바꾸지 않는다.

use std::path::Path;
use std::time::{Duration, Instant};

use thuminal_screen_core::convert::bgra_to_i420;
use thuminal_screen_core::{Capture, Codec, Codecs, Decoded, EncoderConfig, Monitor, Picture, VideoDecoder, VideoEncoder};

use crate::adapters;

const SIZES: [(u32, u32); 3] = [(1920, 1080), (2560, 1440), (3840, 2160)];
const CODECS: [Codec; 2] = [Codec::H264, Codec::Hevc];
/// 되풀이해 넣을 그림 수. 앞 그림과 한 줄에 24픽셀씩 어긋나 글이 흐르는 화면처럼 보인다
const FRAMES: usize = 4;
const SCROLL: usize = 24;
const FPS: f32 = 60.0;

/// `each` 는 하나를 재는 시간
pub fn run(save: Option<&Path>, each: Duration) -> Result<(), String> {
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    println!("thuminal-screen {} · {} {} · CPU {cores}개", env!("CARGO_PKG_VERSION"), std::env::consts::OS, std::env::consts::ARCH);

    let codecs = adapters::codecs();
    let screen = adapters::screen();
    // 꺼진 화면은 검게 잡힌다
    let _awake = screen.keep_awake();
    println!("\n[모니터]");
    let monitors = screen.monitors().unwrap_or_else(|e| {
        println!("  읽지 못했다: {e}");
        Vec::new()
    });
    for m in &monitors {
        println!("  {}", line(m));
    }
    println!("  창 크기에 맞춰 해상도 바꾸기: {}", if screen.can_fit() { "된다" } else { "안 된다" });

    println!("\n[코덱]");
    let started = Instant::now();
    let decodes: Vec<_> = codecs.decodes().into_iter().map(name).collect();
    println!("  풀 수 있는 것: {} (확인하는 데 {})", decodes.join(", "), ms(started.elapsed()));
    for l in codecs.list() {
        println!("  {l}");
    }

    println!("\n[화면 잡기 → 인코딩 → 풀기] 화면이 바뀐 때만 센다. 창을 움직이거나 영상을 틀어 두면 최대 속도가 나온다");
    for m in &monitors {
        println!("  {} {}×{}", m.name, m.width, m.height);
        match screen.open(m.id) {
            Ok(mut c) => {
                if let Err(e) = live(codecs.as_ref(), c.as_mut(), m, save, each) {
                    println!("    실패: {e}");
                }
            }
            Err(e) => println!("    잡지 못했다: {e}"),
        }
    }

    println!("\n[인코딩 · 풀기 속도] 글이 흐르는 화면을 한 장씩 넣고 나올 때까지 잰다");
    for (w, h) in SIZES {
        let pattern = pattern(w as usize, h as usize);
        for codec in CODECS {
            let at = format!("  {w}×{h} {:<5}", name(codec));
            match synthetic(codecs.as_ref(), codec, (w, h), &pattern, each) {
                Ok(text) => println!("{at} {text}"),
                Err(e) => println!("{at} 안 된다: {e}"),
            }
        }
    }

    println!("\n[소리]");
    match adapters::audio().map(|a| a.open()) {
        None => println!("  이 컴퓨터에서는 잡지 못한다"),
        Some(Err(e)) => println!("  열지 못했다: {e}"),
        Some(Ok(mut a)) => {
            let started = Instant::now();
            let (mut samples, mut peak) = (0usize, 0f32);
            while started.elapsed() < each.min(Duration::from_secs(2)) {
                match a.next(Duration::from_millis(100)) {
                    Ok(Some(s)) => {
                        samples += s.len() / 2;
                        peak = s.iter().fold(peak, |p, v| p.max(v.abs()));
                    }
                    Ok(None) => {}
                    Err(e) => {
                        println!("  끊겼다: {e}");
                        break;
                    }
                }
            }
            let got = samples as f64 / f64::from(thuminal_screen_core::AUDIO_RATE);
            println!("  {:.1}초 동안 {got:.1}초치를 받았다. 가장 큰 소리 {peak:.3} (아무것도 재생하지 않으면 0 이 맞다)", started.elapsed().as_secs_f64());
        }
    }
    println!("\n끝");
    Ok(())
}

fn line(m: &Monitor) -> String {
    let main = if m.primary { " · 주 모니터" } else { "" };
    format!("{:08x} {} {}×{} ({}, {}) 배율 {:.0}% {:.0}Hz{main}", m.id, m.name, m.width, m.height, m.x, m.y, m.scale * 100.0, m.refresh)
}

fn name(c: Codec) -> &'static str {
    match c {
        Codec::H264 => "H.264",
        Codec::Hevc => "HEVC",
    }
}

fn ms(d: Duration) -> String {
    format!("{:.1}ms", d.as_secs_f64() * 1000.0)
}

/// 잰 시간들
#[derive(Default)]
struct Times(Vec<Duration>);

impl Times {
    fn add(&mut self, d: Duration) {
        self.0.push(d);
    }

    fn mean(&self) -> Duration {
        if self.0.is_empty() { Duration::ZERO } else { self.0.iter().sum::<Duration>() / self.0.len() as u32 }
    }

    /// 평균과, 느린 5% 의 경계
    fn text(&self) -> String {
        let mut sorted = self.0.clone();
        sorted.sort();
        match sorted.get(sorted.len() * 95 / 100) {
            Some(slow) => format!("평균 {} · 느린 5% {}", ms(self.mean()), ms(*slow)),
            None => "없음".into(),
        }
    }
}

fn config(w: u32, h: u32) -> EncoderConfig {
    EncoderConfig { width: w, height: h, fps: FPS, bitrate: thuminal_screen_core::rate::Rate::for_size(w, h, FPS).current() }
}

/// 실제 화면을 잡아 끝까지 돌린다
fn live(codecs: &dyn Codecs, capture: &mut dyn Capture, m: &Monitor, save: Option<&Path>, each: Duration) -> Result<(), String> {
    let text = |e: thuminal_screen_core::ScreenError| e.to_string();
    let started = Instant::now();
    type Coder = (Codec, Box<dyn VideoEncoder>, Box<dyn VideoDecoder>);
    let mut coder: Option<Coder> = None;
    let (mut waits, mut encodes, mut decodes, mut bytes, mut first) = (Times::default(), Times::default(), Times::default(), 0, None);
    let mut seen = Decoded::default();
    let mut pixels = Vec::new();
    let mut from = Instant::now();
    let mut last_error = 0.0;
    while from.elapsed() < each {
        let asked = Instant::now();
        // 바뀌지 않는 화면이면 마지막 그림을 다시 넣어 인코더라도 잰다
        let picture = match capture.next(Duration::from_millis(50)).map_err(text)? {
            Some(p) => {
                waits.add(asked.elapsed());
                p
            }
            None => match capture.last() {
                Some(p) => p,
                None => {
                    if started.elapsed() > Duration::from_secs(3) {
                        return Err("3초 동안 첫 화면이 오지 않았다".into());
                    }
                    from = Instant::now();
                    continue;
                }
            },
        };
        if first.is_none() {
            first = Some(started.elapsed());
            let plain = picture.pixels(&mut pixels).map_err(text)?;
            if let Some(dir) = save {
                let path = dir.join(format!("monitor-{:08x}.png", m.id));
                write_png(&path, &plain).map_err(|e| format!("{} 에 쓰지 못했다: {e}", path.display()))?;
                println!("    첫 화면을 {} 에 남겼다", path.display());
            }
            println!("    {} 그림 {}×{} · 첫 장까지 {}", if picture.surface.is_some() { "GPU" } else { "CPU" }, picture.width, picture.height, ms(started.elapsed()));
            let accepts = codecs.decodes();
            let made = Instant::now();
            let (codec, encoder) = codecs.encoder_for(&picture, &accepts, config(picture.width, picture.height)).map_err(text)?;
            let decoder = codecs.decoder(codec).map_err(text)?;
            println!("    {} 인코더 {} · 디코더 {} · 만드는 데 {}", name(codec), encoder.name(), decoder.name(), ms(made.elapsed()));
            coder = Some((codec, encoder, decoder));
            from = Instant::now();
        }
        let Some((_, encoder, decoder)) = &mut coder else { continue };
        let t = Instant::now();
        let packet = encoder.encode(&picture, encodes.0.is_empty()).map_err(text)?;
        encodes.add(t.elapsed());
        if let Some(packet) = packet {
            bytes += packet.data.len();
            let t = Instant::now();
            let out = decoder.decode(&packet.data).map_err(text)?;
            decodes.add(t.elapsed());
            if let Some(out) = out {
                let plain = picture.pixels(&mut pixels).map_err(text)?;
                // 화면이 바뀌는 동안에는 한 장 앞의 것과 견줄 수 있다. 마지막 것이 뜻이 있다
                last_error = difference(&plain, &out, &mut seen);
            }
        }
    }
    println!("    잡은 길 {} · 새 화면 {}장 ({:.0}fps) · 기다린 시간 {}", capture.name(), waits.0.len(), waits.0.len() as f64 / from.elapsed().as_secs_f64(), waits.text());
    println!("    인코딩 {} · 풀기 {} · 한 장 {}KB · 원본과 밝기 차이 {last_error:.1}", encodes.text(), decodes.text(), bytes / decodes.0.len().max(1) / 1024);
    if let Some(c) = capture.cursor() {
        println!("    포인터 {}×{} (기준점 {}, {}){}", c.width, c.height, c.hot_x, c.hot_y, if c.rgba.is_empty() { " · 숨김" } else { "" });
    }
    Ok(())
}

/// 만든 그림으로 인코더와 디코더를 잰다
fn synthetic(codecs: &dyn Codecs, codec: Codec, (w, h): (u32, u32), pattern: &[u8], each: Duration) -> Result<String, String> {
    let text = |e: thuminal_screen_core::ScreenError| e.to_string();
    let stride = w as usize * 4;
    let plain: Vec<Picture<'_>> = (0..FRAMES).map(|n| Picture::new(w, h, stride, &pattern[n * SCROLL * stride..][..h as usize * stride])).collect();
    let uploaded: Option<Vec<_>> = plain.iter().map(|p| codecs.upload(p)).collect();
    let pictures: Vec<Picture<'_>> = match &uploaded {
        Some(s) => s.iter().map(|s| Picture::on_gpu(w, h, s.as_ref())).collect(),
        None => plain.clone(),
    };
    let made = Instant::now();
    let (_, mut encoder) = codecs.encoder_for(&pictures[0], &[codec], config(w, h)).map_err(text)?;
    let ready = made.elapsed();
    let mut decoder = codecs.decoder(codec).ok();
    let (mut encodes, mut decodes, mut first, mut bytes, mut skipped, mut error) = (Times::default(), Times::default(), None, 0, 0, None);
    let mut seen = Decoded::default();
    let started = Instant::now();
    let mut n = 0;
    while started.elapsed() < each {
        let t = Instant::now();
        let packet = encoder.encode(&pictures[n % FRAMES], n == 0).map_err(text)?;
        let took = t.elapsed();
        // 첫 장은 준비하는 시간이 들어 따로 적는다
        if first.is_none() {
            first = Some(took);
        } else {
            encodes.add(took);
        }
        match packet {
            Some(p) => {
                bytes += p.data.len();
                if let Some(d) = &mut decoder {
                    let t = Instant::now();
                    let out = d.decode(&p.data).map_err(text)?;
                    if n > 0 {
                        decodes.add(t.elapsed());
                    }
                    if let Some(out) = out {
                        error = Some(difference(&plain[n % FRAMES], &out, &mut seen));
                    }
                }
            }
            None => skipped += 1,
        }
        n += 1;
    }
    let fps = 1.0 / encodes.mean().as_secs_f64().max(1e-6);
    let mbps = bytes as f64 * 8.0 * f64::from(FPS) / (n - skipped).max(1) as f64 / 1e6;
    let decode = match (&decoder, error) {
        (Some(d), Some(e)) => format!("{} 풀기 {} · 밝기 차이 {e:.1}", d.name(), decodes.text()),
        (Some(d), None) => format!("{} 가 한 장도 풀지 못했다", d.name()),
        (None, _) => "이 컴퓨터는 풀지 못한다".into(),
    };
    let from = if uploaded.is_some() { "GPU" } else { "CPU" };
    Ok(format!(
        "{} ({from} 그림)\n      준비 {} · 첫 장 {} · 인코딩 {} · 최대 {fps:.0}fps · 60fps 로 {mbps:.0}Mbps · {n}장 가운데 {skipped}장 건너뜀\n      {decode}",
        encoder.name(),
        ms(ready),
        ms(first.unwrap_or_default()),
        encodes.text(),
    ))
}

/// 원본과 푼 그림의 밝기 차이 평균 (0~255). 색 형식이나 줄 수를 틀리면 크게 나온다
fn difference(p: &Picture<'_>, got: &Decoded, want: &mut Decoded) -> f64 {
    bgra_to_i420(p, want);
    if (want.width, want.height) != (got.width, got.height) {
        return 255.0;
    }
    let sum = |a: &[u8], b: &[u8]| a.iter().zip(b).map(|(a, b)| u64::from(a.abs_diff(*b))).sum::<u64>() as f64 / a.len().max(1) as f64;
    // 색 차가 뒤바뀌면 밝기만으로는 모른다
    sum(&want.y, &got.y).max(sum(&want.u, &got.u)).max(sum(&want.v, &got.v))
}

/// 어두운 바탕에 색이 다른 글줄이 있는 그림. 세로로 [`FRAMES`] 만큼 더 길다
fn pattern(w: usize, h: usize) -> Vec<u8> {
    let rows = h + FRAMES * SCROLL;
    let mut out = vec![0u8; w * rows * 4];
    let mut seed = 0x2545_f491u32;
    let mut random = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    // 글자 하나를 8×16 칸으로 보고, 칸마다 켜진 점을 무작위로 찍는다
    let glyphs: Vec<[u8; 16]> = (0..64).map(|_| std::array::from_fn(|y| if (2..13).contains(&y) { (random() & random()) as u8 & 0x7e } else { 0 })).collect();
    for (line, block) in out.chunks_mut(w * 4 * 16).enumerate() {
        let color = [[220u8, 220, 220], [120, 200, 120], [230, 160, 90], [110, 130, 240]][line % 4];
        let length = w / 8 * (40 + random() as usize % 60) / 100;
        let text: Vec<usize> = (0..length).map(|_| random() as usize % 80).collect();
        for (y, row) in block.chunks_mut(w * 4).enumerate() {
            for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let on = text.get(x / 8).and_then(|g| glyphs.get(*g)).is_some_and(|g| g[y] >> (x % 8) & 1 == 1);
                let c = if on { color } else { [30, 24, 22] };
                *px = [c[0], c[1], c[2], 255];
            }
        }
    }
    out
}

fn write_png(path: &Path, p: &Picture<'_>) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(path)?), p.width, p.height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let row = p.width as usize * 4;
    let rgb: Vec<u8> = p.data.chunks(p.stride).take(p.height as usize).flat_map(|r| r[..row].as_chunks::<4>().0.iter().flat_map(|c| [c[2], c[1], c[0]])).collect();
    encoder.write_header()?.write_image_data(&rgb)?;
    Ok(())
}
