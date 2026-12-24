//! 클립보드의 비트맵(`CF_DIB` · `CF_DIBV5`: 파일 머리가 없는 BMP)과 PNG 를 서로 바꾼다.
//!
//! 다른 프로그램이 준 메모리라 머리에 적힌 크기를 믿지 않는다. 읽는 곳마다 범위를 본다.

/// 이보다 큰 그림은 바꾸지 않는다
const MAX_PIXELS: usize = 100_000_000;

const BI_RGB: u32 = 0;
const BI_BITFIELDS: u32 = 3;
const BI_ALPHABITFIELDS: u32 = 6;

/// `BITMAPV5HEADER` 의 길이
const V5: usize = 124;

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at.checked_add(2)?)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

/// 화소에서 색 하나를 꺼내 0~255 로 맞춘다
#[derive(Clone, Copy)]
struct Channel {
    mask: u32,
    shift: u32,
    max: u32,
}

impl Channel {
    fn new(mask: u32) -> Self {
        let shift = if mask == 0 { 0 } else { mask.trailing_zeros() };
        Self { mask, shift, max: mask >> shift }
    }

    fn of(self, pixel: u32) -> u8 {
        let v = (pixel & self.mask) >> self.shift;
        match self.max {
            0 => 0,
            255 => v as u8,
            max => (u64::from(v) * 255 / u64::from(max)) as u8,
        }
    }
}

/// 다루지 않는 모양(압축된 비트맵 등)이거나 머리와 내용이 맞지 않으면 None
pub fn to_png(dib: &[u8]) -> Option<Vec<u8>> {
    let head = u32_at(dib, 0)? as usize;
    if !(40..=V5).contains(&head) || dib.len() < head {
        return None;
    }
    let (width, height) = (u32_at(dib, 4)? as i32, u32_at(dib, 8)? as i32);
    let (bits, compression, used) = (u16_at(dib, 14)?, u32_at(dib, 16)?, u32_at(dib, 32)? as usize);
    let (w, h) = (usize::try_from(width).ok()?, height.unsigned_abs() as usize);
    if w == 0 || h == 0 || w.checked_mul(h)? > MAX_PIXELS || !matches!(bits, 1 | 4 | 8 | 16 | 24 | 32) {
        return None;
    }
    let fields = match compression {
        BI_RGB => false,
        BI_BITFIELDS | BI_ALPHABITFIELDS if matches!(bits, 16 | 32) => true,
        _ => return None,
    };

    // 색 자리(마스크) → 색 표 → 화소 차례다
    let mut at = head;
    let mut masks = if bits == 16 { [0x7c00, 0x03e0, 0x001f, 0] } else { [0x00ff_0000, 0x0000_ff00, 0x0000_00ff, 0] };
    if fields {
        // 짧은 머리는 바로 뒤에, 긴 머리는 안에 색 자리를 적는다. 어느 쪽이든 40번째 바이트다
        let count = if head >= 56 || compression == BI_ALPHABITFIELDS { 4 } else { 3 };
        for (i, m) in masks.iter_mut().take(count).enumerate() {
            *m = u32_at(dib, 40 + i * 4)?;
        }
        if head == 40 {
            at += count * 4;
        }
    } else if bits == 32 && head >= 56 && u32_at(dib, 52)? == 0xff00_0000 {
        // 압축을 BI_RGB 로 적고도 투명도를 담는 프로그램이 있다
        masks[3] = 0xff00_0000;
    }
    let colors = if bits <= 8 {
        let all = 1usize << bits;
        if used == 0 { all } else { used.min(all) }
    } else if used <= 256 {
        // 화소에 색을 바로 적은 그림에도 참고용 색 표가 붙을 수 있다
        used
    } else {
        0
    };
    let stride = w.checked_mul(bits as usize)?.checked_add(31)? / 32 * 4;
    let size = stride.checked_mul(h)?;
    // 긴 머리에 이미 적은 색 자리를 그 뒤에 한 번 더 적는 프로그램이 있다 (Windows 가 스스로 바꿔 만든 것도 그렇다)
    if fields && head >= 52 && dib.len() >= at + 12 + colors * 4 + size && dib[at..at + 12] == dib[40..52] {
        at += 12;
    }
    let table = dib.get(at..at.checked_add(colors * 4)?)?.as_chunks::<4>().0;
    at += colors * 4;
    let rows = dib.get(at..at.checked_add(size)?)?;

    let [r, g, b, a] = masks.map(Channel::new);
    let mut out = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        // 높이가 양수면 맨 아랫줄부터 적혀 있다
        let row = &rows[stride * if height > 0 { h - 1 - y } else { y }..][..stride];
        let mut put = |p: u32| out.extend([r.of(p), g.of(p), b.of(p), a.of(p)]);
        match bits {
            32 => row.as_chunks::<4>().0.iter().take(w).for_each(|p| put(u32::from_le_bytes(*p))),
            24 => row.as_chunks::<3>().0.iter().take(w).for_each(|p| put(u32::from_le_bytes([p[0], p[1], p[2], 0]))),
            16 => row.as_chunks::<2>().0.iter().take(w).for_each(|p| put(u16::from_le_bytes(*p).into())),
            _ => {
                for x in 0..w {
                    let bit = x * bits as usize;
                    let i = row[bit / 8] >> (8 - bits as usize - bit % 8) & (0xffu16 >> (8 - bits)) as u8;
                    // 표에 없는 색은 검정으로 본다
                    put(table.get(i as usize).map_or(0, |c| u32::from_le_bytes([c[0], c[1], c[2], 0])));
                }
            }
        }
    }
    // 투명도 자리를 두고도 채우지 않는(모두 0) 프로그램이 많다. 그대로 믿으면 아무것도 보이지 않는다
    let alpha = |v: u8| out.as_chunks::<4>().0.iter().all(|p| p[3] == v);
    if a.mask == 0 || alpha(0) || alpha(255) {
        let rgb: Vec<u8> = out.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
        encode(w, h, png::ColorType::Rgb, &rgb)
    } else {
        encode(w, h, png::ColorType::Rgba, &out)
    }
}

fn encode(w: usize, h: usize, color: png::ColorType, pixels: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut e = png::Encoder::new(&mut out, w as u32, h as u32);
    e.set_color(color);
    e.set_depth(png::BitDepth::Eight);
    e.set_compression(png::Compression::Fast);
    let mut w = e.write_header().ok()?;
    w.write_image_data(pixels).ok()?;
    w.finish().ok()?;
    Some(out)
}

/// PNG 를 읽지 못하는 프로그램이 받을 `CF_DIBV5`. Windows 가 여기서 `CF_DIB` · `CF_BITMAP` 도 만들어 준다
pub fn from_png(png: &[u8]) -> Option<Vec<u8>> {
    let mut d = png::Decoder::new(std::io::Cursor::new(png));
    d.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
    let mut reader = d.read_info().ok()?;
    let (w, h) = (reader.info().width as usize, reader.info().height as usize);
    if w == 0 || h == 0 || w.checked_mul(h)? > MAX_PIXELS || w > i32::MAX as usize || h > i32::MAX as usize {
        return None;
    }
    let mut pixels = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut pixels).ok()?;
    let step = match info.color_type {
        png::ColorType::Rgba => 4,
        png::ColorType::GrayscaleAlpha => 2,
        _ => return None,
    };

    let size = w * h * 4;
    let mut out = Vec::with_capacity(V5 + size);
    for v in [V5 as u32, w as u32, h as u32, 1 | 32 << 16, BI_BITFIELDS, size as u32, 0, 0, 0, 0] {
        out.extend(v.to_le_bytes());
    }
    // 색 자리와 색 공간("sRGB")
    for v in [0x00ff_0000u32, 0x0000_ff00, 0x0000_00ff, 0xff00_0000, 0x7352_4742] {
        out.extend(v.to_le_bytes());
    }
    // 끝점과 감마는 sRGB 면 쓰지 않는다
    out.resize(108, 0);
    // LCS_GM_IMAGES
    out.extend(4u32.to_le_bytes());
    out.resize(V5, 0);
    for row in pixels.chunks_exact(info.line_size).take(h).rev() {
        for p in row.chunks_exact(step).take(w) {
            let (r, g, b, a) = if step == 4 { (p[0], p[1], p[2], p[3]) } else { (p[0], p[0], p[0], p[1]) };
            out.extend([b, g, r, a]);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (너비, 높이, 색 종류, 화소)
    fn decode(png: &[u8]) -> (u32, u32, png::ColorType, Vec<u8>) {
        let mut r = png::Decoder::new(std::io::Cursor::new(png)).read_info().unwrap();
        let mut px = vec![0; r.output_buffer_size().unwrap()];
        let i = r.next_frame(&mut px).unwrap();
        (i.width, i.height, i.color_type, px)
    }

    /// 40바이트 머리
    fn info(w: i32, h: i32, bits: u16, compression: u32, used: u32) -> Vec<u8> {
        let mut b = Vec::new();
        for v in [40, w as u32, h as u32, 1 | u32::from(bits) << 16, compression, 0, 0, 0, used, 0] {
            b.extend(v.to_le_bytes());
        }
        b
    }

    fn words(b: &mut Vec<u8>, v: &[u32]) {
        v.iter().for_each(|v| b.extend(v.to_le_bytes()));
    }

    #[test]
    fn round_trip_keeps_transparency() {
        // 3x2, 줄마다 다르고 반투명이 섞였다
        let px: Vec<u8> = vec![255, 0, 0, 255, 0, 255, 0, 128, 0, 0, 255, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        let png = encode(3, 2, png::ColorType::Rgba, &px).unwrap();
        let dib = from_png(&png).unwrap();
        assert_eq!(dib.len(), V5 + 24);
        assert_eq!(dib[V5..V5 + 4], [3, 2, 1, 4], "맨 아랫줄부터, 파랑부터 적는다");
        assert_eq!(decode(&to_png(&dib).unwrap()), (3, 2, png::ColorType::Rgba, px));
        // 회색 · 16비트 PNG 도 넣는다
        let gray = encode(2, 1, png::ColorType::Grayscale, &[10, 200]).unwrap();
        assert_eq!(decode(&to_png(&from_png(&gray).unwrap()).unwrap()), (2, 1, png::ColorType::Rgb, vec![10, 10, 10, 200, 200, 200]));
        assert_eq!(from_png(b"not a png"), None);
    }

    #[test]
    fn reads_what_programs_make() {
        // 24비트, 아래에서 위로. 줄은 4바이트로 맞춘다
        let mut b = info(1, 2, 24, 0, 0);
        b.extend([3, 2, 1, 0, 6, 5, 4, 0]);
        assert_eq!(decode(&to_png(&b).unwrap()), (1, 2, png::ColorType::Rgb, vec![4, 5, 6, 1, 2, 3]));
        // 위에서 아래로(높이가 음수), 32비트. 넷째 바이트는 뜻이 없다
        let mut b = info(1, -2, 32, 0, 0);
        words(&mut b, &[0x0001_0203, 0x0004_0506]);
        assert_eq!(decode(&to_png(&b).unwrap()).3, [1, 2, 3, 4, 5, 6]);
        // 16비트 5-6-5: 색 자리가 머리 뒤에 있다
        let mut b = info(1, 1, 16, 3, 0);
        words(&mut b, &[0xf800, 0x07e0, 0x001f]);
        b.extend([0x00, 0xf8, 0, 0]);
        assert_eq!(decode(&to_png(&b).unwrap()).3, [255, 0, 0]);
        // 색 표: 1비트와 8비트
        let mut b = info(9, 1, 1, 0, 0);
        words(&mut b, &[0x0000_0000, 0x00ff_ffff]);
        b.extend([0b1010_0000, 0b1000_0000, 0, 0]);
        let got = decode(&to_png(&b).unwrap()).3;
        assert_eq!(got.as_chunks::<3>().0.iter().map(|p| p[0] / 255).collect::<Vec<_>>(), [1, 0, 1, 0, 0, 0, 0, 0, 1]);
        let mut b = info(2, 1, 8, 0, 2);
        words(&mut b, &[0x0011_2233, 0x0044_5566]);
        b.extend([1, 7, 0, 0]);
        assert_eq!(decode(&to_png(&b).unwrap()).3, [0x44, 0x55, 0x66, 0, 0, 0], "표에 없는 색은 검정이다");
    }

    #[test]
    fn quirks_of_long_headers() {
        let png = encode(2, 1, png::ColorType::Rgba, &[9, 8, 7, 100, 6, 5, 4, 200]).unwrap();
        let dib = from_png(&png).unwrap();
        // 색 자리를 머리 뒤에 한 번 더 적은 것
        let mut twice = dib[..V5].to_vec();
        twice.extend(&dib[40..52]);
        twice.extend(&dib[V5..]);
        assert_eq!(to_png(&twice), to_png(&dib));
        // 투명도 자리만 두고 채우지 않은 것은 불투명하다
        let mut blank = dib.clone();
        blank[V5 + 3] = 0;
        blank[V5 + 7] = 0;
        assert_eq!(decode(&to_png(&blank).unwrap()), (2, 1, png::ColorType::Rgb, vec![9, 8, 7, 6, 5, 4]));
        // 메모리는 크기를 올려 잡혀 뒤에 남는 것이 붙는다
        let mut padded = dib.clone();
        padded.extend([0xaa; 13]);
        assert_eq!(to_png(&padded), to_png(&dib));
    }

    #[test]
    fn never_trusts_the_header() {
        let mut ok = info(4, 4, 32, 0, 0);
        ok.extend([7; 64]);
        assert!(to_png(&ok).is_some());
        // 어디서 잘려도, 어느 바이트가 무엇이어도 멈추지 않는다
        for n in 0..ok.len() {
            assert_eq!(to_png(&ok[..n]), None, "{n}");
        }
        for base in [ok, from_png(&encode(3, 3, png::ColorType::Rgba, &[5; 36]).unwrap()).unwrap()] {
            for at in 0..base.len().min(V5) {
                for v in [0, 1, 0x7f, 0x80, 0xff] {
                    let mut b = base.clone();
                    b[at] = v;
                    to_png(&b);
                }
            }
            for at in (0..40).step_by(4) {
                for v in [u32::MAX, i32::MAX as u32, i32::MIN as u32, 0x1000_0000] {
                    let mut b = base.clone();
                    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
                    to_png(&b);
                }
            }
        }
    }
}
