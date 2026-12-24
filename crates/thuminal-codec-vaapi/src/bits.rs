//! H.264 헤더(SPS · PPS · 조각 헤더)를 비트로 쓴다 (ITU-T H.264 7.3).

/// 화면 하나의 부호화 모양. 앞 그림 하나만 보고, 넣은 차례가 곧 보일 차례다 (POC 종류 2)
#[derive(Debug, Clone, Copy)]
pub struct Shape {
    /// 100 · 77 · 66
    pub profile: u8,
    pub level: u8,
    /// 16픽셀 덩어리 수
    pub mbs: (u32, u32),
    /// 오른쪽 · 아래에서 잘라 낼 픽셀
    pub crop: (u32, u32),
}

pub const INIT_QP: i32 = 26;
/// `frame_num` 의 비트 수
pub const FRAME_NUM_BITS: u32 = 8;

impl Shape {
    pub fn cabac(&self) -> bool {
        self.profile > 66
    }

    pub fn transform8(&self) -> bool {
        self.profile >= 100
    }
}

#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    n: usize,
}

impl Bits {
    fn u(&mut self, count: u32, value: u32) {
        for i in (0..count).rev() {
            if self.n.is_multiple_of(8) {
                self.bytes.push(0);
            }
            *self.bytes.last_mut().expect("바로 위에서 넣었다") |= ((value >> i & 1) as u8) << (7 - self.n % 8);
            self.n += 1;
        }
    }

    fn ue(&mut self, value: u32) {
        let len = (value + 1).ilog2();
        self.u(len, 0);
        self.u(len + 1, value + 1);
    }

    fn se(&mut self, value: i32) {
        self.ue(if value > 0 { value as u32 * 2 - 1 } else { value.unsigned_abs() * 2 });
    }

    /// 끝 표시 1과 남는 자리를 0으로
    fn trail(mut self) -> Self {
        self.u(1, 1);
        while !self.n.is_multiple_of(8) {
            self.u(1, 0);
        }
        self
    }

    /// 시작 표시를 앞에 붙이고, 안에 시작 표시처럼 보이는 바이트가 없게 03 을 끼운다. 바이트와 비트 수를 준다
    fn nal(self, head: u8) -> (Vec<u8>, usize) {
        let mut out = vec![0, 0, 0, 1, head];
        let mut zeros = 0;
        for b in &self.bytes {
            if zeros >= 2 && *b <= 3 {
                out.push(3);
                zeros = 0;
            }
            out.push(*b);
            zeros = if *b == 0 { zeros + 1 } else { 0 };
        }
        let spare = self.bytes.len() * 8 - self.n;
        let bits = out.len() * 8 - spare;
        (out, bits)
    }
}

/// SPS 와 PPS
pub fn parameters(s: Shape) -> Vec<u8> {
    let mut b = Bits::default();
    b.u(8, s.profile.into());
    // 66 은 제한된 기본형이다 (set0 · set1)
    b.u(8, if s.profile == 66 { 0b1100_0000 } else { 0 });
    b.u(8, s.level.into());
    b.ue(0);
    if s.profile >= 100 {
        b.ue(1); // 4:2:0
        b.ue(0);
        b.ue(0);
        b.u(2, 0);
    }
    b.ue(FRAME_NUM_BITS - 4);
    b.ue(2); // POC 종류
    b.ue(1); // 참조 그림 수
    b.u(1, 0);
    b.ue(s.mbs.0 - 1);
    b.ue(s.mbs.1 - 1);
    b.u(2, 0b11); // 프레임만, 8×8 직접 추론
    if s.crop == (0, 0) {
        b.u(1, 0);
    } else {
        b.u(1, 1);
        b.ue(0);
        b.ue(s.crop.0 / 2);
        b.ue(0);
        b.ue(s.crop.1 / 2);
    }
    b.u(1, 1); // VUI
    b.u(2, 0);
    b.u(1, 1);
    b.u(3, 5);
    b.u(1, 0); // 좁은 범위
    b.u(1, 1);
    b.u(24, 0x01_01_01); // BT.709
    b.u(1, 0);
    b.u(1, 0);
    b.u(2, 0);
    b.u(1, 0);
    // 차례를 바꾸지 않으니 받는 대로 보이라고 알린다
    b.u(1, 1);
    b.u(1, 1);
    b.ue(0);
    b.ue(0);
    b.ue(15);
    b.ue(15);
    b.ue(0);
    b.ue(1);
    let mut out = b.trail().nal(0x67).0;

    let mut b = Bits::default();
    b.ue(0);
    b.ue(0);
    b.u(1, s.cabac().into());
    b.u(1, 0);
    b.ue(0);
    b.ue(0);
    b.ue(0);
    b.u(3, 0);
    b.se(INIT_QP - 26);
    b.se(0);
    b.se(0);
    b.u(3, 0b100); // 조각마다 디블로킹을 정한다
    if s.transform8() {
        b.u(1, 1);
        b.u(1, 0);
        b.se(0);
    }
    out.extend(b.trail().nal(0x68).0);
    out
}

/// 조각 헤더. 뒤에 드라이버가 화소를 잇는다. `idr` 이면 그 번호
pub fn slice(s: Shape, idr: Option<u16>, frame_num: u32, qp: i32) -> (Vec<u8>, usize) {
    let mut b = Bits::default();
    b.ue(0);
    b.ue(if idr.is_some() { 7 } else { 5 });
    b.ue(0);
    b.u(FRAME_NUM_BITS, frame_num);
    match idr {
        Some(id) => {
            b.ue(id.into());
            b.u(2, 0);
        }
        None => {
            b.u(2, 0); // 참조 수 · 차례를 바꾸지 않는다
            b.u(1, 0);
            if s.cabac() {
                b.ue(0);
            }
        }
    }
    b.se(qp - INIT_QP);
    b.ue(0);
    b.se(0);
    b.se(0);
    b.nal(if idr.is_some() { 0x65 } else { 0x61 })
}

/// 이 크기와 빠르기를 담는 가장 낮은 레벨 (표 A-1)
pub fn level((w, h): (u32, u32), fps: f32) -> u8 {
    let size = w * h;
    let speed = size as f32 * fps;
    [(31, 108_000.0, 3600), (40, 245_760.0, 8192), (42, 522_240.0, 8704), (51, 983_040.0, 36_864), (52, 2_073_600.0, 36_864), (60, 4_177_920.0, 139_264), (61, 8_355_840.0, 139_264)]
        .into_iter()
        .find(|(_, mbs, max)| speed <= *mbs && size <= *max)
        .map_or(62, |(l, ..)| l)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_exp_golomb_and_escapes_start_codes() {
        let mut b = Bits::default();
        (0..4).for_each(|v| b.ue(v));
        [1, -1, 2].into_iter().for_each(|v| b.se(v));
        // 1 010 011 00100 010 011 00100
        assert_eq!((b.n, &b.bytes[..]), (23, &[0b1010_0110, 0b0100_0100, 0b1100_1000][..]));

        let mut b = Bits::default();
        b.u(32, 1);
        b.u(5, 0b10101);
        let (bytes, bits) = b.nal(0x65);
        assert_eq!(bytes, [0, 0, 0, 1, 0x65, 0, 0, 3, 0, 1, 0b1010_1000]);
        assert_eq!(bits, 10 * 8 + 5);
    }

    #[test]
    fn picks_levels_by_size_and_speed() {
        assert_eq!(level((80, 45), 30.0), 31);
        assert_eq!(level((120, 68), 60.0), 42);
        assert_eq!(level((160, 90), 60.0), 51);
        assert_eq!(level((240, 135), 60.0), 52);
    }
}
