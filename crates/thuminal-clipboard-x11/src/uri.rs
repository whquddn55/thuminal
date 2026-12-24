//! `text/uri-list` 와 `x-special/gnome-copied-files` 읽고 쓰기.

use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

/// 줄마다 URI 하나. `#` 줄은 주석이고, gnome 형식의 첫 줄 `copy` · `cut` 도 건너뛴다.
/// 파일이 아닌 것(`https://`)이 섞였거나 다른 컴퓨터의 파일이면 파일 복사로 보지 않는다
pub fn parse(bytes: &[u8]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for line in bytes.split(|b| *b == b'\n') {
        let line = line.trim_ascii();
        if line.is_empty() || line.starts_with(b"#") || line == b"copy" || line == b"cut" {
            continue;
        }
        let Some(rest) = line.strip_prefix(b"file://") else { return Vec::new() };
        let Some(slash) = rest.iter().position(|b| *b == b'/') else { return Vec::new() };
        let host = &rest[..slash];
        if !(host.is_empty() || host.eq_ignore_ascii_case(b"localhost") || host == own_name().as_slice()) {
            return Vec::new();
        }
        out.push(PathBuf::from(OsString::from_vec(decode(&rest[slash..]))));
    }
    out
}

fn own_name() -> Vec<u8> {
    std::fs::read("/proc/sys/kernel/hostname").map(|b| b.trim_ascii().to_vec()).unwrap_or_default()
}

fn decode(b: &[u8]) -> Vec<u8> {
    let hex = |c: Option<&u8>| (*c? as char).to_digit(16);
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let (Some(h), Some(l)) = (hex(b.get(i + 1)), hex(b.get(i + 2)))
        {
            out.push((h * 16 + l) as u8);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

pub fn encode(path: &Path) -> String {
    let mut out = String::from("file://");
    for b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~!$&'()*+,;=:@".contains(b) {
            out.push(*b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn list(files: &[PathBuf]) -> Vec<u8> {
    files.iter().map(|f| encode(f) + "\r\n").collect::<String>().into_bytes()
}

pub fn gnome(files: &[PathBuf]) -> Vec<u8> {
    std::iter::once("copy".to_string()).chain(files.iter().map(|f| encode(f))).collect::<Vec<_>>().join("\n").into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let files = vec![PathBuf::from("/tmp/한글 이름 #1%.mp4"), PathBuf::from("/a/b")];
        assert_eq!(parse(&list(&files)), files);
        assert_eq!(parse(&gnome(&files)), files);
        assert_eq!(encode(Path::new("/a b%#?")), "file:///a%20b%25%23%3F");
    }

    #[test]
    fn only_files_of_this_computer() {
        assert_eq!(parse(b"# note\r\ncut\nfile://localhost/x\r\n"), [PathBuf::from("/x")]);
        assert!(parse(b"file:///x\nhttps://example.com/\n").is_empty());
        assert!(parse(b"file://other-pc-name/x").is_empty());
        assert!(parse(b"file:relative").is_empty());
        // 깨진 % 는 글자 그대로 둔다
        assert_eq!(parse(b"file:///100%"), [PathBuf::from("/100%")]);
    }
}
