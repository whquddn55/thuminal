//! [`thuminal_workspace::Vcs`] 의 git 명령 어댑터.

use std::path::{Path, PathBuf};
use std::process::Command;

use thuminal_workspace::protocol::{BranchCompare, BranchList, ChangeKind, CommitInfo, ComparedFile, FileChange, GitStatus, LineCount, SearchHit};
use thuminal_workspace::{Vcs, VcsError, VcsWorktree};

#[derive(Debug, Default, Clone, Copy)]
pub struct GitCli;

/// Windows 의 git 은 `C:\Program Files\Git\cmd\git.exe` 런처인 경우가 많다. 런처는 PATH 를 맞춘 뒤
/// 진짜 git(`mingw64\bin\git.exe`)을 자식으로 다시 띄운다. 이 2단 생성이 Windows 커널 토큰을 새게 하므로,
/// 진짜 git 실행 파일을 찾아 직접 띄운다. 실패하면 기존처럼 PATH 의 `git` 을 쓴다
#[cfg(windows)]
struct GitProgram {
    program: std::ffi::OsString,
    /// 직접 띄울 때 런처가 해 주던 PATH 앞머리 (`<root>\mingw64\bin;<root>\usr\bin`)
    path_prefix: Option<std::ffi::OsString>,
}

#[cfg(windows)]
fn find_in_path(exe: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let candidate = dir.join(exe);
        if candidate.is_file() {
            return Some(dunce::canonicalize(&candidate).unwrap_or(candidate));
        }
    }
    None
}

/// `...\Git\cmd\git.exe` · `...\Git\bin\git.exe` (Git for Windows 런처)이면 같은 설치의 진짜 git.exe 로
#[cfg(windows)]
fn launcher_to_real(p: &Path) -> Option<PathBuf> {
    let parent = p.parent()?;
    let dir = parent.file_name()?.to_string_lossy().to_ascii_lowercase();
    if dir != "cmd" && dir != "bin" {
        return None;
    }
    let root = parent.parent()?;
    for arch in ["mingw64", "clangarm64"] {
        let candidate = root.join(arch).join("bin").join("git.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// `git --exec-path` (`...\mingw64\libexec\git-core`) 아래의 git.exe. 설치 위치를 몰라도 한 번 물어 찾는다
#[cfg(windows)]
fn exec_path_git() -> Option<PathBuf> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = Command::new("git")
        .arg("--exec-path")
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let dir = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if dir.is_empty() {
        return None;
    }
    let p = PathBuf::from(dir).join("git.exe");
    p.is_file().then_some(p)
}

/// 진짜 git.exe 의 설치 루트(`...\Git`)를 보고 PATH 앞머리를 만든다. 런처가 하던 일을 대신한다
#[cfg(windows)]
fn path_prefix_for(real: &Path) -> Option<std::ffi::OsString> {
    let mut cur = real.parent();
    while let Some(dir) = cur {
        let Some(name) = dir.file_name().and_then(|n| n.to_str()) else { break };
        let low = name.to_ascii_lowercase();
        if low == "mingw64" || low == "clangarm64" {
            let root = dir.parent()?;
            let mut dirs: Vec<PathBuf> = Vec::new();
            for d in [dir.join("bin"), root.join("usr").join("bin")] {
                if d.is_dir() {
                    dirs.push(d);
                }
            }
            if dirs.is_empty() {
                return None;
            }
            let old = std::env::var_os("PATH").unwrap_or_default();
            let parts = dirs.into_iter().map(|p| p.into_os_string()).chain(std::env::split_paths(&old).map(|p| p.into_os_string()));
            return std::env::join_paths(parts).ok();
        }
        cur = dir.parent();
    }
    None
}

#[cfg(windows)]
fn resolve_git() -> GitProgram {
    let from_path = find_in_path("git.exe");
    let launcher = from_path.as_deref().and_then(launcher_to_real);
    let real = launcher.or_else(exec_path_git).or(from_path);
    let Some(real) = real else {
        return GitProgram { program: "git".into(), path_prefix: None };
    };
    let path_prefix = path_prefix_for(&real);
    GitProgram { program: real.into_os_string(), path_prefix }
}

#[cfg(windows)]
fn git_program() -> &'static GitProgram {
    static PROGRAM: std::sync::OnceLock<GitProgram> = std::sync::OnceLock::new();
    PROGRAM.get_or_init(resolve_git)
}

/// git 명령. `read_only`(폴링 · 상태 조회 등)는 Windows 에서 콘솔을 아예 만들지 않고(`DETACHED_PROCESS`)
/// index 의 선택 잠금도 쓰지 않는다(`GIT_OPTIONAL_LOCKS=0`). 바꾸는 명령은 `CREATE_NO_WINDOW` 로 띄운다
fn git_command(read_only: bool) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let prog = git_program();
        let mut c = Command::new(&prog.program);
        if let Some(prefix) = &prog.path_prefix {
            c.env("PATH", prefix);
        }
        if read_only {
            const DETACHED_PROCESS: u32 = 0x0000_0008;
            c.creation_flags(DETACHED_PROCESS);
            c.env("GIT_OPTIONAL_LOCKS", "0");
        } else {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            c.creation_flags(CREATE_NO_WINDOW);
        }
        c
    }
    #[cfg(not(windows))]
    {
        let _ = read_only;
        Command::new("git")
    }
}

fn git_output(dir: &Path, args: &[&str], read_only: bool) -> Result<std::process::Output, VcsError> {
    git_command(read_only)
        .arg("-C")
        .arg(dir)
        .args(args)
        // 사용자 설정의 페이저나 색이 끼지 않게 한다
        .env("GIT_PAGER", "cat")
        .env("GIT_TERMINAL_PROMPT", "0")
        // 파일 이름을 패턴으로 읽지 않게 한다 (`[ab].txt` 를 버리면 a.txt · b.txt 까지 되돌린다)
        .env("GIT_LITERAL_PATHSPECS", "1")
        .output()
        .map_err(|e| VcsError::Command(format!("git 을 실행하지 못했어요: {e}")))
}

/// 바꾸는 git 명령 (커밋 · push · 워크트리 만들기 등)
fn git(dir: &Path, args: &[&str]) -> Result<String, VcsError> {
    git_raw(dir, args).map(|o| String::from_utf8_lossy(&o).trim_end().to_string())
}

/// 읽기만 하는 git 명령 (폴링 · 상태 · 목록). Windows 에서는 콘솔 없는 백그라운드로 띄운다
fn git_read(dir: &Path, args: &[&str]) -> Result<String, VcsError> {
    git_read_raw(dir, args).map(|o| String::from_utf8_lossy(&o).trim_end().to_string())
}

fn git_read_raw(dir: &Path, args: &[&str]) -> Result<Vec<u8>, VcsError> {
    let out = git_output(dir, args, true)?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(VcsError::Command(String::from_utf8_lossy(&out.stderr).trim().to_string()))
    }
}

/// 출력을 다듬지 않고 그대로 돌려준다 (`-z` 출력, diff)
fn git_raw(dir: &Path, args: &[&str]) -> Result<Vec<u8>, VcsError> {
    let out = git_output(dir, args, false)?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(VcsError::Command(String::from_utf8_lossy(&out.stderr).trim().to_string()))
    }
}

fn not_a_repo(path: &Path, e: VcsError) -> VcsError {
    match e {
        VcsError::Command(msg) if !msg.contains("not a git repository") => VcsError::Command(format!("{}: {msg}", path.display())),
        _ => VcsError::NotARepo(path.display().to_string()),
    }
}

/// git 이 돌려준 경로를 실제 경로로 맞춘다 (/tmp → /private/tmp 같은 차이를 없앤다)
fn canonical(p: &str) -> PathBuf {
    dunce::canonicalize(p).unwrap_or_else(|_| PathBuf::from(p))
}

/// 마지막으로 커밋하거나 브랜치를 옮긴 때 (ms). 목록을 읽을 때마다 부르므로 git 을 띄우지 않고 HEAD 기록 파일의 시각을 본다
fn changed_at(worktree: &Path) -> u64 {
    let dot = worktree.join(".git");
    // 딸린 워크트리의 `.git` 은 `gitdir: <경로>` 한 줄짜리 파일이고, bare 저장소는 폴더 자체가 git 폴더다
    let dir = match std::fs::read_to_string(&dot) {
        Ok(s) => worktree.join(s.trim().strip_prefix("gitdir:").unwrap_or_default().trim()),
        Err(_) if dot.is_dir() => dot,
        Err(_) => worktree.to_path_buf(),
    };
    ["logs/HEAD", "HEAD"]
        .iter()
        .find_map(|f| std::fs::metadata(dir.join(f)).ok()?.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as u64)
}

/// 견주기가 담는 커밋 수
const COMPARE_COMMITS: &str = "30";

/// 견줄 브랜치와 거기서 앞선 커밋 수. 로컬 기본 브랜치와 원격 것 가운데 덜 앞선 쪽을 고른다
/// (올리지 않은 로컬 main 에서 딴 브랜치를 origin/main 과 견주면 남의 커밋까지 센다)
fn compare_base(worktree: &Path) -> Option<(String, u32)> {
    let read = |args: &[&str]| git_read(worktree, args).ok().filter(|s| !s.is_empty());
    let current = read(&["symbolic-ref", "--short", "-q", "HEAD"]);
    let remote = read(&["symbolic-ref", "--short", "-q", "refs/remotes/origin/HEAD"]);
    let main = || {
        let list = read(&["worktree", "list", "--porcelain"])?;
        let first = list.split("\n\n").next()?.lines().find_map(|l| l.strip_prefix("branch refs/heads/"))?.to_string();
        Some(first)
    };
    let mut local: Vec<String> = match remote.as_deref().and_then(|r| r.strip_prefix("origin/")) {
        Some(d) => vec![d.to_string()],
        None => main().into_iter().chain(["main".into(), "master".into()]).collect(),
    };
    // 기본 브랜치에 있으면 아직 올리지 않은 커밋을 본다
    if current.as_ref().is_some_and(|c| local.first() == Some(c)) {
        local = read(&["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{upstream}"]).into_iter().collect();
    }
    local
        .into_iter()
        .chain(remote)
        .filter(|b| Some(b) != current.as_ref())
        .filter_map(|b| {
            // 갈라진 곳이 없으면(따로 만든 브랜치) 견줄 수 없다
            read(&["merge-base", &b, "HEAD"])?;
            let n = read(&["rev-list", "--count", &format!("{b}..HEAD")])?.parse().ok()?;
            Some((b, n))
        })
        .min_by_key(|(_, n)| *n)
}

fn kind(c: u8) -> Option<ChangeKind> {
    Some(match c {
        b'M' => ChangeKind::Modified,
        b'A' => ChangeKind::Added,
        b'D' => ChangeKind::Deleted,
        b'R' => ChangeKind::Renamed,
        b'C' => ChangeKind::Copied,
        b'T' => ChangeKind::TypeChanged,
        b'U' => ChangeKind::Conflicted,
        _ => return None,
    })
}

/// `git status --porcelain=v2 --branch -z` 출력을 읽는다
fn parse_status(out: &[u8]) -> GitStatus {
    let mut st = GitStatus::default();
    let mut fields = out.split(|&b| b == 0).filter(|f| !f.is_empty()).map(|f| String::from_utf8_lossy(f).into_owned());
    while let Some(line) = fields.next() {
        let mut it = line.splitn(2, ' ');
        let tag = it.next().unwrap_or("");
        let rest = it.next().unwrap_or("");
        match tag {
            "#" => {
                if let Some(v) = rest.strip_prefix("branch.head ") {
                    st.branch = (v != "(detached)").then(|| v.to_string());
                } else if let Some(v) = rest.strip_prefix("branch.upstream ") {
                    st.upstream = Some(v.to_string());
                } else if let Some(v) = rest.strip_prefix("branch.ab ") {
                    for p in v.split(' ') {
                        if let Some(n) = p.strip_prefix('+') {
                            st.ahead = n.parse().unwrap_or(0);
                        } else if let Some(n) = p.strip_prefix('-') {
                            st.behind = n.parse().unwrap_or(0);
                        }
                    }
                }
            }
            // 1 <XY> <sub> <mH> <mI> <mW> <hH> <hI> <path>
            // 2 <XY> <sub> <mH> <mI> <mW> <hH> <hI> <X><score> <path>  (다음 필드가 이전 경로)
            // u <XY> <sub> <m1> <m2> <m3> <mW> <h1> <h2> <h3> <path>
            "1" | "2" | "u" => {
                let n = match tag {
                    "1" => 7,
                    "2" => 8,
                    _ => 9,
                };
                let parts: Vec<&str> = rest.splitn(n + 1, ' ').collect();
                let xy = parts.first().copied().unwrap_or("..").as_bytes();
                let path = parts.get(n).copied().unwrap_or("").to_string();
                let orig_path = if tag == "2" { fields.next() } else { None };
                let (staged, unstaged) =
                    if tag == "u" { (Some(ChangeKind::Conflicted), Some(ChangeKind::Conflicted)) } else { (kind(xy[0]), kind(xy[1])) };
                st.files.push(FileChange { path, orig_path, staged, unstaged });
            }
            "?" => st.files.push(FileChange { path: rest.to_string(), orig_path: None, staged: None, unstaged: Some(ChangeKind::Untracked) }),
            _ => {}
        }
    }
    st
}

impl Vcs for GitCli {
    fn main_worktree(&self, path: &Path) -> Result<PathBuf, VcsError> {
        // git 이 저장소가 아니라고 한 것만 NotARepo 로 바꾸고, 그 밖의 까닭(소유자 검사, 권한 등)은 그대로 알린다
        let common = git_read(path, &["rev-parse", "--path-format=absolute", "--git-common-dir"]).map_err(|e| not_a_repo(path, e))?;
        let common = canonical(&common);
        // 보통 <메인>/.git 이다. bare 저장소면 그 폴더 자체
        Ok(if common.file_name().is_some_and(|n| n == ".git") { common.parent().unwrap().to_path_buf() } else { common })
    }

    fn worktree_root(&self, path: &Path) -> Result<PathBuf, VcsError> {
        git_read(path, &["rev-parse", "--show-toplevel"]).map(|p| canonical(&p)).map_err(|e| not_a_repo(path, e))
    }

    fn list_worktrees(&self, repo: &Path) -> Result<Vec<VcsWorktree>, VcsError> {
        let out = git_read(repo, &["worktree", "list", "--porcelain"])?;
        let mut list = Vec::new();
        let mut cur: Option<VcsWorktree> = None;
        for line in out.lines().chain(std::iter::once("")) {
            if let Some(p) = line.strip_prefix("worktree ") {
                let path = canonical(p);
                cur = Some(VcsWorktree { changed_at: changed_at(&path), path, branch: None, head: String::new() });
            } else if let Some(h) = line.strip_prefix("HEAD ") {
                if let Some(w) = cur.as_mut() {
                    w.head = h.to_string();
                }
            } else if let Some(b) = line.strip_prefix("branch ") {
                if let Some(w) = cur.as_mut() {
                    w.branch = Some(b.strip_prefix("refs/heads/").unwrap_or(b).to_string());
                }
            } else if line.is_empty() {
                if let Some(w) = cur.take() {
                    list.push(w);
                }
            }
        }
        Ok(list)
    }

    fn create_worktree(&self, repo: &Path, path: &Path, branch: &str, base: Option<&str>) -> Result<(), VcsError> {
        let path_s = path.to_string_lossy();
        // `origin/main` 에서 따도 그것을 업스트림으로 삼지 않는다 (push 가 거절되거나 main 으로 올라간다)
        let mut args = vec!["worktree", "add", "--no-track", "-b", branch, &path_s];
        if let Some(b) = base {
            args.push(b);
        }
        git(repo, &args).map(|_| ())
    }

    fn remove_worktree(&self, repo: &Path, path: &Path, force: bool) -> Result<(), VcsError> {
        let path_s = path.to_string_lossy();
        let mut args = vec!["worktree", "remove"];
        if force {
            args.push("--force");
        }
        args.push(&path_s);
        git(repo, &args).map(|_| ())
    }

    fn delete_branch(&self, repo: &Path, branch: &str, force: bool) -> Result<(), VcsError> {
        if force {
            return git(repo, &["branch", "-D", branch]).map(|_| ());
        }
        // 거절 글로 까닭을 가린다. 사용자 언어 설정과 상관없이 같은 글이 나오게 C 로 돌린다
        let out = git_command(false)
            .arg("-C")
            .arg(repo)
            .args(["branch", "-d", branch])
            .env("LC_ALL", "C")
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .map_err(|e| VcsError::Command(format!("git 을 실행하지 못했어요: {e}")))?;
        if out.status.success() {
            return Ok(());
        }
        let msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if msg.contains("not fully merged") {
            Err(VcsError::NotMerged(branch.to_string()))
        } else {
            Err(VcsError::Command(msg))
        }
    }

    fn status(&self, worktree: &Path) -> Result<GitStatus, VcsError> {
        let out = git_raw(worktree, &["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=all"])?;
        Ok(parse_status(&out))
    }

    fn diff(&self, worktree: &Path, file: &str, staged: bool) -> Result<String, VcsError> {
        let out = if staged {
            git_raw(worktree, &["diff", "--no-color", "--no-ext-diff", "--cached", "--", file])?
        } else {
            let tracked = git_read(worktree, &["ls-files", "--error-unmatch", "--", file]).is_ok();
            if tracked {
                git_raw(worktree, &["diff", "--no-color", "--no-ext-diff", "--", file])?
            } else {
                // 새 파일: 빈 파일과 비교한다. 다르면 git diff --no-index 는 종료 코드 1 을 낸다
                let out = git_command(true)
                    .arg("-C")
                    .arg(worktree)
                    .args(["diff", "--no-color", "--no-ext-diff", "--no-index", "--", "/dev/null", file])
                    .env("GIT_PAGER", "cat")
                    .output()
                    .map_err(|e| VcsError::Command(e.to_string()))?;
                out.stdout
            }
        };
        Ok(String::from_utf8_lossy(&out).into_owned())
    }

    fn compare(&self, worktree: &Path) -> Result<BranchCompare, VcsError> {
        let Some((base, ahead)) = compare_base(worktree) else { return Ok(BranchCompare::default()) };
        if ahead == 0 {
            return Ok(BranchCompare { base: Some(base), ..Default::default() });
        }
        let commits = git_read(worktree, &["log", "-n", COMPARE_COMMITS, "--format=%h%x1f%ct%x1f%s", &format!("{base}..HEAD")])?
            .lines()
            .filter_map(|l| {
                let mut f = l.splitn(3, '\u{1f}');
                Some(CommitInfo { id: f.next()?.into(), at: f.next()?.parse::<u64>().ok()? * 1000, title: f.next()?.into() })
            })
            .collect();
        let range = format!("{base}...HEAD");
        let split = |raw: Vec<u8>| raw.split(|b| *b == 0).map(|s| String::from_utf8_lossy(s).into_owned()).collect::<Vec<_>>();
        // 이름 바꾸기를 찾지 않으면(지움 + 더함) 두 출력이 모두 파일마다 한 칸이라 짝이 어긋나지 않는다
        let names = split(git_read_raw(worktree, &["diff", "--no-renames", "--name-status", "-z", &range])?);
        let counts = split(git_read_raw(worktree, &["diff", "--no-renames", "--numstat", "-z", &range])?);
        let lines: std::collections::HashMap<&str, (Option<u32>, Option<u32>)> = counts
            .iter()
            .filter_map(|l| {
                let mut f = l.splitn(3, '\t');
                let (a, r, p) = (f.next()?, f.next()?, f.next()?);
                Some((p, (a.parse().ok(), r.parse().ok())))
            })
            .collect();
        let files = names
            .chunks_exact(2)
            .filter_map(|c| {
                let (added, removed) = lines.get(c[1].as_str()).copied().unwrap_or_default();
                Some(ComparedFile { path: c[1].clone(), kind: kind(*c[0].as_bytes().first()?)?, added, removed })
            })
            .collect();
        Ok(BranchCompare { base: Some(base), ahead, commits, files })
    }

    fn diff_committed(&self, worktree: &Path, file: &str) -> Result<String, VcsError> {
        let Some((base, _)) = compare_base(worktree) else { return Ok(String::new()) };
        let out = git_read_raw(worktree, &["diff", "--no-color", "--no-ext-diff", "--no-renames", &format!("{base}...HEAD"), "--", file])?;
        Ok(String::from_utf8_lossy(&out).into_owned())
    }

    fn stage(&self, worktree: &Path, files: &[String]) -> Result<(), VcsError> {
        let mut args = vec!["add", "-A", "--"];
        args.extend(files.iter().map(String::as_str));
        git(worktree, &args).map(|_| ())
    }

    fn unstage(&self, worktree: &Path, files: &[String]) -> Result<(), VcsError> {
        // 첫 커밋 전에는 HEAD 가 없어 restore --staged 가 실패한다. 그때는 rm --cached
        let has_head = git_read(worktree, &["rev-parse", "--verify", "HEAD"]).is_ok();
        let mut args = if has_head { vec!["restore", "--staged", "--"] } else { vec!["rm", "--cached", "-q", "--"] };
        args.extend(files.iter().map(String::as_str));
        git(worktree, &args).map(|_| ())
    }

    fn discard(&self, worktree: &Path, files: &[String]) -> Result<(), VcsError> {
        let (mut tracked, mut untracked) = (Vec::new(), Vec::new());
        for f in files {
            if git_read(worktree, &["ls-files", "--error-unmatch", "--", f]).is_ok() {
                tracked.push(f.as_str());
            } else {
                untracked.push(f.as_str());
            }
        }
        if !tracked.is_empty() {
            let mut args = vec!["restore", "--worktree", "--"];
            args.extend(tracked);
            git(worktree, &args)?;
        }
        if !untracked.is_empty() {
            let mut args = vec!["clean", "-f", "-q", "--"];
            args.extend(untracked);
            git(worktree, &args)?;
        }
        Ok(())
    }

    fn commit(&self, worktree: &Path, message: &str, all: bool) -> Result<String, VcsError> {
        let mut args = vec!["commit", "-q", "-m", message];
        if all {
            args.push("-a");
        }
        git(worktree, &args)?;
        git_read(worktree, &["rev-parse", "--short", "HEAD"])
    }

    fn push(&self, worktree: &Path) -> Result<String, VcsError> {
        // 업스트림 이름이 브랜치와 다르면(옛 버전이 `origin/main` 에서 딴 브랜치) git 이 거절하므로 origin 에 같은 이름으로 만든다.
        // 사용자가 `push.default` 로 업스트림에 올리기를 골랐으면 그대로 따른다
        let has_upstream = git_read(worktree, &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"]).is_ok_and(|up| {
            let same = git_read(worktree, &["symbolic-ref", "--short", "-q", "HEAD"]).is_ok_and(|b| up.split_once('/').is_some_and(|(_, name)| name == b));
            same || git_read(worktree, &["config", "push.default"]).is_ok_and(|v| v == "upstream" || v == "tracking")
        });
        let out = git_command(false)
            .arg("-C")
            .arg(worktree)
            .args(if has_upstream { vec!["push"] } else { vec!["push", "-u", "origin", "HEAD"] })
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .map_err(|e| VcsError::Command(e.to_string()))?;
        // git push 는 진행 상황을 stderr 에 쓴다
        let text = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if out.status.success() { Ok(text) } else { Err(VcsError::Command(text)) }
    }

    fn grep(&self, worktree: &Path, query: &str, case_sensitive: bool, max: usize) -> Result<(Vec<SearchHit>, bool), VcsError> {
        // 글 그대로(-F), 바이너리 빼고(-I), 새 파일도(--untracked, 무시하는 파일은 뺀다), 파일마다 50줄까지
        let mut args = vec!["grep", "-n", "-z", "-I", "-F", "--untracked", "--no-color", "--max-count=50"];
        if !case_sensitive {
            args.push("-i");
        }
        args.extend(["-e", query]);
        let out = git_command(true).arg("-C").arg(worktree).args(&args).env("GIT_PAGER", "cat").output().map_err(|e| VcsError::Command(e.to_string()))?;
        // 찾은 것이 없으면 종료 코드 1 이다
        if !out.status.success() && out.status.code() != Some(1) {
            return Err(VcsError::Command(String::from_utf8_lossy(&out.stderr).trim().to_string()));
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let mut hits = Vec::new();
        for line in text.lines() {
            if hits.len() >= max {
                return Ok((hits, true));
            }
            // -z: 경로\0줄번호\0내용
            let mut parts = line.splitn(3, '\0');
            let (Some(path), Some(no), Some(body)) = (parts.next(), parts.next(), parts.next()) else { continue };
            let body = body.trim_end();
            let text: String = if body.chars().count() > 300 { body.chars().take(300).collect() } else { body.to_string() };
            hits.push(SearchHit { path: path.to_string(), line: no.parse().unwrap_or(0), text });
        }
        Ok((hits, false))
    }

    fn list_files(&self, worktree: &Path, max: usize) -> Result<(Vec<String>, bool), VcsError> {
        let out = git_raw(worktree, &["ls-files", "-co", "--exclude-standard", "-z"])?;
        let mut files: Vec<String> = out.split(|b| *b == 0).filter(|s| !s.is_empty()).map(|s| String::from_utf8_lossy(s).into_owned()).collect();
        files.sort();
        files.dedup();
        let cut = files.len() > max;
        files.truncate(max);
        Ok((files, cut))
    }

    fn line_counts(&self, worktree: &Path) -> Result<Vec<LineCount>, VcsError> {
        let mut out = Vec::new();
        for staged in [false, true] {
            let args: &[&str] = if staged { &["diff", "--cached", "--numstat", "-z"] } else { &["diff", "--numstat", "-z"] };
            let raw = git_raw(worktree, args)?;
            let mut parts = raw.split(|b| *b == 0).map(|s| String::from_utf8_lossy(s).into_owned());
            // "더함\t지움\t경로" 또는 이름 바꿈이면 "더함\t지움\t" 다음에 옛 경로, 새 경로
            while let Some(head) = parts.next() {
                let mut f = head.splitn(3, '\t');
                let (Some(a), Some(r), Some(p)) = (f.next(), f.next(), f.next()) else { continue };
                let path = if p.is_empty() {
                    parts.next();
                    parts.next().unwrap_or_default()
                } else {
                    p.to_string()
                };
                out.push(LineCount { path, staged, added: a.parse().ok(), removed: r.parse().ok() });
            }
        }
        Ok(out)
    }

    fn ignored(&self, worktree: &Path, paths: &[String]) -> Result<Vec<String>, VcsError> {
        use std::io::Write;
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        let mut child = git_command(true)
            .arg("-C")
            .arg(worktree)
            .args(["check-ignore", "--stdin", "-z"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| VcsError::Command(e.to_string()))?;
        let mut input = Vec::new();
        for p in paths {
            input.extend_from_slice(p.as_bytes());
            input.push(0);
        }
        child.stdin.take().unwrap().write_all(&input).map_err(|e| VcsError::Command(e.to_string()))?;
        // 하나도 무시하지 않으면 종료 코드 1 이다. 출력만 본다
        let out = child.wait_with_output().map_err(|e| VcsError::Command(e.to_string()))?;
        Ok(out.stdout.split(|&b| b == 0).filter(|s| !s.is_empty()).map(|s| String::from_utf8_lossy(s).into_owned()).collect())
    }

    fn branches(&self, repo: &Path) -> Result<BranchList, VcsError> {
        let lines = |r: &str| -> Result<Vec<String>, VcsError> {
            Ok(git_read(repo, &["for-each-ref", "--sort=-committerdate", "--format=%(refname:short)", r])?
                .lines()
                .filter(|l| !l.is_empty() && !l.ends_with("/HEAD") && *l != "origin")
                .map(str::to_string)
                .collect())
        };
        Ok(BranchList {
            local: lines("refs/heads")?,
            remote: lines("refs/remotes")?,
            current: git_read(repo, &["symbolic-ref", "--short", "-q", "HEAD"]).ok().filter(|s| !s.is_empty()),
            default: git_read(repo, &["symbolic-ref", "--short", "-q", "refs/remotes/origin/HEAD"]).ok().filter(|s| !s.is_empty()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use thuminal_workspace::Workspace;

    fn repo() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = canonical(&dir.path().join("proj").to_string_lossy());
        std::fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "-q", "-b", "main"]).unwrap();
        // Windows git 은 기본으로 core.autocrlf=true 라 꺼내는 파일이 CRLF 가 된다. 시험은 줄바꿈을 그대로 둔다
        git(&root, &["config", "core.autocrlf", "false"]).unwrap();
        git(&root, &["-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "--allow-empty", "-m", "init"]).unwrap();
        (dir, canonical(&root.to_string_lossy()))
    }

    /// 원격 하나와 `origin/main` 을 아는 저장소
    fn repo_with_origin() -> (tempfile::TempDir, PathBuf) {
        let (dir, root) = repo();
        let bare = dir.path().join("origin.git").to_string_lossy().into_owned();
        git(&root, &["init", "-q", "--bare", "-b", "main", &bare]).unwrap();
        git(&root, &["remote", "add", "origin", &bare]).unwrap();
        git(&root, &["push", "-q", "-u", "origin", "main"]).unwrap();
        (dir, root)
    }

    fn commit_empty(at: &Path) {
        git(at, &["-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "--allow-empty", "-m", "x"]).unwrap();
    }

    #[test]
    fn new_branch_does_not_track_base_and_pushes_to_its_own_name() {
        let (dir, root) = repo_with_origin();
        let upstream = |at: &Path| git_read(at, &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"]);
        let wt = dir.path().join("wt");
        GitCli.create_worktree(&root, &wt, "feature/a", Some("origin/main")).unwrap();
        assert!(upstream(&wt).is_err(), "딴 자리를 업스트림으로 삼지 않는다");
        commit_empty(&wt);
        GitCli.push(&wt).unwrap();
        assert_eq!(upstream(&wt).unwrap(), "origin/feature/a");

        // 옛 버전이 만든 브랜치: 업스트림이 origin/main 이어도 자기 이름으로 올린다
        let old = dir.path().join("old");
        git(&root, &["worktree", "add", "-q", "--track", "-b", "feature/b", &old.to_string_lossy(), "origin/main"]).unwrap();
        assert_eq!(upstream(&old).unwrap(), "origin/main");
        commit_empty(&old);
        let main = git_read(&root, &["rev-parse", "origin/main"]).unwrap();
        GitCli.push(&old).unwrap();
        assert_eq!(upstream(&old).unwrap(), "origin/feature/b");
        assert_eq!(git_read(&root, &["ls-remote", "origin", "refs/heads/main"]).unwrap().split_whitespace().next(), Some(main.as_str()), "main 은 그대로다");
    }

    #[test]
    fn discard_takes_file_names_literally() {
        let (_dir, root) = repo();
        for f in ["a.txt", "[ab].txt"] {
            std::fs::write(root.join(f), "old\n").unwrap();
        }
        git(&root, &["add", "."]).unwrap();
        commit_empty(&root);
        for f in ["a.txt", "[ab].txt"] {
            std::fs::write(root.join(f), "new\n").unwrap();
        }
        GitCli.discard(&root, &["[ab].txt".to_string()]).unwrap();
        assert_eq!(std::fs::read_to_string(root.join("[ab].txt")).unwrap(), "old\n");
        assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "new\n");
    }

    #[test]
    fn parent_must_be_in_the_same_repo() {
        let (_d1, a) = repo();
        let (_d2, b) = repo();
        let home = tempfile::tempdir().unwrap();
        let ws = Workspace::open(Arc::new(GitCli), home.path());
        let ra = ws.add_repo(&a).unwrap();
        ws.add_repo(&b).unwrap();
        assert!(ws.create_worktree(&ra.id, "x", None, None, Some(&b.to_string_lossy())).is_err());
        let x = ws.create_worktree(&ra.id, "x", None, None, Some(&a.to_string_lossy())).unwrap();
        assert!(ws.update_worktree(&x.path, None, None, Some(b.to_string_lossy().into_owned()), None).is_err());
    }

    #[test]
    fn worktree_groups() {
        use thuminal_workspace::protocol::WorktreeGroup;
        let (_dir, root) = repo();
        let (_dir2, other) = repo();
        let home = tempfile::tempdir().unwrap();
        let ws = Workspace::open(Arc::new(GitCli), home.path());
        let r = ws.add_repo(&root).unwrap();
        let r2 = ws.add_repo(&other).unwrap();
        let w = ws.create_worktree(&r.id, "feature/x", None, None, None).unwrap();
        let g = |id: &str, name: &str| WorktreeGroup { id: id.into(), name: name.into(), color: "blue".into() };

        // 빈 id 는 새로 붙고, 이름이 비었거나 id 가 겹치면 거절한다
        let got = ws.set_worktree_groups(&r.id, vec![g("", " 리뷰 대기 ")]).unwrap();
        assert_eq!(got.groups.len(), 1);
        assert_eq!(got.groups[0].name, "리뷰 대기");
        let id = got.groups[0].id.clone();
        assert!(!id.is_empty());
        assert!(ws.set_worktree_groups(&r.id, vec![g("", " ")]).is_err());
        assert!(ws.set_worktree_groups(&r.id, vec![g(&id, "a"), g(&id, "b")]).is_err());
        let other_id = ws.set_worktree_groups(&r2.id, vec![g("", "다른 프로젝트")]).unwrap().groups[0].id.clone();
        assert_ne!(other_id, id, "id 는 프로젝트끼리도 겹치지 않는다");

        // 넣기: 그 프로젝트의 그룹이어야 한다. 다시 열어도 남는다
        assert!(ws.update_worktree(&w.path, None, None, None, Some(other_id)).is_err(), "다른 프로젝트 그룹에는 못 넣는다");
        ws.update_worktree(&w.path, None, None, None, Some(id.clone())).unwrap();
        let reopened = Workspace::open(Arc::new(GitCli), home.path());
        assert!(reopened.worktrees(Some(&r.id)).unwrap().iter().any(|x| x.path == w.path && x.group.as_deref() == Some(id.as_str())));
        assert_eq!(reopened.repos().iter().find(|x| x.id == r.id).unwrap().groups.len(), 1);

        // 빈 글로 빼고, 다시 넣은 뒤 그룹을 지우면 그룹 밖으로 나온다
        ws.update_worktree(&w.path, None, None, None, Some(String::new())).unwrap();
        assert!(ws.worktrees(Some(&r.id)).unwrap().iter().any(|x| x.path == w.path && x.group.is_none()));
        ws.update_worktree(&w.path, None, None, None, Some(id.clone())).unwrap();
        assert!(ws.set_worktree_groups(&r.id, vec![]).unwrap().groups.is_empty());
        assert!(ws.worktrees(Some(&r.id)).unwrap().iter().any(|x| x.path == w.path && x.group.is_none()));

        // 프로젝트를 빼면 그 그룹도 지운다
        ws.remove_repo(&r2.id).unwrap();
        assert!(ws.add_repo(&other).unwrap().groups.is_empty());
        ws.remove_worktree(&r.id, Path::new(&w.path), true, true, true).unwrap();
    }

    #[test]
    fn creates_lists_and_removes_worktrees() {
        let (dir, root) = repo();
        let home = tempfile::tempdir().unwrap();
        let ws = Workspace::open(Arc::new(GitCli), home.path());
        let r = ws.add_repo(&root).unwrap();
        assert_eq!(r.name, "proj");

        let w = ws.create_worktree(&r.id, "feature/x", None, Some("로그인 작업"), None).unwrap();
        assert_eq!(w.branch.as_deref(), Some("feature/x"));
        assert_eq!(w.name.as_deref(), Some("로그인 작업"));
        ws.update_worktree(&w.path, None, Some(true), None, None).unwrap();
        assert!(ws.worktrees(Some(&r.id)).unwrap().iter().any(|x| x.path == w.path && x.pinned));

        // 하위 워크트리: 부모를 기억하고, 자기 밑의 워크트리를 부모로 삼지 못하고, 빈 글로 뗀다
        let child = ws.create_worktree(&r.id, "feature/y", None, None, Some(&w.path)).unwrap();
        assert_eq!(child.parent.as_deref(), Some(w.path.as_str()));
        assert!(ws.update_worktree(&w.path, None, None, Some(child.path.clone()), None).is_err(), "부모가 돌고 돌면 안 된다");
        ws.update_worktree(&child.path, None, None, Some(String::new()), None).unwrap();
        assert!(ws.worktrees(Some(&r.id)).unwrap().iter().any(|x| x.path == child.path && x.parent.is_none()));
        ws.update_worktree(&child.path, None, None, Some(root.to_string_lossy().into_owned()), None).unwrap();
        assert!(Workspace::open(Arc::new(GitCli), home.path()).worktrees(Some(&r.id)).unwrap().iter().any(|x| x.path == child.path && x.parent.as_deref() == Some(&*root.to_string_lossy())), "다시 열어도 남는다");
        // 손자: 가운데(child)를 지우면 손자는 메인 밑으로 옮겨진다
        let grandchild = ws.create_worktree(&r.id, "feature/z", None, None, Some(&child.path)).unwrap();
        ws.remove_worktree(&r.id, Path::new(&child.path), true, true, true).unwrap();
        assert!(ws.worktrees(Some(&r.id)).unwrap().iter().any(|x| x.path == grandchild.path && x.parent.as_deref() == Some(&*root.to_string_lossy())));
        ws.remove_worktree(&r.id, Path::new(&grandchild.path), true, true, true).unwrap();
        assert!(w.path.ends_with("proj-thm-wt-feature-x"), "{}", w.path);

        // 워크트리 안의 경로로 등록해도 같은 저장소다
        assert_eq!(ws.add_repo(Path::new(&w.path)).unwrap().id, r.id);
        assert_eq!(ws.repos().len(), 1);
        let all = ws.worktrees(None).unwrap();
        assert_eq!(all.len(), 2);
        assert!(all.iter().any(|w| w.is_main));

        assert_eq!(ws.remove_worktree(&r.id, Path::new(&w.path), false, true, false).unwrap(), "");
        assert_eq!(ws.worktrees(Some(&r.id)).unwrap().len(), 1);
        assert!(git(&root, &["rev-parse", "--verify", "feature/x"]).is_err(), "브랜치가 남았다");

        // 다시 열어도 저장소 목록이 남아 있다
        assert_eq!(Workspace::open(Arc::new(GitCli), home.path()).repos().len(), 1);
        drop(dir);
    }

    #[test]
    fn grep_list_files_line_counts() {
        let (dir, root) = repo();
        let g = GitCli;
        std::fs::write(root.join("a.txt"), "hello\nworld\nHello again\n").unwrap();
        git(&root, &["add", "a.txt"]).unwrap();
        git(&root, &["-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "-m", "a"]).unwrap();
        std::fs::write(root.join("a.txt"), "hello\nworld!\nHello again\nnew line\n").unwrap();
        std::fs::write(root.join("새 파일.md"), "hello 한글\n").unwrap();
        std::fs::write(root.join(".gitignore"), "ignored.txt\n").unwrap();
        std::fs::write(root.join("ignored.txt"), "hello\n").unwrap();

        let (hits, cut) = g.grep(&root, "hello", false, 100).unwrap();
        assert!(!cut);
        let mut got: Vec<_> = hits.iter().map(|h| (h.path.as_str(), h.line)).collect();
        got.sort();
        assert_eq!(got, vec![("a.txt", 1), ("a.txt", 3), ("새 파일.md", 1)], "무시하는 파일은 빼고, 대소문자 없이");
        assert_eq!(g.grep(&root, "Hello", true, 100).unwrap().0.len(), 1);
        assert_eq!(g.grep(&root, "hello", false, 2).unwrap(), (hits[..2].to_vec(), true));

        let (files, _) = g.list_files(&root, 100).unwrap();
        assert_eq!(files, vec![".gitignore", "a.txt", "새 파일.md"]);

        let counts = g.line_counts(&root).unwrap();
        assert_eq!(counts, vec![LineCount { path: "a.txt".into(), staged: false, added: Some(2), removed: Some(1) }]);
        drop(dir);
    }

    /// 커밋한 일도 "변경 없음"으로 보이지 않게 기준 브랜치와 견준다
    #[test]
    fn compares_with_default_branch() {
        let (_dir, root) = repo_with_origin();
        let ws = GitCli;
        let commit = |at: &Path, file: &str, text: &str, msg: &str| {
            std::fs::write(at.join(file), text).unwrap();
            git(at, &["add", "-A"]).unwrap();
            git(at, &["-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "-m", msg]).unwrap();
        };
        assert_eq!(ws.compare(&root).unwrap(), BranchCompare { base: Some("origin/main".into()), ..Default::default() });
        // 올리지 않은 main 의 커밋은 main 에서만 앞선 것으로 센다
        commit(&root, "base.txt", "1\n2\n", "바탕");
        assert_eq!(ws.compare(&root).unwrap().ahead, 1);
        let wt = root.parent().unwrap().join("wt");
        ws.create_worktree(&root, &wt, "fix", Some("main")).unwrap();
        assert_eq!(ws.compare(&wt).unwrap(), BranchCompare { base: Some("main".into()), ..Default::default() });
        commit(&wt, "base.txt", "1\n3\n4\n", "고친다");
        commit(&wt, "새 파일.txt", "a\n", "더한다");
        std::fs::write(wt.join("base.txt"), "커밋하지 않은 것\n").unwrap();
        let c = ws.compare(&wt).unwrap();
        assert_eq!((c.base.as_deref(), c.ahead), (Some("main"), 2));
        assert_eq!(c.commits.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(), ["더한다", "고친다"]);
        let file = |path: &str, kind, added, removed| ComparedFile { path: path.into(), kind, added: Some(added), removed: Some(removed) };
        assert_eq!(c.files, [file("base.txt", ChangeKind::Modified, 2, 1), file("새 파일.txt", ChangeKind::Added, 1, 0)]);
        let d = ws.diff_committed(&wt, "base.txt").unwrap();
        assert!(d.contains("+3") && !d.contains("커밋하지 않은 것"), "{d}");
        // 기본 브랜치 말고는 아무것도 모르는 저장소
        let (_d2, alone) = repo();
        assert_eq!(ws.compare(&alone).unwrap(), BranchCompare::default());
        let at = ws.list_worktrees(&root).unwrap().iter().map(|w| w.changed_at).collect::<Vec<_>>();
        assert!(at.len() == 2 && at.iter().all(|t| *t > 1_600_000_000_000), "{at:?}");
    }

    #[test]
    fn status_diff_stage_commit() {
        let (dir, root) = repo();
        let ws = GitCli;
        std::fs::write(root.join("a.txt"), "one\n").unwrap();
        std::fs::write(root.join("공백 있는 파일.txt"), "x\n").unwrap();
        let st = ws.status(&root).unwrap();
        assert_eq!(st.branch.as_deref(), Some("main"));
        assert_eq!(st.files.len(), 2, "{st:?}");
        assert!(st.files.iter().all(|f| f.unstaged == Some(ChangeKind::Untracked)));
        assert!(st.files.iter().any(|f| f.path == "공백 있는 파일.txt"));
        assert!(ws.diff(&root, "a.txt", false).unwrap().contains("+one"));

        ws.stage(&root, &["a.txt".into()]).unwrap();
        let st = ws.status(&root).unwrap();
        let a = st.files.iter().find(|f| f.path == "a.txt").unwrap();
        assert_eq!((a.staged, a.unstaged), (Some(ChangeKind::Added), None));
        assert!(ws.diff(&root, "a.txt", true).unwrap().contains("+one"));
        ws.unstage(&root, &["a.txt".into()]).unwrap();
        ws.stage(&root, &["a.txt".into()]).unwrap();

        let id = git_ok(&root, &["-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "-m", "add a"]);
        let _ = id;
        std::fs::write(root.join("a.txt"), "two\n").unwrap();
        let st = ws.status(&root).unwrap();
        let a = st.files.iter().find(|f| f.path == "a.txt").unwrap();
        assert_eq!(a.unstaged, Some(ChangeKind::Modified));
        assert!(ws.diff(&root, "a.txt", false).unwrap().contains("-one\n+two"));

        // 되돌리기: 추적하는 파일은 원래대로, 새 파일은 지운다
        ws.discard(&root, &["a.txt".into(), "공백 있는 파일.txt".into()]).unwrap();
        assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "one\n");
        assert!(!root.join("공백 있는 파일.txt").exists());
        assert!(ws.status(&root).unwrap().files.is_empty());

        // 이름 바꾸기는 이전 경로를 같이 준다
        git_ok(&root, &["mv", "a.txt", "b.txt"]);
        let st = ws.status(&root).unwrap();
        let b = st.files.iter().find(|f| f.path == "b.txt").unwrap();
        assert_eq!((b.staged, b.orig_path.as_deref()), (Some(ChangeKind::Renamed), Some("a.txt")));

        std::fs::write(root.join(".gitignore"), "target/\n*.log\n").unwrap();
        let ign = ws.ignored(&root, &["target/".into(), "a.log".into(), "b.txt".into()]).unwrap();
        assert_eq!(ign, vec!["target/".to_string(), "a.log".to_string()]);

        let br = ws.branches(&root).unwrap();
        assert_eq!(br.current.as_deref(), Some("main"));
        assert!(br.local.contains(&"main".to_string()));
        drop(dir);
    }

    #[test]
    fn keeps_unmerged_branch_unless_force_branch() {
        let (dir, root) = repo();
        let home = tempfile::tempdir().unwrap();
        let ws = Workspace::open(Arc::new(GitCli), home.path());
        let r = ws.add_repo(&root).unwrap();
        let commit = |w: &str| {
            let w = Path::new(w);
            std::fs::write(w.join("x.txt"), "x\n").unwrap();
            git_ok(w, &["add", "x.txt"]);
            git_ok(w, &["-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "-m", "x"]);
        };

        // 합치지 않은 커밋 + 바뀐 파일: force 는 워크트리만 지우고 브랜치는 남긴다
        let w = ws.create_worktree(&r.id, "wip", None, None, None).unwrap();
        commit(&w.path);
        std::fs::write(Path::new(&w.path).join("dirty.txt"), "d\n").unwrap();
        let note = ws.remove_worktree(&r.id, Path::new(&w.path), true, true, false).unwrap();
        assert!(note.contains("wip") && note.contains("합치지 않은"), "{note}");
        assert!(!Path::new(&w.path).exists(), "브랜치를 남겨도 워크트리는 지운다");
        assert_eq!(ws.worktrees(Some(&r.id)).unwrap().len(), 1);
        assert!(git(&root, &["rev-parse", "--verify", "refs/heads/wip"]).is_ok(), "합치지 않은 브랜치를 지웠다");

        // force_branch 면 지운다
        let w = ws.create_worktree(&r.id, "wip2", None, None, None).unwrap();
        commit(&w.path);
        assert_eq!(ws.remove_worktree(&r.id, Path::new(&w.path), false, true, true).unwrap(), "");
        assert!(git(&root, &["rev-parse", "--verify", "refs/heads/wip2"]).is_err());
        drop(dir);
    }

    fn git_ok(dir: &Path, args: &[&str]) -> String {
        git(dir, args).unwrap()
    }

    #[test]
    fn not_a_repo() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(GitCli.main_worktree(dir.path()), Err(VcsError::NotARepo(_))));
    }
}
