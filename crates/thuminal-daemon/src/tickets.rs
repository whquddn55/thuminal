//! 저장소마다 하나씩 있는 티켓 보드 (`tickets.sqlite`).
//!
//! 쓰는 사람은 하나("나")이고, 프로젝트는 저장소를 처음 쓸 때 만든다. 모든 변경은
//! 티켓과 이력을 한 트랜잭션에 함께 쓴다.

use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, params};
use thuminal_protocol::{
    ErrorBody, ErrorCode, TICKET_KINDS, TICKET_PRIORITIES, TICKET_STATUSES, Ticket, TicketBoard, TicketChange, TicketChangeItem,
    TicketComment, TicketDetail, TicketProject, TicketWorktree,
};

const AUTHOR: &str = "나";
const SCHEMA: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;
PRAGMA busy_timeout = 5000;
CREATE TABLE IF NOT EXISTS projects (
  repo TEXT PRIMARY KEY,
  repo_path TEXT NOT NULL,
  key TEXT NOT NULL UNIQUE,
  next_number INTEGER NOT NULL DEFAULT 1,
  created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS tickets (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  project TEXT NOT NULL REFERENCES projects(repo) ON DELETE CASCADE,
  number INTEGER NOT NULL,
  key TEXT NOT NULL UNIQUE,
  title TEXT NOT NULL,
  body TEXT NOT NULL DEFAULT '',
  kind TEXT NOT NULL,
  status TEXT NOT NULL,
  priority TEXT,
  due TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  resolved_at TEXT,
  UNIQUE(project, number)
);
CREATE INDEX IF NOT EXISTS tickets_project ON tickets(project, number);
CREATE TABLE IF NOT EXISTS ticket_worktrees (
  ticket_key TEXT NOT NULL REFERENCES tickets(key) ON DELETE CASCADE,
  path TEXT NOT NULL,
  repo TEXT NOT NULL,
  PRIMARY KEY (ticket_key, path)
);
CREATE TABLE IF NOT EXISTS comments (
  id TEXT PRIMARY KEY,
  ticket_key TEXT NOT NULL REFERENCES tickets(key) ON DELETE CASCADE,
  author TEXT NOT NULL,
  body TEXT NOT NULL,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS comments_ticket ON comments(ticket_key, created_at);
CREATE TABLE IF NOT EXISTS ticket_changes (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  ticket_key TEXT NOT NULL REFERENCES tickets(key) ON DELETE CASCADE,
  created_at TEXT NOT NULL,
  author TEXT NOT NULL,
  items_json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS changes_ticket ON ticket_changes(ticket_key, id);
"#;

pub struct Tickets {
    conn: Mutex<Connection>,
}

fn db_err(e: impl ToString) -> ErrorBody {
    ErrorBody { code: ErrorCode::Internal, message: format!("티켓 저장소 오류: {}", e.to_string()) }
}

fn invalid(msg: impl Into<String>) -> ErrorBody {
    ErrorBody { code: ErrorCode::InvalidRequest, message: msg.into() }
}

fn not_found(key: &str) -> ErrorBody {
    ErrorBody { code: ErrorCode::NotFound, message: format!("티켓을 찾지 못했어요: {key}") }
}

fn conflict() -> ErrorBody {
    ErrorBody { code: ErrorCode::Conflict, message: "다른 곳에서 먼저 고친 티켓이에요. 새로 읽은 내용으로 다시 해 주세요.".into() }
}

static LAST_NANOS: AtomicU64 = AtomicU64::new(0);

/// `YYYY-MM-DDTHH:MM:SS.nnnnnnnnnZ` 꼴의 현재 UTC 시각. 두 번 이어 불러도 늘 뒤 값이 커서
/// 같은 초에 고친 두 변경도 `updated_at` 으로 가려낸다
fn now_iso() -> String {
    let sys = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64);
    let mut last = LAST_NANOS.load(Ordering::Relaxed);
    let n = loop {
        let n = if sys > last { sys } else { last + 1 };
        match LAST_NANOS.compare_exchange_weak(last, n, Ordering::SeqCst, Ordering::Relaxed) {
            Ok(_) => break n,
            Err(cur) => last = cur,
        }
    };
    let secs = (n / 1_000_000_000) as i64;
    let frac = n % 1_000_000_000;
    format!("{}.{:09}Z", &iso_from_unix(secs)[..19], frac)
}

fn iso_from_unix(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // 1970-01-01 기준 날짜를 그레고리력으로 바꾼다
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, (rem % 3600) / 60, rem % 60)
}

fn now_id() -> String {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    format!("c{nanos}")
}

fn valid_due(v: &str) -> bool {
    let b = v.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    if !b.iter().enumerate().all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit()) {
        return false;
    }
    let m: u32 = v[5..7].parse().unwrap_or(0);
    let d: u32 = v[8..10].parse().unwrap_or(0);
    (1..=12).contains(&m) && (1..=31).contains(&d)
}

fn clean_opt(v: Option<String>) -> Option<String> {
    v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn check_title(s: &str) -> Result<String, ErrorBody> {
    let t = s.trim();
    if t.is_empty() {
        return Err(invalid("티켓 제목을 적어 주세요."));
    }
    if t.chars().count() > 300 {
        return Err(invalid("티켓 제목은 300자까지 쓸 수 있어요."));
    }
    Ok(t.to_string())
}

fn check_body(s: &str) -> Result<String, ErrorBody> {
    if s.chars().count() > 50_000 {
        return Err(invalid("티켓 본문은 50,000자까지 쓸 수 있어요."));
    }
    Ok(s.trim_end().to_string())
}

fn check_kind(v: Option<&str>) -> Result<String, ErrorBody> {
    match v.unwrap_or("작업") {
        k if TICKET_KINDS.contains(&k) => Ok(k.to_string()),
        _ => Err(invalid("티켓 종류가 올바르지 않아요.")),
    }
}

fn check_status(v: Option<&str>) -> Result<String, ErrorBody> {
    match v.unwrap_or("할 일") {
        s if TICKET_STATUSES.contains(&s) => Ok(s.to_string()),
        _ => Err(invalid("티켓 상태가 올바르지 않아요.")),
    }
}

fn check_priority(v: Option<String>) -> Result<Option<String>, ErrorBody> {
    match clean_opt(v) {
        None => Ok(None),
        Some(p) if TICKET_PRIORITIES.contains(&p.as_str()) => Ok(Some(p)),
        Some(_) => Err(invalid("중요도가 올바르지 않아요.")),
    }
}

fn check_due(v: Option<String>) -> Result<Option<String>, ErrorBody> {
    match clean_opt(v) {
        None => Ok(None),
        Some(d) if valid_due(&d) => Ok(Some(d)),
        Some(_) => Err(invalid("마감일은 YYYY-MM-DD 꼴로 적어 주세요.")),
    }
}

/// 저장소 이름에서 프로젝트 키를 만든다. 같은 키가 있으면 숫자를 붙인다
fn project_key(conn: &Connection, repo_name: &str) -> Result<String, ErrorBody> {
    let chars: String = repo_name.chars().map(|c| c.to_ascii_uppercase()).filter(|c| c.is_ascii_alphanumeric()).collect();
    if chars.is_empty() {
        return Ok("T".into());
    }
    let base: String = if chars.starts_with(|c: char| c.is_ascii_digit()) { format!("T{chars}") } else { chars };
    let mut base: String = base.chars().take(8).collect();
    if base.is_empty() {
        base = "T".into();
    }
    for n in 1..=9999 {
        let candidate = if n == 1 { base.clone() } else { format!("{base}{n}") };
        let used: Option<String> = conn.query_row("select repo from projects where key = ?1", params![candidate], |r| r.get(0)).optional().map_err(db_err)?;
        if used.is_none() {
            return Ok(candidate);
        }
    }
    Err(invalid("쓸 수 있는 프로젝트 키가 없어요."))
}

fn ensure_project(conn: &Connection, repo: &str, repo_path: &str) -> Result<TicketProject, ErrorBody> {
    if let Some(p) = conn
        .query_row("select repo, repo_path, key from projects where repo = ?1", params![repo], |r| {
            Ok(TicketProject { repo: r.get(0)?, repo_path: r.get(1)?, key: r.get(2)? })
        })
        .optional()
        .map_err(db_err)?
    {
        if p.repo_path != repo_path {
            conn.execute("update projects set repo_path = ?1 where repo = ?2", params![repo_path, repo]).map_err(db_err)?;
            return Ok(TicketProject { repo_path: repo_path.to_string(), ..p });
        }
        return Ok(p);
    }
    let name = Path::new(repo_path).file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let key = project_key(conn, &name)?;
    let now = now_iso();
    conn.execute(
        "insert into projects (repo, repo_path, key, next_number, created_at) values (?1, ?2, ?3, 1, ?4)",
        params![repo, repo_path, key, now],
    )
    .map_err(db_err)?;
    Ok(TicketProject { repo: repo.to_string(), repo_path: repo_path.to_string(), key })
}

fn load_ticket(conn: &Connection, key: &str) -> Result<Ticket, ErrorBody> {
    let mut t: Ticket = conn
        .query_row(
            "select t.key, t.project, p.key, t.number, t.title, t.body, t.kind, t.status, t.priority, t.due, t.created_at, t.updated_at, t.resolved_at,
                    (select count(*) from comments c where c.ticket_key = t.key)
               from tickets t join projects p on p.repo = t.project where t.key = ?1",
            params![key],
            |r| {
                Ok(Ticket {
                    key: r.get(0)?,
                    repo: r.get(1)?,
                    project: r.get(2)?,
                    number: r.get::<_, i64>(3)? as u32,
                    title: r.get(4)?,
                    body: r.get(5)?,
                    kind: r.get(6)?,
                    status: r.get(7)?,
                    priority: r.get(8)?,
                    due: r.get(9)?,
                    created_at: r.get(10)?,
                    updated_at: r.get(11)?,
                    resolved_at: r.get(12)?,
                    worktrees: Vec::new(),
                    comment_count: r.get::<_, i64>(13)? as u32,
                })
            },
        )
        .optional()
        .map_err(db_err)?
        .ok_or_else(|| not_found(key))?;
    let mut stmt = conn.prepare("select path, repo from ticket_worktrees where ticket_key = ?1 order by path").map_err(db_err)?;
    let rows = stmt.query_map(params![key], |r| Ok(TicketWorktree { path: r.get(0)?, repo: r.get(1)? })).map_err(db_err)?;
    for row in rows {
        t.worktrees.push(row.map_err(db_err)?);
    }
    Ok(t)
}

fn detail(conn: &Connection, key: &str) -> Result<TicketDetail, ErrorBody> {
    let ticket = load_ticket(conn, key)?;
    let mut stmt = conn.prepare("select id, ticket_key, author, body, created_at from comments where ticket_key = ?1 order by created_at, id").map_err(db_err)?;
    let comments = stmt
        .query_map(params![key], |r| {
            Ok(TicketComment { id: r.get(0)?, ticket: r.get(1)?, author: r.get(2)?, body: r.get(3)?, created_at: r.get(4)? })
        })
        .map_err(db_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_err)?;
    let mut stmt = conn.prepare("select id, created_at, author, items_json from ticket_changes where ticket_key = ?1 order by id").map_err(db_err)?;
    let changes = stmt
        .query_map(params![key], |r| {
            let items: String = r.get(3)?;
            Ok(TicketChange {
                id: r.get(0)?,
                created_at: r.get(1)?,
                author: r.get(2)?,
                items: serde_json::from_str(&items).unwrap_or_default(),
            })
        })
        .map_err(db_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_err)?;
    Ok(TicketDetail { ticket, comments, changes })
}

fn write_changes(conn: &Connection, key: &str, now: &str, items: &[TicketChangeItem]) -> Result<(), ErrorBody> {
    if items.is_empty() {
        return Ok(());
    }
    let json = serde_json::to_string(items).map_err(db_err)?;
    conn.execute(
        "insert into ticket_changes (ticket_key, created_at, author, items_json) values (?1, ?2, ?3, ?4)",
        params![key, now, AUTHOR, json],
    )
    .map_err(db_err)?;
    Ok(())
}

fn item(field: &str, label: &str, from: Option<String>, to: Option<String>) -> TicketChangeItem {
    TicketChangeItem { field: field.into(), label: label.into(), from: clean_opt(from), to: clean_opt(to) }
}

impl Tickets {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        let conn = Connection::open(path)?;
        conn.execute_batch(SCHEMA)?;
        Ok(Self { conn: Mutex::new(conn) })
    }

    pub fn board(&self, repo: &str, repo_path: &str) -> Result<TicketBoard, ErrorBody> {
        let conn = self.conn.lock().unwrap();
        let project: Option<TicketProject> = conn
            .query_row("select repo, repo_path, key from projects where repo = ?1", params![repo], |r| {
                Ok(TicketProject { repo: r.get(0)?, repo_path: r.get(1)?, key: r.get(2)? })
            })
            .optional()
            .map_err(db_err)?;
        let Some(project) = project else {
            return Ok(TicketBoard { project: None, tickets: Vec::new() });
        };
        let _ = repo_path;
        let mut stmt = conn
            .prepare("select key from tickets where project = ?1 order by number desc")
            .map_err(db_err)?;
        let keys = stmt
            .query_map(params![repo], |r| r.get::<_, String>(0))
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        let mut tickets = Vec::with_capacity(keys.len());
        for k in keys {
            tickets.push(load_ticket(&conn, &k)?);
        }
        Ok(TicketBoard { project: Some(project), tickets })
    }

    /// 저장소의 워크트리 경로마다 그 워크트리에 연결된 티켓의 대표 상태. 진행 중 > 할 일 > 완료 차례로 고른다
    pub fn worktree_status(&self, repo: &str) -> Result<std::collections::BTreeMap<String, String>, ErrorBody> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "select w.path, t.status from ticket_worktrees w join tickets t on t.key = w.ticket_key where t.project = ?1",
            )
            .map_err(db_err)?;
        let rows = stmt.query_map(params![repo], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map_err(db_err)?;
        let rank = |s: &str| match s {
            "진행 중" => 3,
            "할 일" => 2,
            "완료" => 1,
            _ => 0,
        };
        let mut out: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
        for row in rows {
            let (path, status) = row.map_err(db_err)?;
            if out.get(&path).is_none_or(|old| rank(&status) > rank(old)) {
                out.insert(path, status);
            }
        }
        Ok(out)
    }

    pub fn ticket(&self, key: &str) -> Result<TicketDetail, ErrorBody> {
        let conn = self.conn.lock().unwrap();
        detail(&conn, key)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create(
        &self,
        repo: &str,
        repo_path: &str,
        title: &str,
        body: &str,
        kind: Option<&str>,
        status: Option<&str>,
        priority: Option<String>,
        due: Option<String>,
    ) -> Result<TicketDetail, ErrorBody> {
        let title = check_title(title)?;
        let body = check_body(body)?;
        let kind = check_kind(kind)?;
        let status = check_status(status)?;
        let priority = check_priority(priority)?;
        let due = check_due(due)?;
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(db_err)?;
        let project = ensure_project(&tx, repo, repo_path)?;
        let number: i64 = tx
            .query_row("select next_number from projects where repo = ?1", params![repo], |r| r.get(0))
            .map_err(db_err)?;
        let key = format!("{}-{number}", project.key);
        let now = now_iso();
        let resolved = (status == "완료").then(|| now.clone());
        tx.execute(
            "insert into tickets (project, number, key, title, body, kind, status, priority, due, created_at, updated_at, resolved_at)
             values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10, ?11)",
            params![repo, number, key, title, body, kind, status, priority, due, now, resolved],
        )
        .map_err(db_err)?;
        tx.execute("update projects set next_number = next_number + 1 where repo = ?1", params![repo]).map_err(db_err)?;
        let out = detail(&tx, &key)?;
        tx.commit().map_err(db_err)?;
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &self,
        key: &str,
        title: &str,
        body: &str,
        kind: &str,
        priority: Option<String>,
        due: Option<String>,
        expect: Option<&str>,
    ) -> Result<TicketDetail, ErrorBody> {
        let title = check_title(title)?;
        let body = check_body(body)?;
        let kind = check_kind(Some(kind))?;
        let priority = check_priority(priority)?;
        let due = check_due(due)?;
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(db_err)?;
        let old = load_ticket(&tx, key)?;
        if expect.is_some_and(|e| e != old.updated_at.as_str()) {
            return Err(conflict());
        }
        let mut items = Vec::new();
        if old.title != title {
            items.push(item("title", "제목", Some(old.title.clone()), Some(title.clone())));
        }
        if old.body != body {
            items.push(item("body", "본문", Some(old.body.clone()), Some(body.clone())));
        }
        if old.kind != kind {
            items.push(item("kind", "종류", Some(old.kind.clone()), Some(kind.clone())));
        }
        if old.priority != priority {
            items.push(item("priority", "중요도", old.priority.clone(), priority.clone()));
        }
        if old.due != due {
            items.push(item("due", "마감일", old.due.clone(), due.clone()));
        }
        if !items.is_empty() {
            let now = now_iso();
            tx.execute(
                "update tickets set title = ?1, body = ?2, kind = ?3, priority = ?4, due = ?5, updated_at = ?6 where key = ?7",
                params![title, body, kind, priority, due, now, key],
            )
            .map_err(db_err)?;
            write_changes(&tx, key, &now, &items)?;
        }
        let out = detail(&tx, key)?;
        tx.commit().map_err(db_err)?;
        Ok(out)
    }

    pub fn move_ticket(&self, key: &str, status: &str, expect: Option<&str>) -> Result<TicketDetail, ErrorBody> {
        let status = check_status(Some(status))?;
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(db_err)?;
        let old = load_ticket(&tx, key)?;
        if expect.is_some_and(|e| e != old.updated_at.as_str()) {
            return Err(conflict());
        }
        if old.status != status {
            let now = now_iso();
            let resolved: Option<String> = (status == "완료").then(|| now.clone());
            tx.execute("update tickets set status = ?1, resolved_at = ?2, updated_at = ?3 where key = ?4", params![status, resolved, now, key])
                .map_err(db_err)?;
            write_changes(&tx, key, &now, &[item("status", "상태", Some(old.status), Some(status))])?;
        }
        let out = detail(&tx, key)?;
        tx.commit().map_err(db_err)?;
        Ok(out)
    }

    pub fn comment(&self, key: &str, body: &str) -> Result<TicketDetail, ErrorBody> {
        let body = body.trim();
        if body.is_empty() {
            return Err(invalid("댓글 내용을 적어 주세요."));
        }
        if body.chars().count() > 20_000 {
            return Err(invalid("댓글은 20,000자까지 쓸 수 있어요."));
        }
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(db_err)?;
        load_ticket(&tx, key)?;
        let now = now_iso();
        tx.execute("insert into comments (id, ticket_key, author, body, created_at) values (?1, ?2, ?3, ?4, ?5)", params![now_id(), key, AUTHOR, body, now])
            .map_err(db_err)?;
        let out = detail(&tx, key)?;
        tx.commit().map_err(db_err)?;
        Ok(out)
    }

    pub fn link_worktree(&self, key: &str, path: &str, repo: &str) -> Result<TicketDetail, ErrorBody> {
        let path = path.trim();
        if path.is_empty() {
            return Err(invalid("연결할 워크트리를 골라 주세요."));
        }
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(db_err)?;
        load_ticket(&tx, key)?;
        let added = tx
            .execute("insert or ignore into ticket_worktrees (ticket_key, path, repo) values (?1, ?2, ?3)", params![key, path, repo])
            .map_err(db_err)?;
        if added > 0 {
            let now = now_iso();
            tx.execute("update tickets set updated_at = ?1 where key = ?2", params![now, key]).map_err(db_err)?;
            write_changes(&tx, key, &now, &[item("worktrees", "워크트리", None, Some(path.to_string()))])?;
        }
        let out = detail(&tx, key)?;
        tx.commit().map_err(db_err)?;
        Ok(out)
    }

    pub fn unlink_worktree(&self, key: &str, path: &str) -> Result<TicketDetail, ErrorBody> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(db_err)?;
        load_ticket(&tx, key)?;
        let removed = tx.execute("delete from ticket_worktrees where ticket_key = ?1 and path = ?2", params![key, path]).map_err(db_err)?;
        if removed > 0 {
            let now = now_iso();
            tx.execute("update tickets set updated_at = ?1 where key = ?2", params![now, key]).map_err(db_err)?;
            write_changes(&tx, key, &now, &[item("worktrees", "워크트리", Some(path.to_string()), None)])?;
        }
        let out = detail(&tx, key)?;
        tx.commit().map_err(db_err)?;
        Ok(out)
    }

    pub fn delete(&self, key: &str) -> Result<(), ErrorBody> {
        let conn = self.conn.lock().unwrap();
        let n = conn.execute("delete from tickets where key = ?1", params![key]).map_err(db_err)?;
        if n == 0 {
            return Err(not_found(key));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (Tickets, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        (Tickets::open(&dir.path().join("tickets.sqlite")).unwrap(), dir)
    }

    #[test]
    fn date_format() {
        assert_eq!(iso_from_unix(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_from_unix(1_700_000_000), "2023-11-14T22:13:20Z");
    }

    #[test]
    fn keys_and_numbers_per_repo() {
        let (s, _d) = store();
        let a = s.create("/r/a", "/w/a", "첫 일", "", None, None, None, None).unwrap();
        assert_eq!(a.ticket.key, "A-1");
        let b = s.create("/r/a", "/w/a", "둘째 일", "", None, None, None, None).unwrap();
        assert_eq!(b.ticket.key, "A-2");
        let c = s.create("/r/b", "/w/a", "다른 저장소", "", None, None, None, None).unwrap();
        assert_eq!(c.ticket.key, "A2-1");
        assert_eq!(s.board("/r/a", "/w/a").unwrap().tickets.len(), 2);
        assert!(s.board("/r/none", "/w/none").unwrap().project.is_none());
    }

    #[test]
    fn status_and_history() {
        let (s, _d) = store();
        let t = s.create("/r/a", "/w/a", "제목", "본문", None, None, None, None).unwrap().ticket;
        let moved = s.move_ticket(&t.key, "완료", Some(&t.updated_at)).unwrap();
        assert!(moved.ticket.resolved_at.is_some());
        assert_eq!(moved.changes.last().unwrap().items[0].label, "상태");
        let reopened = s.move_ticket(&t.key, "할 일", Some(&moved.ticket.updated_at)).unwrap();
        assert!(reopened.ticket.resolved_at.is_none());
        let edited = s.update(&t.key, "새 제목", "본문", "결함", Some("높음".into()), Some("2026-12-31".into()), Some(&reopened.ticket.updated_at)).unwrap();
        assert_eq!(edited.ticket.kind, "결함");
        assert_eq!(edited.changes.last().unwrap().items.len(), 4);
    }

    #[test]
    fn stale_write_conflicts() {
        let (s, _d) = store();
        let t = s.create("/r/a", "/w/a", "제목", "", None, None, None, None).unwrap().ticket;
        s.move_ticket(&t.key, "진행 중", Some(&t.updated_at)).unwrap();
        let err = s.move_ticket(&t.key, "완료", Some(&t.updated_at)).unwrap_err();
        assert_eq!(err.code, ErrorCode::Conflict);
    }

    #[test]
    fn comments_links_and_delete_cascade() {
        let (s, _d) = store();
        let t = s.create("/r/a", "/w/a", "제목", "", None, None, None, None).unwrap().ticket;
        let c = s.comment(&t.key, "메모").unwrap();
        assert_eq!(c.ticket.comment_count, 1);
        let l = s.link_worktree(&t.key, "/w/a/feat", "/r/a").unwrap();
        assert_eq!(l.ticket.worktrees[0].path, "/w/a/feat");
        let u = s.unlink_worktree(&t.key, "/w/a/feat").unwrap();
        assert!(u.ticket.worktrees.is_empty());
        s.delete(&t.key).unwrap();
        assert!(s.ticket(&t.key).is_err());
    }

    #[test]
    fn validation() {
        let (s, _d) = store();
        assert_eq!(s.create("/r/a", "/w/a", "  ", "", None, None, None, None).unwrap_err().code, ErrorCode::InvalidRequest);
        assert_eq!(s.create("/r/a", "/w/a", "x", "", None, Some("없음"), None, None).unwrap_err().code, ErrorCode::InvalidRequest);
        assert_eq!(s.create("/r/a", "/w/a", "x", "", None, None, None, Some("2026-1-2".into())).unwrap_err().code, ErrorCode::InvalidRequest);
    }
}
