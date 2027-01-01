//! 디스크 쪽: 보낼 것 훑기, 바이트 줄로 읽기([`Source`]), 받아 쓰기([`Sink`]), 폴더 보기.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, FileTimes, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use thuminal_protocol::filename::{safe_file_name, split_extension};
use thuminal_protocol::{FolderEntry, FolderPlace, FolderView, TransferEntry};

/// 한 번에 보내는 파일 · 폴더 수
pub const MAX_ENTRIES: usize = 50_000;
const MAX_DEPTH: usize = 128;
/// 폴더 하나에서 보여 주는 수
const MAX_LISTED: usize = 5_000;
/// 받고 난 뒤에도 이만큼은 비어 있어야 한다
const SPARE: u64 = 200 * 1024 * 1024;
const PART: &str = ".thuminal-receive-";

type Result<T> = std::result::Result<T, String>;

/// OS 가 준 오류를 사람이 읽을 말로
pub fn reason(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => "디스크가 가득 찼어요".into(),
        io::ErrorKind::PermissionDenied => "권한이 없어요".into(),
        io::ErrorKind::NotFound => "파일이 없어요".into(),
        io::ErrorKind::ReadOnlyFilesystem => "읽기만 되는 디스크예요".into(),
        _ => e.to_string(),
    }
}

/// `~` 로 시작하는 경로를 이 컴퓨터의 홈 폴더로 푼다 (다른 컴퓨터의 CLI 는 이 컴퓨터의 홈을 모른다)
pub fn untilde(path: &str) -> PathBuf {
    match (path.strip_prefix('~'), dirs::home_dir()) {
        (Some(""), Some(home)) => home,
        (Some(rest), Some(home)) if rest.starts_with(['/', '\\']) => home.join(&rest[1..]),
        _ => PathBuf::from(path),
    }
}

fn millis(t: SystemTime) -> Option<u64> {
    t.duration_since(SystemTime::UNIX_EPOCH).ok().map(|d| d.as_millis() as u64)
}

// ───────────── 보낼 것 ─────────────

pub fn total(entries: &[TransferEntry]) -> Option<u64> {
    entries.iter().filter_map(|e| e.size).try_fold(0u64, u64::checked_add)
}

/// 고른 것과 그 안을 훑는다. 항목마다 원래 자리를 함께 준다
pub fn walk(paths: &[PathBuf]) -> Result<(Vec<TransferEntry>, Vec<PathBuf>)> {
    let (mut entries, mut sources) = (Vec::new(), Vec::new());
    let mut names = HashSet::new();
    for p in paths {
        if !p.is_absolute() {
            return Err(format!("전체 경로로 적어 주세요: {}", p.display()));
        }
        let name = p.file_name().ok_or("디스크 전체는 보낼 수 없어요")?.to_string_lossy().into_owned();
        // 다른 폴더에서 고른 같은 이름은 둘 다 간다
        let name = free_name(&name, p.is_dir(), |n| names.contains(&n.to_lowercase()));
        names.insert(name.to_lowercase());
        visit(p, vec![name], &mut entries, &mut sources)?;
    }
    if entries.is_empty() {
        return Err("보낼 파일을 골라 주세요".into());
    }
    Ok((entries, sources))
}

fn visit(at: &Path, path: Vec<String>, entries: &mut Vec<TransferEntry>, sources: &mut Vec<PathBuf>) -> Result<()> {
    let name = path.last().cloned().unwrap_or_default();
    if entries.len() >= MAX_ENTRIES {
        return Err(format!("파일이 너무 많아요 ({MAX_ENTRIES}개까지). 압축해서 보내 주세요"));
    }
    if path.len() > MAX_DEPTH {
        return Err(format!("폴더가 너무 깊어요: {name}"));
    }
    // 고른 것은 링크여도 따라가고, 폴더 안의 링크는 건너뛴다 (폴더 밖의 것까지 가거나 끝없이 돌 수 있다)
    let meta = if path.len() == 1 { fs::metadata(at) } else { fs::symlink_metadata(at) };
    let meta = meta.map_err(|e| format!("‘{name}’ 파일을 읽지 못했어요: {}", reason(&e)))?;
    let mut entry = TransferEntry { path: path.clone(), size: None, modified_ms: None, executable: false };
    if meta.is_file() {
        (entry.size, entry.modified_ms, entry.executable) = (Some(meta.len()), meta.modified().ok().and_then(millis), executable(&meta));
    } else if !meta.is_dir() {
        return if path.len() == 1 { Err(format!("‘{name}’은 보낼 수 있는 파일이 아니에요")) } else { Ok(()) };
    }
    entries.push(entry);
    sources.push(at.to_path_buf());
    if meta.is_dir() {
        let inside = fs::read_dir(at).and_then(|d| d.collect::<io::Result<Vec<_>>>());
        let mut inside = inside.map_err(|e| format!("‘{name}’ 폴더를 읽지 못했어요: {}", reason(&e)))?;
        inside.sort_by_key(|e| e.file_name());
        for e in inside {
            // 받다 만 것은 보내지 않는다
            if e.file_name().to_string_lossy().starts_with(PART) {
                continue;
            }
            let mut path = path.clone();
            path.push(e.file_name().to_string_lossy().into_owned());
            visit(&e.path(), path, entries, sources)?;
        }
    }
    Ok(())
}

/// 다른 기기가 준 목록을 쓰기 전에 본다
pub fn check(entries: &[TransferEntry]) -> Result<()> {
    if entries.is_empty() || entries.len() > MAX_ENTRIES {
        return Err(format!("한 번에 {MAX_ENTRIES}개까지 보낼 수 있어요"));
    }
    total(entries).ok_or("크기가 잘못됐어요")?;
    let mut folders: HashSet<&[String]> = HashSet::from([&[] as &[String]]);
    let mut seen: HashSet<&[String]> = HashSet::new();
    for e in entries {
        let (_, parent) = e.path.split_last().ok_or("이름이 없는 파일이 있어요")?;
        if e.path.len() > MAX_DEPTH || !folders.contains(parent) || !seen.insert(&e.path) {
            return Err("파일 목록이 잘못됐어요".into());
        }
        if e.size.is_none() {
            folders.insert(&e.path);
        }
    }
    Ok(())
}

/// 바이트 줄의 `start` 부터 읽는다
pub struct Source {
    /// 읽는 항목과 그 안의 자리
    i: usize,
    at: u64,
    file: Option<File>,
}

impl Source {
    pub fn new(entries: &[TransferEntry], start: u64) -> Self {
        let (mut i, mut at) = (0, start);
        while let Some(size) = entries.get(i).map(|e| e.size.unwrap_or(0)).filter(|s| at >= *s) {
            at -= size;
            i += 1;
        }
        Self { i, at, file: None }
    }

    /// 항목 `i` 의 `at` 부터
    pub fn at(i: usize, at: u64) -> Self {
        Self { i, at, file: None }
    }

    /// 다음 조각. 다 읽었으면 빈 조각
    pub fn next(&mut self, entries: &[TransferEntry], sources: &[PathBuf], buf: &mut [u8]) -> Result<usize> {
        loop {
            let Some(e) = entries.get(self.i) else { return Ok(0) };
            let size = e.size.unwrap_or(0);
            if self.at >= size {
                (self.i, self.at, self.file) = (self.i + 1, 0, None);
                continue;
            }
            let name = e.path.last().map_or("", String::as_str);
            let unread = |e: io::Error| format!("‘{name}’ 파일을 읽지 못했어요: {}", reason(&e));
            let changed = || format!("보내는 동안 ‘{name}’의 내용이 바뀌었어요. 다시 보내 주세요");
            let file = match &mut self.file {
                Some(f) => f,
                slot => {
                    let mut f = File::open(&sources[self.i]).map_err(unread)?;
                    if !same(e, &f.metadata().map_err(unread)?) {
                        return Err(changed());
                    }
                    f.seek(SeekFrom::Start(self.at)).map_err(unread)?;
                    slot.insert(f)
                }
            };
            let room = (size - self.at).min(buf.len() as u64) as usize;
            match file.read(&mut buf[..room]) {
                Ok(0) => return Err(changed()),
                Ok(n) => {
                    self.at += n as u64;
                    return Ok(n);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(unread(e)),
            }
        }
    }
}

fn same(e: &TransferEntry, m: &fs::Metadata) -> bool {
    m.is_file() && e.size == Some(m.len()) && e.modified_ms == m.modified().ok().and_then(millis)
}

/// 훑은 뒤로 바뀐 파일이 없는지
pub fn unchanged(entries: &[TransferEntry], sources: &[PathBuf]) -> bool {
    entries.iter().zip(sources).all(|(e, at)| fs::metadata(at).is_ok_and(|m| if e.size.is_some() { same(e, &m) } else { m.is_dir() }))
}

// ───────────── 받기 ─────────────

/// 받은 것을 두는 폴더. `THUMINAL_DOWNLOADS` 는 시험과 개발 데몬이 사용자의 폴더를 건드리지 않게 쓴다
pub fn downloads() -> Result<PathBuf> {
    std::env::var_os("THUMINAL_DOWNLOADS")
        .map(PathBuf::from)
        .or_else(dirs::download_dir)
        .or_else(|| dirs::home_dir().map(|h| h.join("Downloads")))
        .ok_or_else(|| "받을 폴더를 찾지 못했어요".into())
}

/// 받을 폴더를 정하고 자리가 있는지 본다
pub fn receiving_folder(asked: Option<&str>, size: u64) -> Result<PathBuf> {
    let dir = match asked {
        Some(f) => {
            let dir = untilde(f);
            if !dir.is_absolute() || !dir.is_dir() {
                return Err(format!("받는 컴퓨터에 그 폴더가 없어요: {f}"));
            }
            dir
        }
        None => {
            let dir = downloads()?;
            fs::create_dir_all(&dir).map_err(|e| format!("받는 컴퓨터에 다운로드 폴더를 만들지 못했어요: {}", reason(&e)))?;
            dir
        }
    };
    if let Some(free) = crate::sys::free_space(&dir).filter(|free| *free < size.saturating_add(SPARE)) {
        let gb = |n: u64| format!("{:.1}GB", n as f64 / 1e9);
        return Err(format!("받는 컴퓨터에 공간이 모자라요 (필요 {}, 남음 {})", gb(size), gb(free)));
    }
    Ok(dir)
}

pub fn part_dir(folder: &Path, id: &str) -> PathBuf {
    folder.join(format!("{PART}{id}"))
}

/// 아직 쓰지 않은 이름. 있으면 `이름 (1).png` 처럼 붙인다
fn free_name(name: &str, folder: bool, taken: impl Fn(&str) -> bool) -> String {
    let (stem, ext) = if folder { (name, "") } else { split_extension(name) };
    std::iter::once(name.to_string()).chain((1..).map(|n| format!("{stem} ({n}){ext}"))).find(|n| !taken(n)).unwrap()
}

/// 항목마다 이 컴퓨터에 만들 상대 경로. 이름을 조각마다 고치므로 폴더 밖으로 나가지 못한다.
/// 같은 목록이면 늘 같은 답이라 이어받을 때 다시 계산한다
fn local_paths(entries: &[TransferEntry], windows: bool) -> Vec<PathBuf> {
    let mut made: HashMap<&[String], PathBuf> = HashMap::from([(&[] as &[String], PathBuf::new())]);
    // 대소문자를 가리지 않는 디스크에서 겹치지 않게 한다
    let mut taken: HashSet<(PathBuf, String)> = HashSet::new();
    let mut out = Vec::with_capacity(entries.len());
    for e in entries {
        let (name, parent) = e.path.split_last().expect("check 를 지난 목록이다");
        let parent = made[parent].clone();
        let name = free_name(&safe_file_name(name, windows), e.size.is_none(), |n| taken.contains(&(parent.clone(), n.to_lowercase())));
        taken.insert((parent.clone(), name.to_lowercase()));
        let at = parent.join(name);
        if e.size.is_none() {
            made.insert(&e.path, at.clone());
        }
        out.push(at);
    }
    out
}

/// 받는 중인 것. 숨은 폴더(`.thuminal-receive-<id>`)에 쓰고 다 받으면 제자리로 옮긴다
pub struct Sink<'a> {
    entries: &'a [TransferEntry],
    paths: Vec<PathBuf>,
    folder: PathBuf,
    part: PathBuf,
    i: usize,
    at: u64,
    file: Option<File>,
    pub done: u64,
}

impl<'a> Sink<'a> {
    /// 앞서 받다 만 것이 있으면 그 뒤부터 잇는다
    pub fn open(entries: &'a [TransferEntry], folder: &Path, id: &str) -> io::Result<Self> {
        let part = part_dir(folder, id);
        fs::create_dir_all(&part)?;
        let mut me = Self { entries, paths: local_paths(entries, cfg!(windows)), folder: folder.into(), part, i: 0, at: 0, file: None, done: 0 };
        // 앞에서부터 다 받은 파일을 센다. 파일은 차례대로 쓰므로 처음으로 모자란 것이 쓰던 것이다
        while let Some(size) = me.entries.get(me.i).map(|e| e.size) {
            let Some(size) = size else {
                fs::create_dir_all(me.part.join(&me.paths[me.i]))?;
                me.i += 1;
                continue;
            };
            let have = fs::symlink_metadata(me.part.join(&me.paths[me.i])).map_or(0, |m| m.len().min(size));
            me.done += have;
            me.at = have;
            if have < size {
                break;
            }
            me.start()?;
            me.finish_file()?;
        }
        Ok(me)
    }

    /// 지금 항목을 `at` 부터 쓰게 연다. 그 뒤에 남은 것은 버린다
    fn start(&mut self) -> io::Result<()> {
        let mut f = OpenOptions::new().create(true).truncate(false).write(true).open(self.part.join(&self.paths[self.i]))?;
        f.set_len(self.at)?;
        f.seek(SeekFrom::Start(self.at))?;
        self.file = Some(f);
        Ok(())
    }

    /// 쓰던 파일을 마치고 다음으로 간다
    fn finish_file(&mut self) -> io::Result<()> {
        let e = &self.entries[self.i];
        if let Some(f) = self.file.take() {
            if let Some(t) = e.modified_ms.and_then(|ms| SystemTime::UNIX_EPOCH.checked_add(Duration::from_millis(ms))) {
                let _ = f.set_times(FileTimes::new().set_modified(t));
            }
            if e.executable {
                let _ = make_executable(&f);
            }
        }
        (self.i, self.at) = (self.i + 1, 0);
        Ok(())
    }

    /// 내용이 없는 항목(폴더 · 빈 파일)을 지나 다음에 쓸 파일까지 간다
    fn skip_empty(&mut self) -> io::Result<()> {
        while let Some(e) = self.entries.get(self.i) {
            match e.size {
                None => {
                    fs::create_dir_all(self.part.join(&self.paths[self.i]))?;
                    self.i += 1;
                }
                Some(0) => {
                    self.start()?;
                    self.finish_file()?;
                }
                Some(_) => break,
            }
        }
        Ok(())
    }

    pub fn write(&mut self, mut bytes: &[u8]) -> io::Result<()> {
        while !bytes.is_empty() {
            self.skip_empty()?;
            let Some(size) = self.entries.get(self.i).and_then(|e| e.size) else {
                return Err(io::Error::other("정한 크기보다 많이 왔어요"));
            };
            if self.file.is_none() {
                self.start()?;
            }
            let n = bytes.len().min((size - self.at).min(usize::MAX as u64) as usize);
            self.file.as_mut().unwrap().write_all(&bytes[..n])?;
            self.at += n as u64;
            self.done += n as u64;
            bytes = &bytes[n..];
            if self.at == size {
                self.finish_file()?;
            }
        }
        Ok(())
    }

    /// 다 받은 것을 제자리로 옮기고 생긴 이름들을 준다. 이미 있는 것은 덮지 않는다
    pub fn place(mut self) -> io::Result<Vec<String>> {
        self.skip_empty()?;
        let mut names = Vec::new();
        for (e, at) in self.entries.iter().zip(&self.paths).filter(|(e, _)| e.path.len() == 1) {
            let from = self.part.join(at);
            let name = free_name(&at.to_string_lossy(), e.size.is_none(), |n| fs::symlink_metadata(self.folder.join(n)).is_ok());
            fs::rename(&from, self.folder.join(&name))?;
            names.push(name);
        }
        let _ = fs::remove_dir_all(&self.part);
        Ok(names)
    }
}

#[cfg(unix)]
fn executable(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o100 != 0
}

#[cfg(not(unix))]
fn executable(_: &fs::Metadata) -> bool {
    false
}

#[cfg(unix)]
fn make_executable(file: &File) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = file.metadata()?.permissions().mode();
    // 읽을 수 있는 사람만 실행할 수 있게 한다
    file.set_permissions(fs::Permissions::from_mode(mode | (mode & 0o444) >> 2))
}

#[cfg(not(unix))]
fn make_executable(_: &File) -> io::Result<()> {
    Ok(())
}

// ───────────── 폴더 보기 ─────────────

fn places() -> Vec<FolderPlace> {
    let named = [("홈", dirs::home_dir()), ("다운로드", downloads().ok()), ("바탕 화면", dirs::desktop_dir()), ("문서", dirs::document_dir())];
    let mut out: Vec<FolderPlace> = Vec::new();
    for (name, dir) in named {
        let Some(dir) = dir.filter(|d| d.is_dir()) else { continue };
        let path = dir.to_string_lossy().into_owned();
        // 바탕 화면이 없는 컴퓨터는 홈을 가리킨다
        if out.iter().all(|p| p.path != path) {
            out.push(FolderPlace { name: name.into(), path });
        }
    }
    let roots: Vec<String> = if cfg!(windows) { (b'A'..=b'Z').map(|c| format!("{}:\\", c as char)).filter(|d| Path::new(d).is_dir()).collect() } else { vec!["/".into()] };
    out.extend(roots.into_iter().map(|path| FolderPlace { name: if cfg!(windows) { path.trim_end_matches('\\').into() } else { "컴퓨터 전체".into() }, path }));
    out
}

pub fn browse(path: Option<&str>, hidden: bool) -> Result<FolderView> {
    let dir = match path {
        Some(p) => untilde(p),
        None => dirs::home_dir().ok_or("홈 폴더를 찾지 못했어요")?,
    };
    if !dir.is_absolute() {
        return Err("전체 경로로 적어 주세요".into());
    }
    let read = fs::read_dir(&dir).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => "폴더가 없어요".to_string(),
        io::ErrorKind::PermissionDenied => "이 폴더를 볼 권한이 없어요".into(),
        _ => format!("폴더를 읽지 못했어요: {e}"),
    })?;
    let mut entries: Vec<FolderEntry> = read
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            // 링크는 가리키는 것으로 본다. 끊어진 링크와 특수 파일은 뺀다
            let meta = fs::metadata(e.path()).ok().filter(|m| m.is_dir() || m.is_file())?;
            (hidden || !is_hidden(&name, &meta)).then(|| FolderEntry {
                name,
                path: e.path().to_string_lossy().into_owned(),
                dir: meta.is_dir(),
                size: if meta.is_dir() { 0 } else { meta.len() },
                modified: meta.modified().ok().and_then(millis).unwrap_or(0),
            })
        })
        .collect();
    entries.sort_by_cached_key(|e| (!e.dir, e.name.to_lowercase()));
    let truncated = entries.len() > MAX_LISTED;
    entries.truncate(MAX_LISTED);
    let parent = dir.parent().map(|p| p.to_string_lossy().into_owned());
    Ok(FolderView { path: dir.to_string_lossy().into_owned(), parent, places: places(), entries, truncated })
}

#[cfg(windows)]
fn is_hidden(name: &str, meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    // FILE_ATTRIBUTE_HIDDEN
    name.starts_with('.') || meta.file_attributes() & 0x2 != 0
}

#[cfg(not(windows))]
fn is_hidden(name: &str, _: &fs::Metadata) -> bool {
    name.starts_with('.')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &[&str], size: Option<u64>) -> TransferEntry {
        TransferEntry { path: path.iter().map(|s| s.to_string()).collect(), size, modified_ms: Some(1_600_000_000_000), executable: false }
    }

    #[test]
    fn odd_names_stay_inside_and_apart() {
        let e = [entry(&["a"], None), entry(&["a", "../../x"], Some(1)), entry(&["a", "B.txt"], Some(1)), entry(&["a", "b.txt"], Some(1)), entry(&[".."], Some(1))];
        check(&e).unwrap();
        let got: Vec<String> = local_paths(&e, false).iter().map(|p| p.to_string_lossy().into_owned()).collect();
        assert_eq!(got, ["a", "a/.._.._x", "a/B.txt", "a/b (1).txt", "_"]);
        for bad in [vec![], vec![entry(&[], Some(1))], vec![entry(&["a", "b"], Some(1))], vec![entry(&["a"], Some(1)), entry(&["a"], Some(1))], vec![entry(&["a"], Some(1)), entry(&["a", "b"], Some(1))], vec![entry(&["a"], Some(u64::MAX)), entry(&["b"], Some(1))]] {
            assert!(check(&bad).is_err(), "{bad:?}");
        }
    }

    /// 어디서 끊기고 어떤 조각으로 와도 같은 것이 된다
    #[test]
    fn resumes_at_every_byte() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("보낼 것");
        fs::create_dir_all(from.join("안/빈 폴더")).unwrap();
        for (name, body) in [("가", "12345"), ("나", ""), ("안/다", "678"), ("안/라", ""), ("하", "9")] {
            fs::write(from.join(name), body).unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc", from.join("안/링크")).unwrap();
        let (entries, sources) = walk(&[from.clone()]).unwrap();
        check(&entries).unwrap();
        let size = total(&entries).unwrap();
        assert_eq!(size, 9);
        let read = |start, n: usize| {
            let mut s = Source::new(&entries, start);
            let (mut out, mut buf) = (Vec::new(), [0u8; 2]);
            while out.len() < n {
                let got = s.next(&entries, &sources, &mut buf).unwrap();
                if got == 0 {
                    break;
                }
                out.extend_from_slice(&buf[..got]);
            }
            out.truncate(n);
            out
        };
        for cut in 0..=size {
            let to = dir.path().join(format!("받을 곳 {cut}"));
            fs::create_dir(&to).unwrap();
            let mut s = Sink::open(&entries, &to, "x").unwrap();
            s.write(&read(0, cut as usize)).unwrap();
            drop(s);
            let mut s = Sink::open(&entries, &to, "x").unwrap();
            assert_eq!(s.done, cut);
            s.write(&read(cut, 99)).unwrap();
            assert!(s.write(b"x").is_err(), "더 오면 받지 않는다");
            assert_eq!(s.place().unwrap(), ["보낼 것"]);
            let got = to.join("보낼 것");
            assert_eq!(fs::read(got.join("가")).unwrap(), b"12345", "{cut}");
            assert_eq!(fs::read(got.join("나")).unwrap(), b"");
            assert_eq!(fs::read(got.join("안/다")).unwrap(), b"678");
            assert_eq!(fs::read(got.join("안/라")).unwrap(), b"");
            assert_eq!(fs::read(got.join("하")).unwrap(), b"9");
            assert!(got.join("안/빈 폴더").is_dir());
            assert!(!got.join("안/링크").exists());
            assert_eq!(fs::metadata(got.join("가")).unwrap().modified().ok().and_then(millis), fs::metadata(from.join("가")).unwrap().modified().ok().and_then(millis));
            assert_eq!(fs::read_dir(&to).unwrap().count(), 1, "임시 폴더가 남지 않는다");
        }
        assert!(unchanged(&entries, &sources));
        fs::write(from.join("가"), "123456").unwrap();
        assert!(!unchanged(&entries, &sources));
        assert!(Source::new(&entries, 0).next(&entries, &sources, &mut [0; 4]).unwrap_err().contains("바뀌었어요"));
    }

    #[test]
    fn never_replaces_what_is_there() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.txt"), "old").unwrap();
        let entries = [entry(&["a.txt"], Some(3))];
        let mut s = Sink::open(&entries, dir.path(), "x").unwrap();
        s.write(b"new").unwrap();
        assert_eq!(s.place().unwrap(), ["a (1).txt"]);
        assert_eq!(fs::read(dir.path().join("a.txt")).unwrap(), b"old");
        assert!(receiving_folder(Some("상대/경로"), 0).is_err());
        assert!(receiving_folder(dir.path().to_str(), u64::MAX / 2).unwrap_err().contains("모자라요"));
    }

    #[test]
    fn browses_folders_first() {
        let dir = tempfile::tempdir().unwrap();
        for f in ["b.txt", ".숨김"] {
            fs::write(dir.path().join(f), "x").unwrap();
        }
        fs::create_dir(dir.path().join("z")).unwrap();
        let names = |hidden| browse(dir.path().to_str(), hidden).unwrap().entries.into_iter().map(|e| e.name).collect::<Vec<_>>();
        assert_eq!(names(false), ["z", "b.txt"]);
        assert_eq!(names(true), ["z", ".숨김", "b.txt"]);
        assert!(browse(Some("없는/상대"), false).is_err());
    }
}
