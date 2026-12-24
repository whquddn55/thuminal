//! 파일 보내기. 보는 쪽 창에 끌어 놓은 파일 · 폴더를 내는 쪽 컴퓨터의 폴더에 넣는다.
//!
//! 한 번 놓은 것이 양방향 스트림 하나다. [`Start`] 뒤에 항목마다 [`Item`] 과 내용이 이어 오고, 받는 쪽은 [`Answer`] 하나로 답한다.
//! 받는 동안에는 숨은 임시 폴더에 두고 다 받은 뒤에 제 이름으로 옮긴다. 하나라도 읽거나 쓰지 못하면 아무것도 남기지 않는다.
//!
//! 파일을 읽고 쓰는 일이 스레드를 막으므로 양쪽 모두 블로킹 스레드에서 돌고, 네트워크만 [`Handle::block_on`] 으로 기다린다.

use std::collections::HashMap;
use std::fs::{self, File, FileTimes, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use quinn::{Connection, RecvStream, SendStream, VarInt, WriteError};
use serde::{Deserialize, Serialize};
use tokio::runtime::Handle;
use tokio::sync::watch;
use tracing::{info, warn};
use unicode_normalization::UnicodeNormalization;

use crate::wire::{read_message, write_message};

const CHUNK: usize = 256 * 1024;
/// 왕복 시간이 가장 짧던 때보다 이만큼 늘면 길이 막힌 것이라 잠깐 쉰다. 그대로 밀어 넣으면 키와 마우스가 함께 늦는다
const CROWDED: Duration = Duration::from_millis(40);
/// 파일 이름의 한도 (바이트). Linux 는 255 인데 `(1)` 을 붙일 자리를 남긴다
const LONGEST: usize = 240;
const TEMP: &str = ".thuminal-drop-";
const LOST: &str = "연결이 끊겨 다 보내지 못했어요";

/// 받는 쪽 컴퓨터의 어디에 넣나
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    Downloads,
    Desktop,
}

/// 이 컴퓨터에서 그 폴더가 어디인가
pub type Folders = Arc<dyn Fn(Place) -> Option<PathBuf> + Send + Sync>;

/// 돌려준 값이 사는 동안 이 스레드가 파일을 로그인한 사용자의 권한으로 다룬다. 권한 높은 도우미만 쓴다
pub type AsUser = Arc<dyn Fn() -> std::result::Result<Box<dyn std::any::Any>, String> + Send + Sync>;

/// 보내는 일이 어디까지 됐나
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Progress {
    Moving { done: u64, total: u64 },
    /// 받은 쪽에 생긴 이름. 같은 이름이 있었으면 `(1)` 이 붙는다
    Done { names: Vec<String> },
    Failed(String),
}

/// 보내는 중인 것. 버리면 멈추고, 받는 쪽은 받던 것을 지운다
pub struct Sending {
    _stop: watch::Sender<bool>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Start {
    place: Place,
    files: u64,
    bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Item {
    /// `path` 는 맨 위부터의 이름들. 안에 든 것보다 먼저 온다
    Folder { path: Vec<String> },
    /// 바로 뒤에 내용이 `size` 바이트 온다
    File {
        path: Vec<String>,
        size: u64,
        #[serde(default)]
        modified_ms: Option<u64>,
        #[serde(default)]
        executable: bool,
    },
    /// 다 보냈다. 이것 없이 끝나면 도중에 그만둔 것이다
    End,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Answer {
    Done { names: Vec<String> },
    Failed { message: String },
}

type Outcome<T> = std::result::Result<T, String>;

// ───────────── 보내기 ─────────────

/// 블로킹 스레드에서 보내기 시작한다. `tell` 은 0.1초에 한 번쯤, 끝나면 마지막으로 한 번 온다
pub(crate) fn send(on: &Handle, conn: Connection, paths: Vec<PathBuf>, place: Place, tell: impl Fn(Progress) + Send + 'static) -> Sending {
    let (stop, stopped) = watch::channel(false);
    let handle = on.clone();
    on.spawn_blocking(move || {
        let net = Net { handle, stopped };
        let result = plan(&paths).and_then(|plan| net.push(&conn, plan, place, &tell));
        // 그만둔 것은 보는 쪽이 이미 안다
        if net.stopped.has_changed().is_ok() {
            tell(match result {
                Ok(names) => Progress::Done { names },
                Err(why) => Progress::Failed(why),
            });
        }
    });
    Sending { _stop: stop }
}

struct Plan {
    items: Vec<(PathBuf, Item)>,
    files: u64,
    bytes: u64,
}

fn plan(paths: &[PathBuf]) -> Outcome<Plan> {
    let mut plan = Plan { items: Vec::new(), files: 0, bytes: 0 };
    for path in paths {
        let name = path.file_name().map_or_else(|| "폴더".to_string(), |n| n.to_string_lossy().into_owned());
        walk(path, vec![name], &mut plan)?;
    }
    Ok(plan)
}

fn walk(at: &Path, path: Vec<String>, plan: &mut Plan) -> Outcome<()> {
    let name = path.last().cloned().unwrap_or_default();
    let nested = path.len() > 1;
    // 폴더 안의 링크가 폴더를 가리키면 끝없이 돌 수 있고, 가리키는 것이 없을 수도 있다. 그런 것은 보내지 않는다
    let linked = nested && at.is_symlink();
    let meta = match fs::metadata(at) {
        Ok(m) => m,
        Err(_) if linked => return Ok(()),
        Err(e) => return Err(format!("‘{name}’ 파일을 읽지 못했어요: {}", reason(&e))),
    };
    if meta.is_dir() {
        if linked {
            return Ok(());
        }
        plan.items.push((at.to_path_buf(), Item::Folder { path: path.clone() }));
        let inside = fs::read_dir(at).and_then(|d| d.collect::<io::Result<Vec<_>>>()).map_err(|e| format!("‘{name}’ 폴더를 읽지 못했어요: {}", reason(&e)))?;
        let mut inside: Vec<PathBuf> = inside.into_iter().map(|e| e.path()).collect();
        inside.sort();
        for child in inside {
            let mut path = path.clone();
            path.push(child.file_name().unwrap_or_default().to_string_lossy().into_owned());
            walk(&child, path, plan)?;
        }
    } else if meta.is_file() {
        let modified_ms = meta.modified().ok().and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()).map(|d| d.as_millis() as u64);
        plan.files += 1;
        plan.bytes += meta.len();
        plan.items.push((at.to_path_buf(), Item::File { path, size: meta.len(), modified_ms, executable: executable(&meta) }));
    } else if !nested {
        return Err(format!("‘{name}’은 보낼 수 있는 파일이 아니에요"));
    }
    Ok(())
}

/// 블로킹 스레드에서 네트워크를 기다린다. 그만두라고 하면 바로 돌아온다
struct Net {
    handle: Handle,
    stopped: watch::Receiver<bool>,
}

impl Net {
    fn wait<T>(&self, f: impl Future<Output = Outcome<T>>) -> Outcome<T> {
        let mut stopped = self.stopped.clone();
        self.handle.block_on(async {
            tokio::select! {
                // 보내는 중인 것을 버리면 `changed` 가 오류로 끝난다
                _ = stopped.changed() => Err("그만뒀어요".to_string()),
                r = f => r,
            }
        })
    }

    fn push(&self, conn: &Connection, plan: Plan, place: Place, tell: &impl Fn(Progress)) -> Outcome<Vec<String>> {
        let (mut tx, mut rx) = self.wait(async { conn.open_bi().await.map_err(|_| LOST.to_string()) })?;
        // 키와 단추가 늘 먼저 나간다
        let _ = tx.set_priority(-1);
        match self.pour(conn, &mut tx, &plan, place, tell) {
            Ok(()) => {}
            Err(Cut::Refused) => {}
            Err(Cut::Failed(why)) => {
                let _ = tx.reset(VarInt::from_u32(1));
                return Err(why);
            }
        }
        match self.wait(async { read_message::<_, Answer>(&mut rx).await.map_err(|_| LOST.to_string()) })? {
            Some(Answer::Done { names }) => Ok(names),
            Some(Answer::Failed { message }) => Err(message),
            None => Err(LOST.into()),
        }
    }

    fn pour(&self, conn: &Connection, tx: &mut SendStream, plan: &Plan, place: Place, tell: &impl Fn(Progress)) -> std::result::Result<(), Cut> {
        let total = plan.bytes;
        let mut done = 0u64;
        let mut told = Instant::now();
        tell(Progress::Moving { done, total });
        self.say(tx, &Start { place, files: plan.files, bytes: total })?;
        let mut buf = vec![0u8; CHUNK];
        for (at, item) in &plan.items {
            self.say(tx, item)?;
            let Item::File { path, size, .. } = item else { continue };
            let name = path.last().map_or("", String::as_str);
            let mut file = File::open(at).map_err(|e| Cut::Failed(format!("‘{name}’ 파일을 읽지 못했어요: {}", reason(&e))))?;
            let mut left = *size;
            while left > 0 {
                let room = left.min(CHUNK as u64) as usize;
                let n = match file.read(&mut buf[..room]) {
                    Ok(0) => return Err(Cut::Failed(format!("보내는 동안 ‘{name}’의 내용이 바뀌었어요. 다시 보내 주세요"))),
                    Ok(n) => n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(Cut::Failed(format!("‘{name}’ 파일을 읽지 못했어요: {}", reason(&e)))),
                };
                self.write(tx, &buf[..n])?;
                left -= n as u64;
                done += n as u64;
                if told.elapsed() >= Duration::from_millis(100) {
                    told = Instant::now();
                    tell(Progress::Moving { done, total });
                }
                // 길이 바뀌어 왕복 시간이 아예 길어졌을 수도 있으니 조각마다 이만큼만 쉰다
                for _ in 0..4 {
                    if conn.rtt() < conn.min_rtt() + CROWDED {
                        break;
                    }
                    self.wait(async { tokio::time::sleep(Duration::from_millis(5)).await; Ok(()) }).map_err(Cut::Failed)?;
                }
            }
        }
        self.say(tx, &Item::End)?;
        let _ = tx.finish();
        tell(Progress::Moving { done, total });
        Ok(())
    }

    fn say(&self, tx: &mut SendStream, m: &impl Serialize) -> std::result::Result<(), Cut> {
        let mut bytes = Vec::new();
        self.handle.block_on(write_message(&mut bytes, m)).map_err(|e| Cut::Failed(e.to_string()))?;
        self.write(tx, &bytes)
    }

    fn write(&self, tx: &mut SendStream, bytes: &[u8]) -> std::result::Result<(), Cut> {
        let done = self.wait(async {
            Ok(match tx.write_all(bytes).await {
                Ok(()) => Ok(()),
                // 받는 쪽이 더 받지 않겠다고 했다. 까닭은 답에 있다
                Err(WriteError::Stopped(_)) => Err(Cut::Refused),
                Err(_) => Err(Cut::Failed(LOST.into())),
            })
        });
        done.map_err(Cut::Failed)?
    }
}

enum Cut {
    Refused,
    Failed(String),
}

// ───────────── 받기 ─────────────

/// 이 연결에서 오는 파일을 모두 받는다. 연결이 끊기면 끝난다
pub(crate) async fn serve(conn: Connection, folders: Folders, as_user: Option<AsUser>) {
    while let Ok((tx, rx)) = conn.accept_bi().await {
        let (on, folders, as_user) = (Handle::current(), folders.clone(), as_user.clone());
        tokio::task::spawn_blocking(move || receive(&on, tx, rx, &folders, as_user.as_ref()));
    }
}

/// 스트림 하나로 온 것을 받는다. 블로킹 스레드에서 부른다
fn receive(on: &Handle, mut tx: SendStream, mut rx: RecvStream, folders: &Folders, as_user: Option<&AsUser>) {
    let taken = as_user.map(|become_user| become_user()).transpose().map_err(|why| {
        warn!(event = "screen_files_user", why);
        "그 컴퓨터에 로그인한 사용자의 폴더를 쓸 수 없어요".to_string()
    });
    let answer = match taken.and_then(|_user| take(on, &mut rx, folders)) {
        Ok(names) => Answer::Done { names },
        Err(message) => {
            warn!(event = "screen_files_failed", message);
            Answer::Failed { message }
        }
    };
    let _ = on.block_on(write_message(&mut tx, &answer));
    let _ = tx.finish();
    let _ = rx.stop(VarInt::from_u32(0));
}

fn take(on: &Handle, rx: &mut RecvStream, folders: &Folders) -> Outcome<Vec<String>> {
    let cut = |_| "보내는 쪽에서 그만뒀어요".to_string();
    let start: Start = on.block_on(read_message(rx)).map_err(cut)?.ok_or("받을 것이 없어요")?;
    let folder = folders(start.place).or_else(|| folders(Place::Downloads)).ok_or("그 컴퓨터에서 받을 폴더를 찾지 못했어요")?;
    fs::create_dir_all(&folder).map_err(|e| format!("그 컴퓨터에 폴더를 만들지 못했어요: {}", reason(&e)))?;
    sweep(&folder);
    let temp = Temp::new(&folder).map_err(|e| format!("그 컴퓨터의 폴더에 쓰지 못했어요: {}", reason(&e)))?;

    // 보낸 이름들 → 실제로 만든 자리. 이름은 하나씩 고쳐 붙이므로 임시 폴더 밖으로 나갈 수 없다
    let mut made: HashMap<Vec<String>, PathBuf> = HashMap::from([(Vec::new(), temp.0.clone())]);
    let mut tops: Vec<(PathBuf, bool)> = Vec::new();
    let mut buf = vec![0u8; CHUNK];
    loop {
        let item: Item = on.block_on(read_message(rx)).map_err(cut)?.ok_or_else(|| cut(io::ErrorKind::UnexpectedEof.into()))?;
        let (path, is_folder) = match &item {
            Item::Folder { path } => (path, true),
            Item::File { path, .. } => (path, false),
            Item::End => break,
        };
        let (name, parent) = path.split_last().ok_or("이름이 없는 파일이 왔어요")?;
        let parent = made.get(parent).ok_or("폴더보다 안에 든 파일이 먼저 왔어요")?;
        let name = clean(name, cfg!(windows));
        let at = free(parent, &name, is_folder);
        let failed = |e: io::Error| format!("그 컴퓨터에 ‘{name}’ 파일을 쓰지 못했어요: {}", reason(&e));
        if path.len() == 1 {
            tops.push((at.clone(), is_folder));
        }
        let Item::File { size, modified_ms, executable, .. } = item else {
            fs::create_dir(&at).map_err(failed)?;
            made.insert(path.clone(), at);
            continue;
        };
        let mut file = OpenOptions::new().write(true).create_new(true).open(&at).map_err(failed)?;
        let mut left = size;
        while left > 0 {
            let room = left.min(CHUNK as u64) as usize;
            let n = on.block_on(rx.read(&mut buf[..room])).map_err(|e| cut(e.into()))?.ok_or_else(|| cut(io::ErrorKind::UnexpectedEof.into()))?;
            file.write_all(&buf[..n]).map_err(failed)?;
            left -= n as u64;
        }
        if let Some(t) = modified_ms.and_then(|ms| SystemTime::UNIX_EPOCH.checked_add(Duration::from_millis(ms))) {
            let _ = file.set_times(FileTimes::new().set_modified(t));
        }
        if executable {
            let _ = make_executable(&file);
        }
    }

    let mut names = Vec::new();
    for (at, is_folder) in tops {
        let name = at.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let last = free(&folder, &name, is_folder);
        fs::rename(&at, &last).map_err(|e| format!("그 컴퓨터에 ‘{name}’ 파일을 쓰지 못했어요: {}", reason(&e)))?;
        names.push(last.file_name().unwrap_or_default().to_string_lossy().into_owned());
    }
    info!(event = "screen_files", files = start.files, bytes = start.bytes, place = ?start.place);
    Ok(names)
}

/// 받는 동안 두는 폴더. 옮기고 남은 것은 지운다
struct Temp(PathBuf);

impl Temp {
    fn new(folder: &Path) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let at = folder.join(format!("{TEMP}{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let _ = fs::remove_dir_all(&at);
        fs::create_dir(&at)?;
        Ok(Self(at))
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        if let Err(e) = fs::remove_dir_all(&self.0) {
            warn!(event = "screen_files_left", error = %e);
        }
    }
}

/// 받던 도우미가 갑자기 죽어 남은 임시 폴더를 지운다. 지금 쓰는 것일 수 있으니 하루가 지난 것만
fn sweep(folder: &Path) {
    let Ok(all) = fs::read_dir(folder) else { return };
    for e in all.flatten().filter(|e| e.file_name().to_string_lossy().starts_with(TEMP)) {
        let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|d| d > Duration::from_secs(86_400));
        if old {
            let _ = fs::remove_dir_all(e.path());
        }
    }
}

/// 이 폴더에 아직 없는 이름. 있으면 `이름 (1).png` 처럼 붙인다
fn free(folder: &Path, name: &str, is_folder: bool) -> PathBuf {
    let (stem, ext) = if is_folder { (name, "") } else { split(name) };
    std::iter::once(name.to_string())
        .chain((1..).map(|n| format!("{stem} ({n}){ext}")))
        .map(|n| folder.join(n))
        .find(|p| p.symlink_metadata().is_err())
        .unwrap()
}

/// 확장자(점까지)를 가른다. `.bashrc` 는 이름뿐이다
fn split(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 => name.split_at(i),
        _ => (name, ""),
    }
}

/// 이 컴퓨터에서 쓸 수 있는 이름으로 고친다
fn clean(name: &str, windows: bool) -> String {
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
        let (stem, ext) = split(&s);
        let ext = if ext.len() < 32 { ext } else { "" };
        let mut end = LONGEST - ext.len();
        while !stem.is_char_boundary(end.min(stem.len())) {
            end -= 1;
        }
        s = format!("{}{ext}", &stem[..end.min(stem.len())]);
    }
    s
}

/// OS 가 준 오류를 사람이 읽을 말로
fn reason(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => "디스크가 가득 찼어요".into(),
        io::ErrorKind::PermissionDenied => "권한이 없어요".into(),
        io::ErrorKind::NotFound => "파일이 없어요".into(),
        io::ErrorKind::ReadOnlyFilesystem => "읽기만 되는 디스크예요".into(),
        _ => e.to_string(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::{self, Identity};
    use std::sync::Mutex;

    struct Pair {
        rt: tokio::runtime::Runtime,
        conn: Connection,
        _door: quinn::Endpoint,
        _client: quinn::Endpoint,
        dir: tempfile::TempDir,
    }

    impl Pair {
        fn new() -> Self {
            Self::with(None)
        }

        fn with(as_user: Option<AsUser>) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let rt = tokio::runtime::Runtime::new().unwrap();
            let (home, _guard) = (dir.path().to_path_buf(), rt.enter());
            let folders: Folders = Arc::new(move |p| (p == Place::Downloads).then(|| home.join("받는 곳")));
            let id = Identity::generate().unwrap();
            let door = id.listen(([127, 0, 0, 1], 0).into()).unwrap();
            let accepting = door.clone();
            rt.spawn(async move {
                let conn = accepting.accept().await.unwrap().await.unwrap();
                serve(conn, folders, as_user).await;
            });
            let (_client, conn) = rt.block_on(net::connect(door.local_addr().unwrap(), &id.fingerprint)).unwrap();
            Self { conn, _door: door, _client, dir, rt }
        }

        fn at(&self, path: &str) -> PathBuf {
            self.dir.path().join(path)
        }

        fn put(&self, path: &str, body: &[u8]) -> PathBuf {
            let at = self.at(path);
            fs::create_dir_all(at.parent().unwrap()).unwrap();
            fs::write(&at, body).unwrap();
            at
        }

        /// 다 될 때까지 기다린다
        fn send(&self, paths: Vec<PathBuf>, place: Place) -> Progress {
            let (tx, rx) = std::sync::mpsc::channel();
            let tx = Mutex::new(tx);
            let _sending = send(self.rt.handle(), self.conn.clone(), paths, place, move |p| drop(tx.lock().unwrap().send(p)));
            rx.iter().find(|p| !matches!(p, Progress::Moving { .. })).unwrap()
        }

        fn received(&self) -> Vec<String> {
            let mut all: Vec<String> = fs::read_dir(self.at("받는 곳")).map(|d| d.map(|e| e.unwrap().file_name().into_string().unwrap()).collect()).unwrap_or_default();
            all.sort();
            all
        }
    }

    #[test]
    fn files_and_folders_arrive_whole_and_never_replace_what_is_there() {
        let p = Pair::new();
        let big: Vec<u8> = (0..3_000_000u32).map(|i| (i * 7 % 253) as u8).collect();
        let a = p.put("보낼 것/사진.png", &big);
        p.put("보낼 것/폴더/안/깊은 글.txt", "안녕".as_bytes());
        p.put("보낼 것/폴더/빈 파일", b"");
        fs::create_dir_all(p.at("보낼 것/폴더/빈 폴더")).unwrap();
        p.put("받는 곳/사진.png", b"old");
        let when = SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
        File::options().write(true).open(&a).unwrap().set_times(FileTimes::new().set_modified(when)).unwrap();

        // 없는 자리(바탕 화면)를 고르면 다운로드에 넣는다
        let done = p.send(vec![a, p.at("보낼 것/폴더")], Place::Desktop);
        assert_eq!(done, Progress::Done { names: vec!["사진 (1).png".into(), "폴더".into()] });
        assert_eq!(fs::read(p.at("받는 곳/사진.png")).unwrap(), b"old");
        assert_eq!(fs::read(p.at("받는 곳/사진 (1).png")).unwrap(), big);
        assert_eq!(fs::metadata(p.at("받는 곳/사진 (1).png")).unwrap().modified().unwrap(), when);
        assert_eq!(fs::read_to_string(p.at("받는 곳/폴더/안/깊은 글.txt")).unwrap(), "안녕");
        assert_eq!(fs::read(p.at("받는 곳/폴더/빈 파일")).unwrap(), b"");
        assert!(p.at("받는 곳/폴더/빈 폴더").is_dir());
        assert_eq!(p.received(), ["사진 (1).png", "사진.png", "폴더"]);
    }

    #[test]
    fn writes_only_while_acting_as_the_user() {
        struct Acting;
        impl Drop for Acting {
            fn drop(&mut self) {
                ACTING.with(|a| a.set(false));
            }
        }
        thread_local!(static ACTING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
        static BACK: AtomicU64 = AtomicU64::new(0);
        let p = Pair::with(Some(Arc::new(|| {
            assert!(!ACTING.with(|a| a.replace(true)), "앞의 것이 되돌아왔다");
            BACK.fetch_add(1, Ordering::Relaxed);
            Ok(Box::new(Acting))
        })));
        let a = p.put("보낼 것/a.txt", b"a");
        for _ in 0..3 {
            assert!(matches!(p.send(vec![a.clone()], Place::Downloads), Progress::Done { .. }));
        }
        assert_eq!(BACK.load(Ordering::Relaxed), 3);

        // 사용자가 될 수 없으면 아무것도 쓰지 않는다
        let p = Pair::with(Some(Arc::new(|| Err("로그인한 사람이 없다".into()))));
        let a = p.put("보낼 것/a.txt", b"a");
        let Progress::Failed(why) = p.send(vec![a], Place::Downloads) else { panic!() };
        assert!(why.contains("로그인한 사용자"), "{why}");
        assert!(!p.at("받는 곳").exists());
    }

    #[test]
    fn a_missing_file_stops_everything_and_leaves_nothing() {
        let p = Pair::new();
        let ok = p.put("보낼 것/되는 것.txt", b"ok");
        let Progress::Failed(why) = p.send(vec![ok.clone(), p.at("보낼 것/없는 것.txt")], Place::Downloads) else { panic!() };
        assert!(why.contains("없는 것.txt"), "{why}");
        assert!(p.received().is_empty());
        // 그 뒤로도 보낼 수 있다
        assert!(matches!(p.send(vec![ok], Place::Downloads), Progress::Done { .. }));
    }

    #[test]
    fn stopping_halfway_leaves_nothing_behind() {
        let p = Pair::new();
        let huge = p.at("큰 것.bin");
        // 자리만 잡은 빈 파일이라 디스크를 쓰지 않는다
        File::create(&huge).unwrap().set_len(20 << 30).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = Mutex::new(tx);
        let sending = send(p.rt.handle(), p.conn.clone(), vec![huge], Place::Downloads, move |s| drop(tx.lock().unwrap().send(s)));
        while !matches!(rx.recv().unwrap(), Progress::Moving { done, .. } if done > 1_000_000) {}
        assert_eq!(p.received().len(), 1, "받는 동안에는 임시 폴더만 있다");
        drop(sending);
        let until = Instant::now() + Duration::from_secs(5);
        while !p.received().is_empty() {
            assert!(Instant::now() < until, "받던 것이 남았다: {:?}", p.received());
            std::thread::sleep(Duration::from_millis(10));
        }
        // 그만둔 것은 끝났다고도 실패했다고도 알리지 않는다
        assert!(rx.iter().all(|s| matches!(s, Progress::Moving { .. })));
    }

    #[test]
    fn a_folder_that_cannot_be_written_says_why() {
        let p = Pair::new();
        let a = p.put("보낼 것/a.bin", &vec![1; 2_000_000]);
        // 받을 폴더 자리에 파일이 있다
        p.put("받는 곳", b"");
        let Progress::Failed(why) = p.send(vec![a], Place::Downloads) else { panic!() };
        assert!(why.starts_with("그 컴퓨터에 폴더를 만들지 못했어요"), "{why}");
    }

    #[test]
    fn names_are_made_safe() {
        for (from, unix, windows) in [
            ("보고서.pdf", "보고서.pdf", "보고서.pdf"),
            ("\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}.txt", "한글.txt", "한글.txt"),
            ("../../etc/passwd", ".._.._etc_passwd", ".._.._etc_passwd"),
            ("..", "..", "_"),
            ("a:b?.txt", "a:b?.txt", "a_b_.txt"),
            ("con.txt", "con.txt", "_con.txt"),
            ("com1", "com1", "_com1"),
            ("common.txt", "common.txt", "common.txt"),
            ("끝 점. ", "끝 점. ", "끝 점"),
            ("fdp.\u{202e}exe", "fdp.exe", "fdp.exe"),
        ] {
            let unix = if unix == ".." { "_" } else { unix };
            assert_eq!(clean(from, false), unix);
            assert_eq!(clean(from, true), windows);
        }
        let long = clean(&format!("{}.png", "가".repeat(200)), false);
        assert!(long.len() <= LONGEST && long.ends_with("가.png"), "{long}");
        assert_eq!(split(".bashrc"), (".bashrc", ""));
        assert_eq!(split("a.tar.gz"), ("a.tar", ".gz"));
    }
}
