//! 저장소 목록과 워크트리 관리.
//!
//! 버전 관리 도구는 [`Vcs`] 로만 안다 (지금 구현은 `thuminal-vcs-git`).
//! 등록한 저장소 목록과 사이드바 워크스페이스(프로젝트 묶음, `groups`)는 데이터 폴더의 `workspace.json` 에 남긴다.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
/// 어댑터가 쓰는 프로토콜 타입 (어댑터가 프로토콜 크레이트에 직접 기대지 않게 다시 내보낸다)
pub use thuminal_protocol as protocol;
use thuminal_protocol::{BranchCompare, BranchList, DEFAULT_GROUP, DirEntry, FileContent, GitStatus, LineCount, RepoGroup, RepoInfo, SearchHit, WorktreeGroup, WorktreeInfo};
use tracing::{info, warn};

#[derive(Debug, thiserror::Error)]
pub enum VcsError {
    #[error("git 저장소가 아니에요: {0}")]
    NotARepo(String),
    #[error("{0}")]
    Command(String),
    /// 합치지 않은 커밋이 있어 `force` 없이는 브랜치를 지우지 않았다
    #[error("브랜치에 합치지 않은 커밋이 있어요: {0}")]
    NotMerged(String),
}

/// 버전 관리 도구 인터페이스. 경로는 모두 절대 경로다.
pub trait Vcs: Send + Sync {
    /// 경로가 든 저장소의 메인 워크트리 경로 (워크트리 안이어도 메인을 돌려준다)
    fn main_worktree(&self, path: &Path) -> Result<PathBuf, VcsError>;
    /// 경로가 든 워크트리의 맨 위 폴더
    fn worktree_root(&self, path: &Path) -> Result<PathBuf, VcsError>;
    fn list_worktrees(&self, repo: &Path) -> Result<Vec<VcsWorktree>, VcsError>;
    /// 새 브랜치 `branch` 를 `base`(없으면 HEAD) 에서 만들어 `path` 에 워크트리로 꺼낸다
    fn create_worktree(&self, repo: &Path, path: &Path, branch: &str, base: Option<&str>) -> Result<(), VcsError>;
    /// `force` 면 바뀐 파일이 있어도 지운다
    fn remove_worktree(&self, repo: &Path, path: &Path, force: bool) -> Result<(), VcsError>;
    /// `force` 가 아니면 합친 브랜치만 지우고, 합치지 않은 커밋이 있으면 [`VcsError::NotMerged`]
    fn delete_branch(&self, repo: &Path, branch: &str, force: bool) -> Result<(), VcsError>;
    fn status(&self, worktree: &Path) -> Result<GitStatus, VcsError>;
    /// 파일 하나의 unified diff. `staged` 면 스테이지된 변경, 아니면 작업 폴더 변경 (새 파일 포함)
    fn diff(&self, worktree: &Path, file: &str, staged: bool) -> Result<String, VcsError>;
    /// 지금 브랜치가 기준 브랜치(저장소 기본 브랜치, 기본 브랜치에 있으면 그 업스트림)보다 앞선 것
    fn compare(&self, worktree: &Path) -> Result<BranchCompare, VcsError>;
    /// [`Vcs::compare`] 가 준 파일 하나의 unified diff
    fn diff_committed(&self, worktree: &Path, file: &str) -> Result<String, VcsError>;
    fn stage(&self, worktree: &Path, files: &[String]) -> Result<(), VcsError>;
    fn unstage(&self, worktree: &Path, files: &[String]) -> Result<(), VcsError>;
    /// 작업 폴더 변경을 버린다. 새(추적하지 않는) 파일은 지운다
    fn discard(&self, worktree: &Path, files: &[String]) -> Result<(), VcsError>;
    /// 커밋하고 커밋 id 를 돌려준다. `all` 이면 추적하는 파일의 변경을 모두 담는다
    fn commit(&self, worktree: &Path, message: &str, all: bool) -> Result<String, VcsError>;
    /// 지금 브랜치를 올린다. 업스트림이 없으면 origin 에 같은 이름으로 만든다
    fn push(&self, worktree: &Path) -> Result<String, VcsError>;
    fn branches(&self, repo: &Path) -> Result<BranchList, VcsError>;
    /// 워크트리 기준 상대 경로들 가운데 git 이 무시하는 것
    fn ignored(&self, worktree: &Path, paths: &[String]) -> Result<Vec<String>, VcsError>;
    /// 파일 내용에서 글을 찾는다. `max` 개를 넘으면 앞부분과 함께 true(잘렸다)를 돌려준다
    fn grep(&self, worktree: &Path, query: &str, case_sensitive: bool, max: usize) -> Result<(Vec<SearchHit>, bool), VcsError>;
    /// 추적하는 파일과 무시하지 않는 새 파일의 경로
    fn list_files(&self, worktree: &Path, max: usize) -> Result<(Vec<String>, bool), VcsError>;
    /// 작업 폴더·스테이지 변경의 파일별 줄 수
    fn line_counts(&self, worktree: &Path) -> Result<Vec<LineCount>, VcsError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VcsWorktree {
    pub path: PathBuf,
    pub branch: Option<String>,
    pub head: String,
    /// 마지막으로 커밋하거나 브랜치를 옮긴 때 (유닉스 시간 ms, 모르면 0)
    pub changed_at: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum WorkspaceError {
    #[error("등록하지 않은 저장소예요: {0}")]
    UnknownRepo(String),
    #[error(transparent)]
    Vcs(#[from] VcsError),
    /// 목록 파일 저장 · 파일 읽기 쓰기 같은 파일 시스템 오류 모두
    #[error("파일을 읽거나 쓰지 못했어요: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Invalid(String),
    #[error("파일이 그사이 바뀌었어요: {0}")]
    Conflict(String),
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Saved {
    repos: Vec<SavedRepo>,
    /// 워크트리 경로 → 사용자가 붙인 이름, 고정
    #[serde(default)]
    worktrees: std::collections::BTreeMap<PathBuf, WorktreeMeta>,
    /// 사이드바 워크스페이스 (옛 파일에는 없다. 없으면 기본 하나에 모든 프로젝트)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    groups: Vec<RepoGroup>,
    /// 프로젝트(메인 워크트리 경로)마다 워크트리 그룹, 사이드바 차례
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    worktree_groups: std::collections::BTreeMap<PathBuf, Vec<WorktreeGroup>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct WorktreeMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pinned: bool,
    /// 부모 워크트리 (하위 워크트리면)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent: Option<PathBuf>,
    /// 든 워크트리 그룹 id (그 프로젝트의 `worktree_groups`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    group: Option<String>,
}

impl WorktreeMeta {
    fn is_empty(&self) -> bool {
        self.name.is_none() && !self.pinned && self.parent.is_none() && self.group.is_none()
    }
}

/// 파일 보기로 읽는 최대 크기
const MAX_READ: u64 = 2 * 1024 * 1024;

/// 바이트 읽기(그림 · 영상) 한 번에 돌려주는 최대 크기
pub const MAX_READ_BYTES: u64 = 4 * 1024 * 1024;

/// 고쳐 쓸 수 있는 글자 파일의 최대 크기 (보기 한도와 같다. 잘린 파일을 쓰면 뒤가 사라진다)
const MAX_WRITE: u64 = MAX_READ;

/// 워크트리 확인을 다시 쓰는 시간. 영상은 조각마다 읽기 요청이 와서 그때마다 git 을 부르지 않게 한다
#[cfg(windows)]
const KNOWN_WORKTREE_TTL: std::time::Duration = std::time::Duration::from_secs(60);
#[cfg(not(windows))]
const KNOWN_WORKTREE_TTL: std::time::Duration = std::time::Duration::from_secs(5);

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SavedRepo {
    path: PathBuf,
}

pub struct Workspace {
    vcs: Arc<dyn Vcs>,
    file: PathBuf,
    repos: Mutex<Vec<SavedRepo>>,
    meta: Mutex<std::collections::BTreeMap<PathBuf, WorktreeMeta>>,
    /// 남긴 그대로의 워크스페이스. 읽을 때마다 [`normalize_groups`] 로 지금 저장소 목록에 맞춘다
    groups: Mutex<Vec<RepoGroup>>,
    /// 프로젝트(메인 워크트리 경로)마다 워크트리 그룹
    worktree_groups: Mutex<std::collections::BTreeMap<PathBuf, Vec<WorktreeGroup>>>,
    /// 기본 워크스페이스 이름을 정하지 않았을 때 쓰는 이름 (OS 의 컴퓨터 이름, [`system_computer_name`])
    system_name: String,
    /// 마지막으로 확인한 워크트리 목록과 그때 (`known_worktree`)
    known: Mutex<Option<(std::time::Instant, Vec<PathBuf>)>>,
}

/// 예전(0.1.5 까지)의 기본 워크스페이스 이름. 남은 것은 컴퓨터 이름으로 바꿔 읽는다
const OLD_DEFAULT_GROUP_NAME: &str = "기본";

/// 워크스페이스 이름 최대 글자 수
const MAX_GROUP_NAME: usize = 80;
/// 워크트리 그룹 색 이름 최대 길이 (화면이 `blue` 같은 이름을 쓴다)
const MAX_COLOR_NAME: usize = 24;

/// 워크스페이스 목록을 저장소 목록에 맞춘다: 같은 id 는 앞 것만, 없는 저장소와 두 번째로 나온 저장소는 빼고,
/// 기본 워크스페이스가 없으면 맨 앞에 넣고(이름이 비었으면 `default_name`), 어디에도 없는 저장소는 등록한 차례대로 기본 끝에 붙인다
fn normalize_groups(groups: &[RepoGroup], repos: &[String], default_name: &str) -> Vec<RepoGroup> {
    let mut ids = std::collections::HashSet::new();
    let mut placed = std::collections::HashSet::new();
    let mut out: Vec<RepoGroup> = groups
        .iter()
        .filter(|g| ids.insert(g.id.as_str()))
        .map(|g| RepoGroup {
            id: g.id.clone(),
            name: g.name.clone(),
            repos: g.repos.iter().filter(|r| repos.contains(r) && placed.insert(r.as_str())).cloned().collect(),
        })
        .collect();
    if !out.iter().any(|g| g.id == DEFAULT_GROUP) {
        out.insert(0, RepoGroup { id: DEFAULT_GROUP.into(), name: String::new(), repos: Vec::new() });
    }
    let rest: Vec<String> = repos.iter().filter(|r| !placed.contains(r.as_str())).cloned().collect();
    let def = out.iter_mut().find(|g| g.id == DEFAULT_GROUP).expect("기본 워크스페이스를 넣었다");
    def.repos.extend(rest);
    if def.name.is_empty() {
        def.name = default_name.into();
    }
    out
}

/// OS 가 아는 이 컴퓨터 이름. macOS 는 시스템 설정의 컴퓨터 이름(`scutil --get ComputerName`), Windows 는 `COMPUTERNAME`,
/// 그 밖은 호스트 이름(`.local` 은 뗀다). 못 찾으면 "이 컴퓨터"
pub fn system_computer_name() -> String {
    fn run(cmd: &str, args: &[&str]) -> Option<String> {
        let mut c = std::process::Command::new(cmd);
        // Windows 데몬은 콘솔 없이 뜨므로 콘솔 창을 만들지 않게 한다
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            c.creation_flags(CREATE_NO_WINDOW);
        }
        let out = c.args(args).stderr(std::process::Stdio::null()).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    }
    let mut found = Vec::new();
    if cfg!(target_os = "macos") {
        found.push(run("scutil", &["--get", "ComputerName"]));
    }
    found.push(std::env::var("COMPUTERNAME").ok().filter(|_| cfg!(windows)));
    found.push(std::fs::read_to_string("/etc/hostname").ok());
    found.push(run("hostname", &[]));
    found
        .into_iter()
        .flatten()
        .map(|n| n.trim().trim_end_matches(".local").chars().take(MAX_GROUP_NAME).collect::<String>())
        .find(|n| !n.is_empty())
        .unwrap_or_else(|| "이 컴퓨터".into())
}

/// 경로로 만든 짧은 id (FNV-1a 64비트의 앞 8자리)
fn repo_id(path: &Path) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in path.to_string_lossy().bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{:08x}", h >> 32)
}

/// 브랜치 이름을 폴더 이름에 쓸 수 있게 바꾼다 (`feature/x` → `feature-x`)
pub fn branch_slug(branch: &str) -> String {
    branch.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '-' }).collect()
}

impl Workspace {
    pub fn open(vcs: Arc<dyn Vcs>, home: &Path) -> Self {
        Self::open_named(vcs, home, system_computer_name())
    }

    /// 기본 워크스페이스 이름을 정하지 않았을 때 쓸 이름(`system_name`)을 주고 연다
    pub fn open_named(vcs: Arc<dyn Vcs>, home: &Path, system_name: String) -> Self {
        let file = home.join("workspace.json");
        let mut saved: Saved = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        for g in saved.groups.iter_mut().filter(|g| g.id == DEFAULT_GROUP && g.name == OLD_DEFAULT_GROUP_NAME) {
            g.name.clear();
        }
        Self {
            vcs,
            file,
            repos: Mutex::new(saved.repos),
            meta: Mutex::new(saved.worktrees),
            groups: Mutex::new(saved.groups),
            worktree_groups: Mutex::new(saved.worktree_groups),
            system_name,
            known: Mutex::new(None),
        }
    }

    /// 이 컴퓨터 이름 = 기본 워크스페이스 이름. 원격으로 붙은 다른 컴퓨터 · 폰이 이 이름으로 보인다
    pub fn computer_name(&self) -> String {
        self.groups().into_iter().find(|g| g.id == DEFAULT_GROUP).map(|g| g.name).unwrap_or_default()
    }

    /// 이 컴퓨터 이름(기본 워크스페이스 이름)을 바꾼다
    pub fn set_computer_name(&self, name: &str) -> Result<Vec<RepoGroup>, WorkspaceError> {
        let groups = self.groups().into_iter().map(|g| if g.id == DEFAULT_GROUP { RepoGroup { name: name.into(), ..g } } else { g }).collect();
        self.set_groups(groups)
    }

    fn save(&self, repos: &[SavedRepo]) -> Result<(), WorkspaceError> {
        let tmp = self.file.with_extension("json.tmp");
        let worktrees = self.meta.lock().unwrap().clone();
        let groups = self.groups.lock().unwrap().clone();
        let worktree_groups = self.worktree_groups.lock().unwrap().clone();
        std::fs::write(&tmp, serde_json::to_vec_pretty(&Saved { repos: repos.to_vec(), worktrees, groups, worktree_groups }).unwrap())?;
        std::fs::rename(tmp, &self.file)?;
        Ok(())
    }

    fn info(&self, path: &Path) -> RepoInfo {
        RepoInfo {
            id: repo_id(path),
            name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            path: path.to_string_lossy().into_owned(),
            groups: self.worktree_groups.lock().unwrap().get(path).cloned().unwrap_or_default(),
        }
    }

    pub fn repos(&self) -> Vec<RepoInfo> {
        self.repos.lock().unwrap().iter().map(|r| self.info(&r.path)).collect()
    }

    fn repo_path(&self, id: &str) -> Result<PathBuf, WorkspaceError> {
        self.repos
            .lock()
            .unwrap()
            .iter()
            .find(|r| repo_id(&r.path) == id)
            .map(|r| r.path.clone())
            .ok_or_else(|| WorkspaceError::UnknownRepo(id.into()))
    }

    pub fn add_repo(&self, path: &Path) -> Result<RepoInfo, WorkspaceError> {
        // 화면에서 `~/…` 로 적어도 받는다
        let expanded;
        let path = match (path.strip_prefix("~"), thuminal_protocol::paths::user_home()) {
            (Ok(rest), Some(home)) => {
                expanded = home.join(rest);
                expanded.as_path()
            }
            _ => path,
        };
        let main = self.vcs.main_worktree(path)?;
        let mut repos = self.repos.lock().unwrap();
        if !repos.iter().any(|r| r.path == main) {
            repos.push(SavedRepo { path: main.clone() });
            self.save(&repos)?;
            info!(event = "repo_added", path = %main.display());
        }
        Ok(self.info(&main))
    }

    pub fn remove_repo(&self, id: &str) -> Result<(), WorkspaceError> {
        let mut repos = self.repos.lock().unwrap();
        let before = repos.len();
        repos.retain(|r| repo_id(&r.path) != id);
        if repos.len() == before {
            return Err(WorkspaceError::UnknownRepo(id.into()));
        }
        // 워크스페이스에서도 뺀다 (다시 등록하면 옛 워크스페이스가 아니라 기본에 든다). 워크트리 그룹도 지운다
        for g in self.groups.lock().unwrap().iter_mut() {
            g.repos.retain(|r| r != id);
        }
        self.worktree_groups.lock().unwrap().retain(|p, _| repo_id(p) != id);
        self.save(&repos)?;
        Ok(())
    }

    fn repo_ids(&self) -> Vec<String> {
        self.repos.lock().unwrap().iter().map(|r| repo_id(&r.path)).collect()
    }

    /// 사이드바 워크스페이스. 기본 워크스페이스가 늘 들어 있고, 등록한 프로젝트는 저마다 꼭 한 워크스페이스에 든다
    pub fn groups(&self) -> Vec<RepoGroup> {
        let ids = self.repo_ids();
        normalize_groups(&self.groups.lock().unwrap(), &ids, &self.system_name)
    }

    /// 워크스페이스 목록을 통째로 바꾼다. id 가 빈 것은 새 id 를 붙이고, 빠진 기본 워크스페이스는 다시 넣고,
    /// 어디에도 없는 프로젝트는 기본으로 보낸다 (그래서 워크스페이스를 지우면 든 프로젝트가 기본으로 간다).
    /// 이름이 비었거나 id 가 겹치면 거절한다. 맞춘 목록을 돌려준다
    pub fn set_groups(&self, groups: Vec<RepoGroup>) -> Result<Vec<RepoGroup>, WorkspaceError> {
        let mut seen = std::collections::HashSet::new();
        for g in &groups {
            if g.name.trim().is_empty() {
                return Err(WorkspaceError::Invalid("워크스페이스 이름이 비어 있어요".into()));
            }
            if !g.id.is_empty() && !seen.insert(g.id.as_str()) {
                return Err(WorkspaceError::Invalid(format!("워크스페이스 id 가 겹쳐요: {}", g.id)));
            }
        }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
        let mut next = now;
        let mut used: std::collections::HashSet<String> = groups.iter().map(|g| g.id.clone()).collect();
        let groups: Vec<RepoGroup> = groups
            .into_iter()
            .map(|g| {
                let id = if g.id.is_empty() {
                    let mut id = format!("g{next:x}");
                    while used.contains(&id) {
                        next += 1;
                        id = format!("g{next:x}");
                    }
                    used.insert(id.clone());
                    id
                } else {
                    g.id
                };
                RepoGroup { id, name: g.name.trim().chars().take(MAX_GROUP_NAME).collect(), repos: g.repos }
            })
            .collect();
        let repos = self.repos.lock().unwrap().clone();
        let ids: Vec<String> = repos.iter().map(|r| repo_id(&r.path)).collect();
        let normalized = normalize_groups(&groups, &ids, &self.system_name);
        *self.groups.lock().unwrap() = normalized.clone();
        self.save(&repos)?;
        info!(event = "groups_set", groups = normalized.len());
        Ok(normalized)
    }

    /// 프로젝트 하나의 워크트리 그룹을 통째로 바꾼다. id 가 빈 것은 새 id 를 붙이고, 이름이 비었거나 id 가 겹치면 거절한다.
    /// 빠진 그룹에 들었던 워크트리 기록에서 그 그룹을 지운다 (그룹 밖으로 나온다). 맞춘 저장소를 돌려준다
    /// 워크트리 그룹은 티켓 상태 셋과 1:1 이다. 이 저장소의 그룹은 늘 이 셋뿐이다
    pub fn ticket_groups() -> Vec<WorktreeGroup> {
        vec![
            WorktreeGroup { id: "ticket:todo".into(), name: "할 일".into(), color: "grey".into() },
            WorktreeGroup { id: "ticket:doing".into(), name: "진행 중".into(), color: "blue".into() },
            WorktreeGroup { id: "ticket:done".into(), name: "완료".into(), color: "green".into() },
        ]
    }

    fn ticket_group_id(status: &str) -> Option<&'static str> {
        match status {
            "할 일" => Some("ticket:todo"),
            "진행 중" => Some("ticket:doing"),
            "완료" => Some("ticket:done"),
            _ => None,
        }
    }

    /// 티켓에 연결된 워크트리를 그 티켓 상태의 그룹에 넣는다. 연결이 없는 워크트리는 그룹 밖으로 뺀다.
    /// 그룹은 티켓 상태 셋 중 워크트리가 든 것만 남긴다 (빈 상태 그룹은 사이드바에 보이지 않는다)
    pub fn sync_ticket_groups(&self, repo: &str, assign: &std::collections::BTreeMap<String, String>) -> Result<(), WorkspaceError> {
        let root = self.repo_path(repo)?;
        let list = self.worktrees(Some(repo))?;
        let mut used = std::collections::HashSet::new();
        {
            let mut meta = self.meta.lock().unwrap();
            for w in &list {
                if w.is_main {
                    continue;
                }
                let group = assign.get(&w.path).and_then(|s| Self::ticket_group_id(s)).map(str::to_string);
                if let Some(g) = &group {
                    used.insert(g.clone());
                }
                meta.entry(PathBuf::from(&w.path)).or_default().group = group;
            }
            meta.retain(|_, m| !m.is_empty());
        }
        let groups: Vec<WorktreeGroup> = Self::ticket_groups().into_iter().filter(|g| used.contains(&g.id)).collect();
        {
            let mut all = self.worktree_groups.lock().unwrap();
            if groups.is_empty() {
                all.remove(&root);
            } else {
                all.insert(root.clone(), groups);
            }
        }
        let repos = self.repos.lock().unwrap().clone();
        self.save(&repos)?;
        Ok(())
    }

    pub fn set_worktree_groups(&self, repo: &str, groups: Vec<WorktreeGroup>) -> Result<RepoInfo, WorkspaceError> {
        let root = self.repo_path(repo)?;
        let mut seen = std::collections::HashSet::new();
        for g in &groups {
            if g.name.trim().is_empty() {
                return Err(WorkspaceError::Invalid("그룹 이름이 비어 있어요".into()));
            }
            if !g.id.is_empty() && !seen.insert(g.id.as_str()) {
                return Err(WorkspaceError::Invalid(format!("그룹 id 가 겹쳐요: {}", g.id)));
            }
        }
        {
            let mut all = self.worktree_groups.lock().unwrap();
            // 새 id 는 모든 프로젝트에서 겹치지 않게 붙인다 (워크트리 기록은 경로만 보고 그룹 id 를 든다)
            let mut used: std::collections::HashSet<String> = all.values().flatten().map(|g| g.id.clone()).chain(groups.iter().map(|g| g.id.clone())).collect();
            let mut next = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
            let groups: Vec<WorktreeGroup> = groups
                .into_iter()
                .map(|g| {
                    let id = if g.id.is_empty() {
                        let mut id = format!("w{next:x}");
                        while used.contains(&id) {
                            next += 1;
                            id = format!("w{next:x}");
                        }
                        used.insert(id.clone());
                        id
                    } else {
                        g.id
                    };
                    WorktreeGroup { id, name: g.name.trim().chars().take(MAX_GROUP_NAME).collect(), color: g.color.trim().chars().take(MAX_COLOR_NAME).collect() }
                })
                .collect();
            let kept: std::collections::HashSet<&str> = groups.iter().map(|g| g.id.as_str()).collect();
            let before: Vec<String> = all.get(&root).map(|gs| gs.iter().map(|g| g.id.clone()).filter(|id| !kept.contains(id.as_str())).collect()).unwrap_or_default();
            if !before.is_empty() {
                let mut meta = self.meta.lock().unwrap();
                for m in meta.values_mut().filter(|m| m.group.as_ref().is_some_and(|g| before.contains(g))) {
                    m.group = None;
                }
                meta.retain(|_, m| !m.is_empty());
            }
            info!(event = "worktree_groups_set", repo, groups = groups.len());
            if groups.is_empty() {
                all.remove(&root);
            } else {
                all.insert(root.clone(), groups);
            }
        }
        let repos = self.repos.lock().unwrap().clone();
        self.save(&repos)?;
        Ok(self.info(&root))
    }

    pub fn worktrees(&self, repo: Option<&str>) -> Result<Vec<WorktreeInfo>, WorkspaceError> {
        let repos: Vec<PathBuf> = match repo {
            Some(id) => vec![self.repo_path(id)?],
            None => self.repos.lock().unwrap().iter().map(|r| r.path.clone()).collect(),
        };
        let mut out = Vec::new();
        for path in repos {
            let id = repo_id(&path);
            let group_ids: Vec<String> = self.worktree_groups.lock().unwrap().get(&path).map(|gs| gs.iter().map(|g| g.id.clone()).collect()).unwrap_or_default();
            let meta = self.meta.lock().unwrap();
            // 폴더를 지웠는데 git 이 아직 기억하는 것(prunable)은 쓸 수 없으니 뺀다
            // 모든 프로젝트를 읽을 때는 못 읽는 프로젝트 하나(폴더를 지웠다, 디스크를 뗐다) 때문에 나머지까지 잃지 않게 건너뛴다.
            // 프로젝트를 짚어 물었을 때는 그 까닭을 알린다
            let listed = match self.vcs.list_worktrees(&path) {
                Ok(l) => l,
                Err(e) if repo.is_none() => {
                    warn!(event = "repo_unreadable", path = %path.display(), error = %e);
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            for w in listed.into_iter().filter(|w| w.path.exists()) {
                let m = meta.get(&w.path).cloned().unwrap_or_default();
                out.push(WorktreeInfo {
                    repo: id.clone(),
                    is_main: w.path == path,
                    path: w.path.to_string_lossy().into_owned(),
                    branch: w.branch,
                    head: w.head,
                    name: m.name,
                    pinned: m.pinned,
                    parent: m.parent.map(|p| p.to_string_lossy().into_owned()),
                    // 지운 그룹이나 다른 프로젝트의 그룹이면 그룹 밖으로 본다
                    group: m.group.filter(|g| group_ids.contains(g)),
                    changed_at: w.changed_at,
                });
            }
        }
        Ok(out)
    }

    /// 저장소 옆 폴더 `<저장소>-thm-wt-<브랜치>` 에 새 워크트리를 만든다
    pub fn create_worktree(&self, repo: &str, branch: &str, base: Option<&str>, name: Option<&str>, parent: Option<&str>) -> Result<WorktreeInfo, WorkspaceError> {
        if branch.trim().is_empty() {
            return Err(WorkspaceError::Invalid("브랜치 이름이 비어 있어요".into()));
        }
        let root = self.repo_path(repo)?;
        let folder = format!("{}-thm-wt-{}", root.file_name().unwrap_or_default().to_string_lossy(), branch_slug(branch));
        let path = root.parent().unwrap_or(&root).join(folder);
        if path.exists() {
            return Err(WorkspaceError::Invalid(format!("이미 있는 폴더예요: {}", path.display())));
        }
        // 부모는 만들기 전에 확인한다 (등록한 워크트리여야 한다)
        let parent = parent.filter(|p| !p.is_empty()).map(|p| self.known_worktree(p)).transpose()?;
        if let Some(p) = &parent {
            self.same_repo(&root, p)?;
        }
        self.vcs.create_worktree(&root, &path, branch, base)?;
        info!(event = "worktree_created", repo, branch, path = %path.display(), parent = ?parent);
        let name = name.map(str::trim).filter(|n| !n.is_empty()).map(str::to_string);
        if name.is_some() || parent.is_some() {
            let canonical = dunce::canonicalize(&path).unwrap_or(path.clone());
            self.meta.lock().unwrap().insert(canonical, WorktreeMeta { name, pinned: false, parent, group: None });
            let repos = self.repos.lock().unwrap().clone();
            self.save(&repos)?;
        }
        let path_s = path.to_string_lossy().into_owned();
        self.worktrees(Some(repo))?
            .into_iter()
            .find(|w| w.path == path_s)
            .ok_or_else(|| WorkspaceError::Invalid("만든 워크트리를 목록에서 찾지 못했어요".into()))
    }

    /// 없어진 워크트리의 기록(이름 · 고정 · 부모)을 지운다. 하위 워크트리는 그 부모 밑으로 옮긴다 (없으면 맨 위로).
    /// 밖에서(`git worktree remove`) 지운 워크트리도 데몬이 알아챈 뒤 이것으로 정리한다
    pub fn forget_worktree(&self, path: &Path) -> Result<(), WorkspaceError> {
        {
            let mut meta = self.meta.lock().unwrap();
            if !meta.contains_key(path) && !meta.values().any(|m| m.parent.as_deref() == Some(path)) {
                return Ok(());
            }
            let grand = meta.remove(path).and_then(|m| m.parent);
            for m in meta.values_mut().filter(|m| m.parent.as_deref() == Some(path)) {
                m.parent = grand.clone();
            }
            meta.retain(|_, m| !m.is_empty());
        }
        let repos = self.repos.lock().unwrap().clone();
        self.save(&repos)
    }

    /// 폴더가 없어진 워크트리 기록을 모두 지운다. 지운 수를 돌려준다
    pub fn forget_missing_worktrees(&self) -> usize {
        let gone: Vec<PathBuf> = self.meta.lock().unwrap().keys().filter(|p| !p.exists()).cloned().collect();
        gone.iter().filter(|p| self.forget_worktree(p).is_ok()).count()
    }

    /// 워크트리를 지운다. `force` 는 워크트리에만(바뀐 파일이 있어도), `force_branch` 는 브랜치에만(합치지 않았어도) 쓴다.
    /// 브랜치를 지우지 못해도 워크트리는 지운 채로 두고, 남긴 까닭을 글로 돌려준다 (알릴 것이 없으면 빈 글)
    pub fn remove_worktree(&self, repo: &str, path: &Path, force: bool, delete_branch: bool, force_branch: bool) -> Result<String, WorkspaceError> {
        let root = self.repo_path(repo)?;
        if path == root {
            return Err(WorkspaceError::Invalid("메인 워크트리는 지울 수 없어요".into()));
        }
        let path_s = path.to_string_lossy();
        let branch = self.worktrees(Some(repo))?.into_iter().find(|w| w.path == path_s).and_then(|w| w.branch);
        self.vcs.remove_worktree(&root, path, force)?;
        self.forget_worktree(path)?;
        let mut note = String::new();
        if let (true, Some(b)) = (delete_branch, branch) {
            match self.vcs.delete_branch(&root, &b, force_branch) {
                Ok(()) => {}
                Err(VcsError::NotMerged(_)) => note = format!("합치지 않은 커밋이 있어 브랜치를 남겨 뒀어요: {b}"),
                Err(e) => note = format!("브랜치를 지우지 못해 남겨 뒀어요 ({b}): {e}"),
            }
        }
        info!(event = "worktree_removed", repo, path = %path.display(), delete_branch, force_branch, branch_kept = !note.is_empty());
        Ok(note)
    }

    /// 폴더가 저장소면 등록하고, 아니면 바로 아래 폴더들에서 저장소를 찾아 모두 등록한다
    pub fn add_repos(&self, path: &Path) -> Result<Vec<RepoInfo>, WorkspaceError> {
        match self.add_repo(path) {
            Ok(r) => return Ok(vec![r]),
            // 저장소인데 다른 까닭으로 못 읽었으면(소유자 검사 등) 그 까닭을 알린다
            Err(WorkspaceError::Vcs(VcsError::NotARepo(_))) => {}
            Err(e) => return Err(e),
        }
        let entries = std::fs::read_dir(path).map_err(|e| WorkspaceError::Invalid(format!("폴더를 읽지 못했어요: {} ({e})", path.display())))?;
        let mut dirs: Vec<_> = entries.flatten().map(|e| e.path()).filter(|p| p.join(".git").exists()).collect();
        dirs.sort();
        let mut found: Vec<RepoInfo> = Vec::new();
        let mut first_error = None;
        for d in dirs {
            match self.add_repo(&d) {
                // 워크트리 폴더도 메인 저장소로 풀리므로 같은 저장소가 여러 번 나온다
                Ok(r) if !found.iter().any(|f| f.path == r.path) => found.push(r),
                Ok(_) => {}
                Err(e) => {
                    first_error.get_or_insert(e);
                }
            }
        }
        if found.is_empty() {
            return Err(first_error.unwrap_or_else(|| WorkspaceError::Invalid(format!("git 저장소를 찾지 못했어요: {}", path.display()))));
        }
        Ok(found)
    }

    /// 등록한 저장소의 워크트리인지 확인하고 경로를 돌려준다
    /// 부모로 삼을 워크트리는 같은 저장소 것이어야 한다
    fn same_repo(&self, worktree: &Path, parent: &Path) -> Result<(), WorkspaceError> {
        if self.vcs.main_worktree(worktree)? == self.vcs.main_worktree(parent)? {
            return Ok(());
        }
        Err(WorkspaceError::Invalid(format!("다른 저장소의 워크트리는 부모로 삼을 수 없어요: {}", parent.display())))
    }

    fn known_worktree(&self, path: &str) -> Result<PathBuf, WorkspaceError> {
        let p = dunce::canonicalize(path).map_err(|_| WorkspaceError::Invalid(format!("폴더를 찾지 못했어요: {path}")))?;
        // 방금 확인한 목록에 있으면 git 을 다시 부르지 않는다. 없으면 목록을 새로 받아 본다 (막 만든 워크트리)
        if let Some((at, list)) = &*self.known.lock().unwrap()
            && at.elapsed() < KNOWN_WORKTREE_TTL
            && list.contains(&p)
        {
            return Ok(p);
        }
        let list: Vec<PathBuf> = self.worktrees(None)?.into_iter().map(|w| PathBuf::from(w.path)).collect();
        let found = list.contains(&p);
        *self.known.lock().unwrap() = Some((std::time::Instant::now(), list));
        if found {
            Ok(p)
        } else {
            Err(WorkspaceError::Invalid(format!("등록한 저장소의 워크트리가 아니에요: {path}")))
        }
    }

    pub fn update_worktree(
        &self,
        path: &str,
        name: Option<String>,
        pinned: Option<bool>,
        parent: Option<String>,
        group: Option<String>,
    ) -> Result<(), WorkspaceError> {
        let p = self.known_worktree(path)?;
        // 그룹: 빈 글이면 뺀다. 그 워크트리 프로젝트의 그룹이어야 한다
        let group = match group {
            Some(g) if g.is_empty() => Some(None),
            Some(g) => {
                let main = self.vcs.main_worktree(&p)?;
                if !self.worktree_groups.lock().unwrap().get(&main).is_some_and(|gs| gs.iter().any(|x| x.id == g)) {
                    return Err(WorkspaceError::Invalid(format!("이 프로젝트에 없는 그룹이에요: {g}")));
                }
                Some(Some(g))
            }
            None => None,
        };
        // 부모: 빈 글이면 뗀다. 자기 자신이나 자기 밑의 워크트리는 부모로 삼지 못한다
        let parent = match parent {
            Some(s) if s.is_empty() => Some(None),
            Some(s) => {
                let q = self.known_worktree(&s)?;
                self.same_repo(&p, &q)?;
                let meta = self.meta.lock().unwrap();
                let mut cur = Some(q.clone());
                while let Some(c) = cur {
                    if c == p {
                        return Err(WorkspaceError::Invalid("자기 자신이나 자기 밑의 워크트리를 부모로 삼을 수 없어요".into()));
                    }
                    cur = meta.get(&c).and_then(|m| m.parent.clone());
                }
                Some(Some(q))
            }
            None => None,
        };
        {
            let mut meta = self.meta.lock().unwrap();
            let m = meta.entry(p.clone()).or_default();
            if let Some(n) = name {
                m.name = Some(n.trim().to_string()).filter(|n| !n.is_empty());
            }
            if let Some(pin) = pinned {
                m.pinned = pin;
            }
            if let Some(par) = parent {
                m.parent = par;
            }
            if let Some(g) = group {
                m.group = g;
            }
            if m.is_empty() {
                meta.remove(&p);
            }
        }
        let repos = self.repos.lock().unwrap().clone();
        self.save(&repos)
    }

    pub fn status(&self, worktree: &str) -> Result<GitStatus, WorkspaceError> {
        Ok(self.vcs.status(&self.known_worktree(worktree)?)?)
    }

    pub fn diff(&self, worktree: &str, file: &str, staged: bool) -> Result<String, WorkspaceError> {
        let w = self.known_worktree(worktree)?;
        inside(&w, file)?;
        Ok(self.vcs.diff(&w, file, staged)?)
    }

    pub fn compare(&self, worktree: &str) -> Result<BranchCompare, WorkspaceError> {
        Ok(self.vcs.compare(&self.known_worktree(worktree)?)?)
    }

    pub fn diff_committed(&self, worktree: &str, file: &str) -> Result<String, WorkspaceError> {
        let w = self.known_worktree(worktree)?;
        inside(&w, file)?;
        Ok(self.vcs.diff_committed(&w, file)?)
    }

    pub fn stage(&self, worktree: &str, files: &[String]) -> Result<(), WorkspaceError> {
        let w = self.known_worktree(worktree)?;
        Ok(self.vcs.stage(&w, files)?)
    }

    pub fn unstage(&self, worktree: &str, files: &[String]) -> Result<(), WorkspaceError> {
        let w = self.known_worktree(worktree)?;
        Ok(self.vcs.unstage(&w, files)?)
    }

    pub fn discard(&self, worktree: &str, files: &[String]) -> Result<(), WorkspaceError> {
        let w = self.known_worktree(worktree)?;
        for f in files {
            inside(&w, f)?;
        }
        info!(event = "git_discard", worktree, files = files.len());
        Ok(self.vcs.discard(&w, files)?)
    }

    pub fn commit(&self, worktree: &str, message: &str, all: bool) -> Result<String, WorkspaceError> {
        if message.trim().is_empty() {
            return Err(WorkspaceError::Invalid("커밋 메시지가 비어 있어요".into()));
        }
        let w = self.known_worktree(worktree)?;
        let id = self.vcs.commit(&w, message, all)?;
        info!(event = "git_commit", worktree, commit = %id);
        Ok(id)
    }

    pub fn push(&self, worktree: &str) -> Result<String, WorkspaceError> {
        let w = self.known_worktree(worktree)?;
        info!(event = "git_push", worktree);
        Ok(self.vcs.push(&w)?)
    }

    pub fn branches(&self, repo: &str) -> Result<BranchList, WorkspaceError> {
        Ok(self.vcs.branches(&self.repo_path(repo)?)?)
    }

    /// 워크트리 안 폴더 목록. 폴더 먼저, 숫자를 아는 이름 순서. `.git` 은 뺀다
    pub fn list_dir(&self, worktree: &str, dir: &str) -> Result<Vec<DirEntry>, WorkspaceError> {
        let w = self.known_worktree(worktree)?;
        let target = inside(&w, dir)?;
        let mut entries: Vec<DirEntry> = std::fs::read_dir(&target)?
            .flatten()
            .filter(|e| e.file_name() != ".git")
            .map(|e| DirEntry {
                name: e.file_name().to_string_lossy().into_owned(),
                is_dir: e.file_type().map(|t| t.is_dir()).unwrap_or(false),
                ignored: false,
            })
            .collect();
        // 무시하는 파일은 화면에서 흐리게 보인다. 폴더는 끝에 / 를 붙여 물어야 `target/` 같은 규칙에 맞는다
        let rel = |e: &DirEntry| {
            let p = if dir.is_empty() { e.name.clone() } else { format!("{dir}/{}", e.name) };
            if e.is_dir { format!("{p}/") } else { p }
        };
        let paths: Vec<String> = entries.iter().map(rel).collect();
        if let Ok(ignored) = self.vcs.ignored(&w, &paths) {
            for e in &mut entries {
                e.ignored = ignored.contains(&rel(e));
            }
        }
        entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| natural_cmp(&a.name, &b.name)));
        Ok(entries)
    }

    pub fn search(&self, worktree: &str, query: &str, case_sensitive: bool) -> Result<(Vec<SearchHit>, bool), WorkspaceError> {
        if query.is_empty() {
            return Ok((Vec::new(), false));
        }
        Ok(self.vcs.grep(&self.known_worktree(worktree)?, query, case_sensitive, 500)?)
    }

    pub fn list_files(&self, worktree: &str) -> Result<(Vec<String>, bool), WorkspaceError> {
        Ok(self.vcs.list_files(&self.known_worktree(worktree)?, 50_000)?)
    }

    pub fn line_counts(&self, worktree: &str) -> Result<Vec<LineCount>, WorkspaceError> {
        Ok(self.vcs.line_counts(&self.known_worktree(worktree)?)?)
    }

    /// 파일 칸이 읽고 쓰는 파일. 상대 경로는 워크트리 안만 된다.
    /// 절대 경로는 워크트리 밖 파일도 그대로 연다 (터미널 링크를 앱 안에서 열 때, 예: `~/.claude/plans/x.md`).
    /// 막지 않는 까닭: 이 요청을 보낼 수 있는 쪽(앱 · CLI · 토큰을 가진 원격 기기)은 이미 터미널로 어떤 파일이든 읽고 쓴다
    fn file_path(&self, worktree: &str, file: &str) -> Result<PathBuf, WorkspaceError> {
        let expanded = expand_tilde(file);
        let path = expanded.as_deref().unwrap_or_else(|| Path::new(file));
        if path.is_absolute() {
            return dunce::canonicalize(path).map_err(|_| WorkspaceError::Invalid(format!("파일을 찾지 못했어요: {file}")));
        }
        let w = self.known_worktree(worktree)?;
        // `inside` 는 없는 경로도 돌려준다 (지운 파일의 diff). 파일 칸은 있는 파일만 연다
        let p = inside(&w, file)?;
        if !p.exists() {
            return Err(WorkspaceError::Invalid(format!("파일을 찾지 못했어요: {file}")));
        }
        Ok(p)
    }

    pub fn read_file(&self, worktree: &str, file: &str) -> Result<FileContent, WorkspaceError> {
        use std::io::Read;
        let p = self.file_path(worktree, file)?;
        let size = std::fs::metadata(&p)?.len();
        let mut buf = Vec::new();
        std::fs::File::open(&p)?.take(MAX_READ).read_to_end(&mut buf)?;
        let binary = buf.iter().take(8000).any(|&b| b == 0);
        let text = (!binary).then(|| String::from_utf8_lossy(&buf).into_owned());
        Ok(FileContent { text, binary, truncated: size > MAX_READ, size, modified: modified_ms(&p) })
    }

    /// 파일 바이트 `offset` 부터 `len` 만큼 (`MAX_READ_BYTES` 까지). (바이트, 전체 크기, 바뀐 때)
    pub fn read_file_bytes(&self, worktree: &str, file: &str, offset: u64, len: u64) -> Result<(Vec<u8>, u64, Option<u64>), WorkspaceError> {
        use std::io::{Read, Seek};
        let p = self.file_path(worktree, file)?;
        let mut f = std::fs::File::open(&p)?;
        let size = f.metadata()?.len();
        let mut buf = Vec::new();
        if offset < size {
            f.seek(std::io::SeekFrom::Start(offset))?;
            f.take(len.min(MAX_READ_BYTES)).read_to_end(&mut buf)?;
        }
        Ok((buf, size, modified_ms(&p)))
    }

    /// 글자 파일을 통째로 쓴다. `expect_modified` 가 지금 파일의 바뀐 때와 다르면 쓰지 않는다.
    /// 있는 파일만 고친다 (새 파일을 만들지 않는다). 쓴 뒤의 크기 · 바뀐 때를 돌려준다
    pub fn write_file(&self, worktree: &str, file: &str, text: &str, expect_modified: Option<u64>) -> Result<FileContent, WorkspaceError> {
        let p = self.file_path(worktree, file)?;
        let meta = std::fs::metadata(&p).map_err(|_| WorkspaceError::Invalid(format!("파일을 찾지 못했어요: {file}")))?;
        if !meta.is_file() {
            return Err(WorkspaceError::Invalid(format!("파일이 아니에요: {file}")));
        }
        if text.len() as u64 > MAX_WRITE {
            return Err(WorkspaceError::Invalid(format!("{}MB 넘는 파일은 고쳐 쓸 수 없어요: {file}", MAX_WRITE / 1024 / 1024)));
        }
        if let Some(expect) = expect_modified
            && modified_ms(&p) != Some(expect)
        {
            return Err(WorkspaceError::Conflict(file.to_string()));
        }
        // 같은 폴더의 임시 파일에 쓰고 바꿔 끼운다 (쓰다 실패해도 원래 파일이 남는다). 권한은 원래 것을 따른다
        let tmp = p.with_file_name(format!(".{}.thuminal-tmp", p.file_name().and_then(|n| n.to_str()).unwrap_or("file")));
        let r = std::fs::write(&tmp, text).and_then(|_| std::fs::set_permissions(&tmp, meta.permissions())).and_then(|_| std::fs::rename(&tmp, &p));
        if let Err(e) = r {
            let _ = std::fs::remove_file(&tmp);
            return Err(e.into());
        }
        info!(event = "file_written", worktree, file, bytes = text.len());
        Ok(FileContent { text: None, binary: false, truncated: false, size: text.len() as u64, modified: modified_ms(&p) })
    }

    /// 경로가 든 워크트리 맨 위 폴더 (세션 꼬리표용). git 저장소가 아니면 None
    pub fn worktree_of(&self, path: &Path) -> Option<PathBuf> {
        self.vcs.worktree_root(path).ok()
    }
}

/// 파일이 마지막으로 바뀐 때 (유닉스 밀리초)
fn modified_ms(p: &Path) -> Option<u64> {
    let t = std::fs::metadata(p).ok()?.modified().ok()?;
    Some(t.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as u64)
}

/// `~` · `~/…` · `~\…` 를 홈 폴더 기준 절대 경로로. `~` 로 시작하지 않으면 None
fn expand_tilde(file: &str) -> Option<PathBuf> {
    if file == "~" {
        return thuminal_protocol::paths::user_home();
    }
    let rest = file.strip_prefix("~/").or_else(|| file.strip_prefix("~\\"))?;
    Some(thuminal_protocol::paths::user_home()?.join(rest))
}

/// `rel` 이 `root` 밖으로 나가지 않는지 확인하고 절대 경로를 돌려준다
fn inside(root: &Path, rel: &str) -> Result<PathBuf, WorkspaceError> {
    let outside = || WorkspaceError::Invalid(format!("워크트리 밖 경로예요: {rel}"));
    if Path::new(rel).is_absolute() || rel.split('/').any(|c| c == "..") {
        return Err(outside());
    }
    let joined = root.join(rel);
    match dunce::canonicalize(&joined) {
        // 있는 경로는 실제 위치로 본다 (밖을 가리키는 심볼릭 링크를 막는다)
        Ok(real) if real.starts_with(root) => Ok(real),
        Ok(_) => Err(outside()),
        // 아직 없는 경로 (지운 파일의 diff 등)
        Err(_) => Ok(joined),
    }
}

/// 숫자를 아는 이름 비교 (`9`, `10`, `100` 순서)
fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, _) => return std::cmp::Ordering::Less,
            (_, None) => return std::cmp::Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let mut na = String::new();
                while let Some(c) = a.peek().copied().filter(char::is_ascii_digit) {
                    na.push(c);
                    a.next();
                }
                let mut nb = String::new();
                while let Some(c) = b.peek().copied().filter(char::is_ascii_digit) {
                    nb.push(c);
                    b.next();
                }
                let o = na.trim_start_matches('0').len().cmp(&nb.trim_start_matches('0').len()).then(na.cmp(&nb));
                if o != std::cmp::Ordering::Equal {
                    return o;
                }
            }
            (Some(x), Some(y)) => {
                let o = x.to_lowercase().cmp(y.to_lowercase());
                if o != std::cmp::Ordering::Equal {
                    return o;
                }
                a.next();
                b.next();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_order() {
        let mut v = vec!["file10", "File2", "file1", "a100", "a9"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, ["a9", "a100", "file1", "File2", "file10"]);
    }

    #[test]
    #[cfg(unix)]
    fn rejects_paths_outside_worktree() {
        let d = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(d.path()).unwrap();
        assert!(inside(&root, "../etc/passwd").is_err());
        assert!(inside(&root, "/etc/passwd").is_err());
        assert!(inside(&root, "src/main.rs").is_ok());
        std::os::unix::fs::symlink("/etc", root.join("escape")).unwrap();
        assert!(inside(&root, "escape/passwd").is_err(), "밖을 가리키는 링크를 막아야 한다");
    }

    /// 워크스페이스 시험용 Vcs: 경로를 그대로 메인 워크트리로 본다. 다른 것은 부르지 않는다
    struct PathVcs;

    impl Vcs for PathVcs {
        fn main_worktree(&self, path: &Path) -> Result<PathBuf, VcsError> {
            Ok(path.to_path_buf())
        }
        fn worktree_root(&self, path: &Path) -> Result<PathBuf, VcsError> {
            Ok(path.to_path_buf())
        }
        fn list_worktrees(&self, path: &Path) -> Result<Vec<VcsWorktree>, VcsError> {
            // 이름이 `gone` 인 저장소는 폴더가 없어 git 이 실패한 것으로 친다
            if path.ends_with("gone") {
                return Err(VcsError::NotARepo(path.display().to_string()));
            }
            Ok(vec![VcsWorktree { path: path.to_path_buf(), branch: None, head: String::new(), changed_at: 0 }])
        }
        fn create_worktree(&self, _: &Path, _: &Path, _: &str, _: Option<&str>) -> Result<(), VcsError> {
            unimplemented!()
        }
        fn remove_worktree(&self, _: &Path, _: &Path, _: bool) -> Result<(), VcsError> {
            unimplemented!()
        }
        fn delete_branch(&self, _: &Path, _: &str, _: bool) -> Result<(), VcsError> {
            unimplemented!()
        }
        fn status(&self, _: &Path) -> Result<GitStatus, VcsError> {
            unimplemented!()
        }
        fn diff(&self, _: &Path, _: &str, _: bool) -> Result<String, VcsError> {
            unimplemented!()
        }
        fn compare(&self, _: &Path) -> Result<BranchCompare, VcsError> {
            unimplemented!()
        }
        fn diff_committed(&self, _: &Path, _: &str) -> Result<String, VcsError> {
            unimplemented!()
        }
        fn stage(&self, _: &Path, _: &[String]) -> Result<(), VcsError> {
            unimplemented!()
        }
        fn unstage(&self, _: &Path, _: &[String]) -> Result<(), VcsError> {
            unimplemented!()
        }
        fn discard(&self, _: &Path, _: &[String]) -> Result<(), VcsError> {
            unimplemented!()
        }
        fn commit(&self, _: &Path, _: &str, _: bool) -> Result<String, VcsError> {
            unimplemented!()
        }
        fn push(&self, _: &Path) -> Result<String, VcsError> {
            unimplemented!()
        }
        fn branches(&self, _: &Path) -> Result<BranchList, VcsError> {
            unimplemented!()
        }
        fn ignored(&self, _: &Path, _: &[String]) -> Result<Vec<String>, VcsError> {
            unimplemented!()
        }
        fn grep(&self, _: &Path, _: &str, _: bool, _: usize) -> Result<(Vec<SearchHit>, bool), VcsError> {
            unimplemented!()
        }
        fn list_files(&self, _: &Path, _: usize) -> Result<(Vec<String>, bool), VcsError> {
            unimplemented!()
        }
        fn line_counts(&self, _: &Path) -> Result<Vec<LineCount>, VcsError> {
            unimplemented!()
        }
    }

    fn open(home: &Path) -> Workspace {
        Workspace::open_named(Arc::new(PathVcs), home, "기본".into())
    }

    fn group(id: &str, name: &str, repos: &[&str]) -> RepoGroup {
        RepoGroup { id: id.into(), name: name.into(), repos: repos.iter().map(|r| r.to_string()).collect() }
    }

    /// (id, 이름, 든 저장소 이름들)
    fn shape(ws: &Workspace) -> Vec<(String, String, Vec<String>)> {
        let names: std::collections::HashMap<String, String> = ws.repos().into_iter().map(|r| (r.id, r.name)).collect();
        ws.groups().into_iter().map(|g| (g.id, g.name, g.repos.iter().map(|r| names[r].clone()).collect())).collect()
    }

    fn row(id: &str, name: &str, repos: &[&str]) -> (String, String, Vec<String>) {
        (id.into(), name.into(), repos.iter().map(|r| r.to_string()).collect())
    }

    #[test]
    fn unreadable_repo_does_not_hide_other_worktrees() {
        let d = tempfile::tempdir().unwrap();
        let ok = d.path().join("ok");
        std::fs::create_dir(&ok).unwrap();
        let ws = open(d.path());
        ws.add_repo(&ok).unwrap();
        ws.add_repo(&d.path().join("gone")).unwrap();
        // 모두 읽을 때는 읽히는 것만, 짚어 물으면 오류
        let all = ws.worktrees(None).unwrap();
        assert_eq!(all.iter().map(|w| w.path.as_str()).collect::<Vec<_>>(), [ok.to_str().unwrap()]);
        assert!(ws.worktrees(Some(&repo_id(&d.path().join("gone")))).is_err());
    }

    #[test]
    fn old_file_without_groups_puts_every_repo_in_default() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("workspace.json"), r#"{"repos":[{"path":"/w/a"},{"path":"/w/b"}],"worktrees":{}}"#).unwrap();
        let ws = open(d.path());
        assert_eq!(shape(&ws), [row(DEFAULT_GROUP, "기본", &["a", "b"])]);
    }

    #[test]
    fn default_group_is_named_after_computer() {
        let d = tempfile::tempdir().unwrap();
        // 예전에 남긴 "기본" 도 컴퓨터 이름으로 읽는다
        std::fs::write(d.path().join("workspace.json"), r#"{"repos":[{"path":"/w/a"}],"groups":[{"id":"default","name":"기본","repos":[]}]}"#).unwrap();
        let ws = Workspace::open_named(Arc::new(PathVcs), d.path(), "맥북".into());
        assert_eq!(shape(&ws), [row(DEFAULT_GROUP, "맥북", &["a"])]);
        assert_eq!(ws.computer_name(), "맥북");
        // 바꾼 이름은 남는다
        ws.set_computer_name(" 집 ").unwrap();
        assert_eq!(Workspace::open_named(Arc::new(PathVcs), d.path(), "맥북".into()).computer_name(), "집");
        assert!(ws.set_computer_name(" ").is_err());
    }

    #[test]
    fn set_groups_saves_and_reloads() {
        let d = tempfile::tempdir().unwrap();
        let ws = open(d.path());
        let [a, b, c] = ["/w/a", "/w/b", "/w/c"].map(|p| ws.add_repo(Path::new(p)).unwrap().id);
        // 새 워크스페이스는 id 를 비워 보낸다. 기본을 뒤로 보내도 된다
        let got = ws.set_groups(vec![group("", "  일  ", &[&c, &a]), group(DEFAULT_GROUP, "기본", &[&b])]).unwrap();
        let new_id = got[0].id.clone();
        assert!(!new_id.is_empty() && new_id != DEFAULT_GROUP);
        assert_eq!(shape(&ws), [row(&new_id, "일", &["c", "a"]), row(DEFAULT_GROUP, "기본", &["b"])]);
        // 다시 열어도 같다
        assert_eq!(shape(&open(d.path())), shape(&ws));
        // 새로 등록한 프로젝트는 기본 끝에 든다
        ws.add_repo(Path::new("/w/d")).unwrap();
        assert_eq!(shape(&ws), [row(&new_id, "일", &["c", "a"]), row(DEFAULT_GROUP, "기본", &["b", "d"])]);
    }

    #[test]
    fn deleting_group_moves_its_repos_to_default() {
        let d = tempfile::tempdir().unwrap();
        let ws = open(d.path());
        let [a, b] = ["/w/a", "/w/b"].map(|p| ws.add_repo(Path::new(p)).unwrap().id);
        ws.set_groups(vec![group(DEFAULT_GROUP, "기본", &[&b]), group("x", "일", &[&a])]).unwrap();
        // 지울 워크스페이스를 빼고 보내면 든 프로젝트는 기본 끝으로 간다
        ws.set_groups(vec![group(DEFAULT_GROUP, "기본", &[&b])]).unwrap();
        assert_eq!(shape(&ws), [row(DEFAULT_GROUP, "기본", &["b", "a"])]);
        // 기본을 빼고 보내도 맨 앞에 다시 넣는다
        ws.set_groups(vec![group("y", "놀이", &[&a])]).unwrap();
        assert_eq!(shape(&ws), [row(DEFAULT_GROUP, "기본", &["b"]), row("y", "놀이", &["a"])]);
    }

    #[test]
    fn set_groups_rejects_bad_input_and_drops_unknown_repos() {
        let d = tempfile::tempdir().unwrap();
        let ws = open(d.path());
        let [a, b] = ["/w/a", "/w/b"].map(|p| ws.add_repo(Path::new(p)).unwrap().id);
        assert!(matches!(ws.set_groups(vec![group("x", " ", &[])]), Err(WorkspaceError::Invalid(_))));
        assert!(matches!(ws.set_groups(vec![group("x", "일", &[]), group("x", "놀이", &[])]), Err(WorkspaceError::Invalid(_))));
        // 모르는 저장소는 빼고, 두 곳에 든 저장소는 앞 것만 남긴다
        ws.set_groups(vec![group("x", "일", &["nope", &a, &b]), group("y", "놀이", &[&a])]).unwrap();
        assert_eq!(shape(&ws), [row(DEFAULT_GROUP, "기본", &[]), row("x", "일", &["a", "b"]), row("y", "놀이", &[])]);
    }

    #[test]
    fn removing_repo_drops_it_from_its_group() {
        let d = tempfile::tempdir().unwrap();
        let ws = open(d.path());
        let [a, b] = ["/w/a", "/w/b"].map(|p| ws.add_repo(Path::new(p)).unwrap().id);
        ws.set_groups(vec![group(DEFAULT_GROUP, "기본", &[&a]), group("x", "일", &[&b])]).unwrap();
        ws.remove_repo(&b).unwrap();
        assert_eq!(shape(&open(d.path())), [row(DEFAULT_GROUP, "기본", &["a"]), row("x", "일", &[])]);
        // 다시 등록하면 옛 워크스페이스가 아니라 기본에 든다
        ws.add_repo(Path::new("/w/b")).unwrap();
        assert_eq!(shape(&ws), [row(DEFAULT_GROUP, "기본", &["a", "b"]), row("x", "일", &[])]);
    }

    /// 시험용 저장소 폴더 하나를 등록하고 (워크스페이스, 워크트리 경로) 를 돌려준다
    fn with_worktree() -> (tempfile::TempDir, Workspace, String) {
        let d = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(d.path()).unwrap().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let ws = open(d.path());
        ws.add_repo(&root).unwrap();
        (d, ws, root.to_string_lossy().into_owned())
    }

    #[test]
    fn write_file_checks_modified_time() {
        let (_d, ws, w) = with_worktree();
        std::fs::write(Path::new(&w).join("a.md"), "옛 글\n").unwrap();
        let read = ws.read_file(&w, "a.md").unwrap();
        let at = read.modified.expect("바뀐 때를 준다");

        let saved = ws.write_file(&w, "a.md", "새 글\n", Some(at)).unwrap();
        assert_eq!(std::fs::read_to_string(Path::new(&w).join("a.md")).unwrap(), "새 글\n");
        assert_eq!(saved.size, "새 글\n".len() as u64);
        // 옛 바뀐 때로 다시 쓰면 그사이 바뀐 것이다
        std::thread::sleep(std::time::Duration::from_millis(5));
        std::fs::write(Path::new(&w).join("a.md"), "다른 곳에서 고침\n").unwrap();
        assert!(matches!(ws.write_file(&w, "a.md", "덮어쓰기", saved.modified), Err(WorkspaceError::Conflict(_))));
        assert_eq!(std::fs::read_to_string(Path::new(&w).join("a.md")).unwrap(), "다른 곳에서 고침\n");
        // 바뀐 때를 주지 않으면 그냥 쓴다
        ws.write_file(&w, "a.md", "덮어쓰기", None).unwrap();
        assert_eq!(std::fs::read_to_string(Path::new(&w).join("a.md")).unwrap(), "덮어쓰기");

        assert!(ws.write_file(&w, "none.md", "x", None).is_err(), "없는 파일은 만들지 않는다");
        assert!(ws.write_file(&w, "../out.md", "x", None).is_err(), "워크트리 밖은 쓰지 않는다");
        let leftovers = std::fs::read_dir(&w).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().contains("thuminal-tmp")).count();
        assert_eq!(leftovers, 0);
    }

    #[test]
    fn opens_absolute_files_outside_worktrees() {
        let (d, ws, w) = with_worktree();
        // 워크트리 밖 파일은 절대 경로로만 연다 (터미널 링크를 앱 안에서 열 때). 상대 경로로 밖에 나가는 것은 그대로 막는다
        let plan = dunce::canonicalize(d.path()).unwrap().join("plan.md");
        std::fs::write(&plan, "계획\n").unwrap();
        let abs = plan.to_string_lossy().into_owned();
        assert_eq!(ws.read_file(&w, &abs).unwrap().text.as_deref(), Some("계획\n"));
        assert_eq!(ws.read_file("other", &abs).unwrap().text.as_deref(), Some("계획\n"), "워크트리가 아닌 workspace 에서도 연다");
        ws.write_file("other", &abs, "고친 계획\n", None).unwrap();
        assert_eq!(std::fs::read_to_string(&plan).unwrap(), "고친 계획\n");
        assert!(ws.read_file(&w, "../plan.md").is_err());
        assert!(ws.read_file("other", "plan.md").is_err(), "상대 경로는 워크트리가 있어야 한다");
        let missing = ws.read_file(&w, "Users/x/plan.md").unwrap_err().to_string();
        assert_eq!(missing, "파일을 찾지 못했어요: Users/x/plan.md", "없는 파일은 목록 파일 오류로 답하지 않는다");
        assert!(expand_tilde("~/x").is_some_and(|p| p.ends_with("x")) || thuminal_protocol::paths::user_home().is_none());
        assert!(expand_tilde("docs/a.md").is_none());
    }

    #[test]
    fn reads_bytes_in_pieces() {
        let (_d, ws, w) = with_worktree();
        let data: Vec<u8> = (0..=255u8).cycle().take(10_000).collect();
        std::fs::write(Path::new(&w).join("clip.mp4"), &data).unwrap();
        let (a, size, _) = ws.read_file_bytes(&w, "clip.mp4", 0, 4096).unwrap();
        assert_eq!((a.as_slice(), size), (&data[..4096], 10_000));
        let (b, _, _) = ws.read_file_bytes(&w, "clip.mp4", 9_000, 4096).unwrap();
        assert_eq!(b, &data[9_000..]);
        let (c, _, _) = ws.read_file_bytes(&w, "clip.mp4", 20_000, 10).unwrap();
        assert!(c.is_empty());
        let (big, _, _) = ws.read_file_bytes(&w, "clip.mp4", 0, u64::MAX).unwrap();
        assert_eq!(big.len(), 10_000, "한도보다 작은 파일은 다 준다");
        assert!(ws.read_file_bytes(&w, "../x", 0, 1).is_err());
    }
}
