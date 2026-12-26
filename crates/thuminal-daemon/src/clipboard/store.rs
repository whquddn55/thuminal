//! 클립보드 기록의 저장 (`clipboard.sqlite` 와 `clipboard/blobs/`).
//!
//! 변화 하나(복사 · 지우기 · 고정)가 `entries` 한 줄이고 `(origin, seq)` 로 가리킨다. `have` 는 기기마다 몇 번까지 보았는지다.
//! 데몬끼리는 `have` 를 견줘 없는 줄만 주고받는다 ([`Store::page`] · [`Store::apply`]). 지워지거나 기한이 지난 줄은 넘겨주지 않아
//! 순번이 빌 수 있고, 받는 쪽은 상대의 `have` 까지 본 것으로 친다.
//!
//! **차례는 시각이 아니라 나이로 맞춘다.** 컴퓨터마다 시계가 다르므로(윈도 · 리눅스를 번갈아 켜면 9시간씩 어긋난다)
//! 넘겨줄 때 "몇 ms 전에 복사했다"를 싣고, 받는 쪽이 자기 시계의 시각(`at`)으로 바꾼다. 몇 초 안에 겹친 복사는 전달에 걸린
//! 시간 때문에 컴퓨터마다 답이 갈릴 수 있어 램포트 시계로 가른다 ([`CLOSE`]).

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock};

use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use thuminal_protocol::{ClipBlob, ClipChange, ClipContent, ClipDevice, ClipEntry, ClipKind, ClipRef, ClipSync};

/// 고정하지 않은 기록을 두는 날
pub const KEEP_DAYS: u32 = 30;
const DAY: u64 = 24 * 60 * 60 * 1000;
/// 지우기 · 고정 줄을 두는 날. 이보다 오래 꺼져 있던 컴퓨터는 지운 것을 모를 수 있다
const KEEP_OPS_DAYS: u64 = 90;
/// 이 안에 겹친 두 복사는 시각이 아니라 램포트 시계로 가른다
const CLOSE: u64 = 2_000;
/// 한 번에 넘겨주는 줄 수와 글 크기
const PAGE_ENTRIES: usize = 500;
const PAGE_BYTES: usize = 4 * 1024 * 1024;

const SCHEMA: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA busy_timeout = 5000;
PRAGMA synchronous = NORMAL;
PRAGMA secure_delete = ON;
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS devices (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  os TEXT NOT NULL,
  is_on INTEGER,
  clock INTEGER NOT NULL,
  by_id TEXT NOT NULL,
  node TEXT NOT NULL DEFAULT '',
  seen_at INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS have (origin TEXT PRIMARY KEY, seq INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS entries (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  origin TEXT NOT NULL,
  seq INTEGER NOT NULL,
  clock INTEGER NOT NULL,
  at INTEGER NOT NULL,
  op TEXT NOT NULL,
  target_origin TEXT,
  target_seq INTEGER,
  pinned INTEGER NOT NULL DEFAULT 0,
  pin_clock INTEGER NOT NULL DEFAULT 0,
  print TEXT NOT NULL DEFAULT '',
  text TEXT NOT NULL DEFAULT '',
  content TEXT NOT NULL DEFAULT '',
  local_paths TEXT NOT NULL DEFAULT '[]',
  dropped INTEGER NOT NULL DEFAULT 0,
  wanted_at INTEGER NOT NULL DEFAULT 0,
  kept_until INTEGER NOT NULL DEFAULT 0,
  UNIQUE (origin, seq)
);
CREATE INDEX IF NOT EXISTS entries_at ON entries (op, dropped, at);
CREATE INDEX IF NOT EXISTS entries_print ON entries (print);
CREATE INDEX IF NOT EXISTS entries_target ON entries (target_origin, target_seq);
CREATE TABLE IF NOT EXISTS sources (key TEXT PRIMARY KEY, path TEXT NOT NULL, size INTEGER NOT NULL, modified INTEGER NOT NULL);
"#;

pub type Result<T> = std::result::Result<T, StoreError>;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("클립보드 기록을 읽고 쓰지 못했어요: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("클립보드 기록을 읽고 쓰지 못했어요: {0}")]
    Io(#[from] std::io::Error),
}

/// 복사 한 줄
#[derive(Debug, Clone)]
pub struct Copy {
    pub id: u64,
    pub origin: String,
    pub seq: u64,
    pub clock: u64,
    pub at: u64,
    pub pinned: bool,
    pub content: ClipContent,
    /// 이 컴퓨터에서 복사한 파일의 원래 경로들
    pub local_paths: Vec<String>,
    /// [받기]를 누른 때 (누르지 않았으면 0)
    pub wanted_at: u64,
    /// 이때까지는 한도에 넣지 않는다 ([받기]로 받은 것)
    pub kept_until: u64,
}

impl Copy {
    pub fn key(&self) -> ClipRef {
        ClipRef { origin: self.origin.clone(), seq: self.seq }
    }

    /// 따로 받는 내용들
    pub fn blobs(&self) -> Vec<&ClipBlob> {
        let c = &self.content;
        [&c.text_part, &c.html, &c.png].into_iter().flatten().chain(c.files.iter().filter_map(|f| f.blob.as_ref())).collect()
    }

    /// 내용 전체 크기. 긴 글은 앞부분이 아니라 내용의 크기로 센다
    pub fn size(&self) -> u64 {
        let inline = if self.content.kind == ClipKind::Text && self.content.text_part.is_none() { self.content.text.len() as u64 } else { 0 };
        inline + self.blobs().iter().map(|b| b.size).sum::<u64>()
    }
}

/// 받은 변화를 넣은 결과
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Applied {
    /// 새 줄이 있다 (다른 데몬에 넘겨줄 것이 생겼다)
    pub entries: usize,
    /// 받은 것 가운데 하나가 가장 최근 복사가 됐다 (앞의 것이 지워져 옛것이 맨 위로 온 것은 아니다)
    pub newest: bool,
    /// 지워진 복사의 `print`
    pub deleted: Vec<String>,
}

pub struct Store {
    conn: Mutex<Connection>,
    /// `<데이터 폴더>/clipboard`
    pub dir: PathBuf,
    pub me: String,
    /// 내용 파일을 쓰고 그 줄을 넣는 동안(읽기) 정리(쓰기)가 끼어들지 못하게 한다
    pub blobs: RwLock<()>,
}

const COPY: &str = "id, origin, seq, clock, at, pinned, text, content, local_paths, wanted_at, kept_until";

fn copy(r: &Row) -> rusqlite::Result<Copy> {
    let text: String = r.get(6)?;
    let body: String = r.get(7)?;
    let mut content: ClipContent = serde_json::from_str(&body).map_err(|e| rusqlite::Error::FromSqlConversionFailure(7, rusqlite::types::Type::Text, Box::new(e)))?;
    content.text = text;
    Ok(Copy {
        id: r.get::<_, i64>(0)? as u64,
        origin: r.get(1)?,
        seq: r.get::<_, i64>(2)? as u64,
        clock: r.get::<_, i64>(3)? as u64,
        at: r.get::<_, i64>(4)? as u64,
        pinned: r.get(5)?,
        content,
        local_paths: serde_json::from_str(&r.get::<_, String>(8)?).unwrap_or_default(),
        wanted_at: r.get::<_, i64>(9)? as u64,
        kept_until: r.get::<_, i64>(10)? as u64,
    })
}

fn meta(conn: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row("select value from meta where key = ?1", [key], |r| r.get(0)).optional()
}

fn set_meta(conn: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    conn.execute("insert into meta (key, value) values (?1, ?2) on conflict (key) do update set value = ?2", [key, value]).map(|_| ())
}

fn clock(conn: &Connection) -> rusqlite::Result<u64> {
    Ok(meta(conn, "clock")?.and_then(|v| v.parse().ok()).unwrap_or(0))
}

/// 본 시계만큼 올린다
fn see_clock(conn: &Connection, seen: u64) -> rusqlite::Result<()> {
    if seen > clock(conn)? { set_meta(conn, "clock", &seen.to_string()) } else { Ok(()) }
}

fn tick(conn: &Connection) -> rusqlite::Result<u64> {
    let c = clock(conn)? + 1;
    set_meta(conn, "clock", &c.to_string())?;
    Ok(c)
}

fn have(conn: &Connection) -> rusqlite::Result<BTreeMap<String, u64>> {
    conn.prepare_cached("select origin, seq from have")?.query_map([], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as u64)))?.collect()
}

fn see(conn: &Connection, origin: &str, seq: u64) -> rusqlite::Result<()> {
    conn.prepare_cached("insert into have (origin, seq) values (?1, ?2) on conflict (origin) do update set seq = max(seq, ?2)")?
        .execute(params![origin, seq as i64])
        .map(|_| ())
}

fn newest(conn: &Connection) -> rusqlite::Result<Option<Copy>> {
    conn.query_row(&format!("select {COPY} from entries where op = 'copy' and dropped = 0 order by at desc, id desc limit 1"), [], copy).optional()
}

/// 시계가 뒤로 옮겨졌으면(부팅 직후 어긋난 시계가 맞춰짐) 앞날에 남은 줄을 지금으로 당긴다. 차례는 그대로 둔다
fn settle(conn: &Connection, now: u64) -> rusqlite::Result<()> {
    let ahead: Vec<i64> = conn
        .prepare_cached("select id from entries where at > ?1 order by at desc, id desc")?
        .query_map([(now + CLOSE) as i64], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for (i, id) in ahead.iter().enumerate() {
        conn.execute("update entries set at = ?1 where id = ?2", params![now.saturating_sub(i as u64) as i64, id])?;
    }
    Ok(())
}

/// 지운다. 지워진 것의 `print` 를 돌려준다
fn erase(conn: &Connection, target: &ClipRef) -> rusqlite::Result<Option<String>> {
    let found = conn
        .query_row("select id, print from entries where op = 'copy' and origin = ?1 and seq = ?2", params![target.origin, target.seq as i64], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })
        .optional()?;
    if let Some((id, _)) = &found {
        conn.execute("delete from entries where id = ?1", [id])?;
    }
    Ok(found.map(|f| f.1))
}

/// 한 줄을 넣는다. 지워진 복사면 넣지 않고 None
fn insert(conn: &Connection, e: &ClipEntry, at: u64, local_paths: &[String]) -> rusqlite::Result<Option<u64>> {
    let base = params![e.origin, e.seq as i64, e.clock as i64, at as i64];
    match &e.change {
        ClipChange::Copy { content, pin } => {
            let key = params![e.origin, e.seq as i64];
            let gone = conn.query_row("select 1 from entries where op = 'delete' and target_origin = ?1 and target_seq = ?2", key, |_| Ok(())).optional()?;
            if gone.is_some() {
                return Ok(None);
            }
            // 고정이 복사보다 먼저 왔을 수 있다
            let known: Option<(bool, u64)> = conn
                .query_row(
                    "select pinned, clock from entries where op = 'pin' and target_origin = ?1 and target_seq = ?2 order by clock desc, pinned desc limit 1",
                    key,
                    |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as u64)),
                )
                .optional()?;
            let (pinned, pin_clock) = [*pin, known].into_iter().flatten().max_by_key(|(p, c)| (*c, *p)).unwrap_or((false, 0));
            let mut body = content.clone();
            let text = std::mem::take(&mut body.text);
            conn.prepare_cached("insert into entries (origin, seq, clock, at, op, pinned, pin_clock, print, text, content, local_paths) values (?1, ?2, ?3, ?4, 'copy', ?5, ?6, ?7, ?8, ?9, ?10)")?
                .execute(params![
                    e.origin,
                    e.seq as i64,
                    e.clock as i64,
                    at as i64,
                    pinned,
                    pin_clock as i64,
                    content.print,
                    text,
                    serde_json::to_string(&body).unwrap_or_default(),
                    serde_json::to_string(local_paths).unwrap_or_default()
                ])?;
        }
        ClipChange::Delete { target } => {
            conn.execute("insert into entries (origin, seq, clock, at, op) values (?1, ?2, ?3, ?4, 'delete')", base)?;
            let id = conn.last_insert_rowid();
            conn.execute("update entries set target_origin = ?1, target_seq = ?2 where id = ?3", params![target.origin, target.seq as i64, id])?;
        }
        ClipChange::Pin { target, pinned } => {
            conn.execute("insert into entries (origin, seq, clock, at, op) values (?1, ?2, ?3, ?4, 'pin')", base)?;
            let id = conn.last_insert_rowid();
            conn.execute("update entries set target_origin = ?1, target_seq = ?2, pinned = ?3 where id = ?4", params![target.origin, target.seq as i64, pinned, id])?;
            conn.execute(
                "update entries set pinned = ?1, pin_clock = ?2 where op = 'copy' and origin = ?3 and seq = ?4 and (pin_clock < ?2 or (pin_clock = ?2 and pinned < ?1))",
                params![pinned, e.clock as i64, target.origin, target.seq as i64],
            )?;
            return Ok(Some(id as u64));
        }
    }
    Ok(Some(conn.last_insert_rowid() as u64))
}

impl Store {
    pub fn open(home: &Path) -> Result<Self> {
        let dir = home.join("clipboard");
        for d in ["blobs", "part", "files", "in"] {
            std::fs::create_dir_all(dir.join(d))?;
        }
        crate::sys::set_mode(&dir, 0o700)?;
        // 도우미와 폰이 두고 간 것
        for e in std::fs::read_dir(dir.join("in"))?.flatten() {
            let _ = if e.path().is_dir() { std::fs::remove_dir_all(e.path()) } else { std::fs::remove_file(e.path()) };
        }
        let file = home.join("clipboard.sqlite");
        // sqlite 는 WAL 파일 권한을 이 파일에 맞춘다. 비밀이 섞일 수 있어 본인만 읽게 먼저 만든다
        drop(std::fs::OpenOptions::new().create(true).append(true).open(&file)?);
        crate::sys::set_mode(&file, 0o600)?;
        let conn = Connection::open(&file)?;
        conn.execute_batch(SCHEMA)?;
        // 기기 id 는 이 파일과 함께 간다. 파일을 잃고 다시 만들면 다른 기기가 되어 순번이 겹치지 않는다
        let me = match meta(&conn, "me")? {
            Some(m) => m,
            None => {
                let m = crate::remote::random_hex(8);
                set_meta(&conn, "me", &m)?;
                m
            }
        };
        Ok(Self { conn: Mutex::new(conn), dir, me, blobs: RwLock::new(()) })
    }

    pub fn meta(&self, key: &str) -> Option<String> {
        meta(&self.conn.lock().unwrap(), key).ok().flatten()
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        Ok(set_meta(&self.conn.lock().unwrap(), key, value)?)
    }

    // ---- 기기 ----

    pub fn devices(&self) -> Result<Vec<ClipDevice>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("select id, name, os, is_on, clock, by_id from devices order by name, id")?;
        let rows = stmt.query_map([], |r| Ok(ClipDevice { id: r.get(0)?, name: r.get(1)?, os: r.get(2)?, on: r.get(3)?, clock: r.get::<_, i64>(4)? as u64, by: r.get(5)? }))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn device(&self, id: &str) -> Option<ClipDevice> {
        self.devices().ok()?.into_iter().find(|d| d.id == id)
    }

    /// 이 컴퓨터에서 기기 하나를 바꾼다
    pub fn change_device(&self, id: &str, change: impl FnOnce(&mut ClipDevice)) -> Result<bool> {
        let old = self.device(id);
        let mut d = old.clone().unwrap_or_else(|| ClipDevice { id: id.into(), name: String::new(), os: String::new(), on: None, clock: 0, by: self.me.clone() });
        change(&mut d);
        if old.as_ref() == Some(&d) {
            return Ok(false);
        }
        d.clock = tick(&self.conn.lock().unwrap())?;
        d.by = self.me.clone();
        self.merge_devices(std::slice::from_ref(&d))
    }

    /// 다른 데몬이 아는 기기들과 합친다. 바뀐 것이 있으면 true
    pub fn merge_devices(&self, devices: &[ClipDevice]) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let mut changed = 0;
        for d in devices {
            see_clock(&conn, d.clock)?;
            changed += conn.execute(
                "insert into devices (id, name, os, is_on, clock, by_id) values (?1, ?2, ?3, ?4, ?5, ?6)
                 on conflict (id) do update set name = ?2, os = ?3, is_on = ?4, clock = ?5, by_id = ?6
                 where clock < ?5 or (clock = ?5 and by_id < ?6)",
                params![d.id, d.name, d.os, d.on, d.clock as i64, d.by],
            )?;
        }
        Ok(changed > 0)
    }

    /// 이 기기를 지금 Tailscale 기기 `node` 에서 만났다
    pub fn met(&self, id: &str, node: &str, now: u64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("update devices set node = '' where node = ?1 and id <> ?2", [node, id])?;
        conn.execute("update devices set node = ?1, seen_at = ?2 where id = ?3", params![node, now as i64, id])?;
        Ok(())
    }

    /// 기기 id → (Tailscale 기기 id, 마지막으로 만난 때)
    pub fn nodes(&self) -> Result<BTreeMap<String, (String, u64)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("select id, node, seen_at from devices")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get::<_, i64>(2)? as u64))))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // ---- 변화 만들기 ----

    /// 이 컴퓨터에서 `at` 에 생긴 변화들을 넣는다. 마지막 줄 번호를 돌려준다
    pub fn add(&self, changes: Vec<ClipChange>, local_paths: &[String], at: u64, now: u64) -> Result<u64> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        settle(&tx, now)?;
        let mut seq = have(&tx)?.get(&self.me).copied().unwrap_or(0);
        let mut id = 0;
        for change in changes {
            seq += 1;
            let clock = tick(&tx)?;
            let mut at = at;
            match &change {
                // 방금 받은 것이 전달 시간만큼 앞날일 수 있다. 여기서 복사한 것은 그보다 새것이다
                ClipChange::Copy { .. } => {
                    if let Some(top) = newest(&tx)?.filter(|n| n.at >= at && n.at - at <= CLOSE) {
                        at = top.at + 1;
                    }
                }
                ClipChange::Delete { target } => drop(erase(&tx, target)?),
                ClipChange::Pin { .. } => {}
            }
            let e = ClipEntry { origin: self.me.clone(), seq, clock, age: 0, change };
            id = insert(&tx, &e, at, local_paths)?.unwrap_or(0);
        }
        see(&tx, &self.me, seq)?;
        tx.commit()?;
        Ok(id)
    }

    /// 큰 파일의 원래 자리. 해시를 내지 않았으므로 달라고 할 때 이것으로 찾는다
    pub fn add_sources(&self, sources: &[Source]) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        for s in sources {
            tx.execute("insert or replace into sources (key, path, size, modified) values (?1, ?2, ?3, ?4)", params![s.key, s.path.to_string_lossy(), s.size as i64, s.modified as i64])?;
        }
        Ok(tx.commit()?)
    }

    /// 아직 그대로인 원래 파일
    pub fn source(&self, key: &str) -> Option<PathBuf> {
        let conn = self.conn.lock().unwrap();
        let s = conn
            .prepare_cached("select path, size, modified from sources where key = ?1")
            .ok()?
            .query_row([key], |r| Ok(Source { key: key.into(), path: PathBuf::from(r.get::<_, String>(0)?), size: r.get::<_, i64>(1)? as u64, modified: r.get::<_, i64>(2)? as u64 }))
            .ok()?;
        let m = std::fs::metadata(&s.path).ok()?;
        (m.is_file() && m.len() == s.size && modified(&m) == s.modified).then_some(s.path)
    }

    // ---- 맞추기 ----

    /// `have` 를 본 상대에게 없는 변화들
    pub fn page(&self, theirs: &BTreeMap<String, u64>, now: u64) -> Result<ClipSync> {
        let conn = self.conn.lock().unwrap();
        let mine = have(&conn)?;
        let mut out = ClipSync { me: self.me.clone(), have: mine.clone(), ..ClipSync::default() };
        let mut bytes = 0;
        for (origin, last) in &mine {
            let from = theirs.get(origin).copied().unwrap_or(0);
            if from >= *last {
                continue;
            }
            let mut stmt = conn.prepare_cached(
                "select seq, clock, at, op, target_origin, target_seq, pinned, pin_clock, text, content from entries where origin = ?1 and seq > ?2 order by seq",
            )?;
            let mut rows = stmt.query(params![origin, from as i64])?;
            while let Some(r) = rows.next()? {
                if out.entries.len() >= PAGE_ENTRIES || bytes >= PAGE_BYTES {
                    out.more = true;
                    return Ok(out);
                }
                let target = || -> rusqlite::Result<ClipRef> { Ok(ClipRef { origin: r.get(4)?, seq: r.get::<_, i64>(5)? as u64 }) };
                let change = match r.get::<_, String>(3)?.as_str() {
                    "delete" => ClipChange::Delete { target: target()? },
                    "pin" => ClipChange::Pin { target: target()?, pinned: r.get(6)? },
                    _ => {
                        let (text, body): (String, String) = (r.get(8)?, r.get(9)?);
                        let Ok(mut content) = serde_json::from_str::<ClipContent>(&body) else { continue };
                        bytes += text.len() + body.len();
                        content.text = text;
                        let clock = r.get::<_, i64>(7)? as u64;
                        ClipChange::Copy { content, pin: (clock > 0).then_some((r.get(6)?, clock)) }
                    }
                };
                out.entries.push(ClipEntry {
                    origin: origin.clone(),
                    seq: r.get::<_, i64>(0)? as u64,
                    clock: r.get::<_, i64>(1)? as u64,
                    age: now.saturating_sub(r.get::<_, i64>(2)? as u64),
                    change,
                });
            }
        }
        Ok(out)
    }

    pub fn have(&self) -> Result<BTreeMap<String, u64>> {
        Ok(have(&self.conn.lock().unwrap())?)
    }

    /// 다른 데몬이 준 변화를 넣는다
    pub fn apply(&self, sync: &ClipSync, now: u64) -> Result<Applied> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        settle(&tx, now)?;
        let mut mine = have(&tx)?;
        let last: i64 = tx.query_row("select coalesce(max(id), 0) from entries", [], |r| r.get(0))?;
        let mut out = Applied::default();
        for e in &sync.entries {
            if e.seq <= mine.get(&e.origin).copied().unwrap_or(0) || !valid(e) {
                continue;
            }
            see_clock(&tx, e.clock)?;
            let mut at = now.saturating_sub(e.age);
            if matches!(e.change, ClipChange::Copy { .. })
                && let Some(top) = newest(&tx)?
                && at.abs_diff(top.at) <= CLOSE
            {
                let newer = (e.clock, &e.origin) > (top.clock, &top.origin);
                at = if newer { at.max(top.at + 1) } else { at.min(top.at.saturating_sub(1)) };
            }
            if let ClipChange::Delete { target } = &e.change {
                out.deleted.extend(erase(&tx, target)?);
            }
            insert(&tx, e, at, &[])?;
            see(&tx, &e.origin, e.seq)?;
            mine.insert(e.origin.clone(), e.seq);
            out.entries += 1;
        }
        if !sync.more {
            for (origin, seq) in &sync.have {
                see(&tx, origin, *seq)?;
            }
        }
        out.newest = newest(&tx)?.is_some_and(|n| n.id > last as u64);
        tx.commit()?;
        Ok(out)
    }

    // ---- 읽기 ----

    pub fn newest(&self) -> Option<Copy> {
        newest(&self.conn.lock().unwrap()).ok().flatten()
    }

    pub fn get(&self, id: u64) -> Option<Copy> {
        self.conn.lock().unwrap().query_row(&format!("select {COPY} from entries where op = 'copy' and id = ?1"), [id as i64], copy).ok()
    }

    /// 같은 내용의 복사들 (자기도 든다)
    pub fn same(&self, print: &str) -> Vec<Copy> {
        self.copies("where op = 'copy' and print = ?1", [print]).unwrap_or_default()
    }

    /// 최근 것부터. 같은 내용을 여러 번 복사했으면 마지막 것만 보인다. `limit` 개가 넘게 있으면 하나 더 준다
    pub fn list(&self, query: &str, pinned_only: bool, skip: u32, limit: u32) -> Result<Vec<Copy>> {
        let like = format!("%{}%", query.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
        let mut found = self.copies(
            "e where op = 'copy' and dropped = 0 and (?1 = '%%' or text like ?1 escape '\\')
             and not exists (select 1 from entries n where n.print = e.print and n.op = 'copy' and n.dropped = 0 and (n.at > e.at or (n.at = e.at and n.id > e.id)))
             and (not ?4 or print in (select print from entries where op = 'copy' and pinned = 1))
             order by at desc, id desc limit ?2 offset ?3",
            params![like, limit as i64 + 1, skip as i64, pinned_only],
        )?;
        let pinned = self.pinned()?;
        for c in &mut found {
            c.pinned = pinned.contains(&c.content.print);
        }
        Ok(found)
    }

    fn pinned(&self) -> Result<HashSet<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare_cached("select distinct print from entries where op = 'copy' and pinned = 1")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// 고정하지 않은 복사 모두 (이 컴퓨터에서만 지운 것도)
    pub fn unpinned(&self) -> Result<Vec<ClipRef>> {
        let pinned = self.pinned()?;
        Ok(self.copies("where op = 'copy' order by id", [])?.into_iter().filter(|c| !pinned.contains(&c.content.print)).map(|c| c.key()).collect())
    }

    pub fn count(&self) -> u64 {
        let conn = self.conn.lock().unwrap();
        conn.query_row("select count(distinct print) from entries where op = 'copy' and dropped = 0", [], |r| r.get::<_, i64>(0)).unwrap_or(0) as u64
    }

    /// 이 컴퓨터에 두는 복사들, 최근 것부터
    pub fn live(&self) -> Result<Vec<Copy>> {
        self.copies("where op = 'copy' and dropped = 0 order by at desc, id desc", [])
    }

    fn copies(&self, tail: &str, args: impl rusqlite::Params) -> Result<Vec<Copy>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare_cached(&format!("select {COPY} from entries {tail}"))?;
        let rows = stmt.query_map(args, copy)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // ---- 정리 ----

    /// [받기]를 누른 때와 한도에 넣지 않을 때
    pub fn want(&self, id: u64, wanted_at: u64, kept_until: u64) -> Result<()> {
        self.conn.lock().unwrap().execute("update entries set wanted_at = ?1, kept_until = ?2 where id = ?3", params![wanted_at as i64, kept_until as i64, id as i64])?;
        Ok(())
    }

    /// 한도를 넘어 이 컴퓨터에서만 지운다. 줄은 남겨 다른 컴퓨터에 넘겨줄 수 있게 한다
    pub fn drop_here(&self, ids: &[u64]) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        for id in ids {
            tx.execute("update entries set dropped = 1 where id = ?1", [*id as i64])?;
        }
        Ok(tx.commit()?)
    }

    /// 기한이 지난 줄을 지운다. 지운 수를 돌려준다
    pub fn expire(&self, now: u64) -> Result<usize> {
        let conn = self.conn.lock().unwrap();
        settle(&conn, now)?;
        let copies = now.saturating_sub(KEEP_DAYS as u64 * DAY) as i64;
        let ops = now.saturating_sub(KEEP_OPS_DAYS * DAY) as i64;
        let n = conn.execute(
            "delete from entries where op = 'copy' and at < ?1 and print not in (select print from entries where op = 'copy' and pinned = 1)",
            [copies],
        )?;
        conn.execute("delete from entries where op <> 'copy' and at < ?1", [ops])?;
        Ok(n)
    }

    /// 지운 내용이 WAL 파일에 남지 않게 한다
    pub fn scrub(&self) {
        let _ = self.conn.lock().unwrap().query_row("pragma wal_checkpoint(truncate)", [], |_| Ok(()));
    }

    pub fn blob_path(&self, hash: &str) -> PathBuf {
        self.dir.join("blobs").join(hash)
    }

    /// 이 내용이 있는 파일: 받아 둔 것이거나, 이 컴퓨터에서 복사한 큰 파일의 원래 자리
    pub fn find_blob(&self, hash: &str) -> Option<PathBuf> {
        if !is_hash(hash) {
            return None;
        }
        Some(self.blob_path(hash)).filter(|p| p.is_file()).or_else(|| self.source(hash))
    }

    /// 아직 없는 내용들
    pub fn missing(&self, c: &Copy) -> Vec<ClipBlob> {
        let mut seen = HashSet::new();
        c.blobs().into_iter().filter(|b| seen.insert(&b.hash) && self.find_blob(&b.hash).is_none()).cloned().collect()
    }

    pub fn here(&self, c: &Copy) -> bool {
        c.blobs().iter().all(|b| self.find_blob(&b.hash).is_some())
    }

    /// 쓰지 않는 내용 · 받다 만 것 · 펼쳐 둔 폴더를 지운다. `items` 는 펼친 채 둘 기록.
    /// 둘 내용은 여기서 다시 모은다 (그사이 새 줄과 그 내용이 들어왔을 수 있다)
    pub fn sweep(&self, items: &HashSet<u64>) -> Result<()> {
        let _alone = self.blobs.write().unwrap();
        let live = self.live()?;
        let keep: HashSet<&str> = live.iter().flat_map(Copy::blobs).map(|b| b.hash.as_str()).collect();
        let entries = |d: &str| std::fs::read_dir(self.dir.join(d)).into_iter().flatten().flatten();
        for e in entries("blobs").chain(entries("part")) {
            if !keep.contains(e.file_name().to_string_lossy().as_ref()) {
                let _ = std::fs::remove_file(e.path());
            }
        }
        for e in entries("files") {
            if !e.file_name().to_string_lossy().parse().is_ok_and(|id| items.contains(&id)) {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
        let conn = self.conn.lock().unwrap();
        let keys: Vec<String> = conn.prepare("select key from sources")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        for k in keys.iter().filter(|k| !keep.contains(k.as_str())) {
            conn.execute("delete from sources where key = ?1", [k])?;
        }
        Ok(())
    }
}

/// 원래 자리에서 바로 내주는 큰 파일
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub key: String,
    pub path: PathBuf,
    pub size: u64,
    /// 고친 때 (ns). 달라졌으면 다른 내용이라 내주지 않는다
    pub modified: u64,
}

pub fn modified(m: &std::fs::Metadata) -> u64 {
    m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos() as u64)
}

pub fn is_hash(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// 다른 데몬이 준 것이 말이 되는지. 해시는 파일 이름으로 쓰이므로 모양을 꼭 본다
fn valid(e: &ClipEntry) -> bool {
    let id = |s: &str| !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric());
    id(&e.origin)
        && match &e.change {
            ClipChange::Copy { content, .. } => {
                let blobs = [&content.text_part, &content.html, &content.png].into_iter().flatten().chain(content.files.iter().filter_map(|f| f.blob.as_ref()));
                blobs.into_iter().all(|b| is_hash(&b.hash))
            }
            ClipChange::Delete { target } | ClipChange::Pin { target, .. } => id(&target.origin),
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

    fn text(t: &str) -> ClipChange {
        ClipChange::Copy {
            content: ClipContent { kind: ClipKind::Text, print: format!("p-{t}"), text: t.into(), text_part: None, html: None, png: None, files: vec![], from: None },
            pin: None,
        }
    }

    /// `to` 가 `from` 에서 끝까지 받는다. `skew` 는 받는 쪽 시계가 앞선 만큼
    fn pull(to: &Store, from: &Store, now: u64, skew: i64) -> Applied {
        let mut all = Applied::default();
        loop {
            let page = from.page(&to.have().unwrap(), now).unwrap();
            let a = to.apply(&page, now.saturating_add_signed(skew)).unwrap();
            all.entries += a.entries;
            all.newest |= a.newest;
            all.deleted.extend(a.deleted);
            if !page.more {
                return all;
            }
        }
    }

    fn texts(s: &Store) -> Vec<String> {
        s.list("", false, 0, 100).unwrap().into_iter().map(|c| c.content.text).collect()
    }

    const T: u64 = 1_800_000_000_000;
    const H: u64 = 3_600_000;

    #[test]
    fn passes_only_what_is_missing_even_through_others() {
        let ((_d, a), (_e, b), (_f, c)) = (store(), store(), store());
        assert_ne!(a.me, b.me);
        a.add(vec![text("하나")], &[], T, T).unwrap();
        a.add(vec![text("둘")], &[], T + 1000, T + 1000).unwrap();
        assert_eq!(pull(&b, &a, T + 2000, 0).entries, 2);
        assert_eq!(pull(&b, &a, T + 2000, 0), Applied::default(), "이미 가진 것은 다시 오지 않는다");
        // a 가 꺼져 있어도 b 가 넘겨준다
        assert!(pull(&c, &b, T + 3000, 0).newest);
        assert_eq!(texts(&c), ["둘", "하나"]);
        assert_eq!(c.newest().unwrap().at, T + 1000, "복사한 때도 그대로다");
        assert_eq!(pull(&a, &c, T + 3000, 0).entries, 0, "자기 것은 돌아오지 않는다");
    }

    #[test]
    fn clocks_that_disagree_do_not_change_the_order() {
        // b 의 시계는 9시간 느리고 c 는 9시간 빠르다
        let ((_d, a), (_e, b), (_f, c)) = (store(), store(), store());
        let skew = 9 * H as i64;
        let b_now = |t: u64| t - 9 * H;
        let c_now = |t: u64| t + 9 * H;
        a.add(vec![text("a 먼저")], &[], T, T).unwrap();
        pull(&b, &a, T + 100, -skew);
        b.add(vec![text("b 나중")], &[], b_now(T + 5000), b_now(T + 5000)).unwrap();
        let page = b.page(&a.have().unwrap(), b_now(T + 5050)).unwrap();
        assert!(a.apply(&page, T + 5080).unwrap().newest);
        assert_eq!(texts(&a), ["b 나중", "a 먼저"]);
        // 꺼져 있던 c 가 한 시간 전에 복사한 것은 시계가 빨라도 새것이 되지 않는다
        c.add(vec![text("c 옛것")], &[], c_now(T - H), c_now(T - H)).unwrap();
        let page = c.page(&a.have().unwrap(), c_now(T + 6000)).unwrap();
        assert!(!a.apply(&page, T + 6000).unwrap().newest);
        assert_eq!(texts(&a), ["b 나중", "a 먼저", "c 옛것"]);
        assert_eq!(a.newest().unwrap().at, T + 5030);
        // c 도 a 에게서 받으면 같은 차례가 된다
        let page = a.page(&c.have().unwrap(), T + 7000).unwrap();
        assert!(c.apply(&page, c_now(T + 7000)).unwrap().newest);
        assert_eq!(texts(&c), texts(&a));
    }

    #[test]
    fn copies_at_the_same_moment_settle_the_same_everywhere() {
        let ((_d, a), (_e, b)) = (store(), store());
        a.add(vec![text("a")], &[], T, T).unwrap();
        b.add(vec![text("b")], &[], T + 10, T + 10).unwrap();
        // 서로의 것이 0.3초 걸려 온다. 나이만 보면 저마다 상대 것이 새것이다
        let (pa, pb) = (a.page(&b.have().unwrap(), T + 20).unwrap(), b.page(&a.have().unwrap(), T + 20).unwrap());
        a.apply(&pb, T + 320).unwrap();
        b.apply(&pa, T + 320).unwrap();
        assert_eq!(texts(&a), texts(&b));
        assert_eq!(texts(&a).len(), 2);
    }

    #[test]
    fn clock_set_back_does_not_bury_new_copies() {
        let (_d, a) = store();
        a.add(vec![text("부팅 직후")], &[], T + 9 * H, T + 9 * H).unwrap();
        a.add(vec![text("그다음")], &[], T + 9 * H + 5000, T + 9 * H + 5000).unwrap();
        let (_e, b) = store();
        b.add(vec![text("다른 컴퓨터")], &[], T + 60_000, T + 60_000).unwrap();
        // 시계가 맞춰진 뒤 다른 컴퓨터의 새 복사가 온다
        a.expire(T + 10_000).unwrap();
        assert!(pull(&a, &b, T + 61_000, 0).newest);
        assert_eq!(texts(&a), ["다른 컴퓨터", "그다음", "부팅 직후"]);
    }

    #[test]
    fn deletes_and_pins_spread_in_any_order() {
        let ((_d, a), (_e, b), (_f, c)) = (store(), store(), store());
        let one = a.add(vec![text("지울 것")], &[], T, T).unwrap();
        let two = a.add(vec![text("둘 것")], &[], T + 1, T + 1).unwrap();
        pull(&b, &a, T, 0);
        let key = |s: &Store, id| s.get(id).unwrap().key();
        let (k1, k2) = (key(&a, one), key(&a, two));
        let mine = b.same("p-지울 것")[0].key();
        assert_eq!(mine, k1);
        b.add(vec![ClipChange::Delete { target: k1 }], &[], T + 10, T + 10).unwrap();
        b.add(vec![ClipChange::Pin { target: k2.clone(), pinned: true }], &[], T + 11, T + 11).unwrap();
        assert_eq!(texts(&b), ["둘 것"]);

        // c 는 지우기 · 고정을 복사보다 먼저 받는다
        let mut ops = b.page(&BTreeMap::from([(a.me.clone(), 99)]), T + 20).unwrap();
        ops.have.remove(&a.me);
        c.apply(&ops, T + 20).unwrap();
        assert!(texts(&c).is_empty());
        pull(&c, &a, T + 20, 0);
        assert_eq!(texts(&c), ["둘 것"]);
        let pinned = c.list("", true, 0, 9).unwrap();
        assert!(pinned.len() == 1 && pinned[0].pinned, "고정한 것만 고른다");

        assert_eq!(pull(&a, &b, T + 30, 0).deleted, ["p-지울 것"]);
        assert_eq!(texts(&a), ["둘 것"]);
        // 새 컴퓨터에는 지운 것이 오지 않고, 고정은 함께 온다
        let (_g, d) = store();
        pull(&d, &a, T + 40, 0);
        assert_eq!(texts(&d), ["둘 것"]);
        assert!(d.newest().unwrap().pinned);
        // 나중에 푼 것이 이긴다
        a.add(vec![ClipChange::Pin { target: k2, pinned: false }], &[], T + 50, T + 50).unwrap();
        pull(&b, &a, T + 60, 0);
        assert!(!b.newest().unwrap().pinned);
    }

    #[test]
    fn old_copies_expire_but_pinned_stay() {
        let (_d, a) = store();
        let keep = a.add(vec![text("고정")], &[], T, T).unwrap();
        a.add(vec![text("옛것")], &[], T + 1, T + 1).unwrap();
        a.add(vec![ClipChange::Pin { target: a.get(keep).unwrap().key(), pinned: true }], &[], T + 2, T + 2).unwrap();
        a.add(vec![text("새것")], &[], T + 20 * DAY, T + 20 * DAY).unwrap();
        assert_eq!(a.expire(T + 31 * DAY).unwrap(), 1);
        assert_eq!(texts(&a), ["새것", "고정"]);
        // 지워진 뒤에도 순번은 이어진다: 다른 컴퓨터는 없는 것을 기다리지 않는다
        let (_e, b) = store();
        pull(&b, &a, T + 31 * DAY, 0);
        assert_eq!(b.have().unwrap(), a.have().unwrap());
    }

    #[test]
    fn lists_once_per_content_and_searches() {
        let (_d, a) = store();
        for (i, t) in ["hello", "100%", "hello", "Hello 세계"].iter().enumerate() {
            a.add(vec![text(t)], &[], T + i as u64 * 10, T + i as u64 * 10).unwrap();
        }
        assert_eq!(texts(&a), ["Hello 세계", "hello", "100%"]);
        assert_eq!(a.count(), 3);
        let find = |q: &str| a.list(q, false, 0, 10).unwrap().into_iter().map(|c| c.content.text).collect::<Vec<_>>();
        assert_eq!(find("hell"), ["Hello 세계", "hello"]);
        assert_eq!(find("%"), ["100%"]);
        assert_eq!(find("세"), ["Hello 세계"]);
        assert_eq!(a.list("", false, 1, 1).unwrap().len(), 2, "더 있으면 하나 더 준다");
    }

    #[test]
    fn long_history_comes_in_pages() {
        let ((_d, a), (_e, b)) = (store(), store());
        for i in 0..PAGE_ENTRIES as u64 + 20 {
            a.add(vec![text(&i.to_string())], &[], T + i * 10, T + i * 10).unwrap();
        }
        let first = a.page(&BTreeMap::new(), T).unwrap();
        assert!(first.more);
        b.apply(&first, T).unwrap();
        assert_eq!(b.have().unwrap()[&a.me], PAGE_ENTRIES as u64, "받은 데까지만 본 것으로 친다");
        pull(&b, &a, T, 0);
        assert_eq!(b.count(), a.count());
    }

    #[test]
    fn rejects_hashes_that_are_not_file_names() {
        let ((_d, a), (_e, b)) = (store(), store());
        a.add(vec![text("ok")], &[], T, T).unwrap();
        let mut page = a.page(&BTreeMap::new(), T).unwrap();
        let mut bad = page.entries[0].clone();
        bad.seq = 2;
        if let ClipChange::Copy { content, .. } = &mut bad.change {
            content.png = Some(ClipBlob { hash: "../../../etc/passwd".into(), size: 1 });
        }
        page.entries.push(bad);
        assert_eq!(b.apply(&page, T).unwrap().entries, 1);
        assert!(b.find_blob("../meta").is_none());
    }

    #[test]
    fn last_change_of_a_device_wins() {
        let ((_d, a), (_e, b)) = (store(), store());
        a.change_device(&a.me, |d| (d.name, d.on) = ("맥".into(), Some(true))).unwrap();
        assert!(b.merge_devices(&a.devices().unwrap()).unwrap());
        assert!(b.change_device(&a.me, |d| d.on = Some(false)).unwrap());
        assert!(!b.merge_devices(&a.devices().unwrap()).unwrap(), "옛것은 이기지 못한다");
        assert!(a.merge_devices(&b.devices().unwrap()).unwrap());
        assert_eq!(a.device(&a.me).unwrap().on, Some(false));
        assert!(!a.change_device(&a.me, |d| d.on = Some(false)).unwrap(), "같은 값이면 바뀐 것이 아니다");
        assert_eq!(a.device(&a.me).unwrap().name, "맥");
    }

    #[test]
    #[cfg(unix)]
    fn only_the_owner_can_read() {
        use std::os::unix::fs::PermissionsExt;
        let (d, a) = store();
        a.add(vec![text("비밀")], &[], T, T).unwrap();
        let mode = |p: PathBuf| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        for f in ["clipboard.sqlite", "clipboard.sqlite-wal"] {
            assert_eq!(mode(d.path().join(f)), 0o600, "{f}");
        }
        assert_eq!(mode(a.dir.clone()), 0o700);
    }
}
