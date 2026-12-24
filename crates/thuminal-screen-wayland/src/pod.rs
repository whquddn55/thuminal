//! PipeWire 와 주고받는 값(SPA POD)을 만들고 읽는다. C 쪽은 헤더 안의 인라인 함수로만 되어 있어 불러다 쓸 수 없다.
//!
//! 값 하나는 `[크기 u32][종류 u32][내용]` 이고 8바이트로 맞춘다. 숫자는 이 컴퓨터의 바이트 차례다.

const ID: u32 = 3;
const INT: u32 = 4;
const RECTANGLE: u32 = 10;
const FRACTION: u32 = 11;
const OBJECT: u32 = 15;
const CHOICE: u32 = 19;

const CHOICE_RANGE: u32 = 1;
const CHOICE_ENUM: u32 = 3;
const CHOICE_FLAGS: u32 = 4;

const OBJECT_FORMAT: u32 = 0x4_0003;
const OBJECT_BUFFERS: u32 = 0x4_0004;
const OBJECT_META: u32 = 0x4_0005;

pub const PARAM_ENUM_FORMAT: u32 = 3;
pub const PARAM_FORMAT: u32 = 4;
const PARAM_BUFFERS: u32 = 5;
const PARAM_META: u32 = 6;

const MEDIA_TYPE: u32 = 1;
const MEDIA_SUBTYPE: u32 = 2;
const VIDEO_FORMAT: u32 = 0x2_0001;
const VIDEO_SIZE: u32 = 0x2_0003;
const VIDEO_FRAMERATE: u32 = 0x2_0004;

const FORMAT_BGRX: u32 = 8;
const FORMAT_BGRA: u32 = 12;

pub const META_CURSOR: u32 = 5;

/// 8바이트로 맞춘 POD
pub struct Pod(Vec<u64>);

impl Pod {
    pub fn as_ptr(&self) -> *const std::ffi::c_void {
        self.0.as_ptr().cast()
    }

    #[cfg(test)]
    fn bytes(&self) -> Vec<u8> {
        self.0.iter().flat_map(|w| w.to_ne_bytes()).collect()
    }
}

fn pad(out: &mut Vec<u8>) {
    out.resize(out.len().next_multiple_of(8), 0);
}

fn words(v: &[u32]) -> Vec<u8> {
    v.iter().flat_map(|w| w.to_ne_bytes()).collect()
}

fn value(kind: u32, body: &[u8]) -> Vec<u8> {
    let mut out = words(&[body.len() as u32, kind]);
    out.extend_from_slice(body);
    pad(&mut out);
    out
}

/// 여럿 가운데 고르게 하는 값. `values` 의 첫 것이 기본값이다. `each` 는 값 하나의 바이트 수
fn choice(how: u32, kind: u32, each: u32, values: &[u32]) -> Vec<u8> {
    let mut body = words(&[how, 0, each, kind]);
    body.extend(words(values));
    value(CHOICE, &body)
}

fn object(kind: u32, id: u32, props: &[(u32, Vec<u8>)]) -> Pod {
    let mut body = words(&[kind, id]);
    for (key, v) in props {
        body.extend(words(&[*key, 0]));
        body.extend(v);
    }
    let out = value(OBJECT, &body);
    Pod(out.chunks_exact(8).map(|c| u64::from_ne_bytes(c.try_into().expect("8바이트씩 나눴다"))).collect())
}

/// 받을 수 있는 그림: BGRx · BGRA, 어떤 크기든. 프레임 수는 화면이 바뀌는 대로다
pub fn wanted_format() -> Pod {
    object(
        OBJECT_FORMAT,
        PARAM_ENUM_FORMAT,
        &[
            (MEDIA_TYPE, value(ID, &words(&[2]))),
            (MEDIA_SUBTYPE, value(ID, &words(&[1]))),
            (VIDEO_FORMAT, choice(CHOICE_ENUM, ID, 4, &[FORMAT_BGRX, FORMAT_BGRX, FORMAT_BGRA])),
            (VIDEO_SIZE, choice(CHOICE_RANGE, RECTANGLE, 8, &[1920, 1080, 1, 1, 16384, 16384])),
            (VIDEO_FRAMERATE, choice(CHOICE_RANGE, FRACTION, 8, &[60, 1, 0, 1, 1000, 1])),
        ],
    )
}

/// 버퍼는 CPU 에서 읽을 수 있는 메모리로만 받는다 (`MemPtr` · `MemFd`)
pub fn wanted_buffers() -> Pod {
    object(OBJECT_BUFFERS, PARAM_BUFFERS, &[(6, choice(CHOICE_FLAGS, INT, 4, &[1 << 1 | 1 << 2]))])
}

/// 포인터 그림을 버퍼에 함께 달라고 한다
pub fn wanted_cursor() -> Pod {
    let room = |side: u32| 28 + 20 + side * side * 4;
    object(OBJECT_META, PARAM_META, &[(1, value(ID, &words(&[META_CURSOR]))), (2, choice(CHOICE_RANGE, INT, 4, &[room(64), room(1), room(384)]))])
}

fn word(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// 정해진 그림 형식에서 크기를 읽는다
pub fn size_of_format(pod: &[u8]) -> Option<(u32, u32)> {
    if word(pod, 4)? != OBJECT || word(pod, 8)? != OBJECT_FORMAT {
        return None;
    }
    let mut at = 16;
    while let (Some(key), Some(size), Some(kind)) = (word(pod, at), word(pod, at + 8), word(pod, at + 12)) {
        if key == VIDEO_SIZE {
            // 하나로 정해졌어도 고르는 값에 싸여 올 수 있다
            let v = at + 16 + if kind == CHOICE { 16 } else { 0 };
            return Some((word(pod, v)?, word(pod, v + 4)?));
        }
        at += 16 + (size as usize).next_multiple_of(8);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    /// PipeWire 0.3.48 헤더의 `spa_pod_builder` 가 만든 바이트와 같은지 본다
    #[test]
    #[cfg(target_endian = "little")]
    fn same_as_the_c_builder() {
        assert_eq!(wanted_buffers().bytes(), hex("300000000f000000040004000500000006000000000000001400000013000000040000000000000004000000040000000600000000000000"));
        assert_eq!(
            wanted_cursor().bytes(),
            hex("500000000f000000050004000600000001000000000000000400000003000000050000000000000002000000000000001c000000130000000100000000000000040000000400000030400000340000003000090000000000")
        );
        let c = "f00000000f000000030004000300000001000000000000000400000003000000020000000000000002000000000000000400000003000000010000000000000001000200000000001c000000130000000300000000000000040000000300000008000000080000000c00000000000000";
        assert_eq!(wanted_format().bytes()[8..c.len() / 2], hex(c)[8..], "크기 말고 앞의 세 값");
    }

    #[test]
    fn reads_the_size() {
        assert_eq!(size_of_format(&wanted_format().bytes()), Some((1920, 1080)));
        let fixed = object(OBJECT_FORMAT, PARAM_FORMAT, &[(MEDIA_TYPE, value(ID, &words(&[2]))), (VIDEO_SIZE, value(RECTANGLE, &words(&[1280, 800])))]);
        assert_eq!(size_of_format(&fixed.bytes()), Some((1280, 800)));
        assert_eq!(size_of_format(&wanted_buffers().bytes()), None);
        assert_eq!(size_of_format(&fixed.bytes()[..30]), None);
    }
}
