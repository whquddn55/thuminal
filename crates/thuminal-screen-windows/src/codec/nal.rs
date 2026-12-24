//! Annex B 비트스트림 훑기 (00 00 01 로 나뉜 조각들).

use thuminal_screen_core::Codec;

/// 조각마다 (시작 부호의 자리, 조각의 첫 바이트)
fn units(data: &[u8]) -> impl Iterator<Item = (usize, u8)> + '_ {
    data.windows(4).enumerate().filter(|(_, w)| w[..3] == [0, 0, 1]).map(|(i, w)| (i, w[3]))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// 앞 프레임 없이 풀리는 그림
    Key,
    Picture,
    /// 풀 때 필요한 머리말 (SPS)
    Header,
    Other,
}

fn kind(codec: Codec, first: u8) -> Kind {
    match codec {
        Codec::H264 => match first & 31 {
            5 => Kind::Key,
            1..=4 => Kind::Picture,
            7 => Kind::Header,
            _ => Kind::Other,
        },
        Codec::Hevc => match (first >> 1) & 63 {
            16..=21 => Kind::Key,
            0..=9 => Kind::Picture,
            33 => Kind::Header,
            _ => Kind::Other,
        },
    }
}

pub fn is_annex_b(data: &[u8]) -> bool {
    data.starts_with(&[0, 0, 1]) || data.starts_with(&[0, 0, 0, 1])
}

pub fn is_key(codec: Codec, data: &[u8]) -> bool {
    units(data).any(|(_, b)| kind(codec, b) == Kind::Key)
}

pub fn has_header(codec: Codec, data: &[u8]) -> bool {
    units(data).any(|(_, b)| kind(codec, b) == Kind::Header)
}

/// 프레임마다 나눈다. 프레임 하나가 조각 하나인 것(내장 견본)만 된다
pub fn frames(codec: Codec, data: &[u8]) -> Vec<&[u8]> {
    let ends: Vec<usize> = units(data).filter(|(_, b)| matches!(kind(codec, *b), Kind::Key | Kind::Picture)).map(|(i, _)| i).skip(1).chain([data.len()]).collect();
    let mut from = 0;
    ends.into_iter().map(|to| &data[std::mem::replace(&mut from, to)..to]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_frames_and_headers() {
        for (codec, data) in [(Codec::H264, &include_bytes!("sample.h264")[..]), (Codec::Hevc, &include_bytes!("sample.h265")[..])] {
            assert!(is_annex_b(data) && has_header(codec, data));
            let list = frames(codec, data);
            assert_eq!(list.len(), 4);
            assert_eq!(list.iter().map(|f| is_key(codec, f)).collect::<Vec<_>>(), [true, false, false, false]);
            assert_eq!(list.concat(), data);
            assert!(has_header(codec, list[0]) && !has_header(codec, list[1]));
        }
    }
}
