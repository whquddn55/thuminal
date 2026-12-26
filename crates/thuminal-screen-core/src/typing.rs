//! 글자를 자판의 키로 푼다. 폰 자판은 자리가 아니라 다 만든 글자를 주는데, 글자를 그대로 넣지 못하는 상대([`crate::wire::Can::text`])에는
//! 키로 보내야 한다. 영문은 미국 자판, 한글은 두벌식으로 풀고, 한글은 상대가 한글 상태여야 글자가 된다.

use crate::keys::by_code;

/// 키 한 번: HID 번호와, Shift 를 함께 누르는지
pub type Stroke = (u16, bool);

/// 한 번에 넣을 수 있는 글의 한도 (글자 수)
pub const MOST: usize = 4096;

const INITIAL: [&str; 19] = ["r", "R", "s", "e", "E", "f", "a", "q", "Q", "t", "T", "d", "w", "W", "c", "z", "x", "v", "g"];
const MEDIAL: [&str; 21] = ["k", "o", "i", "O", "j", "p", "u", "P", "h", "hk", "ho", "hl", "y", "n", "nj", "np", "nl", "b", "m", "ml", "l"];
const FINAL: [&str; 28] =
    ["", "r", "R", "rt", "s", "sw", "sg", "e", "f", "fr", "fa", "fq", "ft", "fx", "fv", "fg", "a", "q", "qt", "t", "T", "d", "w", "c", "z", "x", "v", "g"];
/// ㄱ(U+3131) 부터 ㅎ 까지, 이어서 ㅏ 부터 ㅣ 까지
const CONSONANT: [&str; 30] =
    ["r", "R", "rt", "s", "sw", "sg", "e", "E", "f", "fr", "fa", "fq", "ft", "fx", "fv", "fg", "a", "q", "Q", "qt", "t", "T", "d", "w", "W", "c", "z", "x", "v", "g"];

/// 이 글을 치는 키들. 자판에 없는 글자(그림 글자, 한자 등)는 건너뛰고 그 수를 함께 준다
pub fn strokes(text: &str) -> (Vec<Stroke>, usize) {
    let mut out = Vec::new();
    let mut skipped = 0;
    for c in text.chars() {
        let before = out.len();
        for k in latin(c).chars() {
            out.extend(key(k));
        }
        skipped += usize::from(out.len() == before);
    }
    (out, skipped)
}

/// 한글이면 두벌식 자리의 영문자들, 아니면 그대로
fn latin(c: char) -> String {
    let n = c as u32;
    match n {
        0xac00..=0xd7a3 => {
            let i = (n - 0xac00) as usize;
            [INITIAL[i / 588], MEDIAL[i % 588 / 28], FINAL[i % 28]].concat()
        }
        0x3131..=0x314e => CONSONANT[(n - 0x3131) as usize].into(),
        0x314f..=0x3163 => MEDIAL[(n - 0x314f) as usize].into(),
        _ => c.to_string(),
    }
}

/// 미국 자판에서 이 글자를 내는 키
fn key(c: char) -> Option<Stroke> {
    const PLAIN: &str = "-=[]\\;'`,./";
    const SHIFTED: &str = "_+{}|:\"~<>?";
    const CODES: [&str; 11] = ["Minus", "Equal", "BracketLeft", "BracketRight", "Backslash", "Semicolon", "Quote", "Backquote", "Comma", "Period", "Slash"];
    let digit = |i: usize| 0x1e + ((i + 9) % 10) as u16;
    let code = |name: &str| by_code(name).map(|k| k.hid);
    Some(match c {
        'a'..='z' => (0x04 + (c as u16 - 'a' as u16), false),
        'A'..='Z' => (0x04 + (c as u16 - 'A' as u16), true),
        '0'..='9' => (digit(c as usize - '0' as usize), false),
        ' ' | '\u{a0}' => (code("Space")?, false),
        '\n' => (code("Enter")?, false),
        '\t' => (code("Tab")?, false),
        _ => {
            if let Some(i) = ")!@#$%^&*(".find(c) {
                (digit(i), true)
            } else if let Some(i) = PLAIN.find(c) {
                (code(CODES[i])?, false)
            } else {
                (code(CODES[SHIFTED.find(c)?])?, true)
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 다시 영문자로 읽어 견준다
    fn typed(text: &str) -> String {
        let (keys, skipped) = strokes(text);
        assert_eq!(skipped, 0, "{text}");
        keys.iter().map(|(hid, shift)| (' '..='~').find(|c| key(*c) == Some((*hid, *shift))).unwrap()).collect()
    }

    #[test]
    fn hangul_becomes_two_set_keys() {
        assert_eq!(typed("안녕"), "dkssud");
        assert_eq!(typed("값을 봬요"), "rkqtdmf qhody");
        assert_eq!(typed("뷁쒜ㅋㅋㅠㄳ"), "qnpfrTnpzzbrt");
    }

    #[test]
    fn every_printable_letter_has_one_key() {
        let all: String = (' '..='~').collect();
        assert_eq!(typed(&all), all);
        assert_eq!(strokes("0!\n"), (vec![(0x27, false), (0x1e, true), (0x28, false)], 0));
        assert_eq!(strokes("가😀漢"), (vec![(0x15, false), (0x0e, false)], 2));
    }
}
