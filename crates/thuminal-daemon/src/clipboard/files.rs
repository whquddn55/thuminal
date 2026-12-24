//! 내용 파일: 해시를 내며 `blobs/` 에 담기, 복사한 파일 · 폴더 훑기, 붙여 넣을 수 있게 다시 펼치기.

use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use ring::digest::{Context, SHA256};
use thuminal_protocol::{ClipBlob, ClipContent, ClipFile, ClipKind};

use super::store::{Copy, Source, Store, modified};

/// 한 번에 복사해 공유하는 파일 수
pub const MAX_FILES: usize = 10_000;
/// 이만큼까지는 펼칠 때 따로 복사한다. 더 크면 디스크를 두 배로 쓰지 않게 하드 링크를 건다
const COPY_MAX: u64 = 200 * 1024 * 1024;
/// 화소를 견주는 가장 큰 그림
const MAX_PIXELS: u64 = 200_000_000;

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn sha256(bytes: &[u8]) -> String {
    hex(ring::digest::digest(&SHA256, bytes).as_ref())
}

/// `from` 을 끝까지 읽어 `to` 에 쓰며 해시를 낸다
fn pump(from: &mut impl Read, to: &mut impl Write) -> std::io::Result<ClipBlob> {
    let mut hash = Context::new(&SHA256);
    let mut buf = vec![0u8; 256 * 1024];
    let mut size = 0;
    loop {
        let n = from.read(&mut buf)?;
        if n == 0 {
            return Ok(ClipBlob { hash: hex(hash.finish().as_ref()), size });
        }
        hash.update(&buf[..n]);
        to.write_all(&buf[..n])?;
        size += n as u64;
    }
}

pub fn hash_file(path: &Path) -> std::io::Result<ClipBlob> {
    pump(&mut std::fs::File::open(path)?, &mut std::io::sink())
}

/// 읽으면서 `blobs/` 에 담는다. 부르는 쪽이 줄을 넣을 때까지 `Store::blobs` 를 잡고 있어야 한다
pub fn save(store: &Store, from: &mut impl Read) -> std::io::Result<ClipBlob> {
    let tmp = store.dir.join("part").join(format!("new-{}", crate::remote::random_hex(8)));
    let done = (|| {
        let blob = pump(from, &mut std::fs::File::create(&tmp)?)?;
        std::fs::rename(&tmp, store.blob_path(&blob.hash))?;
        Ok(blob)
    })();
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    done
}

/// 글의 지문
pub fn text_print(text: &str) -> String {
    format!("text:{}", sha256(text.as_bytes()))
}

/// 그림의 지문: 크기와 화소. 같은 그림이면 PNG 로 어떻게 줄였든 같다. 풀지 못하면 파일 내용으로 낸다
pub fn image_print(png: &[u8]) -> String {
    let size = image::ImageReader::with_format(std::io::Cursor::new(png), image::ImageFormat::Png).into_dimensions().ok();
    match size {
        Some((w, h)) if w as u64 * h as u64 <= MAX_PIXELS => match image::load_from_memory_with_format(png, image::ImageFormat::Png) {
            Ok(img) => format!("image:{w}x{h}:{}", sha256(img.into_rgba8().as_raw())),
            Err(_) => format!("image:{w}x{h}:{}", sha256(png)),
        },
        _ => format!("image:?:{}", sha256(png)),
    }
}

/// 크기까지의 앞부분 (`image:640x480`)
pub fn image_size(print: &str) -> Option<&str> {
    print.starts_with("image:").then(|| print.rsplit_once(':').map_or(print, |(size, _)| size))
}

fn files_print(files: &[ClipFile]) -> String {
    let mut lines: Vec<String> = files.iter().map(|f| format!("{}\0{}", f.path, f.blob.as_ref().map_or("/", |b| &b.hash))).collect();
    lines.sort();
    format!("files:{}", sha256(lines.join("\n").as_bytes()))
}

struct Found {
    path: String,
    at: PathBuf,
    /// 폴더면 None
    meta: Option<std::fs::Metadata>,
}

/// 폴더 안까지 훑는다. 심볼릭 링크와 특수 파일(소켓 · 장치)은 건너뛴다
fn walk(at: &Path, path: String, out: &mut Vec<Found>) -> Result<(), String> {
    if out.len() >= MAX_FILES {
        return Err(format!("파일이 너무 많아 공유하지 못했어요 ({MAX_FILES}개까지)"));
    }
    let unread = |e: std::io::Error| format!("복사한 파일을 읽지 못했어요 ({}): {e}", at.display());
    // 맨 위 것은 링크여도 따라간다 (사용자가 고른 것이다)
    let meta = if path.contains('/') { std::fs::symlink_metadata(at) } else { std::fs::metadata(at) }.map_err(unread)?;
    if meta.is_file() {
        out.push(Found { path, at: at.into(), meta: Some(meta) });
    } else if meta.is_dir() {
        let mut inside: Vec<_> = std::fs::read_dir(at).map_err(unread)?.flatten().collect();
        inside.sort_by_key(|e| e.file_name());
        out.push(Found { path: path.clone(), at: at.into(), meta: None });
        for e in inside {
            walk(&e.path(), format!("{path}/{}", e.file_name().to_string_lossy()), out)?;
        }
    }
    Ok(())
}

/// ` (2)` 를 붙여 가며 아직 쓰지 않은 이름을 찾는다 (`a.txt` → `a (2).txt`)
fn free_name(name: &str, mut taken: impl FnMut(&str) -> bool) -> String {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    let mut out = name.to_string();
    for n in 2.. {
        if !taken(&out) {
            break;
        }
        out = format!("{stem} ({n}){ext}");
    }
    out
}

#[cfg(unix)]
fn executable(m: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    m.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn executable(_: &std::fs::Metadata) -> bool {
    false
}

/// 복사한 파일들을 기록에 남길 모양으로 만든다. 합쳐서 `max` 까지는 내용을 담아 두고, 더 크면 원래 자리만 적는다
pub fn snapshot(store: &Store, paths: &[PathBuf], max: u64) -> Result<(ClipContent, Vec<Source>), String> {
    let mut found = Vec::new();
    let mut names: Vec<String> = Vec::new();
    for p in paths {
        let name = p.file_name().map_or_else(|| "files".into(), |n| n.to_string_lossy().into_owned());
        let name = free_name(&name, |n| names.iter().any(|x| x.eq_ignore_ascii_case(n)));
        walk(p, name.clone(), &mut found)?;
        names.push(name);
    }
    let total: u64 = found.iter().filter_map(|f| f.meta.as_ref()).map(|m| m.len()).sum();
    let mut sources = Vec::new();
    let mut files = Vec::with_capacity(found.len());
    for f in found {
        let blob = match &f.meta {
            None => None,
            Some(_) if total <= max => {
                let saved = std::fs::File::open(&f.at).and_then(|mut r| save(store, &mut r));
                Some(saved.map_err(|e| format!("복사한 파일을 읽지 못했어요 ({}): {e}", f.at.display()))?)
            }
            Some(m) => {
                let s = Source { key: sha256(format!("{}\0{}\0{}\0{}", store.me, f.at.display(), m.len(), modified(m)).as_bytes()), path: f.at.clone(), size: m.len(), modified: modified(m) };
                let blob = ClipBlob { hash: s.key.clone(), size: s.size };
                sources.push(s);
                Some(blob)
            }
        };
        files.push(ClipFile { path: f.path, unhashed: blob.is_some() && total > max, executable: f.meta.as_ref().is_some_and(executable), blob });
    }
    let content = ClipContent { kind: ClipKind::Files, print: files_print(&files), text: names.join("\n"), text_part: None, html: None, png: None, files };
    Ok((content, sources))
}

/// 다른 컴퓨터가 준 경로 한 조각을 이 컴퓨터에 만들 이름으로 바꾼다. 폴더를 빠져나가거나 다른 자리를 가리키는 글자를 없앤다
fn safe_name(name: &str) -> String {
    let bad = |c: char| c.is_control() || c == '/' || c == '\\' || (cfg!(windows) && r#"<>:"|?*"#.contains(c));
    let mut out: String = name.chars().map(|c| if bad(c) { '_' } else { c }).collect();
    while out.len() > 240 {
        out.pop();
    }
    if cfg!(windows) {
        out.truncate(out.trim_end_matches(['.', ' ']).len());
        // CON, NUL, COM1.txt … 은 Windows 에서 장치다
        let stem = out.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
        let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.ends_with(|c: char| c.is_ascii_digit()));
        if device {
            out.insert(0, '_');
        }
    }
    if matches!(out.as_str(), "" | "." | "..") { "_".into() } else { out }
}

fn safe_path(path: &str) -> Option<PathBuf> {
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    (!parts.is_empty() && parts.len() <= 128).then(|| parts.into_iter().map(safe_name).collect())
}

/// 기록의 파일들을 `files/<번호>/` 에 펼치고 맨 위 경로들을 돌려준다. 이미 펼쳤으면 그대로 쓴다
pub fn unpack(store: &Store, c: &Copy) -> Result<Vec<PathBuf>, String> {
    let dir = store.dir.join("files").join(c.id.to_string());
    let tops = |dir: &Path| {
        let mut seen = HashSet::new();
        let tops = c.content.files.iter().filter_map(|f| safe_path(&f.path)).filter_map(|p| p.iter().next().map(PathBuf::from));
        tops.filter(|t| seen.insert(t.clone())).map(|t| dir.join(t)).collect::<Vec<_>>()
    };
    if dir.is_dir() {
        return Ok(tops(&dir));
    }
    let tmp = dir.with_extension("tmp");
    let _ = std::fs::remove_dir_all(&tmp);
    let done = (|| -> std::io::Result<()> {
        std::fs::create_dir_all(&tmp)?;
        for f in &c.content.files {
            let Some(rel) = safe_path(&f.path) else { continue };
            let to = tmp.join(rel);
            let Some(blob) = &f.blob else {
                std::fs::create_dir_all(&to)?;
                continue;
            };
            if let Some(parent) = to.parent() {
                std::fs::create_dir_all(parent)?;
            }
            // 이름을 바꾸다 겹쳤으면 (`a:b` 와 `a_b`) 뒤의 것은 다른 이름으로 둔다
            let name = free_name(&to.file_name().unwrap_or_default().to_string_lossy(), |n| to.with_file_name(n).exists());
            let to = to.with_file_name(name);
            let from = store.find_blob(&blob.hash).ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))?;
            // 하드 링크면 붙여 넣은 경로를 그 자리에서 고쳤을 때 담아 둔 내용까지 바뀐다. 아주 큰 것만 링크로 둔다
            if blob.size <= COPY_MAX || std::fs::hard_link(&from, &to).is_err() {
                std::fs::copy(&from, &to)?;
                crate::sys::set_mode(&to, if f.executable { 0o755 } else { 0o644 })?;
            }
        }
        std::fs::rename(&tmp, &dir)
    })();
    match done {
        Ok(()) => Ok(tops(&dir)),
        Err(e) => {
            let _ = std::fs::remove_dir_all(&tmp);
            Err(format!("받은 파일을 풀지 못했어요: {e}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(dir.path()).unwrap();
        (dir, s)
    }

    fn as_copy(id: u64, content: ClipContent) -> Copy {
        Copy { id, origin: "a".into(), seq: 1, clock: 1, at: 1, pinned: false, content, local_paths: vec![], wanted_at: 0, kept_until: 0 }
    }

    #[test]
    fn folders_come_back_the_same() {
        let (_d, s) = store();
        let src = tempfile::tempdir().unwrap();
        let p = |x: &str| src.path().join(x);
        std::fs::create_dir_all(p("모음/안/빈 폴더")).unwrap();
        std::fs::write(p("모음/안/영상.mp4"), b"video").unwrap();
        std::fs::write(p("모음/a.txt"), b"a").unwrap();
        std::fs::create_dir_all(p("other")).unwrap();
        std::fs::write(p("other/a.txt"), b"b").unwrap();
        std::fs::write(p("a.txt"), b"").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc", p("모음/etc")).unwrap();
        let (content, sources) = snapshot(&s, &[p("모음"), p("other/a.txt"), p("a.txt")], 1000).unwrap();
        assert!(sources.is_empty());
        assert_eq!(content.text, "모음\na.txt\na (2).txt");
        let paths: Vec<&str> = content.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["모음", "모음/a.txt", "모음/안", "모음/안/빈 폴더", "모음/안/영상.mp4", "a.txt", "a (2).txt"]);
        let c = as_copy(7, content);
        assert_eq!(c.size(), 7);

        let tops = unpack(&s, &c).unwrap();
        let at = s.dir.join("files/7");
        assert_eq!(tops, [at.join("모음"), at.join("a.txt"), at.join("a (2).txt")]);
        assert_eq!(std::fs::read(at.join("모음/안/영상.mp4")).unwrap(), b"video");
        assert!(at.join("모음/안/빈 폴더").is_dir());
        assert_eq!(std::fs::read(at.join("a.txt")).unwrap(), b"b");
        // 붙여 넣은 자리에서 고쳐도 담아 둔 내용은 그대로다
        std::fs::write(at.join("a.txt"), b"changed").unwrap();
        let blob = c.content.files[5].blob.as_ref().unwrap();
        assert_eq!(std::fs::read(s.find_blob(&blob.hash).unwrap()).unwrap(), b"b");
    }

    #[test]
    fn big_files_stay_where_they_are() {
        let (_d, s) = store();
        let src = tempfile::tempdir().unwrap();
        let big = src.path().join("big.mp4");
        std::fs::write(&big, vec![7u8; 5000]).unwrap();
        let (content, sources) = snapshot(&s, std::slice::from_ref(&big), 1000).unwrap();
        s.add_sources(&sources).unwrap();
        assert!(content.files[0].unhashed);
        let key = &content.files[0].blob.as_ref().unwrap().hash;
        assert_eq!(s.find_blob(key).unwrap(), big);
        assert_eq!(std::fs::read_dir(s.dir.join("blobs")).unwrap().count(), 0);
        // 고친 파일은 다른 내용이라 내주지 않는다
        std::fs::write(&big, vec![8u8; 5001]).unwrap();
        assert!(s.find_blob(key).is_none());
    }

    #[test]
    fn names_from_others_cannot_leave_the_folder() {
        for (from, to) in [("../../x", "_/_/x"), ("/etc/passwd", "etc/passwd"), ("a//./b", "a/_/b"), ("a\\..\\b", "a_.._b"), ("a\u{0}\n", "a__"), ("한글 (1).txt", "한글 (1).txt")] {
            assert_eq!(safe_path(from).unwrap(), PathBuf::from(to), "{from}");
        }
        assert_eq!(safe_path("/"), None);
        assert_eq!(safe_path(""), None);

        let (d, s) = store();
        let blob = save(&s, &mut &b"evil"[..]).unwrap();
        let file = |p: &str| ClipFile { path: p.into(), blob: Some(blob.clone()), unhashed: false, executable: false };
        let files = vec![file("../../../evil"), file("/evil"), file("..")];
        let c = as_copy(1, ClipContent { kind: ClipKind::Files, print: "p".into(), text: String::new(), text_part: None, html: None, png: None, files });
        for top in unpack(&s, &c).unwrap() {
            assert!(top.starts_with(s.dir.join("files/1")), "{top:?}");
        }
        assert!(!d.path().join("evil").exists() && !s.dir.join("evil").exists());
    }

    #[test]
    #[cfg(windows)]
    fn windows_names() {
        for (from, to) in [("C:evil", "C_evil"), ("nul.txt", "_nul.txt"), ("a. ", "a"), ("com1", "_com1"), ("b?", "b_")] {
            assert_eq!(safe_name(from), to);
        }
    }

    #[test]
    fn same_picture_has_the_same_print() {
        let img = image::RgbaImage::from_fn(40, 30, |x, y| image::Rgba([x as u8, y as u8, 9, 255]));
        let encode = |c, f| {
            let mut out = Vec::new();
            use image::ImageEncoder;
            image::codecs::png::PngEncoder::new_with_quality(&mut out, c, f).write_image(&img, 40, 30, image::ExtendedColorType::Rgba8).unwrap();
            out
        };
        use image::codecs::png::{CompressionType, FilterType};
        let (a, b) = (encode(CompressionType::Best, FilterType::Paeth), encode(CompressionType::Fast, FilterType::NoFilter));
        assert_ne!(a, b);
        assert_eq!(image_print(&a), image_print(&b));
        assert_eq!(image_size(&image_print(&a)), Some("image:40x30"));
        assert!(image_print(b"not a png").starts_with("image:?:"));
    }
}
