//! `thuminal repo …`, `thuminal wt …`: 저장소와 워크트리 명령.

use clap::Subcommand;
use thuminal_client::Client;
use thuminal_protocol::{RepoInfo, Request, Response, SessionState, WORKTREE_LABEL, WorktreeInfo};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

#[derive(Subcommand)]
pub enum RepoCmd {
    /// 저장소를 등록한다 (기본: 지금 폴더)
    Add { path: Option<String> },
    /// 등록한 저장소
    Ls {
        #[arg(long)]
        json: bool,
    },
    /// 등록을 푼다 (파일은 건드리지 않는다)
    Rm { repo: String },
}

#[derive(Subcommand)]
pub enum WtCmd {
    /// 워크트리 목록
    Ls {
        /// 저장소 id 나 이름 (기본: 모두)
        #[arg(long)]
        repo: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// 새 브랜치로 저장소 옆에 워크트리를 만들고 경로를 찍는다
    New {
        branch: String,
        /// 시작할 커밋이나 브랜치 (기본: 지금 HEAD)
        #[arg(long)]
        base: Option<String>,
        /// 저장소 id 나 이름 (기본: 지금 폴더의 저장소)
        #[arg(long)]
        repo: Option<String>,
        /// 이 워크트리(경로나 브랜치)의 하위 워크트리로 만든다. 사이드바에서 그 밑에 들여 보인다
        #[arg(long)]
        parent: Option<String>,
        /// 사이드바에 보일 이름 (없으면 브랜치 이름으로 보인다)
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// 워크트리 이름·고정·부모·그룹을 바꾼다. 주지 않은 것은 그대로 둔다
    Set {
        /// 워크트리 경로나 브랜치 이름
        target: String,
        /// 사이드바에 보일 이름. 빈 글("")이면 지워 브랜치 이름으로 되돌린다
        #[arg(long)]
        name: Option<String>,
        /// 이 워크트리(경로나 브랜치)의 하위 워크트리로 옮긴다
        #[arg(long, conflicts_with = "no_parent")]
        parent: Option<String>,
        /// 부모를 떼어 맨 위로 올린다
        #[arg(long)]
        no_parent: bool,
        /// 프로젝트 맨 위에 고정한다
        #[arg(long, conflicts_with = "unpin")]
        pin: bool,
        /// 고정을 푼다
        #[arg(long)]
        unpin: bool,
        /// 이 프로젝트의 워크트리 그룹(이름이나 id)에 넣는다. 그룹은 사이드바에서 만든다
        #[arg(long, conflicts_with = "no_group")]
        group: Option<String>,
        /// 그룹에서 뺀다
        #[arg(long)]
        no_group: bool,
    },
    /// 워크트리를 지운다. 그 안에서 돌던 세션도 끝낸다
    Rm {
        /// 워크트리 경로나 브랜치 이름
        target: String,
        /// 바뀐 파일이 있어도 워크트리를 지운다 (브랜치에는 쓰지 않는다)
        #[arg(long)]
        force: bool,
        /// 브랜치도 지운다. 합치지 않은 커밋이 있으면 남기고 알린다
        #[arg(long)]
        delete_branch: bool,
        /// 합치지 않은 커밋이 있어도 브랜치를 지운다 (--delete-branch 를 함께 켠다)
        #[arg(long)]
        force_branch: bool,
    },
    /// 지금 폴더(또는 준 경로)가 든 워크트리의 git 상태
    Status {
        path: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// 워크트리마다 돌고 있는 터미널
    Ps {
        #[arg(long)]
        json: bool,
    },
}

/// 지금 폴더의 저장소를 찾는다. 등록하지 않았으면 등록한다
async fn repo_here(c: &Client) -> Res<RepoInfo> {
    crate::remote::local_only("지금 폴더의 저장소를 모른다. 저장소 이름이나 경로를 적는다 (`thuminal --host <컴퓨터> repo ls`)")?;
    let cwd = std::env::current_dir()?;
    Ok(c.add_repo(cwd.to_string_lossy()).await?)
}

/// 워크트리 경로나 브랜치 이름으로 워크트리를 찾는다. `nested` 면 워크트리 안 폴더도 받아 그것을 품는 가장 깊은 워크트리를 고른다
pub async fn find_worktree(c: &Client, target: &str, nested: bool) -> Res<WorktreeInfo> {
    let all = c.worktrees(None).await?;
    // 원격이면 그 컴퓨터 경로라 이 컴퓨터에서 풀지 않는다
    let abs = if crate::remote::host().is_some() { Some(std::path::PathBuf::from(target)) } else { dunce::canonicalize(target).ok() };
    let abs_str = abs.as_ref().map(|p| p.to_string_lossy().into_owned());
    if let Some(w) = all.iter().find(|w| Some(&w.path) == abs_str.as_ref() || w.path == target) {
        return Ok(w.clone());
    }
    let here = if crate::remote::host().is_some() { None } else { std::env::current_dir().ok().and_then(|d| dunce::canonicalize(d).ok()) };
    if let Some(w) = by_branch(&all, target, here.as_deref())? {
        return Ok(w.clone());
    }
    abs.filter(|_| nested)
        .and_then(|abs| all.iter().filter(|w| abs.starts_with(&w.path)).max_by_key(|w| w.path.len()).cloned())
        .ok_or_else(|| format!("워크트리를 찾지 못했다: {target}").into())
}

/// 브랜치 이름으로 찾는다. 같은 이름이 여러 저장소에 있으면 지금 폴더(`here`)의 저장소 것이고, 그것으로도 못 가르면 오류다
/// (아무거나 고르면 `wt rm` 이 다른 저장소의 워크트리를 지운다)
fn by_branch<'a>(all: &'a [WorktreeInfo], branch: &str, here: Option<&std::path::Path>) -> Result<Option<&'a WorktreeInfo>, String> {
    let found: Vec<&WorktreeInfo> = all.iter().filter(|w| w.branch.as_deref() == Some(branch)).collect();
    if found.len() < 2 {
        return Ok(found.first().copied());
    }
    let repo = here.and_then(|d| all.iter().filter(|w| d.starts_with(&w.path)).max_by_key(|w| w.path.len())).map(|w| &w.repo);
    if let Some(w) = found.iter().find(|w| Some(&w.repo) == repo) {
        return Ok(Some(w));
    }
    let paths: Vec<String> = found.iter().map(|w| format!("  {}", w.path)).collect();
    Err(format!("브랜치 {branch} 이 여러 저장소에 있다. 워크트리 경로로 적는다:\n{}", paths.join("\n")))
}

pub(crate) async fn resolve_repo(c: &Client, repo: Option<String>) -> Res<RepoInfo> {
    match repo {
        None => repo_here(c).await,
        Some(r) => c
            .repos()
            .await?
            .into_iter()
            .find(|x| x.id == r || x.name == r || x.path == r)
            .ok_or_else(|| format!("등록하지 않은 저장소: {r}").into()),
    }
}

pub async fn repo(c: &Client, cmd: RepoCmd) -> Res<()> {
    match cmd {
        RepoCmd::Add { path } => {
            let path = match path {
                Some(p) => crate::remote::path_arg(&p)?,
                None => {
                    crate::remote::local_only("등록할 저장소 경로를 적는다")?;
                    std::env::current_dir()?.to_string_lossy().into_owned()
                }
            };
            let r = c.add_repo(path).await?;
            println!("{}  {}  {}", r.id, r.name, r.path);
        }
        RepoCmd::Ls { json } => {
            let repos = c.repos().await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&repos)?);
            } else {
                for r in repos {
                    println!("{}  {:<24}  {}", r.id, r.name, r.path);
                }
            }
        }
        RepoCmd::Rm { repo } => {
            let r = resolve_repo(c, Some(repo)).await?;
            c.request(Request::RemoveRepo { repo: r.id }).await?;
        }
    }
    Ok(())
}

fn print_worktrees(list: &[WorktreeInfo], repos: &[RepoInfo]) {
    for w in list {
        let name = w.name.as_deref().map(|n| format!("  [{n}]")).unwrap_or_default();
        let group = w
            .group
            .as_deref()
            .and_then(|g| repos.iter().find(|r| r.id == w.repo)?.groups.iter().find(|x| x.id == g))
            .map(|g| format!("  {{{}}}", g.name))
            .unwrap_or_default();
        println!("{}  {:<32}  {}{}{name}{group}", w.repo, w.branch.as_deref().unwrap_or("(detached)"), w.path, if w.is_main { "  (메인)" } else { "" });
    }
}

pub async fn wt(c: &Client, cmd: WtCmd) -> Res<()> {
    match cmd {
        WtCmd::Ls { repo, json } => {
            let repo = match repo {
                Some(r) => Some(resolve_repo(c, Some(r)).await?.id),
                None => None,
            };
            let list = c.worktrees(repo).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
            } else {
                print_worktrees(&list, &c.repos().await?);
            }
        }
        WtCmd::New { branch, base, repo, parent, name, json } => {
            let r = resolve_repo(c, repo).await?;
            let parent = match parent {
                Some(p) => Some(find_worktree(c, &p, false).await?.path),
                None => None,
            };
            let w = match c.request(Request::CreateWorktree { repo: r.id, branch, base, name, parent }).await? {
                Response::Worktree { worktree } => worktree,
                other => return Err(format!("예상하지 못한 응답: {other:?}").into()),
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&w)?);
            } else {
                println!("{}", w.path);
            }
        }
        WtCmd::Set { target, name, parent, no_parent, pin, unpin, group, no_group } => {
            let w = find_worktree(c, &target, false).await?;
            // 데몬은 부모를 빈 글로 받으면 뗀다
            let parent = match (parent, no_parent) {
                (Some(p), _) => Some(find_worktree(c, &p, false).await?.path),
                (None, true) => Some(String::new()),
                (None, false) => None,
            };
            let pinned = if pin { Some(true) } else if unpin { Some(false) } else { None };
            // 그룹은 이름으로도 찾는다. 데몬은 빈 글을 받으면 그룹에서 뺀다
            let group = match (group, no_group) {
                (Some(g), _) => {
                    let repo = c.repos().await?.into_iter().find(|r| r.id == w.repo).ok_or("워크트리의 저장소를 찾지 못했다")?;
                    let found = repo.groups.iter().find(|x| x.id == g || x.name == g).ok_or_else(|| {
                        let names: Vec<&str> = repo.groups.iter().map(|x| x.name.as_str()).collect();
                        format!("{} 에 없는 그룹: {g} (있는 그룹: {})", repo.name, if names.is_empty() { "없음".into() } else { names.join(", ") })
                    })?;
                    Some(found.id.clone())
                }
                (None, true) => Some(String::new()),
                (None, false) => None,
            };
            if name.is_none() && parent.is_none() && pinned.is_none() && group.is_none() {
                return Err("--name, --parent, --no-parent, --pin, --unpin, --group, --no-group 가운데 하나를 준다".into());
            }
            c.request(Request::UpdateWorktree { path: w.path.clone(), name, pinned, parent, group }).await?;
            println!("{}", w.path);
        }
        WtCmd::Rm { target, force, delete_branch, force_branch } => {
            let w = &find_worktree(c, &target, false).await?;
            // 세션을 끝내고 나서 git 이 거절하면 워크트리는 남고 터미널만 사라진다. 먼저 지울 수 있는지 본다
            if !force && let Ok(Response::GitStatus { status }) = c.request(Request::GitStatus { worktree: w.path.clone() }).await
                && !status.files.is_empty()
            {
                return Err(format!("바뀌었거나 추적하지 않는 파일이 {}개 있어 지우지 않았다 (그래도 지우려면 --force): {}", status.files.len(), w.path).into());
            }
            // 그 워크트리에서 돌던 세션을 먼저 끝낸다 (Windows 는 폴더를 쓰는 셸이 있으면 지우지 못한다)
            for s in c.list().await? {
                if s.labels.get(WORKTREE_LABEL) == Some(&w.path) {
                    c.remove(s.id).await?;
                }
            }
            let note = c.remove_worktree(w.repo.clone(), w.path.clone(), force, delete_branch || force_branch, force_branch).await?;
            println!("지웠다: {}", w.path);
            if note.contains("합치지 않은") {
                eprintln!("{note} (지우려면 --force-branch)");
            } else if !note.is_empty() {
                eprintln!("{note}");
            }
        }
        WtCmd::Status { path, json } => {
            if path.is_none() {
                crate::remote::local_only("워크트리 경로를 적는다")?;
            }
            let here = std::path::PathBuf::from(crate::remote::path_arg(&path.unwrap_or_else(|| ".".into()))?);
            let all = c.worktrees(None).await?;
            // 가장 깊은(긴) 워크트리 경로가 지금 폴더를 품는 것을 고른다
            let w = all
                .iter()
                .filter(|w| here.starts_with(&w.path))
                .max_by_key(|w| w.path.len())
                .ok_or("등록한 저장소의 워크트리 안이 아니다 (thuminal repo add 로 등록한다)")?;
            let st = match c.request(Request::GitStatus { worktree: w.path.clone() }).await? {
                Response::GitStatus { status } => status,
                other => return Err(format!("예상하지 못한 응답: {other:?}").into()),
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&st)?);
                return Ok(());
            }
            let sync = match &st.upstream {
                Some(u) => format!("{u} ↑{} ↓{}", st.ahead, st.behind),
                None => "원격 없음".into(),
            };
            println!("{}  {}  ({sync})", w.branch.as_deref().unwrap_or("(detached)"), w.path);
            for f in &st.files {
                let k = |k: Option<thuminal_protocol::ChangeKind>| k.map(|k| format!("{k:?}")).unwrap_or_else(|| "-".into());
                println!("  {:<10} {:<10} {}", k(f.staged), k(f.unstaged), f.path);
            }
            if st.files.is_empty() {
                println!("  바뀐 파일이 없다");
            }
        }
        WtCmd::Ps { json } => {
            let worktrees = c.worktrees(None).await?;
            let sessions = c.list().await?;
            if json {
                let rows: Vec<_> = worktrees
                    .iter()
                    .map(|w| {
                        let s: Vec<_> = sessions.iter().filter(|s| s.labels.get(WORKTREE_LABEL) == Some(&w.path)).collect();
                        serde_json::json!({ "worktree": w, "sessions": s })
                    })
                    .collect();
                println!("{}", serde_json::to_string_pretty(&rows)?);
                return Ok(());
            }
            for w in &worktrees {
                let mine: Vec<_> = sessions.iter().filter(|s| s.labels.get(WORKTREE_LABEL) == Some(&w.path)).collect();
                let running = mine.iter().filter(|s| s.state == SessionState::Running).count();
                println!("{}  {}  터미널 {} (도는 중 {})", w.branch.as_deref().unwrap_or("(detached)"), w.path, mine.len(), running);
                for s in mine {
                    println!("    {:>4}  {}", s.id, s.title);
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wt(repo: &str, path: &str, branch: &str) -> WorktreeInfo {
        serde_json::from_value(serde_json::json!({ "repo": repo, "path": path, "branch": branch, "head": "", "is_main": false })).unwrap()
    }

    #[test]
    fn branch_in_many_repos_needs_the_current_repo() {
        let all = [wt("r1", "/a", "main"), wt("r1", "/a-x", "fix"), wt("r2", "/b", "main"), wt("r2", "/b-x", "fix"), wt("r2", "/b-y", "only")];
        let at = |branch: &str, here: Option<&str>| by_branch(&all, branch, here.map(std::path::Path::new)).map(|w| w.map(|w| w.path.clone()));
        assert_eq!(at("only", None).unwrap().as_deref(), Some("/b-y"));
        assert_eq!(at("none", None).unwrap(), None);
        assert_eq!(at("fix", Some("/b/src")).unwrap().as_deref(), Some("/b-x"));
        assert!(at("fix", None).unwrap_err().contains("/a-x"));
        assert!(at("fix", Some("/elsewhere")).is_err());
    }
}
