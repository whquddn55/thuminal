//! 다른 컴퓨터가 준 파일 이름을 이 컴퓨터에서 쓸 수 있게 고친다 (원격 제어로 놓은 파일 · 클립보드로 받은 파일).

use unicode_normalization::UnicodeNormalization;

/// 파일 이름의 한도 (바이트). Linux 는 255 인데 `(1)` 을 붙일 자리를 남긴다
const LONGEST: usize = 240;

/// 확장자(점까지)를 가른다. `.bashrc` 는 이름뿐이다
pub fn split_extension(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 => name.split_at(i),
        _ => (name, ""),
    }
}

/// 이 컴퓨터에서 쓸 수 있는 이름으로 고친다
pub fn safe_file_name(name: &str, windows: bool) -> String {
    // 맥은 한글을 자모로 풀어 적기도 한다. 그대로 두면 다른 OS 에서 ㅎㅏㄴㄱㅡㄹ 로 보인다
    let mut s: String = name
        .nfc()
        // 글 방향을 뒤집는 글자는 확장자를 속여 보이게 한다
        .filter(|c| !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .map(|c| if c == '/' || c.is_control() || (windows && matches!(c, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')) { '_' } else { c })
        .collect();
    if windows {
        s.truncate(s.trim_end_matches(['.', ' ']).len());
        let stem = s.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
        let port = |p: &str| stem.strip_prefix(p).is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit());
        if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || port("COM") || port("LPT") {
            s.insert(0, '_');
        }
    }
    if matches!(s.as_str(), "" | "." | "..") {
        return "_".into();
    }
    if s.len() > LONGEST {
        let (stem, ext) = split_extension(&s);
        let ext = if ext.len() < 32 { ext } else { "" };
        let mut end = LONGEST - ext.len();
        while !stem.is_char_boundary(end.min(stem.len())) {
            end -= 1;
        }
        s = format!("{}{ext}", &stem[..end.min(stem.len())]);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_made_safe() {
        for (from, unix, windows) in [
            ("보고서.pdf", "보고서.pdf", "보고서.pdf"),
            ("\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}.txt", "한글.txt", "한글.txt"),
            ("../../etc/passwd", ".._.._etc_passwd", ".._.._etc_passwd"),
            ("..", "..", "_"),
            ("a:b?.txt", "a:b?.txt", "a_b_.txt"),
            ("a\\..\\b", "a\\..\\b", "a_.._b"),
            ("con.txt", "con.txt", "_con.txt"),
            ("com1", "com1", "_com1"),
            ("common.txt", "common.txt", "common.txt"),
            ("끝 점. ", "끝 점. ", "끝 점"),
            ("fdp.\u{202e}exe", "fdp.exe", "fdp.exe"),
        ] {
            let unix = if unix == ".." { "_" } else { unix };
            assert_eq!(safe_file_name(from, false), unix);
            assert_eq!(safe_file_name(from, true), windows);
        }
        let long = safe_file_name(&format!("{}.png", "가".repeat(200)), false);
        assert!(long.len() <= LONGEST && long.ends_with("가.png"), "{long}");
        assert_eq!(split_extension(".bashrc"), (".bashrc", ""));
        assert_eq!(split_extension("a.tar.gz"), ("a.tar", ".gz"));
    }
}
