//! 클립보드 형식의 바이트 모양: 글 · HTML · 파일 목록 · PNG. 그림(DIB)은 `dib` 에 있다.
//!
//! 다른 프로그램이 준 메모리다. 크기를 올려 잡아 뒤에 쓰레기가 붙기도 하고, 적힌 자리가 틀리기도 한다.

use std::path::PathBuf;

/// `CF_UNICODETEXT`: NUL 까지의 UTF-16, 줄바꿈은 CRLF
pub fn text_from(b: &[u8]) -> String {
    let wide: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).take_while(|c| *c != 0).collect();
    String::from_utf16_lossy(&wide).replace("\r\n", "\n")
}

pub fn text_to(text: &str) -> Vec<u8> {
    wide(&text.replace("\r\n", "\n").replace('\n', "\r\n"))
}

/// NUL 로 끝나는 UTF-16
fn wide(s: &str) -> Vec<u8> {
    s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

const OPEN: &str = "<!--StartFragment-->";
const CLOSE: &str = "<!--EndFragment-->";

/// `HTML Format`(CF_HTML): 자리를 적은 ASCII 머리 뒤에 UTF-8 HTML 이 온다. 고른 조각만이 아니라 글꼴 · 색이 든 앞뒤까지 준다
pub fn html_from(b: &[u8]) -> Option<String> {
    let b = b.split(|c| *c == 0).next()?;
    let head = String::from_utf8_lossy(&b[..b.iter().position(|c| *c == b'<')?]);
    // 없는 자리는 -1 로 적는다. 그러면 수로 읽히지 않는다
    let at = |key: &str| head.split(['\r', '\n']).find_map(|l| l.strip_prefix(key)?.strip_prefix(':')?.trim().parse::<usize>().ok());
    let part = |from, to| b.get(at(from)?..at(to)?).filter(|p| !p.is_empty());
    let html = part("StartHTML", "EndHTML").or_else(|| part("StartFragment", "EndFragment"))?;
    Some(String::from_utf8_lossy(html).into_owned())
}

pub fn html_to(html: &str) -> Vec<u8> {
    let marked = matches!((html.find(OPEN), html.rfind(CLOSE)), (Some(a), Some(b)) if a < b);
    let html = if marked { html.to_string() } else { format!("<html><body>\r\n{OPEN}{html}{CLOSE}\r\n</body></html>") };
    let head = |a: usize, b: usize, c: usize, d: usize| format!("Version:0.9\r\nStartHTML:{a:010}\r\nEndHTML:{b:010}\r\nStartFragment:{c:010}\r\nEndFragment:{d:010}\r\n");
    let start = head(0, 0, 0, 0).len();
    let (from, to) = (html.find(OPEN).unwrap_or(0) + OPEN.len(), html.rfind(CLOSE).unwrap_or(html.len()));
    let mut out = head(start, start + html.len(), start + from, start + to).into_bytes();
    out.extend(html.as_bytes());
    out.push(0);
    out
}

/// `DROPFILES` 의 길이
const DROP: usize = 20;

/// `CF_HDROP`. 옛 프로그램은 시스템 코드 페이지로 적는다 (`ansi` 가 푼다)
pub fn files_from(b: &[u8], ansi: impl Fn(&[u8]) -> String) -> Vec<PathBuf> {
    let word = |at: usize| Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?));
    let (Some(at), Some(is_wide)) = (word(0), word(16)) else { return vec![] };
    let list = b.get(at as usize..).unwrap_or_default();
    if is_wide != 0 {
        let list: Vec<u16> = list.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        list.split(|c| *c == 0).take_while(|p| !p.is_empty()).map(|p| String::from_utf16_lossy(p).into()).collect()
    } else {
        list.split(|c| *c == 0).take_while(|p| !p.is_empty()).map(|p| ansi(p).into()).collect()
    }
}

pub fn files_to(paths: &[PathBuf]) -> Vec<u8> {
    let mut out = vec![0; DROP];
    out[0] = DROP as u8;
    out[16] = 1;
    for p in paths {
        out.extend(wide(&p.to_string_lossy().replace('/', "\\")));
    }
    // 목록의 끝
    out.extend([0, 0]);
    out
}

/// 뒤에 붙은 쓰레기를 뗀 PNG. 끝까지 온전한 것만
pub fn png_from(b: &[u8]) -> Option<&[u8]> {
    let mut at = 8;
    b.starts_with(b"\x89PNG\r\n\x1a\n").then_some(())?;
    loop {
        let size = u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?) as usize;
        let end = at.checked_add(size)?.checked_add(12)?;
        let kind = b.get(at + 4..at + 8)?;
        if end > b.len() {
            return None;
        }
        if kind == b"IEND" {
            return Some(&b[..end]);
        }
        at = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_ends_at_nul_and_uses_crlf() {
        let b = text_to("한 줄\n두 줄\r\n😀");
        assert_eq!(b.len() % 2, 0);
        assert_eq!(String::from_utf16_lossy(b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect::<Vec<_>>().as_slice()), "한 줄\r\n두 줄\r\n😀\0");
        let mut junk = b.clone();
        junk.extend([0x41, 0, 0x42]);
        assert_eq!(text_from(&junk), "한 줄\n두 줄\n😀");
        assert_eq!(text_from(&b[..b.len() - 2]), "한 줄\n두 줄\n😀", "NUL 이 없어도 메모리 끝에서 멈춘다");
        assert_eq!(text_from(&[]), "");
    }

    #[test]
    fn html_offsets_are_bytes() {
        let b = html_to("<b>안녕</b>");
        let s = String::from_utf8(b.clone()).unwrap();
        let at = |k: &str| s.split("\r\n").find_map(|l| l.strip_prefix(k)).unwrap().parse::<usize>().unwrap();
        assert_eq!(&b[at("StartFragment:")..at("EndFragment:")], "<b>안녕</b>".as_bytes());
        assert!(b[at("StartHTML:")..].starts_with(b"<html>") && b[..at("EndHTML:")].ends_with(b"</html>"));
        // 조각 표시가 이미 있으면(다른 Windows 에서 온 것) 다시 감싸지 않는다
        let whole = html_from(&b).unwrap();
        assert_eq!(html_to(&whole), b);
        assert_eq!(whole.matches(OPEN).count(), 1);
    }

    #[test]
    fn html_from_odd_programs() {
        assert_eq!(html_from(b"Version:0.9\r\nStartHTML:-1\r\nEndHTML:-1\r\nStartFragment:81\r\nEndFragment:89\r\n<i>x</i>\0junk"), None, "자리가 내용 밖이다");
        // 전체 자리를 -1 로 두고 LF 로 끊은 것
        let head = |n: usize| format!("Version:1.0\nStartHTML:-1\nEndHTML:-1\nStartFragment:{n:08}\nEndFragment:{:08}\nSourceURL:x\n", n + 8);
        let b = head(head(0).len()) + "<i>x</i>";
        assert_eq!(html_from(b.as_bytes()).as_deref(), Some("<i>x</i>"));
        assert_eq!(html_from(b"StartHTML:9\r\nEndHTML:3\r\n<b>"), None);
        assert_eq!(html_from(b"<b>no header</b>"), None);
        assert_eq!(html_from(b""), None);
    }

    #[test]
    fn file_lists() {
        let paths: Vec<PathBuf> = vec!["C:\\a b\\한글.txt".into(), "\\\\server\\share\\x".into()];
        let b = files_to(&paths);
        let none = |_: &[u8]| unreachable!();
        assert_eq!(files_from(&b, none), paths);
        assert_eq!(files_from(&b[..b.len() - 4], none), paths, "끝 표시가 없어도 메모리 끝에서 멈춘다");
        assert_eq!(files_from(&files_to(&["C:/x/y".into()]), none), [PathBuf::from("C:\\x\\y")]);
        let mut old = vec![0; DROP];
        old[0] = DROP as u8;
        old.extend(b"C:\\old.txt\0D:\\two\0\0junk");
        assert_eq!(files_from(&old, |b| String::from_utf8_lossy(b).into()), [PathBuf::from("C:\\old.txt"), "D:\\two".into()]);
        let mut far = b;
        far[..4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(files_from(&far, none).is_empty());
        assert!(files_from(&[1, 2, 3], none).is_empty());
    }

    #[test]
    fn png_without_the_rest() {
        let mut png = Vec::new();
        png::Encoder::new(&mut png, 1, 1).write_header().unwrap().write_image_data(&[0]).unwrap();
        let mut b = png.clone();
        b.extend([0; 7]);
        assert_eq!(png_from(&b), Some(&png[..]));
        assert_eq!(png_from(&png[..png.len() - 1]), None);
        assert_eq!(png_from(b"\x89PNG\r\n\x1a\n\xff\xff\xff\xffIDAT"), None);
        assert_eq!(png_from(b"GIF89a"), None);
    }
}
