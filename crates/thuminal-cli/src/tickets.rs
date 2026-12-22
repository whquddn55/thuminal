//! `thuminal ticket …`: 저장소 티켓 보기 · 만들기 · 고치기 · 옮기기 · 댓글 · 워크트리 연결 · 지우기.
//!
//! 요청은 `ticket` 하나(`TicketOp`)로 끝내고 티켓은 키(`PROJ-3`)로 다룬다. 저장소가 필요한
//! 명령(`ls` · `new`)은 `--repo` 가 없으면 지금 폴더의 저장소를 쓴다. 원격 컴퓨터에서는
//! 지금 폴더를 알 수 없으므로 `--repo` 나 워크트리 인자를 적는다.

use clap::builder::PossibleValuesParser;
use clap::{Args, Subcommand};
use thuminal_client::Client;
use thuminal_protocol::{
    Request, Response, TICKET_KINDS, TICKET_PRIORITIES, TICKET_STATUSES, TICKETS_PROTOCOL_MINOR, TicketDetail, TicketOp,
    WorktreeInfo,
};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

#[derive(Args)]
pub struct TicketArgs {
    /// 결과를 JSON 으로
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: TicketCmd,
}

#[derive(Subcommand)]
enum TicketCmd {
    /// 저장소의 티켓 목록
    #[command(alias = "list")]
    Ls {
        /// 저장소 id 나 이름, 경로 (기본: 지금 폴더의 저장소)
        #[arg(long)]
        repo: Option<String>,
    },
    /// 티켓 하나의 내용 · 워크트리 · 댓글 · 변경 이력
    Show {
        /// 티켓 키 (예: PROJ-3)
        key: String,
    },
    /// 새 티켓을 만들고 키를 찍는다 (예: PROJ-3)
    #[command(aliases = ["create", "add"])]
    New {
        /// 티켓 제목
        title: String,
        /// 저장소 id 나 이름, 경로 (기본: 지금 폴더의 저장소)
        #[arg(long)]
        repo: Option<String>,
        /// 본문 (Markdown)
        #[arg(long, default_value = "")]
        body: String,
        /// 티켓 종류 (기본: 작업)
        #[arg(long, value_parser = PossibleValuesParser::new(TICKET_KINDS))]
        kind: Option<String>,
        /// 티켓 상태 (기본: 할 일)
        #[arg(long, value_parser = PossibleValuesParser::new(TICKET_STATUSES))]
        status: Option<String>,
        /// 중요도 (높음 · 보통 · 낮음)
        #[arg(long, value_parser = PossibleValuesParser::new(TICKET_PRIORITIES))]
        priority: Option<String>,
        /// 마감일 (YYYY-MM-DD)
        #[arg(long)]
        due: Option<String>,
    },
    /// 티켓의 제목 · 본문 · 종류 · 중요도 · 마감일을 고친다. 준 항목만 바꾼다
    #[command(alias = "update")]
    Edit {
        /// 티켓 키
        key: String,
        /// 새 제목
        #[arg(long)]
        title: Option<String>,
        /// 새 본문 (Markdown)
        #[arg(long)]
        body: Option<String>,
        /// 새 종류
        #[arg(long, value_parser = PossibleValuesParser::new(TICKET_KINDS))]
        kind: Option<String>,
        /// 새 중요도
        #[arg(long, value_parser = PossibleValuesParser::new(TICKET_PRIORITIES), conflicts_with = "no_priority")]
        priority: Option<String>,
        /// 중요도를 지운다
        #[arg(long)]
        no_priority: bool,
        /// 새 마감일 (YYYY-MM-DD)
        #[arg(long, conflicts_with = "no_due")]
        due: Option<String>,
        /// 마감일을 지운다
        #[arg(long)]
        no_due: bool,
    },
    /// 티켓을 다른 상태로 옮긴다
    Move {
        /// 티켓 키
        key: String,
        /// 옮길 상태
        #[arg(value_parser = PossibleValuesParser::new(TICKET_STATUSES))]
        status: String,
    },
    /// 티켓에 댓글을 단다
    Comment {
        /// 티켓 키
        key: String,
        /// 댓글 내용
        body: String,
    },
    /// 워크트리를 티켓에 연결한다 (기본: 지금 폴더의 워크트리)
    #[command(alias = "link-worktree")]
    Link {
        /// 티켓 키
        key: String,
        /// 워크트리 경로나 브랜치 이름
        target: Option<String>,
    },
    /// 워크트리 연결을 푼다 (기본: 지금 폴더의 워크트리)
    #[command(alias = "unlink-worktree")]
    Unlink {
        /// 티켓 키
        key: String,
        /// 워크트리 경로나 브랜치 이름
        target: Option<String>,
    },
    /// 티켓을 지운다 (댓글과 변경 이력도 함께 지워진다)
    #[command(aliases = ["delete", "del"])]
    Rm {
        /// 티켓 키
        key: String,
    },
}

/// 티켓 키는 늘 대문자 프로젝트 키와 번호다 (`PROJ-3`). 손으로 소문자로 적어도 받는다
fn ticket_key(raw: &str) -> String {
    raw.trim().to_ascii_uppercase()
}

fn json<T: serde::Serialize>(value: &T) -> Res<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn detail(resp: Response) -> Res<TicketDetail> {
    match resp {
        Response::Ticket { detail } => Ok(detail),
        other => Err(format!("뜻밖의 응답: {other:?}").into()),
    }
}

async fn op(c: &Client, op: TicketOp) -> Res<Response> {
    Ok(c.request(Request::Ticket { op }).await?)
}

/// 글을 한 줄씩 `indent` 만큼 들여 쓴다. 빈 줄은 그대로 둔다
fn push_indented(out: &mut String, text: &str, indent: &str) {
    for line in text.lines() {
        if line.is_empty() {
            out.push('\n');
        } else {
            out.push_str(indent);
            out.push_str(line);
            out.push('\n');
        }
    }
}

/// 목록 한 줄 (키 · 상태 · 종류 · 중요도 · 마감일 · 제목)
fn list_line(t: &thuminal_protocol::Ticket) -> String {
    let priority = t.priority.as_deref().unwrap_or("-");
    let due = t.due.as_deref().unwrap_or("-");
    let worktrees = if t.worktrees.is_empty() { String::new() } else { format!("  [워크트리 {}]", t.worktrees.len()) };
    format!("{}  {}  {}  {}  {}  {}{}", t.key, t.status, t.kind, priority, due, t.title, worktrees)
}

/// 티켓 하나의 사람이 읽는 글
fn detail_text(d: &TicketDetail) -> String {
    let t = &d.ticket;
    let mut out = String::new();
    out.push_str(&format!("{}  {}\n", t.key, t.title));
    out.push_str(&format!(
        "상태: {}  종류: {}  중요도: {}  마감일: {}\n",
        t.status,
        t.kind,
        t.priority.as_deref().unwrap_or("없음"),
        t.due.as_deref().unwrap_or("없음")
    ));
    out.push_str(&format!(
        "프로젝트: {}  저장소: {}  만든 때: {}  고친 때: {}  끝난 때: {}\n",
        t.project,
        t.repo,
        t.created_at,
        t.updated_at,
        t.resolved_at.as_deref().unwrap_or("-")
    ));
    if t.worktrees.is_empty() {
        out.push_str("워크트리: 없음\n");
    } else {
        out.push_str(&format!("워크트리 {}:\n", t.worktrees.len()));
        for w in &t.worktrees {
            out.push_str(&format!("  {}  ({})\n", w.path, w.repo));
        }
    }
    out.push_str("본문:\n");
    if t.body.is_empty() {
        out.push_str("  (없음)\n");
    } else {
        push_indented(&mut out, &t.body, "  ");
    }
    if d.comments.is_empty() {
        out.push_str("댓글: 없음\n");
    } else {
        out.push_str(&format!("댓글 {}:\n", d.comments.len()));
        for c in &d.comments {
            let body = c.body.trim();
            if body.contains('\n') {
                out.push_str(&format!("  [{}]\n", c.created_at));
                push_indented(&mut out, body, "    ");
            } else {
                out.push_str(&format!("  [{}] {body}\n", c.created_at));
            }
        }
    }
    if d.changes.is_empty() {
        out.push_str("변경 이력: 없음\n");
    } else {
        out.push_str(&format!("변경 이력 {}:\n", d.changes.len()));
        for ch in &d.changes {
            let items: Vec<String> = ch
                .items
                .iter()
                .map(|it| {
                    format!(
                        "{}: {} → {}",
                        it.label,
                        it.from.as_deref().unwrap_or("(없음)"),
                        it.to.as_deref().unwrap_or("(없음)")
                    )
                })
                .collect();
            out.push_str(&format!("  [{}] {}\n", ch.created_at, items.join(", ")));
        }
    }
    out
}

/// 워크트리 인자나 지금 폴더의 워크트리. 원격에서는 지금 폴더를 모르므로 인자가 있어야 한다
async fn worktree(c: &Client, target: Option<String>) -> Res<WorktreeInfo> {
    match target {
        Some(t) => crate::workspace::find_worktree(c, &t, true).await,
        None => {
            crate::remote::local_only("워크트리 자리를 생략할 수 없다. 워크트리 경로나 브랜치 이름을 적는다")?;
            let cwd = std::env::current_dir()?.to_string_lossy().into_owned();
            crate::workspace::find_worktree(c, &cwd, true).await
        }
    }
}

pub async fn run(c: &Client, args: TicketArgs) -> Res<()> {
    crate::remote::need_minor(c, TICKETS_PROTOCOL_MINOR, "ticket")?;
    let json_flag = args.json;
    match args.cmd {
        TicketCmd::Ls { repo } => {
            let r = crate::workspace::resolve_repo(c, repo).await?;
            let Response::TicketBoard { board } = op(c, TicketOp::Board { repo: r.id, repo_path: r.path }).await? else {
                return Err("뜻밖의 응답이다".into());
            };
            if json_flag {
                return json(&board);
            }
            if board.tickets.is_empty() {
                println!("티켓이 없다");
                return Ok(());
            }
            for t in &board.tickets {
                println!("{}", list_line(t));
            }
        }
        TicketCmd::Show { key } => {
            let d = detail(op(c, TicketOp::Ticket { key: ticket_key(&key) }).await?)?;
            if json_flag {
                return json(&d);
            }
            print!("{}", detail_text(&d));
        }
        TicketCmd::New { title, repo, body, kind, status, priority, due } => {
            let r = crate::workspace::resolve_repo(c, repo).await?;
            let d = detail(
                op(
                    c,
                    TicketOp::Create { repo: r.id, repo_path: r.path, title, body, kind, status, priority, due },
                )
                .await?,
            )?;
            if json_flag {
                return json(&d);
            }
            println!("{}", d.ticket.key);
        }
        TicketCmd::Edit { key, title, body, kind, priority, no_priority, due, no_due } => {
            if title.is_none() && body.is_none() && kind.is_none() && priority.is_none() && !no_priority && due.is_none() && !no_due {
                return Err("--title, --body, --kind, --priority, --no-priority, --due, --no-due 가운데 하나를 준다".into());
            }
            let key = ticket_key(&key);
            // 고칠 값은 통째로 보내야 하므로 지금 값을 읽어 준 항목만 바꾼다
            let cur = detail(op(c, TicketOp::Ticket { key: key.clone() }).await?)?;
            let priority = match (priority, no_priority) {
                (Some(p), _) => Some(p),
                (None, true) => None,
                (None, false) => cur.ticket.priority.clone(),
            };
            let due = match (due, no_due) {
                (Some(d), _) => Some(d),
                (None, true) => None,
                (None, false) => cur.ticket.due.clone(),
            };
            let d = detail(
                op(
                    c,
                    TicketOp::Update {
                        key: key.clone(),
                        title: title.unwrap_or(cur.ticket.title),
                        body: body.unwrap_or(cur.ticket.body),
                        kind: kind.unwrap_or(cur.ticket.kind),
                        priority,
                        due,
                        expect_updated_at: Some(cur.ticket.updated_at),
                    },
                )
                .await?,
            )?;
            if json_flag {
                return json(&d);
            }
            println!("티켓 {} 를 고쳤다", d.ticket.key);
        }
        TicketCmd::Move { key, status } => {
            let d = detail(op(c, TicketOp::Move { key: ticket_key(&key), status, expect_updated_at: None }).await?)?;
            if json_flag {
                return json(&d);
            }
            println!("티켓 {} 를 옮겼다: {}", d.ticket.key, d.ticket.status);
        }
        TicketCmd::Comment { key, body } => {
            let d = detail(op(c, TicketOp::Comment { key: ticket_key(&key), body }).await?)?;
            if json_flag {
                return json(&d);
            }
            println!("티켓 {} 에 댓글을 달았다 (댓글 {})", d.ticket.key, d.ticket.comment_count);
        }
        TicketCmd::Link { key, target } => {
            let key = ticket_key(&key);
            let w = worktree(c, target).await?;
            let d = detail(op(c, TicketOp::LinkWorktree { key, path: w.path.clone(), repo: w.repo }).await?)?;
            if json_flag {
                return json(&d);
            }
            println!("티켓 {} 에 워크트리를 연결했다: {}", d.ticket.key, w.path);
        }
        TicketCmd::Unlink { key, target } => {
            let key = ticket_key(&key);
            let w = worktree(c, target).await?;
            let d = detail(op(c, TicketOp::UnlinkWorktree { key, path: w.path.clone() }).await?)?;
            if json_flag {
                return json(&d);
            }
            println!("티켓 {} 에서 워크트리 연결을 풀었다: {}", d.ticket.key, w.path);
        }
        TicketCmd::Rm { key } => {
            let key = ticket_key(&key);
            op(c, TicketOp::Delete { key: key.clone() }).await?;
            if json_flag {
                println!("null");
                return Ok(());
            }
            println!("티켓 {} 를 지웠다", key);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use thuminal_protocol::{Ticket, TicketChange, TicketChangeItem, TicketComment, TicketWorktree};

    #[test]
    fn normalizes_ticket_key() {
        assert_eq!(ticket_key(" thuminal-3 "), "THUMINAL-3");
        assert_eq!(ticket_key("PROJ-12"), "PROJ-12");
    }

    #[test]
    fn lists_ticket_line() {
        let t = Ticket {
            key: "PROJ-3".into(),
            repo: "r1".into(),
            project: "PROJ".into(),
            number: 3,
            title: "로그인 오류".into(),
            body: String::new(),
            kind: "결함".into(),
            status: "진행 중".into(),
            priority: Some("높음".into()),
            due: Some("2026-12-31".into()),
            created_at: "2026-12-01T00:00:00Z".into(),
            updated_at: "2026-12-02T00:00:00Z".into(),
            resolved_at: None,
            worktrees: vec![TicketWorktree { path: "/w/a".into(), repo: "r1".into() }],
            comment_count: 0,
        };
        assert_eq!(list_line(&t), "PROJ-3  진행 중  결함  높음  2026-12-31  로그인 오류  [워크트리 1]");
        let t = Ticket { priority: None, due: None, worktrees: vec![], ..t };
        assert_eq!(list_line(&t), "PROJ-3  진행 중  결함  -  -  로그인 오류");
    }

    #[test]
    fn prints_detail_text() {
        let t = Ticket {
            key: "PROJ-1".into(),
            repo: "r1".into(),
            project: "PROJ".into(),
            number: 1,
            title: "제목".into(),
            body: "첫 줄\n\n둘째 줄".into(),
            kind: "작업".into(),
            status: "할 일".into(),
            priority: None,
            due: None,
            created_at: "2026-12-01T00:00:00Z".into(),
            updated_at: "2026-12-01T00:00:00Z".into(),
            resolved_at: None,
            worktrees: vec![],
            comment_count: 1,
        };
        let d = TicketDetail {
            ticket: t,
            comments: vec![TicketComment { id: "c1".into(), ticket: "PROJ-1".into(), author: "나".into(), body: "댓글".into(), created_at: "2026-12-01T00:01:00Z".into() }],
            changes: vec![TicketChange {
                id: 1,
                created_at: "2026-12-01T00:02:00Z".into(),
                author: "나".into(),
                items: vec![TicketChangeItem {
                    field: "status".into(),
                    label: "상태".into(),
                    from: Some("할 일".into()),
                    to: Some("완료".into()),
                }],
            }],
        };
        let text = detail_text(&d);
        assert!(text.starts_with("PROJ-1  제목\n상태: 할 일  종류: 작업  중요도: 없음  마감일: 없음\n"));
        assert!(text.contains("프로젝트: PROJ  저장소: r1"));
        assert!(text.contains("워크트리: 없음\n"));
        assert!(text.contains("본문:\n  첫 줄\n\n  둘째 줄\n"));
        assert!(text.contains("댓글 1:\n  [2026-12-01T00:01:00Z] 댓글\n"));
        assert!(text.contains("변경 이력 1:\n  [2026-12-01T00:02:00Z] 상태: 할 일 → 완료\n"));
    }
}
