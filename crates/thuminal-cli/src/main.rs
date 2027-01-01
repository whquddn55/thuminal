//! `thuminal` 명령.
//!
//! 데몬이 없으면 같은 폴더의 `thuminald` 를 떼어 띄운다. 세션 자리에는 `12`, `s12`, 칸 `p7`(그 칸의 세션),
//! `.`(지금 셸이 들어 있는 세션, `THUMINAL_SESSION_ID`)을 쓸 수 있다. 칸·탭 명령에서 `.` 은 이 셸이 든 칸과 탭이다.
//! `--host <컴퓨터>` 를 주면 앱이 등록한 다른 컴퓨터의 데몬에서 같은 명령을 한다 (`remote.rs`).

mod agy;
mod attach;
mod clip;
mod file;
mod guard;
mod layout;
mod profile;
mod remote;
mod tickets;
mod update;
mod workspace;

use std::collections::BTreeMap;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::{Args, Parser, Subcommand};
use thuminal_client::Client;
use thuminal_client::runtime::prepare_daemon;
use thuminal_protocol::paths::Paths;
use thuminal_protocol::{AgentState, CreateSession, Event, ScreenFormat, SessionId, SessionInfo, SessionState};

#[derive(Parser)]
#[command(name = "thuminal", version, about = "thuminal 터미널 관리 명령")]
struct Cli {
    /// 앱에 등록한 다른 컴퓨터(이름이나 id, `thuminal host ls`)의 데몬에서 한다. ssh 대신 쓴다. 없으면 THUMINAL_HOST
    #[arg(long, global = true, value_name = "컴퓨터")]
    host: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// 데몬 상태 보기, 내리기
    #[command(subcommand)]
    Daemon(DaemonCmd),
    /// 터미널 세션 다루기
    #[command(subcommand, alias = "t")]
    Term(TermCmd),
    /// 칸 나누기, 옮기기, 크기, 포커스 (p7 = 칸, `.` = 이 셸이 든 칸)
    Pane(layout::PaneArgs),
    /// 탭 만들기, 고르기, 옮기기 (t3 = 탭)
    Tab(layout::TabArgs),
    /// 탭 배치를 한 줄로 보고 적용하기 (예: 'row(claude, col(zsh, "npm run dev"):40%)')
    Layout(layout::LayoutArgs),
    /// 앱 안 브라우저 탭 (예: thuminal browser open localhost:3000)
    Browser(layout::BrowserArgs),
    /// 저장소 등록
    #[command(subcommand)]
    Repo(workspace::RepoCmd),
    /// 워크트리 만들기, 지우기, 보기
    #[command(subcommand, alias = "worktree")]
    Wt(workspace::WtCmd),
    /// 저장소 티켓 보기, 만들기, 고치기, 옮기기 (예: thuminal ticket ls)
    Ticket(tickets::TicketArgs),
    /// 원격 접속 (폰·다른 컴퓨터 브라우저가 Tailscale 로 붙는다)
    #[command(subcommand)]
    Remote(RemoteCmd),
    /// 원격 제어. `--host <컴퓨터>` 와 쓰면 그 컴퓨터의 화면을 보고 조작하는 창을 연다. 없으면 이 컴퓨터를 누가 보고 있는지 찍는다
    Screen {
        /// on · off: 다른 컴퓨터가 이 컴퓨터를 제어해도 되는지, kick: 지금 보고 있는 상대를 끊는다,
        /// virtual-on · virtual-off: 모니터가 없을 때 가상 화면을 만들지 (Linux),
        /// remove-monitors: 다른 컴퓨터가 이 컴퓨터에 더한 가상 모니터를 모두 지운다 (macOS)
        action: Option<ScreenAction>,
    },
    /// 컴퓨터끼리 함께 쓰는 클립보드 기록 (예: thuminal clip ls, thuminal clip copy 12)
    #[command(subcommand)]
    Clip(clip::ClipCmd),
    /// 컴퓨터 · 폰끼리 파일 보내기 (예: thuminal file send 보고서.pdf --to mac1)
    #[command(subcommand)]
    File(file::FileCmd),
    /// 앱에 등록한 다른 컴퓨터 (`--host` 로 고른다)
    #[command(subcommand)]
    Host(HostCmd),
    /// 앱을 최신 버전으로 업데이트한다. `--host <컴퓨터>` 와 쓰면 그 컴퓨터의 앱이 받아 설치하고 다시 켜진다 (꺼져 있으면 켠다)
    Update,
    /// 명령 한 줄을 실행하고 출력과 종료 코드를 그대로 돌려받는다. `--host` 와 쓰면 ssh 로 명령 하나 돌리기와 같다.
    /// 시간이 넘으면 종료 코드 124
    Run {
        /// 이 폴더에서 (그 컴퓨터 경로. 없으면 홈 폴더, `~/` 로 시작해도 된다)
        #[arg(long)]
        cwd: Option<String>,
        /// 최대 기다림(초)
        #[arg(long, default_value_t = 600)]
        timeout: u64,
        /// 이 명령의 표준 입력을 넘긴다
        #[arg(long)]
        stdin: bool,
        /// {"code":0,"stdout":"…","stderr":"…",…} 로
        #[arg(long)]
        json: bool,
        /// 명령. 낱말 하나면 셸 한 줄 그대로 (`'git status && ls'`), 여럿이면 따옴표로 묶어 잇는다
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// 세션마다 셸 pid · CPU · 메모리와 연 포트, 그리고 LISTEN 중인 포트를 붙인 곳 (세션 · 워크트리 · 밖)
    Ps {
        /// 세션 밑 프로세스도 찍는다
        #[arg(short, long)]
        all: bool,
        #[arg(long)]
        json: bool,
    },
    /// 에이전트 훅이 부르는 명령
    #[command(subcommand)]
    Agent(AgentCmd),
    /// claude 에이전트 팀이 부르는 가짜 tmux (`shell/teams-bin/tmux` 가 넘긴다)
    #[command(hide = true, disable_help_flag = true, disable_version_flag = true)]
    Tmux {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        argv: Vec<String>,
    },
}

#[derive(Subcommand)]
enum AgentCmd {
    /// 훅 알림을 데몬에 전한다. 훅 JSON 을 표준 입력으로 받는다.
    /// thuminal 세션 밖이거나 데몬이 없으면 아무것도 하지 않고 0 으로 끝난다 (에이전트를 막지 않는다)
    Report {
        #[arg(long, default_value = "claude")]
        kind: String,
        /// 훅 이름 (표준 입력 JSON 의 hook_event_name 이 있으면 그것을 쓴다)
        #[arg(long)]
        event: Option<String>,
        /// 에이전트 프로세스 번호 (없으면 훅 환경의 `CLAUDE_PID`). claude 실행기가 `Launch` 를 보낼 때 준다
        #[arg(long)]
        pid: Option<u32>,
    },
    /// claude 상태 줄 명령. claude 가 표준 입력으로 주는 JSON(모델 · 컨텍스트 · 사용량)을 데몬에 알리고,
    /// 사용자가 설정한 원래 상태 줄 명령을 같은 입력으로 돌려 그 출력을 그대로 낸다 (터미널 화면의 상태 줄은 그대로다)
    Statusline,
    /// claude.ai 사용량(`/api/oauth/usage`)을 받아 계정별 캐시에 적는다. 상태 줄이 캐시가 오래됐을 때 뒤에서 띄운다
    #[command(hide = true)]
    UsageFetch,
    /// 프로파일 공급자 사용량(`THUMINAL_USAGE_URL`)을 받아 프로파일별 캐시에 적는다. 상태 줄이 뒤에서 띄운다
    #[command(hide = true)]
    UsageFetchProfile,
    /// claude Bash 훅 (PreToolUse). ssh · scp 처럼 다른 컴퓨터에 붙는 명령을 막고 `thuminal --host` 를 쓰라고 알린다.
    /// 훅 JSON 을 표준 입력으로 받는다
    #[command(hide = true)]
    Guard,
    /// claude SessionStart 훅. 앱에 등록한 다른 컴퓨터가 있으면 `--host` 쓰는 법을 찍는다 (claude 문맥에 들어간다)
    #[command(hide = true)]
    Context,
    /// agy 실행기(`shell/agy-launch`)가 agy 를 띄우기 직전에 부른다. agy 훅 플러그인을 두고 세션에 agy 가 떴다고 알린다
    #[command(hide = true)]
    AgyStart {
        /// agy 에 넘길 인자 (이어 갈 대화를 찾는다)
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// claude 프로파일 보기 · 등록 · 고치기 · 지우기 · 모델 불러오기
    #[command(subcommand)]
    Profile(profile::ProfileCmd),
    /// 세션 에이전트의 대화를 글로 찍는다 (대화 보기와 같은 내용)
    Chat {
        /// 세션 (12, s12, 칸 p7, `.`)
        session: String,
        /// 끝에서 이만큼만 (0 이면 모두)
        #[arg(long, default_value_t = 50)]
        tail: u32,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum ScreenAction {
    On,
    Off,
    Kick,
    VirtualOn,
    VirtualOff,
    RemoveMonitors,
}

#[derive(Subcommand)]
enum RemoteCmd {
    /// 켜져 있는지, 받는 주소, 접속 주소
    Status,
    /// 켠다 (Tailscale 주소와 127.0.0.1 에서 받는다)
    On {
        #[arg(long)]
        port: Option<u16>,
        /// 같은 Wi‑Fi 의 모든 주소에서도 받는다 (내용이 암호화되지 않는다)
        #[arg(long)]
        lan: bool,
    },
    /// 끈다 (붙어 있던 기기는 끊긴다)
    Off,
    /// 폰 · 다른 컴퓨터가 열 접속 주소를 찍는다 (꺼져 있으면 켠다). 같은 Tailscale 계정이면 `#token=` 부터는 없어도 된다
    #[command(alias = "url")]
    Pair {
        /// 예전 판과 맞추려고 받기만 한다
        #[arg(default_value = "기기", hide = true)]
        name: String,
    },
    /// 접속 토큰을 새로 만든다. 예전 주소로 붙은 기기는 모두 끊기고 새 주소로 다시 붙어야 한다
    Rotate,
    /// 예전에 기기마다 만든 토큰을 지운다
    Rm { id: String },
}

#[derive(Subcommand)]
enum HostCmd {
    /// 등록한 컴퓨터마다 연결 상태 · thuminal 버전 · 세션 수
    #[command(alias = "list")]
    Ls {
        #[arg(long)]
        json: bool,
    },
    /// 잠든 컴퓨터를 깨운다. 이 컴퓨터와 켜져 있는 다른 컴퓨터들이 신호를 보낸다 (같은 네트워크에 켜진 컴퓨터가 있어야 닿는다)
    Wake { name: String },
}

#[derive(Subcommand)]
enum DaemonCmd {
    /// 데몬이 떠 있는지, 세션이 몇 개인지
    Status {
        #[arg(long)]
        json: bool,
    },
    /// 모든 세션을 끝내고 데몬을 내린다
    Stop,
    /// 세션을 남긴 채 데몬을 내린다. 다음에 뜬 데몬(앱이 띄운다)이 화면 저장본으로 되살리고 claude 는 `--resume` 으로 잇는다
    Restart,
}

#[derive(Subcommand)]
enum TermCmd {
    /// 새 세션을 띄우고 번호를 찍는다. `--` 뒤에 명령을 주면 셸 대신 그것을 띄운다
    New {
        #[arg(long)]
        cwd: Option<String>,
        /// 이 워크트리(경로나 브랜치)에서 띄운다
        #[arg(long, conflicts_with = "cwd")]
        worktree: Option<String>,
        /// 열x줄 (예: 120x40)
        #[arg(long, default_value = "120x40")]
        size: String,
        /// 꼬리표 key=value (여러 번)
        #[arg(long = "label", value_name = "KEY=VALUE")]
        labels: Vec<String>,
        #[arg(long)]
        json: bool,
        #[arg(last = true)]
        command: Vec<String>,
    },
    /// 세션 목록
    #[command(alias = "list")]
    Ls {
        #[arg(long)]
        json: bool,
    },
    /// 글을 입력한다 (세션: 12, s12, 칸 p7, `.`)
    Send {
        id: String,
        text: String,
        /// 끝에 Enter 를 친다
        #[arg(long)]
        enter: bool,
    },
    /// 화면 글자를 읽는다
    Read {
        id: String,
        /// 스크롤백까지
        #[arg(long)]
        scrollback: bool,
        /// 색과 모양을 담은 제어 코드로
        #[arg(long)]
        vt: bool,
        /// 빈 줄을 뺀 마지막 N 줄만
        #[arg(long, value_name = "N")]
        tail: Option<usize>,
        /// {"session":12,"lines":[…]} 로
        #[arg(long)]
        json: bool,
    },
    /// 조건이 될 때까지 기다린다. 시간이 넘으면 종료 코드 124
    Wait(WaitArgs),
    /// 지금 터미널에서 세션에 붙는다. Ctrl-\ 로 떨어진다
    Attach { id: String },
    /// 세션 프로그램을 끝낸다
    Kill { id: String },
    /// 세션을 목록에서 지운다 (돌고 있으면 끝낸다)
    Rm { id: String },
}

#[derive(Args)]
struct WaitArgs {
    id: String,
    /// 프로그램이 끝날 때까지
    #[arg(long)]
    exit: bool,
    /// 출력이 이만큼(ms) 없을 때까지
    #[arg(long, value_name = "MS")]
    idle: Option<u64>,
    /// 화면에 이 글이 나올 때까지
    #[arg(long = "match", value_name = "TEXT")]
    pattern: Option<String>,
    /// 에이전트(claude)가 이 상태가 될 때까지. idle 은 이미 idle 이면 막 보낸 입력이 훅에 닿을 틈(1.5초)을
    /// 지켜본 뒤 끝낸다 (그 사이 일을 시작하면 턴이 끝날 때까지 기다린다). idle 은 오류로 끝난 턴(failed)도 받고 `failed` 를 찍는다
    #[arg(long, value_name = "STATE", value_parser = ["idle", "working", "attention", "failed"])]
    agent: Option<String>,
    /// 최대 기다림(초)
    #[arg(long, default_value_t = 600)]
    timeout: u64,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    // Windows 에이전트 팀의 가짜 tmux 는 이 실행 파일의 사본(`teams-bin\tmux.exe`)이다. 이름이 tmux 면 `thuminal tmux` 로 동작한다
    let as_tmux = std::env::current_exe().ok().and_then(|p| p.file_stem().map(|s| s.eq_ignore_ascii_case("tmux"))).unwrap_or(false);
    if as_tmux {
        return tmux(std::env::args().skip(1).collect()).await;
    }
    let cli = Cli::parse();
    match run(cli).await {
        Ok(code) => code,
        Err(e) => {
            eprintln!("thuminal: {e}");
            ExitCode::from(1)
        }
    }
}

type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// 데몬에 붙는다. `--host` 면 그 컴퓨터 데몬에 원격 접속으로 붙고, 아니면 이 컴퓨터 데몬(없으면 띄운다)
async fn connect() -> Res<Client> {
    if let Some(host) = remote::host() {
        return remote::connect(host).await;
    }
    let paths = Paths::default_home();
    Ok(Client::connect_or_spawn(&paths, "cli", &prepare_daemon(&paths)).await?)
}

/// 세션 자리의 글: `12`, `s12`, `.`(이 셸), `p7`(그 칸의 세션. 배치를 한 번 읽는다)
async fn session_id(c: &Client, s: &str) -> Res<SessionId> {
    if let Some(n) = s.strip_prefix('p').and_then(|n| n.parse().ok()) {
        return layout::session_of_pane(c, thuminal_protocol::PaneId(n)).await;
    }
    if s == "." {
        remote::local_only("`.`(이 셸)을 쓸 수 없다. 세션 번호나 칸 p7 로 적는다")?;
    }
    let raw = if s == "." { std::env::var("THUMINAL_SESSION_ID").map_err(|_| "`.` 은 thuminal 세션 안에서만 쓸 수 있다")? } else { s.to_string() };
    let num = raw.strip_prefix('s').unwrap_or(&raw);
    Ok(SessionId(num.parse().map_err(|_| format!("세션은 12, s12, 칸 p7, . 으로 쓴다: {s}"))?))
}

/// 빈 줄을 뺀 마지막 `n` 줄
fn tail_lines(text: &str, n: usize) -> Vec<&str> {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(n)..].to_vec()
}

fn print_sessions(sessions: &[SessionInfo]) {
    println!("{:>4}  {:<8}  {:>9}  {:<24}  CWD", "ID", "STATE", "SIZE", "TITLE");
    for s in sessions {
        let state = match &s.state {
            SessionState::Running => "running".to_string(),
            SessionState::Exited { code } => format!("exit {}", code.map_or("?".into(), |c| c.to_string())),
        };
        println!("{:>4}  {:<8}  {:>9}  {:<24}  {}", s.id, state, format!("{}x{}", s.cols, s.rows), s.title, s.cwd);
    }
}

/// transcript 끝에서 읽을 최대 바이트 (Stop 훅에 `last_assistant_message` 가 없는 옛 claude 용)
const TRANSCRIPT_TAIL_BYTES: u64 = 256 * 1024;

/// claude transcript(JSON 줄) 끝에서 마지막 assistant 글을 찾는다. 끝 [`TRANSCRIPT_TAIL_BYTES`] 만 읽는다
fn last_assistant_from_transcript(path: &str) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(TRANSCRIPT_TAIL_BYTES))).ok()?;
    let mut buf = Vec::new();
    f.take(TRANSCRIPT_TAIL_BYTES).read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    text.lines().rev().find_map(|line| {
        let v: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
        if v.get("type")?.as_str()? != "assistant" {
            return None;
        }
        let content = v.get("message")?.get("content")?;
        let joined = match content {
            serde_json::Value::String(s) => s.clone(),
            serde_json::Value::Array(blocks) => blocks
                .iter()
                .filter(|b| b.get("type").and_then(|t| t.as_str()) == Some("text"))
                .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
                .collect::<Vec<_>>()
                .join("\n"),
            _ => return None,
        };
        (!joined.trim().is_empty()).then_some(joined)
    })
}

/// Notification 종류. `notification_type` 이 없는 옛 claude 는 글로 가린다
fn notification_type(payload: &serde_json::Value) -> Option<String> {
    let field = |k: &str| payload.get(k).and_then(|v| v.as_str());
    if let Some(t) = field("notification_type") {
        return Some(t.to_string());
    }
    let msg = field("message")?.to_ascii_lowercase();
    if msg.contains("permission") {
        Some("permission_prompt".into())
    } else if msg.contains("waiting for your input") {
        Some("idle_prompt".into())
    } else {
        None
    }
}

/// Stop 의 `background_tasks` (2.1.358 에서 확인: `id` · `type` · `status` · `description` · `command`). 없는 옛 claude 면 None 이다.
/// 팀원은 자기 터미널이 따로 있어 세지 않는다. 모르는 종류는 셸로 본다 (턴이 끝난 것을 일하는 중으로 붙들지 않게)
fn background_tasks(payload: &serde_json::Value) -> Option<Vec<thuminal_protocol::BackgroundTask>> {
    use thuminal_protocol::{BackgroundKind, BackgroundTask, clip_text};
    const LABEL_MAX: usize = 120;
    const MAX: usize = 50;
    let list = payload.get("background_tasks")?.as_array()?;
    let tasks = list.iter().filter_map(|t| {
        let field = |k: &str| t.get(k).and_then(|v| v.as_str()).filter(|s| !s.is_empty());
        let kind = field("type").unwrap_or("");
        if kind.contains("teammate") || field("status").is_some_and(|s| !matches!(s, "running" | "pending")) {
            return None;
        }
        Some(BackgroundTask {
            id: field("id")?.to_string(),
            kind: if kind.contains("agent") || kind.contains("workflow") { BackgroundKind::Agent } else { BackgroundKind::Shell },
            label: field("description").or_else(|| field("command")).and_then(|s| clip_text(s, LABEL_MAX)),
        })
    });
    Some(tasks.take(MAX).collect())
}

/// 이 훅을 부른 claude 의 프로세스 번호 (claude 가 훅 환경에 넣는다)
fn claude_pid() -> Option<u32> {
    std::env::var("CLAUDE_PID").ok()?.parse().ok()
}

/// 훅 JSON 을 데몬 요청으로. 긴 글은 여기서 먼저 자른다
fn agent_request(session: SessionId, kind: String, profile: Option<String>, event: Option<String>, payload: &serde_json::Value) -> Option<thuminal_protocol::Request> {
    use thuminal_protocol::{AGENT_TEXT_MAX, clip_text};
    let field = |k: &str| payload.get(k).and_then(|v| v.as_str()).map(str::to_string);
    let clipped = |k: &str| payload.get(k).and_then(|v| v.as_str()).and_then(|v| clip_text(v, AGENT_TEXT_MAX));
    let event = field("hook_event_name").or(event)?;
    let transcript = field("transcript_path");
    let last_assistant_message = match event.as_str() {
        "Stop" | "StopFailure" => clipped("last_assistant_message")
            .or_else(|| transcript.as_deref().and_then(last_assistant_from_transcript).and_then(|m| clip_text(&m, AGENT_TEXT_MAX))),
        _ => None,
    };
    Some(thuminal_protocol::Request::ReportAgent {
        session,
        kind,
        profile,
        agent_session_id: field("session_id"),
        transcript,
        prompt: (event == "UserPromptSubmit").then(|| clipped("prompt")).flatten(),
        last_assistant_message,
        tool_name: field("tool_name"),
        notification_type: (event == "Notification").then(|| notification_type(payload)).flatten(),
        source: field("source"),
        model: field("model"),
        cwd: field("cwd"),
        agent_id: field("agent_id"),
        pid: claude_pid(),
        background: (event == "Stop").then(|| background_tasks(payload)).flatten(),
        event,
    })
}

/// 훅 알림. 어떤 경우에도 에이전트를 막지 않게 1초 안에 끝내고 오류를 내지 않는다
/// 대화 조각을 한 줄씩 찍는다: `> 사용자`, 답은 그대로, `* 도구 요약`, `  ! 실패한 결과 첫 줄`
async fn agent_chat(c: &Client, session: &str, tail: u32, json: bool) -> Result<(), Box<dyn std::error::Error>> {
    use thuminal_protocol::{ChatItem, Request, Response};
    let id = session_id(c, session).await?;
    let Response::AgentChat { chat } = c.request(Request::AgentChat { session: id, transcript: None, offset: 0, tail, stamp: None, subagent: None }).await? else {
        return Err("데몬이 다른 답을 보냈어요".into());
    };
    if json {
        println!("{}", serde_json::to_string_pretty(&chat)?);
        return Ok(());
    }
    if chat.more {
        println!("… (앞 대화는 --tail 0 으로 모두 볼 수 있다)");
    }
    let first = |s: &str| s.lines().next().unwrap_or("").to_string();
    for item in chat.items {
        match item {
            ChatItem::User { text, images, .. } => println!("> {text}{}", if images.is_empty() { String::new() } else { format!(" [그림 {}]", images.len()) }),
            ChatItem::Assistant { text, .. } => println!("{text}"),
            ChatItem::Thinking { .. } => {}
            ChatItem::ToolUse { name, input, .. } => {
                let arg = ["command", "file_path", "pattern", "description", "url", "query", "skill"].iter().find_map(|k| input.get(k).and_then(|v| v.as_str())).unwrap_or("");
                println!("* {name} {}", first(arg));
            }
            ChatItem::ToolResult { text, is_error: true, .. } => println!("  ! {}", first(&text)),
            ChatItem::ToolResult { .. } => {}
            ChatItem::Notice { kind, text, .. } => println!("[{kind}] {}", first(&text)),
        }
    }
    Ok(())
}

async fn agent_report(kind: String, event: Option<String>, pid: Option<u32>) -> ExitCode {
    // agy 훅은 thuminal 실행기가 띄운 agy 에서만 알린다 (그 세션 번호를 실행기가 `THUMINAL_AGY_SESSION` 으로 넣는다, `agy.rs`)
    let var = if kind == agy::KIND { "THUMINAL_AGY_SESSION" } else { "THUMINAL_SESSION_ID" };
    let Ok(sid) = std::env::var(var) else { return ExitCode::SUCCESS };
    let Ok(session) = sid.parse::<u64>() else { return ExitCode::SUCCESS };
    let mut input = String::new();
    if !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut input);
    }
    let payload: serde_json::Value = serde_json::from_str(&input).unwrap_or_default();
    let profile = std::env::var("THUMINAL_AGENT_PROFILE").ok().filter(|p| !p.is_empty());
    let request = if kind == agy::KIND { agy::request(SessionId(session), event, &payload) } else { agent_request(SessionId(session), kind, profile, event, &payload) };
    if let Some(mut request) = request {
        if let thuminal_protocol::Request::ReportAgent { pid: p, .. } = &mut request {
            *p = pid.or(*p);
        }
        send_hook_request(request).await;
    }
    ExitCode::SUCCESS
}

/// 훅 알림 하나를 이 셸의 데몬에 보낸다. 에이전트를 막지 않게 1초 안에 끝내고 오류는 버린다
async fn send_hook_request(request: thuminal_protocol::Request) {
    let _ = tokio::time::timeout(Duration::from_secs(1), async {
        if let Ok(c) = Client::connect(&Paths::default_home(), "agent-hook").await {
            let _ = c.request(request).await;
        }
    })
    .await;
}

/// agy 실행기가 agy 를 띄우기 직전 (`agy.rs` `start`). 실패해도 agy 는 띄워야 하므로 늘 0 으로 끝난다
async fn agy_start(args: Vec<String>) -> ExitCode {
    let Some(session) = std::env::var("THUMINAL_AGY_SESSION").ok().and_then(|s| s.parse::<u64>().ok()) else { return ExitCode::SUCCESS };
    if let Some(request) = agy::start(SessionId(session), &args) {
        send_hook_request(request).await;
    }
    ExitCode::SUCCESS
}

/// claude 설정 폴더 (`CLAUDE_CONFIG_DIR`, 없으면 `~/.claude`)
fn claude_config_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("CLAUDE_CONFIG_DIR").map(std::path::PathBuf::from).or_else(|| thuminal_protocol::paths::user_home().map(|h| h.join(".claude")))
}

fn read_json(path: &std::path::Path) -> serde_json::Value {
    std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// 프로파일 env 로 넣은 컨텍스트 창 크기 (`CLAUDE_CODE_MAX_CONTEXT_TOKENS`).
/// 공급자 호환 서버는 상태 줄 JSON 에 context_window_size 를 주지 않을 때가 있어 이것으로 대신한다
fn context_size_from_env() -> Option<u64> {
    std::env::var("CLAUDE_CODE_MAX_CONTEXT_TOKENS").ok()?.trim().parse::<u64>().ok().filter(|&n| n > 0)
}

/// claude 가 상태 줄 명령에 주는 JSON 에서 데몬에 알릴 값을 뽑는다
fn usage_from_statusline(v: &serde_json::Value, account: Option<String>) -> thuminal_protocol::AgentUsage {
    usage_from_statusline_with_size(v, account, context_size_from_env())
}

fn usage_from_statusline_with_size(v: &serde_json::Value, account: Option<String>, env_size: Option<u64>) -> thuminal_protocol::AgentUsage {
    let text = |p: &str| v.pointer(p).and_then(|x| x.as_str()).filter(|s| !s.is_empty()).map(str::to_string);
    let int = |p: &str| v.pointer(p).and_then(|x| x.as_u64().or_else(|| x.as_f64().map(|f| f.max(0.0) as u64)));
    let pct = |p: &str| v.pointer(p).and_then(|x| x.as_f64()).map(|f| f.clamp(0.0, 100.0).round() as u32);
    let cents = |p: &str| v.pointer(p).and_then(|x| x.as_f64()).map(|f| (f.max(0.0) * 100.0).round() as u64);
    let current = ["input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens"]
        .iter()
        .filter_map(|k| int(&format!("/context_window/current_usage/{k}")))
        .sum::<u64>();
    let explicit_size = int("/context_window/context_window_size").filter(|&n| n > 0);
    let context_size = explicit_size.or(env_size);
    // used_percentage 는 auto-compact 창 기준이다 (앱도 그 기준으로 보여 준다)
    let raw_pct = pct("/context_window/used_percentage");
    // 마지막 요청이 쓴 양. current_usage 가 잠깐 null 이면(새 요청을 보내는 동안) 옛 값을 지우지 않게 비운다
    let used = (current > 0)
        .then_some(current)
        .or_else(|| int("/context_window/total_input_tokens").filter(|&n| n > 0));
    let has_current = v.pointer("/context_window/current_usage").is_some();
    let context_tokens = used.or_else(|| {
        // current_usage 없이 비율만 오는 공급자 호환 서버의 상태 줄 JSON. 전체 창 크기가 오면 비율이
        // auto-compact 창 기준일 수 있어 창 크기로 되돌려 세지 않는다 (과하게 부풀려진다)
        if has_current || explicit_size.is_some() {
            return None;
        }
        let p = raw_pct?;
        let s = context_size?;
        (p > 0).then(|| ((s as f64) * (p as f64) / 100.0).round() as u64).filter(|&n| n > 0)
    });
    // 비율 0 은 새 요청을 보내는 동안 current_usage 가 빈 잠깐일 때 온다. 실제 쓴 양이 없으면 비운다
    let context_pct = raw_pct.filter(|p| *p > 0 || context_tokens.is_some());
    thuminal_protocol::AgentUsage {
        model_id: text("/model/id"),
        model_name: text("/model/display_name"),
        effort: text("/effort/level"),
        context_tokens,
        context_size,
        context_pct,
        five_hour_pct: pct("/rate_limits/five_hour/used_percentage"),
        five_hour_resets: int("/rate_limits/five_hour/resets_at"),
        seven_day_pct: pct("/rate_limits/seven_day/used_percentage"),
        seven_day_resets: int("/rate_limits/seven_day/resets_at"),
        spend_pct: v.pointer("/rate_limits/spend_limit/used_percentage").and_then(|x| x.as_f64()).map(|f| f.max(0.0).round() as u32),
        spend_resets: int("/rate_limits/spend_limit/resets_at"),
        spend_used_cents: cents("/rate_limits/spend_limit/used_usd"),
        spend_limit_cents: cents("/rate_limits/spend_limit/limit_usd"),
        spend_period: text("/rate_limits/spend_limit/period"),
        account,
    }
}

/// 사용량 캐시를 다시 받는 간격 (초)
const USAGE_TTL: u64 = 300;

/// 계정별 사용량 캐시 파일 (`<데이터 폴더>/usage-cache/<이메일>.json`)
fn usage_cache_path(account: &str) -> std::path::PathBuf {
    let name: String = account.chars().map(|c| if c.is_ascii_alphanumeric() || "@.-_".contains(c) { c } else { '_' }).collect();
    Paths::default_home().home.join("usage-cache").join(format!("{name}.json"))
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// 캐시의 금액 한도를 상태 줄 값에 넣는다. 캐시가 없거나 오래됐으면 뒤에서 새로 받게 한다 (이번 상태 줄은 기다리지 않는다)
fn fill_spend_from_cache(usage: &mut thuminal_protocol::AgentUsage, account: &str) {
    let path = usage_cache_path(account);
    let cache = read_json(&path);
    let fetched = cache.get("fetched").and_then(|v| v.as_u64()).unwrap_or(0);
    // 받는 중에 상태 줄이 또 와도 다시 띄우지 않게 시도한 때를 따로 둔다
    let tried = cache.get("tried").and_then(|v| v.as_u64()).unwrap_or(0);
    let now = now_secs();
    if now.saturating_sub(fetched.max(tried)) >= USAGE_TTL {
        let mut c = cache.clone();
        if !c.is_object() {
            c = serde_json::json!({});
        }
        c["tried"] = now.into();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(&path, c.to_string());
        if let Ok(exe) = std::env::current_exe() {
            let _ = std::process::Command::new(exe)
                .args(["agent", "usage-fetch"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn();
        }
    }
    spend_from_usage_api(&cache, usage);
}

/// 프로파일 공급자 사용량 캐시를 다시 받는 간격 (초)
const PROFILE_USAGE_TTL: u64 = 60;

/// 프로파일별 사용량 캐시 파일 (`<데이터 폴더>/usage-cache/profile-<이름>.json`)
fn profile_usage_cache_path(profile: &str) -> std::path::PathBuf {
    let name: String = profile.chars().map(|c| if c.is_ascii_alphanumeric() || ".-_".contains(c) { c } else { '_' }).collect();
    Paths::default_home().home.join("usage-cache").join(format!("profile-{name}.json"))
}

/// `2026-11-21T15:00:00.000Z` 꼴 (UTC) 을 유닉스 초로
fn parse_iso_secs(s: &str) -> Option<u64> {
    let s = s.trim();
    let s = s.strip_suffix('Z').or_else(|| s.strip_suffix("+00:00"))?;
    let (date, time) = s.split_once('T')?;
    let mut d = date.split('-').map(|x| x.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let (hms, _) = time.split_once('.').unwrap_or((time, ""));
    let mut t = hms.split(':').map(|x| x.parse::<i64>().ok());
    let (hh, mm, ss) = (t.next()??, t.next()??, t.next()??);
    // 그레고리력 날짜 → 1970-01-01 부터 날 수 (Howard Hinnant 의 days_from_civil)
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(((days * 24 + hh) * 60 + mm) * 60 + ss).ok()
}

/// 프로파일 공급자 사용량 응답(또는 캐시)의 `rolling`(5시간) · `weekly`(7일) · `monthly`(월) 를 상태 줄 값에 넣는다
fn apply_profile_usage(v: &serde_json::Value, usage: &mut thuminal_protocol::AgentUsage) {
    let v = v.get("usage").unwrap_or(v);
    let pct = |m: &serde_json::Value| m.get("percent").and_then(|x| x.as_f64()).map(|f| f.clamp(0.0, 100.0).round() as u32);
    let resets = |m: &serde_json::Value| m.get("resetsAt").and_then(|x| x.as_str()).and_then(parse_iso_secs);
    if let Some(m) = v.get("rolling") {
        if let Some(p) = pct(m) {
            usage.five_hour_pct = Some(p);
        }
        if let Some(r) = resets(m) {
            usage.five_hour_resets = Some(r);
        }
    }
    if let Some(m) = v.get("weekly") {
        if let Some(p) = pct(m) {
            usage.seven_day_pct = Some(p);
        }
        if let Some(r) = resets(m) {
            usage.seven_day_resets = Some(r);
        }
    }
    if let Some(m) = v.get("monthly") {
        if let Some(p) = pct(m) {
            usage.spend_pct = Some(p);
        }
        if let Some(r) = resets(m) {
            usage.spend_resets = Some(r);
        }
        usage.spend_period = Some("monthly".into());
    }
}

/// 프로파일 공급자 사용량 캐시를 상태 줄 값에 넣는다. 캐시가 없거나 오래됐으면 뒤에서 새로 받게 한다
fn fill_profile_usage_from_cache(usage: &mut thuminal_protocol::AgentUsage, profile: &str, url: &str) {
    let path = profile_usage_cache_path(profile);
    let cache = read_json(&path);
    let same_url = cache.get("url").and_then(|v| v.as_str()) == Some(url);
    if same_url && let Some(u) = cache.get("usage") {
        apply_profile_usage(u, usage);
    }
    let fetched = if same_url { cache.get("fetched").and_then(|v| v.as_u64()).unwrap_or(0) } else { 0 };
    let tried = if same_url { cache.get("tried").and_then(|v| v.as_u64()).unwrap_or(0) } else { 0 };
    let now = now_secs();
    if now.saturating_sub(fetched) < PROFILE_USAGE_TTL || now.saturating_sub(tried) < PROFILE_USAGE_TTL {
        return;
    }
    let mut c = cache.clone();
    if !c.is_object() {
        c = serde_json::json!({});
    }
    if !same_url {
        if let Some(obj) = c.as_object_mut() {
            obj.remove("usage");
        }
        c["fetched"] = 0.into();
    }
    c["tried"] = now.into();
    c["url"] = url.into();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, c.to_string()).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe)
            .args(["agent", "usage-fetch-profile"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }
}

/// 프로파일 공급자 사용량을 불러 캐시에 적는다. 토큰이 명령줄에 드러나지 않게 curl 설정을 표준 입력으로 넘긴다
fn profile_usage_fetch() {
    let Some(url) = std::env::var("THUMINAL_USAGE_URL").ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) else { return };
    let Some(profile) = std::env::var("THUMINAL_AGENT_PROFILE").ok().filter(|s| !s.trim().is_empty()) else { return };
    let Some(token) = std::env::var("ANTHROPIC_AUTH_TOKEN").ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) else { return };
    let clean = |s: &str| s.replace(['\\', '"', '\n', '\r'], "");
    let config = format!("url = \"{}\"\nheader = \"Authorization: Bearer {}\"\nsilent\nfail\nmax-time = 10\n", clean(&url), clean(&token));
    let Ok(mut child) = std::process::Command::new("curl").args(["--config", "-"]).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).spawn() else { return };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = std::io::Write::write_all(&mut stdin, config.as_bytes());
    }
    let Ok(out) = child.wait_with_output() else { return };
    if !out.status.success() {
        return;
    }
    let Ok(body) = serde_json::from_slice::<serde_json::Value>(&out.stdout) else { return };
    let Some(usage) = body.get("usage").filter(|v| v.is_object()) else { return };
    let path = profile_usage_cache_path(&profile);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let keep = serde_json::json!({ "fetched": now_secs(), "url": url, "usage": usage });
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, keep.to_string()).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// 사용량 API 응답(또는 그것을 담은 캐시)에서 금액 한도를 뽑는다. `spend` 가 먼저, 없으면 `extra_usage`
fn spend_from_usage_api(v: &serde_json::Value, usage: &mut thuminal_protocol::AgentUsage) {
    let v = v.get("usage").unwrap_or(v);
    // 금액은 최소 단위 정수(amount_minor)와 자릿수(exponent)로 온다. 센트로 맞춘다
    let cents = |m: &serde_json::Value| -> Option<u64> {
        if m.get("currency").and_then(|c| c.as_str()).is_some_and(|c| c != "USD") {
            return None;
        }
        let minor = m.get("amount_minor")?.as_f64()?;
        let exp = m.get("exponent").and_then(|e| e.as_i64()).unwrap_or(2) as i32;
        Some((minor * 10f64.powi(2 - exp)).max(0.0).round() as u64)
    };
    let spend = v.get("spend").filter(|s| s.get("enabled").and_then(|e| e.as_bool()) != Some(false));
    let (used, limit) = match spend {
        Some(s) => (s.get("used").and_then(cents), s.get("limit").and_then(cents)),
        None => {
            let e = v.get("extra_usage").filter(|e| e.get("is_enabled").and_then(|x| x.as_bool()) == Some(true) && e.get("currency").and_then(|c| c.as_str()).is_none_or(|c| c == "USD"));
            let n = |k: &str| e.and_then(|e| e.get(k)).and_then(|x| x.as_f64()).map(|f| f.max(0.0).round() as u64);
            (n("used_credits"), n("monthly_limit"))
        }
    };
    let (Some(used), Some(limit)) = (used, limit) else { return };
    usage.spend_used_cents = Some(used);
    usage.spend_limit_cents = Some(limit);
    usage.spend_pct = (limit > 0).then(|| ((used as f64 / limit as f64) * 100.0).round() as u32);
    usage.spend_period = Some("monthly".into());
}

/// claude 로그인 토큰. 설정 폴더의 `.credentials.json`(Linux · Windows), 없으면 macOS 키체인
fn claude_access_token() -> Option<String> {
    let pick = |v: &serde_json::Value| v.pointer("/claudeAiOauth/accessToken").and_then(|t| t.as_str()).filter(|t| !t.is_empty()).map(str::to_string);
    if let Some(t) = claude_config_dir().and_then(|d| pick(&read_json(&d.join(".credentials.json")))) {
        return Some(t);
    }
    if !cfg!(target_os = "macos") {
        return None;
    }
    // 설정 폴더를 바꾼 claude 는 키체인 항목 이름 뒤에 폴더 경로 sha256 앞 8글자를 붙인다
    let mut services = vec!["Claude Code-credentials".to_string()];
    if let Some(dir) = std::env::var_os("CLAUDE_CONFIG_DIR") {
        let out = std::process::Command::new("shasum").args(["-a", "256"]).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().ok().and_then(|mut c| {
            std::io::Write::write_all(c.stdin.as_mut()?, dir.to_string_lossy().as_bytes()).ok()?;
            drop(c.stdin.take());
            c.wait_with_output().ok()
        });
        if let Some(hash) = out.and_then(|o| String::from_utf8(o.stdout).ok()).and_then(|s| s.get(..8).map(str::to_string)) {
            services.insert(0, format!("Claude Code-credentials-{hash}"));
        }
    }
    services.iter().find_map(|s| {
        let out = std::process::Command::new("security").args(["find-generic-password", "-s", s, "-w"]).stderr(std::process::Stdio::null()).output().ok()?;
        pick(&serde_json::from_slice(&out.stdout).ok()?)
    })
}

/// 사용량 API 를 불러 캐시에 적는다. 토큰이 명령줄에 드러나지 않게 curl 설정을 표준 입력으로 넘긴다
fn usage_fetch() {
    let Some(account) = read_json(&claude_config_dir().map(|d| d.join(".claude.json")).filter(|p| p.exists()).or_else(|| thuminal_protocol::paths::user_home().map(|h| h.join(".claude.json"))).unwrap_or_default())
        .pointer("/oauthAccount/emailAddress")
        .and_then(|e| e.as_str())
        .map(str::to_string)
    else {
        return;
    };
    let Some(token) = claude_access_token() else { return };
    let config = format!("url = \"https://api.anthropic.com/api/oauth/usage\"\nheader = \"Authorization: Bearer {token}\"\nheader = \"anthropic-beta: oauth-2025-04-20\"\nsilent\nfail\nmax-time = 10\n");
    let Ok(mut child) = std::process::Command::new("curl").args(["--config", "-"]).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).spawn() else { return };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = std::io::Write::write_all(&mut stdin, config.as_bytes());
    }
    let Ok(out) = child.wait_with_output() else { return };
    let Ok(body) = serde_json::from_slice::<serde_json::Value>(&out.stdout) else { return };
    if !out.status.success() || !body.is_object() {
        return;
    }
    let path = usage_cache_path(&account);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let keep = serde_json::json!({ "fetched": now_secs(), "usage": { "spend": body.get("spend"), "extra_usage": body.get("extra_usage") } });
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, keep.to_string()).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// 사용자가 정한 원래 상태 줄 명령 (`settings.json` 의 `statusLine.command`). thuminal 실행기는 `--settings` 로 이 명령을
/// 가리지만 사용자 설정 파일에는 원래 것이 그대로 있다
fn user_statusline_command() -> Option<String> {
    // 프로파일 실행기가 넣은 상태줄 명령이 먼저다. 없으면 사용자 settings.json 의 원래 명령
    let env = std::env::var("THUMINAL_STATUSLINE_COMMAND").ok();
    let cmd = match env.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
        Some(cmd) => cmd.to_string(),
        None => read_json(&claude_config_dir()?.join("settings.json")).pointer("/statusLine/command")?.as_str()?.to_string(),
    };
    (!cmd.trim().is_empty() && !cmd.contains("agent statusline")).then_some(cmd)
}

/// claude 상태 줄 명령. claude 를 느리게 하지 않게 데몬 알림은 0.3초 안에 끝내고, 어떤 경우에도 오류를 내지 않는다
async fn agent_statusline() -> ExitCode {
    let mut input = String::new();
    if !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut input);
    }
    if let Some(session) = std::env::var("THUMINAL_SESSION_ID").ok().and_then(|s| s.parse::<u64>().ok()) {
        let payload: serde_json::Value = serde_json::from_str(&input).unwrap_or_default();
        let profile = std::env::var("THUMINAL_AGENT_PROFILE").ok().filter(|p| !p.trim().is_empty());
        let usage_url = std::env::var("THUMINAL_USAGE_URL").ok().map(|u| u.trim().to_string()).filter(|u| !u.is_empty());
        // 계정은 claude 가 주지 않는다. 로그인 정보 파일에서 읽는다 (공급자 사용량을 쓰는 프로파일은 다른 계정이라 표시하지 않는다)
        let account = if usage_url.is_some() {
            None
        } else {
            thuminal_protocol::paths::user_home()
                .map(|h| std::env::var_os("CLAUDE_CONFIG_DIR").map(|d| std::path::PathBuf::from(d).join(".claude.json")).unwrap_or_else(|| h.join(".claude.json")))
                .and_then(|p| read_json(&p).pointer("/oauthAccount/emailAddress").and_then(|e| e.as_str()).map(str::to_string))
        };
        let mut usage = usage_from_statusline(&payload, account);
        if let Some(url) = usage_url.as_deref() {
            fill_profile_usage_from_cache(&mut usage, profile.as_deref().unwrap_or("profile"), url);
        } else if usage.five_hour_pct.is_none()
            && usage.seven_day_pct.is_none()
            && usage.spend_pct.is_none()
            && let Some(account) = usage.account.clone()
        {
            // Enterprise 처럼 금액 한도로 쓰는 계정은 claude 가 상태 줄에 한도를 주지 않는다. 사용량 API 캐시에서 채운다
            fill_spend_from_cache(&mut usage, &account);
        }
        let request = thuminal_protocol::Request::ReportAgentUsage { session: SessionId(session), usage };
        let _ = tokio::time::timeout(Duration::from_millis(300), async {
            if let Ok(c) = Client::connect(&Paths::default_home(), "agent-statusline").await {
                let _ = c.request(request).await;
            }
        })
        .await;
    }
    // 사용자의 원래 상태 줄을 같은 입력으로 돌린다 (출력은 이 프로세스의 표준 출력으로 그대로 나간다)
    if let Some(cmd) = user_statusline_command() {
        let mut c = if cfg!(windows) { std::process::Command::new("cmd") } else { std::process::Command::new("sh") };
        c.args([if cfg!(windows) { "/C" } else { "-c" }, cmd.as_str()]).stdin(std::process::Stdio::piped());
        if let Ok(mut child) = c.spawn() {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = std::io::Write::write_all(&mut stdin, input.as_bytes());
            }
            let _ = child.wait();
        }
    }
    ExitCode::SUCCESS
}

/// 바이트를 사람이 읽는 크기로 (1024 단위)
fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 4] = ["K", "M", "G", "T"];
    let mut v = n as f64 / 1024.0;
    let mut unit = 0;
    while v >= 1024.0 && unit < UNITS.len() - 1 {
        v /= 1024.0;
        unit += 1;
    }
    if v >= 100.0 { format!("{v:.0}{}", UNITS[unit]) } else { format!("{v:.1}{}", UNITS[unit]) }
}

async fn ps(c: &Client, all: bool, json: bool) -> Res<()> {
    use thuminal_protocol::{PortVia, Request, Response};
    let Response::Processes { report } = c.request(Request::ListProcesses).await? else { return Err("뜻밖의 응답".into()) };
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    let sessions = c.list().await?;
    let info = |id: SessionId| sessions.iter().find(|s| s.id == id);
    println!("{:<7}  {:>7}  {:>6}  {:>7}  {:<16}  TITLE", "SESSION", "PID", "CPU", "MEM", "PORTS");
    for s in &report.sessions {
        let ports: Vec<String> = s.processes.iter().flat_map(|p| p.ports.iter().map(|n| format!(":{n}"))).collect();
        let title = info(s.session).map(|i| i.title.as_str()).unwrap_or("");
        println!("{:<7}  {:>7}  {:>5.1}%  {:>7}  {:<16}  {title}", format!("s{}", s.session), s.pid, s.cpu, human_bytes(s.rss), ports.join(" "));
        if all {
            for p in &s.processes {
                let ports: Vec<String> = p.ports.iter().map(|n| format!(":{n}")).collect();
                let indent = "  ".repeat(p.depth as usize);
                println!("{:<7}  {:>7}  {:>5.1}%  {:>7}  {:<16}  {indent}{}", "", p.pid, p.cpu, human_bytes(p.rss), ports.join(" "), p.command);
            }
        }
    }
    let d = &report.daemon;
    println!("{:<7}  {:>7}  {:>5.1}%  {:>7}  {:<16}  thuminald", "-", d.pid, d.cpu, human_bytes(d.rss), "");
    if let Some(e) = &report.ports_error {
        println!("\n포트: {e}");
        return Ok(());
    }
    println!("\n{:<7}  {:>7}  {:<16}  {:<7}  {:<6}  WORKTREE", "PORT", "PID", "PROCESS", "SESSION", "VIA");
    for p in &report.ports {
        let via = match p.via {
            PortVia::Tree => "트리",
            PortVia::Cwd => "폴더",
            PortVia::Command => "명령줄",
            PortVia::External => "밖",
        };
        let session = p.session.map(|s| format!("s{s}")).unwrap_or_else(|| "-".into());
        println!("{:<7}  {:>7}  {:<16}  {:<7}  {:<6}  {}", format!(":{}", p.port), p.pid, p.process, session, via, p.worktree.as_deref().unwrap_or("-"));
    }
    if report.ports_truncated {
        println!("(포트가 많아 {} 개까지만 찍었다)", thuminal_protocol::MAX_PORTS);
    }
    Ok(())
}

/// 가짜 tmux: 명령 하나를 데몬에 넘기고 tmux 처럼 출력·종료 코드를 낸다
async fn tmux(argv: Vec<String>) -> ExitCode {
    let Some(session) = std::env::var("THUMINAL_SESSION_ID").ok().and_then(|s| s.parse::<u64>().ok()) else {
        eprintln!("thuminal tmux: thuminal 세션 밖이다");
        return ExitCode::from(1);
    };
    let mut env: BTreeMap<String, String> = ["PATH", "TMUX", "CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS", "THUMINAL_AGENT_PROFILE", "THUMINAL_STATUSLINE_COMMAND", "THUMINAL_USAGE_URL"]
        .iter()
        .filter_map(|k| std::env::var(k).ok().map(|v| (k.to_string(), v)))
        .collect();
    for (k, v) in std::env::vars_os() {
        let (Some(k), Some(v)) = (k.to_str(), v.to_str()) else { continue };
        if k.starts_with("ANTHROPIC_") {
            env.insert(k.to_string(), v.to_string());
        }
    }
    let request = thuminal_protocol::Request::Tmux {
        session: SessionId(session),
        pane: std::env::var("TMUX_PANE").ok(),
        argv,
        cwd: std::env::current_dir().ok().map(|p| p.to_string_lossy().into_owned()),
        env,
    };
    let reply = async { Client::connect(&Paths::default_home(), "tmux").await?.request(request).await };
    match reply.await {
        Ok(thuminal_protocol::Response::Tmux { stdout, stderr, code }) => {
            print!("{stdout}");
            eprint!("{stderr}");
            ExitCode::from(code.clamp(0, 255) as u8)
        }
        Ok(other) => {
            eprintln!("thuminal tmux: 뜻밖의 응답 {other:?}");
            ExitCode::from(1)
        }
        Err(e) => {
            eprintln!("thuminal tmux: {e}");
            ExitCode::from(1)
        }
    }
}

async fn run(cli: Cli) -> Res<ExitCode> {
    remote::set(cli.host);
    // 훅 · 상태 줄 · 가짜 tmux 는 늘 이 셸이 든 데몬에 알린다
    if remote::host().is_some() && matches!(cli.command, Command::Tmux { .. } | Command::Agent(AgentCmd::Report { .. } | AgentCmd::Statusline | AgentCmd::UsageFetch | AgentCmd::UsageFetchProfile | AgentCmd::Guard | AgentCmd::Context | AgentCmd::AgyStart { .. })) {
        return Err("이 명령은 --host 와 쓰지 않는다".into());
    }
    match cli.command {
        Command::Tmux { argv } => return Ok(tmux(argv).await),
        Command::Agent(AgentCmd::Report { kind, event, pid }) => return Ok(agent_report(kind, event, pid).await),
        Command::Agent(AgentCmd::Statusline) => return Ok(agent_statusline().await),
        Command::Agent(AgentCmd::AgyStart { args }) => return Ok(agy_start(args).await),
        Command::Agent(AgentCmd::UsageFetch) => {
            usage_fetch();
            return Ok(ExitCode::SUCCESS);
        }
        Command::Agent(AgentCmd::UsageFetchProfile) => {
            profile_usage_fetch();
            return Ok(ExitCode::SUCCESS);
        }
        Command::Agent(AgentCmd::Guard) => return Ok(agent_guard()),
        Command::Agent(AgentCmd::Context) => {
            if let Some(text) = guard::context(&host_names()) {
                println!("{text}");
            }
        }
        Command::Agent(AgentCmd::Profile(cmd)) => profile::run(&connect().await?, cmd).await?,
        Command::Agent(AgentCmd::Chat { session, tail, json }) => agent_chat(&connect().await?, &session, tail, json).await?,
        Command::Daemon(DaemonCmd::Stop | DaemonCmd::Restart) if remote::host().is_some() => {
            return Err("다른 컴퓨터의 데몬은 내리지 않는다 (그 컴퓨터 세션이 모두 끝난다)".into());
        }
        Command::Daemon(DaemonCmd::Status { json }) => {
            let c = match remote::host() {
                Some(_) => Ok(connect().await?),
                None => Client::connect(&Paths::default_home(), "cli").await,
            };
            match c {
                Ok(c) => {
                    let status = c.request(thuminal_protocol::Request::Status).await?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&status)?);
                    } else {
                        println!("{status:?}");
                    }
                }
                Err(_) => {
                    println!("데몬이 떠 있지 않다");
                    return Ok(ExitCode::from(3));
                }
            }
        }
        Command::Daemon(DaemonCmd::Stop) => match Client::connect(&Paths::default_home(), "cli").await {
            Ok(c) => {
                c.shutdown().await?;
                println!("데몬을 내렸다");
            }
            Err(_) => println!("데몬이 떠 있지 않다"),
        },
        Command::Daemon(DaemonCmd::Restart) => {
            connect().await?.restart_daemon().await?;
            println!("세션을 남기고 데몬을 내렸다");
        }
        Command::Remote(cmd) => remote_cmd(&connect().await?, cmd).await?,
        Command::Screen { action } => screen_cmd(action).await?,
        Command::Clip(cmd) => clip::run(&connect().await?, cmd).await?,
        Command::File(cmd) => file::run(&connect().await?, cmd).await?,
        Command::Host(HostCmd::Ls { json }) => host_ls(json).await?,
        Command::Host(HostCmd::Wake { name }) => host_wake(&name).await?,
        Command::Update => update::run().await?,
        Command::Run { cwd, timeout, stdin, json, command } => return run_command(cwd, timeout, stdin, json, command).await,
        Command::Ps { all, json } => ps(&connect().await?, all, json).await?,
        Command::Term(cmd) => return term(cmd).await,
        Command::Repo(cmd) => workspace::repo(&connect().await?, cmd).await?,
        Command::Wt(cmd) => workspace::wt(&connect().await?, cmd).await?,
        Command::Ticket(args) => tickets::run(&connect().await?, args).await?,
        Command::Pane(args) => layout::pane(&connect().await?, args).await?,
        Command::Tab(args) => layout::tab(&connect().await?, args).await?,
        Command::Layout(args) => layout::layout(&connect().await?, args).await?,
        Command::Browser(args) => layout::browser(&connect().await?, args).await?,
    }
    Ok(ExitCode::SUCCESS)
}

/// 앱에 등록한 다른 컴퓨터 이름 (못 읽으면 빈 목록)
fn host_names() -> Vec<String> {
    remote::hosts().unwrap_or_default().into_iter().map(|h| if h.name.is_empty() { h.id } else { h.name }).collect()
}

/// `agent guard`: Bash 명령이 ssh 등으로 다른 컴퓨터에 붙으면 막는다 (PreToolUse 거절 JSON). 어떤 경우에도 0 으로 끝난다
fn agent_guard() -> ExitCode {
    use std::io::Read;
    let mut raw = String::new();
    let _ = std::io::stdin().read_to_string(&mut raw);
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) else { return ExitCode::SUCCESS };
    if v["tool_name"] != "Bash" {
        return ExitCode::SUCCESS;
    }
    let Some(hit) = v["tool_input"]["command"].as_str().and_then(guard::blocked) else { return ExitCode::SUCCESS };
    let out = serde_json::json!({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": guard::deny_reason(&hit, &host_names()),
        }
    });
    println!("{out}");
    ExitCode::SUCCESS
}

/// `host ls`: 등록한 컴퓨터마다 붙어 보고 버전 · 세션 수를 찍는다 (한 곳에 3초까지)
async fn host_ls(json: bool) -> Res<()> {
    let list = remote::hosts()?;
    let mut rows = Vec::new();
    for h in &list {
        let row = match remote::connect_entry(h, Duration::from_secs(3)).await {
            Ok(c) => {
                let (version, _, minor) = c.hello().map(|(v, a, b)| (v.to_string(), a, b)).unwrap_or_default();
                let sessions = c.list().await.map(|l| l.len()).unwrap_or(0);
                serde_json::json!({ "id": h.id, "name": h.name, "address": h.base, "connected": true, "version": version, "protocol_minor": minor, "sessions": sessions })
            }
            Err(e) => serde_json::json!({ "id": h.id, "name": h.name, "address": h.base, "connected": false, "error": e.to_string() }),
        };
        rows.push(row);
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }
    if rows.is_empty() {
        println!("{}", remote::NO_HOSTS);
        return Ok(());
    }
    for r in &rows {
        let state = if r["connected"] == true {
            format!("thuminal {} · 세션 {}개", r["version"].as_str().unwrap_or("?"), r["sessions"])
        } else {
            format!("연결 안 됨: {}", r["error"].as_str().unwrap_or(""))
        };
        println!("{}  {}  {}  {}", r["id"].as_str().unwrap_or(""), r["name"].as_str().unwrap_or(""), r["address"].as_str().unwrap_or(""), state);
    }
    Ok(())
}

async fn host_wake(name: &str) -> Res<()> {
    use thuminal_protocol::{Request, Response};
    let c = connect().await?;
    remote::need_minor(&c, thuminal_protocol::WAKE_PROTOCOL_MINOR, "host wake")?;
    let Response::TailnetHosts { hosts, .. } = c.request(Request::TailnetHosts { refresh: false }).await? else { return Err("데몬이 다른 답을 했다".into()) };
    let Some(h) = hosts.iter().find(|h| h.name == name || h.node == name) else {
        let names: Vec<&str> = hosts.iter().filter(|h| h.wakeable).map(|h| h.name.as_str()).collect();
        let known = if names.is_empty() { "깨울 수 있는 컴퓨터가 없다 (한 번은 함께 켜져 있어야 한다)".into() } else { format!("깨울 수 있는 컴퓨터: {}", names.join(", ")) };
        return Err(format!("찾지 못했다: {name}. {known}").into());
    };
    let Response::HostWoken { by } = c.request(Request::WakeHost { node: h.node.clone() }).await? else { return Err("데몬이 다른 답을 했다".into()) };
    if by.is_empty() {
        println!("신호를 보냈지만 {} 와 같은 네트워크에 켜진 컴퓨터가 없어 닿지 않았을 수 있다", h.name);
    } else {
        println!("{} 를 깨우는 신호를 보냈다 (같은 네트워크: {})", h.name, by.join(", "));
    }
    Ok(())
}

/// `run`: 데몬이 명령 한 줄을 PTY 없이 돌린다 (`Exec`). 출력은 그대로 내보내고 그 종료 코드로 끝난다
async fn run_command(cwd: Option<String>, timeout: u64, stdin: bool, json: bool, command: Vec<String>) -> Res<ExitCode> {
    use std::io::{Read, Write};
    use thuminal_protocol::{Request, Response};
    let c = connect().await?;
    remote::need_minor(&c, 15, "run")?;
    let line = layout::shell_line(&command).ok_or("실행할 명령을 `--` 뒤에 적는다")?;
    let input = if stdin {
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s)?;
        Some(s)
    } else {
        None
    };
    let request = Request::Exec { command: line, cwd, timeout_ms: Some(timeout.saturating_mul(1000)), stdin: input };
    // 데몬이 시간을 재고, 응답이 오기까지 조금 더 기다린다
    let reply = tokio::time::timeout(Duration::from_secs(timeout + 30), c.request(request)).await.map_err(|_| "데몬이 답하지 않는다")??;
    let Response::Exec { result } = reply else { return Err(format!("예상하지 못한 응답: {reply:?}").into()) };
    if json {
        println!("{}", serde_json::to_string_pretty(&result)?);
    } else {
        std::io::stdout().write_all(result.stdout.as_bytes())?;
        std::io::stderr().write_all(result.stderr.as_bytes())?;
        if result.truncated {
            eprintln!("thuminal: 출력이 4MB 를 넘어 뒤를 버렸다");
        }
        if result.timed_out {
            eprintln!("thuminal: {timeout}초가 넘어 멈췄다");
        }
    }
    Ok(ExitCode::from(match (result.timed_out, result.code) {
        (true, _) => 124,
        (false, Some(code)) => code.clamp(0, 255) as u8,
        // 신호로 끝났다
        (false, None) => 255,
    }))
}

async fn screen_cmd(action: Option<ScreenAction>) -> Res<()> {
    use thuminal_protocol::{Request, Response};
    if let Some(name) = remote::host() {
        if action.is_some() {
            return Err("그 컴퓨터의 원격 제어 설정은 그 컴퓨터에서 바꾼다".into());
        }
        let h = remote::find(name)?;
        let mut view = thuminal_client::screen::View::open(&Paths::default_home(), &h.name, &h.base, &h.token).map_err(|e| format!("원격 제어 창을 열지 못했다: {e}"))?;
        view.started().await?;
        println!("{} 의 화면을 새 창에 열었다", h.name);
        return Ok(());
    }
    let c = connect().await?;
    remote::need_minor(&c, thuminal_protocol::SCREEN_PROTOCOL_MINOR, "screen")?;
    if let Some(ScreenAction::Kick) = action {
        c.request(Request::KickScreen { id: None }).await?;
        println!("보고 있던 상대를 모두 끊었다");
        return Ok(());
    }
    if let Some(ScreenAction::VirtualOn | ScreenAction::VirtualOff) = action {
        remote::need_minor(&c, thuminal_protocol::VIRTUAL_SCREEN_PROTOCOL_MINOR, "screen virtual-on")?;
        let on = matches!(action, Some(ScreenAction::VirtualOn));
        let Response::VirtualScreen { screen } = c.request(Request::SetVirtualScreen { on }).await? else { return Err("데몬이 다른 답을 했다".into()) };
        print_virtual(&screen);
        return Ok(());
    }
    if let Some(ScreenAction::RemoveMonitors) = action {
        remote::need_minor(&c, thuminal_protocol::SCREEN_MONITORS_PROTOCOL_MINOR, "screen remove-monitors")?;
        let Response::ScreenStatus { screen } = c.request(Request::RemoveScreenMonitors).await? else { return Err("데몬이 다른 답을 했다".into()) };
        if screen.monitors > 0 {
            return Err(format!("가상 모니터 {}개가 아직 남아 있다", screen.monitors).into());
        }
        println!("더한 가상 모니터가 없다");
        return Ok(());
    }
    let request = match action {
        Some(a) => Request::SetScreen { allowed: matches!(a, ScreenAction::On) },
        None => Request::GetScreen,
    };
    let Response::ScreenStatus { screen } = c.request(request).await? else { return Err("데몬이 다른 답을 했다".into()) };
    let state = match (screen.available, screen.allowed) {
        (false, _) => "이 컴퓨터는 아직 화면을 내보내지 못한다",
        (_, true) => "허용 (같은 Tailscale 계정의 다른 컴퓨터가 이 컴퓨터를 제어할 수 있다)",
        (_, false) => "막음",
    };
    println!("원격 제어 {state}");
    if screen.available && c.hello().is_some_and(|(_, _, minor)| minor >= thuminal_protocol::ACCESS_PROTOCOL_MINOR) {
        match c.request(Request::ScreenAccess { ask: None }).await {
            Ok(Response::ScreenAccess { access }) => {
                for (name, given) in [("화면 기록", access.screen), ("손쉬운 사용", access.input), ("방화벽 (Tailscale 연결 받기)", access.inbound), ("다른 앱에서 붙여넣기 (클립보드 공유)", access.clipboard)] {
                    if let Some(given) = given {
                        println!("  권한 {name}: {}", if given { "있음" } else { "없음" });
                    }
                }
            }
            Ok(_) => {}
            Err(e) => eprintln!("권한을 확인하지 못했다: {e}"),
        }
    }
    if c.hello().is_some_and(|(_, _, minor)| minor >= thuminal_protocol::VIRTUAL_SCREEN_PROTOCOL_MINOR)
        && let Ok(Response::VirtualScreen { screen }) = c.request(Request::GetVirtualScreen).await
        && screen.state != thuminal_protocol::VirtualScreenState::Unsupported
    {
        print_virtual(&screen);
    }
    if screen.monitors > 0 {
        println!("  더한 가상 모니터 {}개 (지우기: thuminal screen remove-monitors)", screen.monitors);
    }
    for w in &screen.watchers {
        println!("  보고 있음 {}", w.name);
    }
    Ok(())
}

fn print_virtual(s: &thuminal_protocol::VirtualScreen) {
    let state = match (s.state == thuminal_protocol::VirtualScreenState::On, s.display) {
        (true, Some(n)) => format!("켜짐 (:{n} 에 떠 있다)"),
        (true, None) => "켜짐 (쓸 화면이 없어지면 만든다)".into(),
        (false, Some(n)) => format!("꺼짐 (:{n} 은 컴퓨터를 다시 켤 때까지 남는다)"),
        (false, None) => "꺼짐".into(),
    };
    println!("  가상 화면: {state}{}", if s.headless { " · 꽂힌 모니터 없음" } else { "" });
    if let Some(p) = &s.problem {
        println!("    {p}");
    }
}

async fn remote_cmd(c: &Client, cmd: RemoteCmd) -> Res<()> {
    use thuminal_protocol::{Request, Response};
    let req = match cmd {
        RemoteCmd::Status => Request::GetRemote,
        RemoteCmd::On { port, lan } => Request::SetRemote { enabled: Some(true), port, lan: Some(lan) },
        RemoteCmd::Off => Request::SetRemote { enabled: Some(false), port: None, lan: None },
        RemoteCmd::Pair { name } => Request::PairRemote { name },
        RemoteCmd::Rotate => Request::RotateRemoteToken,
        RemoteCmd::Rm { id } => Request::RemoveRemoteDevice { id },
    };
    match c.request(req).await? {
        Response::Remote { remote: r } => {
            println!("원격 접속: {} · 포트 {}{}", if r.enabled { "켜짐" } else { "꺼짐" }, r.port, if r.lan { " · LAN 허용" } else { "" });
            for a in &r.listening {
                println!("  받는 주소 {a}");
            }
            if r.tailnet.is_empty() {
                println!("  Tailscale 주소를 찾지 못했다");
            }
            if let Some(e) = &r.error {
                println!("  오류: {e}");
            }
            if !r.web {
                println!("  웹 화면 파일이 없다 (pnpm -C apps/web build)");
            }
            for u in &r.urls {
                println!("  접속 주소 {u}");
            }
            println!("  지금 연결 {}", r.connected);
            if let Some(e) = &r.tailnet_error {
                println!("  같은 계정 기기를 확인하지 못한다 (토큰이 있어야 붙는다): {e}");
            }
            for d in &r.devices {
                println!("  예전 기기 토큰 {} {} · 연결 {}", d.id, d.name, d.connected);
            }
        }
        Response::RemotePaired { urls, .. } => {
            println!("폰 · 다른 컴퓨터에서 이 주소를 연다 (토큰을 바꾸기 전까지 늘 같다):");
            for u in urls {
                println!("  {u}");
            }
        }
        other => println!("{other:?}"),
    }
    Ok(())
}

async fn term(cmd: TermCmd) -> Res<ExitCode> {
    let c = connect().await?;
    match cmd {
        TermCmd::New { cwd, worktree, size, labels, json, command } => {
            let cwd = match worktree {
                Some(w) => Some(workspace::find_worktree(&c, &w, false).await?.path),
                None => cwd,
            };
            let (cols, rows) = size.split_once('x').ok_or("--size 는 120x40 처럼 쓴다")?;
            let labels: BTreeMap<String, String> = labels
                .iter()
                .map(|l| l.split_once('=').map(|(k, v)| (k.to_string(), v.to_string())).ok_or(format!("꼬리표는 key=value: {l}")))
                .collect::<Result<_, _>>()?;
            // 원격이면 이 셸의 폴더는 그 컴퓨터에 없다. 주지 않으면 그 컴퓨터 홈 폴더다
            let cwd = cwd.or_else(|| remote::host().is_none().then(|| std::env::current_dir().ok().map(|p| p.to_string_lossy().into_owned())).flatten());
            let s = c.create(CreateSession { command, cwd, cols: cols.parse()?, rows: rows.parse()?, labels, ..Default::default() }).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&s)?);
            } else {
                println!("{}", s.id);
            }
        }
        TermCmd::Ls { json } => {
            let sessions = c.list().await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&sessions)?);
            } else {
                print_sessions(&sessions);
            }
        }
        TermCmd::Send { id, text, enter } => {
            let id = session_id(&c, &id).await?;
            let typed = !text.is_empty();
            let before = if typed && enter { Some(c.read_screen(id, ScreenFormat::Plain, false).await?) } else { None };
            if typed {
                c.send_text(id, text).await?;
            }
            if enter {
                // 글과 Enter 가 한 번에 읽히면 claude 같은 TUI 는 붙여넣기로 받아 Enter 를 줄바꿈으로 넣는다.
                // 막 뜬 claude 는 바빠서 300ms 틈으로도 모자랄 수 있어, 화면에 글이 찍혀(프로그램이 읽어) 갈 때까지 기다린다
                tokio::time::sleep(ENTER_AFTER_TEXT).await;
                if let Some(before) = before {
                    let deadline = Instant::now() + ENTER_ECHO_TIMEOUT;
                    while Instant::now() < deadline && c.read_screen(id, ScreenFormat::Plain, false).await? == before {
                        tokio::time::sleep(ENTER_ECHO_POLL).await;
                    }
                }
                c.send_text(id, "\r").await?;
            }
        }
        TermCmd::Read { id, scrollback, vt, tail, json } => {
            let id = session_id(&c, &id).await?;
            let format = if vt { ScreenFormat::Vt } else { ScreenFormat::Plain };
            let text = c.read_screen(id, format, scrollback).await?;
            let lines: Vec<&str> = match tail {
                Some(n) => tail_lines(&text, n),
                None => text.lines().collect(),
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&serde_json::json!({ "session": id, "lines": lines }))?);
            } else if tail.is_some() {
                lines.iter().for_each(|l| println!("{l}"));
            } else {
                print!("{text}");
                println!();
            }
        }
        TermCmd::Wait(w) => return wait(&c, w).await,
        TermCmd::Attach { id } => attach::run(&c, session_id(&c, &id).await?).await?,
        TermCmd::Kill { id } => c.kill(session_id(&c, &id).await?).await?,
        TermCmd::Rm { id } => c.remove(session_id(&c, &id).await?).await?,
    }
    Ok(ExitCode::SUCCESS)
}

/// `term send --enter` 가 글을 보낸 뒤 Enter 를 치기 전에 두는 틈
const ENTER_AFTER_TEXT: Duration = Duration::from_millis(300);
/// 그 틈 뒤에도 화면에 글이 찍히지 않았으면 이만큼까지 더 기다린다 (글을 찍지 않는 프로그램이면 이 뒤 그냥 친다)
const ENTER_ECHO_TIMEOUT: Duration = Duration::from_secs(3);
const ENTER_ECHO_POLL: Duration = Duration::from_millis(100);

/// `--agent idle` 이 이미 idle 인 에이전트를 받아들이기 전에 지켜보는 틈 (막 보낸 프롬프트의 훅이 닿을 시간)
const AGENT_IDLE_GRACE: Duration = Duration::from_millis(1500);

fn agent_state(name: &str) -> AgentState {
    match name {
        "working" => AgentState::Working,
        "attention" => AgentState::NeedsAttention,
        "failed" => AgentState::Failed,
        _ => AgentState::Idle,
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

async fn wait(c: &Client, w: WaitArgs) -> Res<ExitCode> {
    let id = session_id(c, &w.id).await?;
    if !w.exit && w.idle.is_none() && w.pattern.is_none() && w.agent.is_none() {
        return Err("--exit, --idle, --match, --agent 가운데 하나를 준다".into());
    }
    let started = Instant::now();
    let started_ms = now_ms();
    let deadline = started + Duration::from_secs(w.timeout);
    let want_agent = w.agent.as_deref().map(agent_state);
    let mut events = c.events();
    loop {
        let info = c.list().await?.into_iter().find(|s| s.id == id).ok_or(format!("세션 {id} 이 없다"))?;
        if w.exit
            && let SessionState::Exited { code } = info.state
        {
            println!("exit {}", code.map_or("?".into(), |c| c.to_string()));
            return Ok(ExitCode::SUCCESS);
        }
        if let Some(ms) = w.idle
            && now_ms().saturating_sub(info.last_output_at) >= ms
        {
            return Ok(ExitCode::SUCCESS);
        }
        if let Some(p) = &w.pattern
            && c.read_screen(id, ScreenFormat::Plain, false).await?.contains(p.as_str())
        {
            return Ok(ExitCode::SUCCESS);
        }
        if let Some(want) = want_agent {
            // idle 을 기다리면 오류로 끝난 턴(failed)도 턴이 끝난 것으로 받는다
            let matches = |s: AgentState| s == want || (want == AgentState::Idle && s == AgentState::Failed);
            if let Some(a) = info.agent.as_ref().filter(|a| matches(a.state)) {
                // idle 은 기다리기 시작한 뒤에 idle 이 되었거나, 틈 동안 그대로였을 때만
                let fresh = want != AgentState::Idle || a.updated_at >= started_ms || started.elapsed() >= AGENT_IDLE_GRACE;
                if fresh {
                    println!("{}", if a.state == AgentState::Failed { "failed" } else { w.agent.as_deref().unwrap_or_default() });
                    return Ok(ExitCode::SUCCESS);
                }
            }
            if !w.exit && matches!(info.state, SessionState::Exited { .. }) {
                eprintln!("thuminal: 세션 {id} 이 끝났다");
                return Ok(ExitCode::from(1));
            }
        }
        if Instant::now() >= deadline {
            eprintln!("thuminal: 기다리다 시간이 넘었다");
            return Ok(ExitCode::from(124));
        }
        // 끝남, 에이전트 상태 바뀜은 이벤트로 바로 깨고, 나머지는 짧게 다시 본다
        let _ = tokio::time::timeout(Duration::from_millis(150), async {
            while let Ok(e) = events.recv().await {
                match e {
                    Event::SessionExited { session, .. } if session == id => break,
                    Event::SessionUpdated { session } if session.id == id && want_agent.is_some() => break,
                    _ => {}
                }
            }
        })
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_usage_from_statusline_json() {
        let v = serde_json::json!({
            "model": {"id": "claude-haiku-5-5", "display_name": "Haiku 5.5"},
            "effort": {"level": "medium"},
            "context_window": {"context_window_size": 1000000, "used_percentage": 4.4, "current_usage": {"input_tokens": 2, "output_tokens": 3, "cache_creation_input_tokens": 19277, "cache_read_input_tokens": 23158}},
            "rate_limits": {"seven_day": {"used_percentage": 11, "resets_at": 1795766400u64}}
        });
        let u = usage_from_statusline(&v, Some("a@b.c".into()));
        assert_eq!((u.model_name.as_deref(), u.effort.as_deref(), u.context_tokens, u.context_size, u.context_pct), (Some("Haiku 5.5"), Some("medium"), Some(42_437), Some(1_000_000), Some(4)));
        assert_eq!((u.five_hour_pct, u.seven_day_pct, u.seven_day_resets, u.account.as_deref()), (None, Some(11), Some(1_795_766_400), Some("a@b.c")));
        assert_eq!(u.spend_pct, None);
        // 사용량 API 캐시 (Enterprise)
        let mut u = thuminal_protocol::AgentUsage::default();
        let cache = serde_json::json!({"fetched": 1, "usage": {"spend": {"enabled": true, "used": {"amount_minor": 26634, "currency": "USD", "exponent": 2}, "limit": {"amount_minor": 210000, "currency": "USD", "exponent": 2}}, "extra_usage": null}});
        spend_from_usage_api(&cache, &mut u);
        assert_eq!((u.spend_used_cents, u.spend_limit_cents, u.spend_pct), (Some(26634), Some(210000), Some(13)));
        let mut u = thuminal_protocol::AgentUsage::default();
        spend_from_usage_api(&serde_json::json!({"extra_usage": {"is_enabled": true, "monthly_limit": 210000, "used_credits": 26634.0, "currency": "USD"}}), &mut u);
        assert_eq!((u.spend_used_cents, u.spend_limit_cents), (Some(26634), Some(210000)));
        // Enterprise 처럼 금액 한도만 오는 경우
        let v = serde_json::json!({"rate_limits": {"spend_limit": {"used_percentage": 104.4, "resets_at": 1_795_766_400u64, "used_usd": 2192.5, "limit_usd": 2100, "period": "monthly"}}});
        let u = usage_from_statusline(&v, None);
        assert_eq!(
            (u.five_hour_pct, u.spend_pct, u.spend_resets, u.spend_used_cents, u.spend_limit_cents, u.spend_period.as_deref()),
            (None, Some(104), Some(1_795_766_400), Some(219_250), Some(210_000), Some("monthly"))
        );
        // 첫 답 전에는 쓴 토큰이 없다
        assert_eq!(usage_from_statusline_with_size(&serde_json::json!({"context_window": {"current_usage": null}}), None, None).context_tokens, None);
        // 새 요청을 보내는 동안 current_usage 가 null 로 오고 used_percentage 가 0 이어도 옛 컨텍스트를 0% 로 덮지 않는다
        let v = serde_json::json!({"context_window": {"context_window_size": 1_000_000, "used_percentage": 0, "current_usage": null}});
        let u = usage_from_statusline_with_size(&v, None, None);
        assert_eq!((u.context_tokens, u.context_pct), (None, None));
        // 비율은 auto-compact 창 기준 그대로 쓴다 (전체 창 1M 으로 다시 세지 않는다)
        let v = serde_json::json!({"context_window": {"context_window_size": 1_000_000, "used_percentage": 34, "current_usage": {"input_tokens": 1000, "cache_read_input_tokens": 135000}}});
        let u = usage_from_statusline_with_size(&v, None, None);
        assert_eq!((u.context_tokens, u.context_size, u.context_pct), (Some(136_000), Some(1_000_000), Some(34)));
        // 전체 창 크기와 비율만 오면(auto-compact 기준) 창 크기로 토큰을 되돌려 세지 않는다
        let v = serde_json::json!({"context_window": {"context_window_size": 1_000_000, "used_percentage": 34, "current_usage": null}});
        let u = usage_from_statusline_with_size(&v, None, None);
        assert_eq!((u.context_tokens, u.context_pct), (None, Some(34)));
        // 공급자 호환 서버처럼 창 크기가 오지 않으면 프로파일 env 의 값으로 대신하고, 비율만 있으면 쓴 양을 센다
        let v = serde_json::json!({"context_window": {"used_percentage": 10}});
        let u = usage_from_statusline_with_size(&v, None, Some(470_000));
        assert_eq!((u.context_size, u.context_tokens, u.context_pct), (Some(470_000), Some(47_000), Some(10)));
        let u = usage_from_statusline_with_size(&serde_json::json!({"context_window": {"current_usage": null}}), None, Some(470_000));
        assert_eq!((u.context_size, u.context_tokens), (Some(470_000), None));
    }

    #[test]
    fn applies_profile_usage_meters() {
        let v = serde_json::json!({
            "rolling": {"status": "ok", "percent": 30, "resetsAt": "2026-11-21T15:00:00.000Z"},
            "weekly": {"status": "rate-limited", "percent": 100, "resetsAt": "2026-11-23T00:00:00.000Z"},
            "monthly": {"status": "ok", "percent": 50, "resetsAt": "2026-12-01T00:00:00.000Z"}
        });
        let mut u = thuminal_protocol::AgentUsage::default();
        apply_profile_usage(&v, &mut u);
        assert_eq!(
            (u.five_hour_pct, u.five_hour_resets, u.seven_day_pct, u.seven_day_resets, u.spend_pct, u.spend_resets, u.spend_period.as_deref()),
            (Some(30), Some(1_795_273_200), Some(100), Some(1_795_392_000), Some(50), Some(1_796_083_200), Some("monthly"))
        );
        assert_eq!(parse_iso_secs("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_iso_secs("nope"), None);
    }

    #[test]
    fn tail_skips_blank_lines() {
        assert_eq!(tail_lines("a\n\n b \n\nc\n  \n", 2), vec![" b ", "c"]);
        assert_eq!(tail_lines("a\nb", 5), vec!["a", "b"]);
    }

    #[test]
    fn builds_report_from_hook_json() {
        let req = |v: serde_json::Value| agent_request(SessionId(4), "claude".into(), None, None, &v).unwrap();
        let r = req(serde_json::json!({"hook_event_name":"UserPromptSubmit","session_id":"x","prompt":"a".repeat(300)}));
        let thuminal_protocol::Request::ReportAgent { event, prompt, agent_session_id, .. } = r else { panic!() };
        assert_eq!((event.as_str(), agent_session_id.as_deref()), ("UserPromptSubmit", Some("x")));
        assert_eq!(prompt.unwrap().chars().count(), thuminal_protocol::AGENT_TEXT_MAX + 1);

        let r = req(serde_json::json!({"hook_event_name":"Notification","message":"Claude needs your permission to use Bash"}));
        assert!(matches!(r, thuminal_protocol::Request::ReportAgent { notification_type: Some(t), .. } if t == "permission_prompt"));
        let r = req(serde_json::json!({"hook_event_name":"Notification","notification_type":"idle_prompt","message":"Claude needs your permission"}));
        assert!(matches!(r, thuminal_protocol::Request::ReportAgent { notification_type: Some(t), .. } if t == "idle_prompt"));
        // Stop 만 백그라운드 작업 목록을 준다. 서브에이전트가 보낸 훅에는 그 id 가 있다
        let tasks = serde_json::json!([
            {"id":"b1","type":"shell","status":"running","description":"개발 서버","command":"pnpm dev"},
            {"id":"b2","type":"shell","status":"running","command":"sleep 14"},
            {"id":"a1","type":"subagent","status":"running","description":"조사","agent_type":"Explore"},
            {"id":"t1","type":"in_process_teammate","status":"running"},
            {"id":"b3","type":"shell","status":"completed","command":"ls"},
        ]);
        let r = req(serde_json::json!({"hook_event_name":"Stop","background_tasks":tasks}));
        let thuminal_protocol::Request::ReportAgent { background: Some(b), agent_id: None, .. } = r else { panic!() };
        let got: Vec<_> = b.iter().map(|t| (t.id.as_str(), t.kind, t.label.as_deref())).collect();
        use thuminal_protocol::BackgroundKind::{Agent, Shell};
        assert_eq!(got, [("b1", Shell, Some("개발 서버")), ("b2", Shell, Some("sleep 14")), ("a1", Agent, Some("조사"))]);
        let r = req(serde_json::json!({"hook_event_name":"SubagentStop","agent_id":"a1","background_tasks":tasks}));
        assert!(matches!(r, thuminal_protocol::Request::ReportAgent { background: None, agent_id: Some(a), .. } if a == "a1"));
        let r = req(serde_json::json!({"hook_event_name":"Stop"}));
        assert!(matches!(r, thuminal_protocol::Request::ReportAgent { background: None, .. }), "옛 claude 는 목록을 주지 않는다");
        // 프롬프트는 UserPromptSubmit 에서만 받는다
        let r = req(serde_json::json!({"hook_event_name":"PreToolUse","tool_name":"Bash","prompt":"x"}));
        assert!(matches!(r, thuminal_protocol::Request::ReportAgent { prompt: None, tool_name: Some(t), .. } if t == "Bash"));
        assert!(agent_request(SessionId(1), "claude".into(), None, None, &serde_json::json!({})).is_none());
    }

    #[test]
    fn reads_last_assistant_text_from_transcript_tail() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let lines = [
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"old"}]}}"#,
            r#"{"type":"user","message":{"role":"user","content":"hi"}}"#,
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"first"},{"type":"tool_use","name":"Bash"},{"type":"text","text":"second"}]}}"#,
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","name":"Bash"}]}}"#,
            "not json",
        ];
        std::fs::write(&path, lines.join("\n")).unwrap();
        assert_eq!(last_assistant_from_transcript(path.to_str().unwrap()).as_deref(), Some("first\nsecond"));
        let r = agent_request(
            SessionId(1),
            "claude".into(),
            Some("go".into()),
            None,
            &serde_json::json!({"hook_event_name":"Stop","transcript_path": path.to_str().unwrap()}),
        )
        .unwrap();
        assert!(matches!(r, thuminal_protocol::Request::ReportAgent { last_assistant_message: Some(m), profile: Some(p), .. } if m == "first\nsecond" && p == "go"));
        assert!(last_assistant_from_transcript("/없는/파일").is_none());
    }
}
