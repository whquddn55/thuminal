//! 셸 통합: thuminal 이 띄운 셸에만 기능을 더한다.
//!
//! 지금 더하는 것은 `claude` 함수 하나다. thuminal 안에서 `claude` 를 치면 실행기 `shell/claude-launch` 가
//! `--plugin-dir <thuminal claude 플러그인>` 을 붙여, 그 실행에만 훅이 들어간다.
//! Claude Code 설정(~/.claude)에는 아무것도 설치하지 않는다.
//! 실행기는 에이전트 설정(`agent-settings.json`)이 바뀔 때마다 다시 쓴다. 함수가 부를 때마다 실행기를 돌리므로
//! 설정을 바꾸면 이미 뜬 셸에서 치는 `claude` 에도 바로 들어간다.
//! - 스킬: 플러그인의 `skills/` 중 설정에서 끈 것을 뺀다. 실행기는 원본 플러그인 대신 `shell/claude-plugin` 을 얹는다.
//!   그 폴더의 `skills` 는 켠 스킬만 링크한 `skills.<번호>` 를 가리키는 링크이고, 설정이 바뀌면 그 링크만 바꿔 끼운다
//!   (떠 있는 claude 의 훅 경로 `${CLAUDE_PLUGIN_ROOT}/hooks/…` 가 끊기지 않게 한다).
//! - 권한: `--dangerously-skip-permissions`
//! - 에이전트 팀: 팀 환경 변수를 켜고, 가짜 `tmux`(`shell/teams-bin/tmux` → `thuminal tmux`)를 claude 에게만 보인다.
//!   claude 가 tmux 안이라고 믿고 팀원 칸을 나누려 하면 데몬이 팀원 세션을 띄운다 (`teams.rs`).
//!
//! - zsh: `ZDOTDIR` 를 thuminal 폴더로 돌려 우리 `.zshenv` 를 먼저 읽게 한다. 거기서 `ZDOTDIR` 를
//!   원래대로 되돌리고 사용자의 `.zshenv` 를 읽는다. 그 뒤 `.zprofile`, `.zshrc`, `.zlogin` 은 zsh 가
//!   사용자 폴더에서 그대로 읽는다. 함수는 첫 프롬프트 직전에 정의해 사용자 설정보다 나중에 들어간다.
//! - bash: `--rcfile` 로 우리 파일을 읽게 하고, 거기서 로그인 셸이 읽는 파일과 `.bashrc` 를 차례로 읽은 뒤 함수를 정의한다.
//! - Windows: PowerShell(`pwsh.exe`, 없으면 `powershell.exe`)을 띄운다. 사용자 `$PROFILE` 은 PowerShell 이 그대로 읽고,
//!   그 뒤 `-Command` 로 우리 `pwsh/profile.ps1` 을 읽어 함수를 정의한다. Windows 기본 실행 정책(Restricted)은 스크립트를
//!   막으므로 thuminal 이 띄우는 PowerShell 에만 `-ExecutionPolicy Bypass` 를 준다. 실행기는 `claude-launch.ps1` 이다.
//!   에이전트 팀(가짜 tmux)은 Windows 에서 아직 켜지 않는다.
//! - 그 밖의 셸: 아무것도 더하지 않는다.
//!
//! `agy`(Antigravity CLI) 함수도 넣는다 (유닉스만). 실행기 `shell/agy-launch` 는 agy 를 띄우기 전에 thuminal 훅 플러그인을
//! agy 전역 플러그인 폴더(`~/.gemini/config/plugins/thuminal`)에 두고(`thuminal agent agy-start`) 시작을 알리며, 끝나면 끝을 알린다.
//! agy 에는 claude `--plugin-dir` 처럼 한 실행에만 훅을 얹는 길이 없어(`--settings` 는 `hooks` 를 받지 않고, `--add-dir` 로 얹으면
//! 그 폴더가 작업 폴더가 된다) 전역에 두되, 훅은 실행기가 넣는 `THUMINAL_AGY_SESSION` 이 있을 때만 알린다.
//! claude 가 도구로 부른 agy(`CLAUDECODE`)는 알리지 않는다 (claude 칸이 agy 칸으로 바뀌지 않게).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use thuminal_protocol::{AgentSettings, ClaudeProfile, PluginSkill, valid_profile_alias, valid_profile_name};
use tracing::{info, warn};

/// 프로파일 하나가 claude 에 물려주는 값 (`profile_launch` 계산 결과)
#[derive(Debug, Default, Clone)]
struct ProfileLaunch {
    env: BTreeMap<String, String>,
    /// `ANTHROPIC_AUTH_TOKEN` 을 파일에서 읽는 경우 그 파일
    token_file: Option<String>,
    args: Vec<String>,
}

/// 구조화 claude 를 띄울 때 넘길 덧붙일 환경 · 지울 이름 · 인자 (`ShellIntegration::claude_spawn`)
#[derive(Debug, Default, Clone)]
pub(crate) struct ClaudeSpawn {
    pub env: BTreeMap<String, String>,
    pub remove: Vec<String>,
    pub args: Vec<String>,
}

#[derive(Debug, Default)]
pub struct ShellIntegration {
    /// thuminal claude 플러그인 폴더. 없으면 claude 함수를 넣지 않는다
    pub claude_plugin: Option<PathBuf>,
    /// 셸 통합 파일을 쓸 폴더 (데이터 폴더/shell)
    dir: PathBuf,
    settings: Mutex<AgentSettings>,
    settings_file: PathBuf,
}

const ZSHENV: &str = r#"# thuminal 셸 통합 (데몬이 만든 파일이다. 고치지 않는다)
# 사용자 설정을 먼저 그대로 읽고, 첫 프롬프트 직전에 thuminal 기능을 더한다.
if [[ -n "${THUMINAL_ZDOTDIR_ORIG-}" ]]; then
  ZDOTDIR="$THUMINAL_ZDOTDIR_ORIG"
else
  unset ZDOTDIR
fi
unset THUMINAL_ZDOTDIR_ORIG
[[ -f "${ZDOTDIR:-$HOME}/.zshenv" ]] && source "${ZDOTDIR:-$HOME}/.zshenv"

if [[ -o interactive ]]; then
  _thuminal_init() {
    precmd_functions=(${precmd_functions:#_thuminal_init})
    unfunction _thuminal_init
    if [[ -n "${THUMINAL_CLAUDE_FUNCTIONS-}" && -r "$THUMINAL_CLAUDE_FUNCTIONS" ]]; then
      source "$THUMINAL_CLAUDE_FUNCTIONS"
    elif [[ -n "${THUMINAL_CLAUDE_LAUNCH-}" && -x "$THUMINAL_CLAUDE_LAUNCH" ]]; then
      function claude { "$THUMINAL_CLAUDE_LAUNCH" "$@" }
    fi
    if [[ -n "${THUMINAL_AGY_LAUNCH-}" && -x "$THUMINAL_AGY_LAUNCH" ]]; then
      function agy { "$THUMINAL_AGY_LAUNCH" "$@" }
    fi
  }
  # 사용자 precmd 가 claude 를 다시 정의해도 매 명령 직전에 thuminal 함수를 다시 세운다 (프로파일 별칭도 그때 반영된다)
  _thuminal_preexec() {
    if [[ -n "${THUMINAL_CLAUDE_FUNCTIONS-}" && -r "$THUMINAL_CLAUDE_FUNCTIONS" ]]; then
      source "$THUMINAL_CLAUDE_FUNCTIONS"
    fi
  }
  typeset -ga precmd_functions
  typeset -ga preexec_functions
  precmd_functions+=(_thuminal_init)
  preexec_functions+=(_thuminal_preexec)
fi
"#;

const BASHRC: &str = r#"# thuminal 셸 통합 (데몬이 만든 파일이다. 고치지 않는다)
# 로그인 셸이 읽는 파일과 .bashrc 를 그대로 읽은 뒤 thuminal 기능을 더한다.
[ -f /etc/profile ] && . /etc/profile
if [ -f "$HOME/.bash_profile" ]; then . "$HOME/.bash_profile"
elif [ -f "$HOME/.bash_login" ]; then . "$HOME/.bash_login"
elif [ -f "$HOME/.profile" ]; then . "$HOME/.profile"
fi
# .bash_profile 이 .bashrc 를 읽지 않는 흔한 경우를 위해 한 번 더 확인한다
if [ -z "${_THUMINAL_BASHRC_DONE-}" ] && [ -f "$HOME/.bashrc" ]; then
  _THUMINAL_BASHRC_DONE=1
  case "$(cat "$HOME/.bash_profile" 2>/dev/null)" in
    *bashrc*) ;;
    *) . "$HOME/.bashrc" ;;
  esac
fi
# `claude() {` 로 쓰면 사용자가 둔 claude 별칭이 펼쳐져 문법 오류가 난다. 데몬이 쓴 함수 파일을 읽는다
if [ -n "${THUMINAL_CLAUDE_FUNCTIONS-}" ] && [ -r "$THUMINAL_CLAUDE_FUNCTIONS" ]; then
  . "$THUMINAL_CLAUDE_FUNCTIONS"
elif [ -n "${THUMINAL_CLAUDE_LAUNCH-}" ] && [ -x "$THUMINAL_CLAUDE_LAUNCH" ]; then
  function claude { "$THUMINAL_CLAUDE_LAUNCH" "$@"; }
fi
if [ -n "${THUMINAL_AGY_LAUNCH-}" ] && [ -x "$THUMINAL_AGY_LAUNCH" ]; then
  function agy { "$THUMINAL_AGY_LAUNCH" "$@"; }
fi
"#;

const PWSH_PROFILE: &str = r#"# thuminal 셸 통합 (데몬이 만든 파일이다. 고치지 않는다)
# 사용자 $PROFILE 을 읽은 뒤 thuminal 이 이 파일을 읽어 기능을 더한다.
if ($env:THUMINAL_CLAUDE_FUNCTIONS -and (Test-Path -LiteralPath $env:THUMINAL_CLAUDE_FUNCTIONS)) {
  . $env:THUMINAL_CLAUDE_FUNCTIONS
} elseif ($env:THUMINAL_CLAUDE_LAUNCH -and (Test-Path -LiteralPath $env:THUMINAL_CLAUDE_LAUNCH)) {
  function global:claude { & $env:THUMINAL_CLAUDE_LAUNCH @args }
}
# 프롬프트마다 작업 폴더를 OSC 7 로 알린다 (데몬이 세션 폴더 · 워크트리를 안다). 사용자 프롬프트(oh-my-posh 등)는 감싸서 그대로 쓴다
if (-not $global:__thuminal_prompt) {
  $global:__thuminal_prompt = $function:prompt
  function global:prompt {
    $loc = $executionContext.SessionState.Path.CurrentLocation
    $osc = ''
    if ($loc.Provider.Name -eq 'FileSystem' -and $loc.ProviderPath -match '^[A-Za-z]:') {
      $p = [uri]::EscapeDataString($loc.ProviderPath.Replace('\', '/')) -replace '%2F', '/' -replace '%3A', ':'
      $osc = "$([char]27)]7;file://localhost/$p$([char]7)"
    }
    $osc + (& $global:__thuminal_prompt)
  }
}
"#;

/// agy 실행기. 셸의 agy 함수가 부른다 (안에서 부르는 `agy` 는 실행 파일이다. sh 는 함수를 물려받지 않는다)
#[cfg_attr(windows, allow(dead_code))]
const AGY_LAUNCH: &str = r#"#!/bin/sh
# thuminal agy 실행기 (데몬이 만든 파일이다. 고치지 않는다)
# thuminal 세션 안이면 훅 플러그인을 두고 시작 · 끝을 알린다. claude 가 도구로 부른 agy 는 그대로 띄운다
if [ -n "${THUMINAL_SESSION_ID-}" ] && [ -n "${THUMINAL_CLI-}" ] && [ -x "$THUMINAL_CLI" ] && [ -z "${CLAUDECODE-}" ]; then
  THUMINAL_AGY_SESSION=$THUMINAL_SESSION_ID
  export THUMINAL_AGY_SESSION
  "$THUMINAL_CLI" agent agy-start -- "$@" </dev/null >/dev/null 2>&1
  agy "$@"
  code=$?
  "$THUMINAL_CLI" agent report --kind agy --event SessionEnd </dev/null >/dev/null 2>&1
  exit $code
fi
exec agy "$@"
"#;

const TMUX_SHIM: &str = r#"#!/bin/sh
# thuminal 에이전트 팀: claude 가 부르는 tmux 명령을 thuminal 데몬으로 넘긴다 (데몬이 만든 파일이다. 고치지 않는다)
exec "${THUMINAL_CLI:-thuminal}" tmux "$@"
"#;

/// sh 작은따옴표로 감싼다
#[cfg_attr(windows, allow(dead_code))]
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// PowerShell 작은따옴표로 감싼다
#[cfg_attr(not(windows), allow(dead_code))]
fn ps_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// 처음 시킬 말을 `claude` 뒤에 붙일 인자 하나로 만든다. 셸 줄 편집기에 치는 글이라 탭(자동 완성)과 제어 글자는 뺀다.
/// `-` 로 시작하거나 한 낱말이면 앞에 빈칸을 둔다 (claude 가 옵션이나 `update` 같은 하위 명령으로 읽지 않게)
pub(crate) fn prompt_arg(text: &str) -> String {
    let keep_lines = !cfg!(windows);
    let clean: String = text
        .trim()
        .replace("\r\n", "\n")
        .chars()
        .map(|c| if c == '\t' || (c == '\n' && !keep_lines) { ' ' } else { c })
        .filter(|c| !c.is_control() || *c == '\n')
        .collect();
    let lead = if clean.starts_with('-') || !clean.contains(char::is_whitespace) { " " } else { "" };
    let arg = format!("{lead}{clean}");
    if cfg!(windows) { ps_quote(&arg) } else { sh_quote(&arg) }
}

/// 명령 첫 낱말이 claude 인지 (`/…/claude`, `C:\…\claude.exe`, `claude.cmd` 도)
pub(crate) fn is_claude(program: &str) -> bool {
    program_name(program) == "claude"
}

/// 명령 첫 낱말의 이름 (경로와 `.exe` · `.cmd` 를 뗀다)
pub(crate) fn program_name(program: &str) -> &str {
    let base = program.rsplit(['/', '\\']).next().unwrap_or(program);
    base.strip_suffix(".exe").or_else(|| base.strip_suffix(".cmd")).unwrap_or(base)
}

/// 환경 변수 이름으로 쓸 수 있는지
fn valid_env_key(k: &str) -> bool {
    let mut chars = k.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `~/` 로 시작하는 경로를 홈 폴더로 편다
fn expand_home(s: &str) -> String {
    if let Some(rest) = s.strip_prefix("~/") {
        if let Some(home) = thuminal_protocol::paths::user_home() {
            return home.join(rest).to_string_lossy().into_owned();
        }
    }
    s.to_string()
}

/// Windows 에서 띄울 PowerShell. `pwsh.exe`(PowerShell 7)가 PATH 에 있으면 그것, 없으면 Windows 에 들어 있는 `powershell.exe`
#[cfg(windows)]
pub(crate) fn powershell() -> String {
    std::env::var_os("PATH")
        .and_then(|path| std::env::split_paths(&path).map(|d| d.join("pwsh.exe")).find(|p| p.is_file()))
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "powershell.exe".into())
}

fn set_exec(p: &Path) -> std::io::Result<()> {
    crate::sys::set_mode(p, 0o755)
}

impl ShellIntegration {
    pub fn new(home: &Path, claude_plugin: Option<PathBuf>) -> Self {
        let settings_file = home.join("agent-settings.json");
        let settings = std::fs::read(&settings_file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Self { claude_plugin, dir: home.join("shell"), settings: Mutex::new(settings), settings_file }
    }

    pub fn settings(&self) -> AgentSettings {
        self.settings.lock().unwrap().clone()
    }

    /// claude 프로파일이 물려주는 환경 변수 · 토큰 파일 · 추가 인자. 실행기 스크립트(`launcher_for`)와
    /// 구조화 실행(`claude_spawn`)이 같은 값을 쓰게 여기서 한 번만 계산한다
    fn profile_launch(p: &ClaudeProfile) -> ProfileLaunch {
        let mut env = BTreeMap::new();
        if valid_profile_name(&p.name) {
            env.insert("THUMINAL_AGENT_PROFILE".into(), p.name.clone());
        }
        let statusline = p.statusline.trim();
        if !statusline.is_empty() {
            env.insert("THUMINAL_STATUSLINE_COMMAND".into(), statusline.to_string());
        }
        if let Some(url) = profile_usage_url(p) {
            env.insert("THUMINAL_USAGE_URL".into(), url);
        }
        if !p.base_url.trim().is_empty() {
            env.insert("ANTHROPIC_BASE_URL".into(), p.base_url.trim().to_string());
        }
        let model = effective_model(p);
        if !model.is_empty() {
            for key in [
                "ANTHROPIC_MODEL",
                "ANTHROPIC_SMALL_FAST_MODEL",
                "ANTHROPIC_DEFAULT_HAIKU_MODEL",
                "ANTHROPIC_DEFAULT_SONNET_MODEL",
                "ANTHROPIC_DEFAULT_OPUS_MODEL",
                "CLAUDE_CODE_SUBAGENT_MODEL",
            ] {
                env.insert(key.into(), model.to_string());
            }
        }
        for (k, v) in &p.env {
            if valid_env_key(k) {
                env.insert(k.clone(), v.clone());
            }
        }
        let token = p.auth_token.trim();
        let mut token_file = None;
        if !token.is_empty() {
            env.insert("ANTHROPIC_AUTH_TOKEN".into(), token.to_string());
        } else {
            let file = expand_home(p.auth_token_file.trim());
            if !file.is_empty() {
                token_file = Some(file);
            }
        }
        ProfileLaunch { env, token_file, args: p.args.clone() }
    }

    /// 프로파일이 claude 에 물려주는 환경 변수 (실행기가 export 하는 값과 같다). 팀원 세션을 띄울 때 리더 프로필 환경을 넘긴다
    pub fn profile_env(&self, name: &str) -> BTreeMap<String, String> {
        let settings = self.settings();
        let Some(p) = settings.profiles.iter().find(|p| p.name == name && valid_profile_name(&p.name)) else {
            return BTreeMap::new();
        };
        let mut plan = Self::profile_launch(p);
        if !plan.env.contains_key("ANTHROPIC_AUTH_TOKEN")
            && let Some(file) = plan.token_file.take()
            && let Ok(body) = std::fs::read_to_string(&file)
        {
            let token = body.trim();
            if !token.is_empty() {
                plan.env.insert("ANTHROPIC_AUTH_TOKEN".into(), token.to_string());
            }
        }
        plan.env
    }

    /// 명령 첫 낱말이 claude 인지, 프로파일 별칭이면 그 프로파일 이름을 돌려준다. claude 가 아니면 None
    pub(crate) fn claude_command(&self, command: &[String]) -> Option<Option<String>> {
        let first = command.first()?;
        if is_claude(first) {
            return Some(None);
        }
        let settings = self.settings();
        self.profile_for_command(&settings, command).map(Some)
    }

    /// 프로파일의 공급자 사용량 조회 주소 (실행기 스크립트와 같다)
    pub(crate) fn profile_usage_url_for(&self, p: &ClaudeProfile) -> Option<String> {
        profile_usage_url(p)
    }

    /// 프로파일 이름으로 프로파일 설정을 찾는다 (지운 프로파일이면 None)
    pub(crate) fn profile(&self, name: &str) -> Option<ClaudeProfile> {
        if !valid_profile_name(name) {
            return None;
        }
        self.settings().profiles.into_iter().find(|p| p.name == name)
    }

    /// 구조화 claude(`--print --input-format stream-json …`) 를 띄울 때의 환경과 인자.
    /// 실행기 스크립트와 같은 계산(`profile_launch` · 상태 줄 · 모델 고르기 · 플러그인 · 팀 · 권한)을 쓴다.
    /// `base` 는 세션 기본 환경(THUMINAL_SESSION_ID · THUMINAL_CLI · PATH · 붙은 env 꼬리표)이다.
    /// 돌려주는 `env` 를 `base` 에 덮고, `remove` 의 이름은 지운다. 인자는 이어서 프로세스에 넘긴다
    pub(crate) fn claude_spawn(&self, profile: Option<&ClaudeProfile>, base: &BTreeMap<String, String>) -> ClaudeSpawn {
        let settings = self.settings.lock().unwrap().clone();
        let mut out = ClaudeSpawn::default();
        if let Some(p) = profile {
            let plan = Self::profile_launch(p);
            out.env.extend(plan.env);
            if !out.env.contains_key("ANTHROPIC_AUTH_TOKEN")
                && let Some(file) = plan.token_file
                && let Ok(body) = std::fs::read_to_string(&file)
            {
                let token = body.trim();
                if !token.is_empty() {
                    out.env.insert("ANTHROPIC_AUTH_TOKEN".into(), token.to_string());
                }
            }
            out.args.extend(plan.args);
        } else {
            for k in ["THUMINAL_AGENT_PROFILE", "THUMINAL_STATUSLINE_COMMAND", "THUMINAL_USAGE_URL"] {
                out.remove.push(k.into());
            }
        }
        if out.env.contains_key("ANTHROPIC_AUTH_TOKEN") {
            out.remove.push("ANTHROPIC_API_KEY".into());
        }
        // 상태 줄 설정 (+ 프로파일 모델 목록을 `/model` 에 띄우는 modelPicker). 세션 안에서만 상태 줄을 건다
        let statusline = statusline_settings();
        let settings_json = match profile.and_then(model_picker_settings) {
            Some(picker) => {
                let mut combined: serde_json::Value = serde_json::from_str(&statusline).unwrap_or_else(|_| serde_json::json!({}));
                if let Some(obj) = combined.as_object_mut() {
                    obj.insert("modelPicker".into(), picker);
                }
                combined.to_string()
            }
            None => statusline,
        };
        out.args.push("--settings".into());
        out.args.push(settings_json);
        if let Some(p) = self.plugin_dir() {
            out.args.push("--plugin-dir".into());
            out.args.push(p.to_string_lossy().into_owned());
        }
        if settings.claude.teams {
            out.env.insert("CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS".into(), "1".into());
            let has = |k: &str| base.get(k).is_some_and(|v| !v.is_empty());
            if !has("TMUX") && has("THUMINAL_SESSION_ID") && has("THUMINAL_CLI") {
                let session = base.get("THUMINAL_SESSION_ID").cloned().unwrap_or_default();
                let pane = base.get("TMUX_PANE").filter(|p| !p.is_empty()).cloned().unwrap_or_else(|| format!("%{session}"));
                out.env.insert("TMUX".into(), format!("{},0,0", self.dir.join("tmux").display()));
                out.env.insert("TMUX_PANE".into(), pane);
                let path = base.get("PATH").map(String::as_str).unwrap_or_default();
                #[cfg(windows)]
                let joined_path = format!("{};{path}", self.teams_bin().display());
                #[cfg(not(windows))]
                let joined_path = format!("{}:{path}", self.teams_bin().display());
                out.env.insert("PATH".into(), joined_path);
                out.args.push("--teammate-mode".into());
                out.args.push("auto".into());
            }
        }
        if settings.claude.skip_permissions {
            out.args.push("--dangerously-skip-permissions".into());
        }
        // stream-json 구조화 채팅: 토큰 조각을 `stream_event` 로 받고, 권한 · 질문은 stdio 제어 요청으로 주고받는다
        for a in [
            "--print",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--include-partial-messages",
            "--verbose",
            "--permission-prompt-tool=stdio",
            "--replay-user-messages",
        ] {
            out.args.push(a.into());
        }
        // 권한을 건너뛰지 않으면 모드를 정하지 않는다: 터미널에서 친 claude 처럼 사용자 설정의 `permissions.defaultMode` 를 따른다
        if settings.claude.skip_permissions {
            out.args.extend(["--permission-mode".to_string(), "bypassPermissions".to_string()]);
        }
        // 파일 되감기(`rewind_files`) 제어 요청을 켠다
        out.env.insert("CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING".into(), "1".into());
        out
    }

    /// 설정을 저장하고 claude 실행기를 다시 쓴다
    pub fn set_settings(&self, settings: AgentSettings) {
        *self.settings.lock().unwrap() = settings.clone();
        let tmp = self.settings_file.with_extension("json.tmp");
        let r = std::fs::write(&tmp, serde_json::to_vec_pretty(&settings).unwrap()).and_then(|_| std::fs::rename(&tmp, &self.settings_file));
        if let Err(e) = r {
            warn!(event = "agent_settings_save_failed", error = %e);
        }
        self.write_launcher();
        // 프로파일에는 토큰(`auth_token`, `env`)이 들어 있다. 값은 로그에 남기지 않는다
        info!(event = "agent_settings_set", structured = settings.claude.structured, profiles = settings.profiles.len());
    }

    /// claude 실행기 (유닉스). 프로파일이 있으면 프로파일 env · args 를 얹는다
    #[cfg(unix)]
    fn launcher_for(&self, profile: Option<&ClaudeProfile>) -> String {
        let s = self.settings.lock().unwrap();
        let mut out = String::from(
            "#!/bin/sh\n# thuminal 이 에이전트 설정(agent-settings.json)으로 만든 claude 실행기 (데몬이 만든 파일이다. 고치지 않는다)\n",
        );
        let mut profile_args: Vec<String> = Vec::new();
        if let Some(p) = profile {
            let plan = Self::profile_launch(p);
            profile_args = plan.args.clone();
            if let Some(name) = plan.env.get("THUMINAL_AGENT_PROFILE") {
                out.push_str(&format!("export THUMINAL_AGENT_PROFILE={}\n", sh_quote(name)));
            }
            match plan.env.get("THUMINAL_STATUSLINE_COMMAND") {
                Some(v) => out.push_str(&format!("export THUMINAL_STATUSLINE_COMMAND={}\n", sh_quote(v))),
                None => out.push_str("unset THUMINAL_STATUSLINE_COMMAND\n"),
            }
            match plan.env.get("THUMINAL_USAGE_URL") {
                Some(url) => out.push_str(&format!("export THUMINAL_USAGE_URL={}\n", sh_quote(url))),
                None => out.push_str("unset THUMINAL_USAGE_URL\n"),
            }
            // 나머지 환경(공급자 주소 · 모델 · 덮어쓰기 · 토큰 파일)
            for (k, v) in &plan.env {
                if matches!(k.as_str(), "THUMINAL_AGENT_PROFILE" | "THUMINAL_STATUSLINE_COMMAND" | "THUMINAL_USAGE_URL") {
                    continue;
                }
                if k == "ANTHROPIC_AUTH_TOKEN" {
                    out.push_str(&format!("export ANTHROPIC_AUTH_TOKEN={}\nunset ANTHROPIC_API_KEY\n", sh_quote(v)));
                } else {
                    out.push_str(&format!("export {k}={}\n", sh_quote(v)));
                }
            }
            if let Some(token_file) = plan.token_file {
                out.push_str(&format!(
                    "if [ -r {path} ]; then\n  ANTHROPIC_AUTH_TOKEN=$(cat {path})\n  export ANTHROPIC_AUTH_TOKEN\n  unset ANTHROPIC_API_KEY\nfi\n",
                    path = sh_quote(&token_file)
                ));
            }
            // 프로파일 args 는 맨 마지막에 prepend 해서 최종 argv 맨 앞에 온다 (settings · plugin · teammate · skip 다음)
        } else {
            out.push_str("unset THUMINAL_AGENT_PROFILE THUMINAL_STATUSLINE_COMMAND THUMINAL_USAGE_URL\n");
        }
        if s.claude.skip_permissions {
            out.push_str("set -- --dangerously-skip-permissions \"$@\"\n");
        }
        if s.claude.teams {
            // 진짜 tmux 안에서 띄우면 claude 가 그 tmux 를 쓰게 둔다
            out.push_str(&format!(
                r#"export CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS=1
if [ -z "${{TMUX-}}" ] && [ -n "${{THUMINAL_SESSION_ID-}}" ] && [ -n "${{THUMINAL_CLI-}}" ]; then
  TMUX={tmux},$$,0 TMUX_PANE="%$THUMINAL_SESSION_ID" PATH={bin}:"$PATH"
  export TMUX TMUX_PANE PATH
  set -- --teammate-mode auto "$@"
fi
"#,
                tmux = sh_quote(&self.dir.join("tmux").to_string_lossy()),
                bin = sh_quote(&self.teams_bin().to_string_lossy()),
            ));
        }
        if let Some(p) = self.plugin_dir() {
            out.push_str(&format!("[ -d {p} ] && set -- --plugin-dir {p} \"$@\"\n", p = sh_quote(&p.to_string_lossy())));
        }
        // 상태 줄 명령을 thuminal 것으로 바꿔 claude 가 주는 모델 · 컨텍스트 · 사용량을 데몬이 받게 한다 (대화 보기 상태 줄).
        // 그 명령이 프로파일의 상태 줄(없으면 사용자의 원래 명령)을 이어 돌리므로 터미널 화면은 그대로다. thuminal 세션 안에서만 건다.
        // 프로파일에 불러온 모델 목록이 있으면 `modelPicker` 로 기본 4종을 지우고 그 모델들만 `/model` 에 띄운다 (세션 밖에서도)
        let statusline = statusline_settings();
        match profile.and_then(model_picker_settings) {
            Some(picker) => {
                let mut combined: serde_json::Value =
                    serde_json::from_str(&statusline).unwrap_or_else(|_| serde_json::json!({}));
                if let Some(obj) = combined.as_object_mut() {
                    obj.insert("modelPicker".into(), picker.clone());
                }
                let picker_only = serde_json::json!({ "modelPicker": picker }).to_string();
                out.push_str(&format!(
                    "if [ -n \"${{THUMINAL_SESSION_ID-}}\" ] && [ -n \"${{THUMINAL_CLI-}}\" ]; then\n  set -- --settings {combined} \"$@\"\nelse\n  set -- --settings {picker} \"$@\"\nfi\n",
                    combined = sh_quote(&combined.to_string()),
                    picker = sh_quote(&picker_only),
                ));
            }
            None => out.push_str(&format!(
                "if [ -n \"${{THUMINAL_SESSION_ID-}}\" ] && [ -n \"${{THUMINAL_CLI-}}\" ]; then\n  set -- --settings {json} \"$@\"\nfi\n",
                json = sh_quote(&statusline),
            )),
        }
        if !profile_args.is_empty() {
            let args = profile_args.iter().map(|a| sh_quote(a)).collect::<Vec<_>>().join(" ");
            out.push_str(&format!("set -- {args} \"$@\"\n"));
        }
        // 이 프로세스가 곧 claude 가 된다(exec). 훅은 폴더를 믿는지 묻는 창을 넘긴 뒤에야 오므로 번호를 먼저 알린다.
        // claude 가 기다리지 않게 뒤에서 보내고, claude 의 자식으로 남지 않게 셸을 한 겹 더 거친다
        out.push_str(
            "if [ -n \"${THUMINAL_SESSION_ID-}\" ] && [ -x \"${THUMINAL_CLI-}\" ]; then\n  (\"$THUMINAL_CLI\" agent report --event Launch --pid $$ </dev/null >/dev/null 2>&1 &)\nfi\n",
        );
        out.push_str("exec claude \"$@\"\n");
        out
    }

    /// 기본 claude 실행기
    #[cfg(unix)]
    fn launcher(&self) -> String {
        self.launcher_for(None)
    }

    /// claude 실행기 (PowerShell). 에이전트 팀은 유닉스와 같게 가짜 tmux(`teams-bin\tmux.exe`)를 쓴다
    #[cfg(windows)]
    fn launcher_for(&self, profile: Option<&ClaudeProfile>) -> String {
        let s = self.settings.lock().unwrap();
        // Windows PowerShell 5.1 은 BOM 없는 .ps1 을 시스템 코드 페이지(CP949 등)로 읽어 한글이 깨지고 따옴표까지 어긋난다
        let mut out = String::from("\u{feff}# thuminal 이 에이전트 설정(agent-settings.json)으로 만든 claude 실행기 (데몬이 만든 파일이다. 고치지 않는다)\n$a = @($args)\n");
        let mut profile_args: Vec<String> = Vec::new();
        if let Some(p) = profile {
            let plan = Self::profile_launch(p);
            profile_args = plan.args.clone();
            if let Some(name) = plan.env.get("THUMINAL_AGENT_PROFILE") {
                out.push_str(&format!("$env:THUMINAL_AGENT_PROFILE = {}\n", ps_quote(name)));
            }
            match plan.env.get("THUMINAL_STATUSLINE_COMMAND") {
                Some(v) => out.push_str(&format!("$env:THUMINAL_STATUSLINE_COMMAND = {}\n", ps_quote(v))),
                None => out.push_str("Remove-Item Env:THUMINAL_STATUSLINE_COMMAND -ErrorAction SilentlyContinue\n"),
            }
            match plan.env.get("THUMINAL_USAGE_URL") {
                Some(url) => out.push_str(&format!("$env:THUMINAL_USAGE_URL = {}\n", ps_quote(url))),
                None => out.push_str("Remove-Item Env:THUMINAL_USAGE_URL -ErrorAction SilentlyContinue\n"),
            }
            for (k, v) in &plan.env {
                if matches!(k.as_str(), "THUMINAL_AGENT_PROFILE" | "THUMINAL_STATUSLINE_COMMAND" | "THUMINAL_USAGE_URL") {
                    continue;
                }
                if k == "ANTHROPIC_AUTH_TOKEN" {
                    out.push_str(&format!(
                        "$env:ANTHROPIC_AUTH_TOKEN = {}\nRemove-Item Env:ANTHROPIC_API_KEY -ErrorAction SilentlyContinue\n",
                        ps_quote(v)
                    ));
                } else {
                    out.push_str(&format!("$env:{k} = {}\n", ps_quote(v)));
                }
            }
            if let Some(token_file) = plan.token_file {
                out.push_str(&format!(
                    "if (Test-Path -LiteralPath {path}) {{ $env:ANTHROPIC_AUTH_TOKEN = (Get-Content -Raw -LiteralPath {path}).Trim(); Remove-Item Env:ANTHROPIC_API_KEY -ErrorAction SilentlyContinue }}\n",
                    path = ps_quote(&token_file)
                ));
            }
        } else {
            out.push_str("Remove-Item Env:THUMINAL_AGENT_PROFILE -ErrorAction SilentlyContinue\nRemove-Item Env:THUMINAL_STATUSLINE_COMMAND -ErrorAction SilentlyContinue\nRemove-Item Env:THUMINAL_USAGE_URL -ErrorAction SilentlyContinue\n");
        }
        if s.claude.skip_permissions {
            out.push_str("$a = @('--dangerously-skip-permissions') + $a\n");
        }
        if s.claude.teams {
            // 진짜 tmux 안이면 그 tmux 를 쓰게 둔다. 여기서 바꾼 환경은 아래에서 띄우는 claude 가 물려받는다
            out.push_str(&format!(
                r#"$env:CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS = '1'
if (-not $env:TMUX -and $env:THUMINAL_SESSION_ID -and $env:THUMINAL_CLI) {{
  $env:TMUX = {tmux} + ",$PID,0"
  $env:TMUX_PANE = '%' + $env:THUMINAL_SESSION_ID
  $env:PATH = {bin} + ';' + $env:PATH
  $a = @('--teammate-mode', 'auto') + $a
}}
"#,
                tmux = ps_quote(&self.dir.join("tmux").to_string_lossy()),
                bin = ps_quote(&self.teams_bin().to_string_lossy()),
            ));
        }
        if let Some(p) = self.plugin_dir() {
            out.push_str(&format!("if (Test-Path -LiteralPath {p}) {{ $a = @('--plugin-dir', {p}) + $a }}\n", p = ps_quote(&p.to_string_lossy())));
        }
        if let Some(p) = profile
            && let Some(picker) = model_picker_settings(p)
        {
            let settings = serde_json::json!({ "modelPicker": picker }).to_string();
            out.push_str(&format!("$a = @('--settings', {}) + $a\n", ps_quote(&settings)));
        }
        if !profile_args.is_empty() {
            let args = profile_args.iter().map(|a| ps_quote(a)).collect::<Vec<_>>().join(", ");
            out.push_str(&format!("$a = @({args}) + $a\n"));
        }
        // 셸의 claude 함수(이 실행기를 부른다)를 다시 부르지 않게 실행 파일만 찾는다
        out.push_str("$prog = Get-Command claude -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1\n");
        out.push_str("if (-not $prog) { Write-Error 'claude 를 찾지 못했어요'; exit 127 }\n");
        // 훅은 폴더를 믿는지 묻는 창을 넘긴 뒤에야 온다. 그 앞뒤를 알린다 (여기서는 claude 가 이 PowerShell 의 자식이라 번호로 끝을 알 수 없다)
        out.push_str(
            "$tell = $env:THUMINAL_SESSION_ID -and $env:THUMINAL_CLI -and (Test-Path -LiteralPath $env:THUMINAL_CLI)\nif ($tell) { $null | & $env:THUMINAL_CLI agent report --event Launch --pid $PID | Out-Null }\n",
        );
        out.push_str("& $prog.Source @a\n$code = $LASTEXITCODE\nif ($tell) { $null | & $env:THUMINAL_CLI agent report --event LaunchEnd --pid $PID | Out-Null }\nexit $code\n");
        out
    }

    /// 기본 claude 실행기 (PowerShell)
    #[cfg(windows)]
    fn launcher(&self) -> String {
        self.launcher_for(None)
    }

    /// 플러그인에 든 스킬들 (`skills/<이름>/SKILL.md`, 이름 순)
    pub fn skills(&self) -> Vec<PluginSkill> {
        let Some(src) = &self.claude_plugin else { return Vec::new() };
        let mut out: Vec<PluginSkill> = std::fs::read_dir(src.join("skills"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_str()?.to_string();
                let md = std::fs::read_to_string(e.path().join("SKILL.md")).ok()?;
                Some(PluginSkill { description: frontmatter(&md, "description").unwrap_or_default(), name })
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    /// 실행기가 얹는 플러그인 폴더. 짜 둔 `shell/claude-plugin` 이 있으면 그것, 아니면 원본
    pub fn plugin_dir(&self) -> Option<PathBuf> {
        self.claude_plugin.as_ref()?;
        let built = self.dir.join("claude-plugin");
        Some(if built.join("skills").exists() { built } else { self.claude_plugin.clone()? })
    }

    /// `shell/claude-plugin` 을 원본에 맞춰 다시 짠다. 스킬 말고는 원본으로 가는 링크다
    #[cfg(unix)]
    fn build_plugin(&self) -> std::io::Result<()> {
        use std::os::unix::fs::symlink;
        let Some(src) = &self.claude_plugin else { return Ok(()) };
        let root = self.dir.join("claude-plugin");
        std::fs::create_dir_all(&root)?;
        let disabled = self.settings.lock().unwrap().claude.disabled_skills.clone();
        // 원본 맨 위 항목마다 링크 (스킬 폴더는 따로). 원본에서 사라진 것은 지운다
        let mut keep = vec![std::ffi::OsString::from("skills")];
        for e in std::fs::read_dir(src)?.flatten() {
            let name = e.file_name();
            if name == "skills" {
                continue;
            }
            let link = root.join(&name);
            if std::fs::read_link(&link).ok().as_deref() != Some(e.path().as_path()) {
                let _ = std::fs::remove_file(&link);
                symlink(e.path(), &link)?;
            }
            keep.push(name);
        }
        for e in std::fs::read_dir(&root)?.flatten() {
            let name = e.file_name();
            if !keep.contains(&name) && !name.to_string_lossy().starts_with("skills.") {
                let _ = std::fs::remove_file(e.path());
            }
        }
        // 켠 스킬만 든 새 skills.<번호> 를 만들고 skills 링크를 바꿔 끼운다
        let fresh = format!("skills.{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
        let dir = root.join(&fresh);
        std::fs::create_dir_all(&dir)?;
        for skill in self.skills() {
            if !disabled.contains(&skill.name) {
                symlink(src.join("skills").join(&skill.name), dir.join(&skill.name))?;
            }
        }
        let tmp = root.join("skills.link-tmp");
        let _ = std::fs::remove_file(&tmp);
        symlink(&fresh, &tmp)?;
        std::fs::rename(&tmp, root.join("skills"))?;
        // 옛 skills.<번호> 는 지운다 (안에는 링크뿐이다)
        for e in std::fs::read_dir(&root)?.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with("skills.") && name != fresh && name != "skills.link-tmp" {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
        Ok(())
    }

    /// Windows 는 심볼릭 링크에 관리자 권한(또는 개발자 모드)이 들어 원본을 통째로 복사해 짠다 (켠 스킬만)
    #[cfg(windows)]
    fn build_plugin(&self) -> std::io::Result<()> {
        fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
            std::fs::create_dir_all(to)?;
            for e in std::fs::read_dir(from)?.flatten() {
                let dest = to.join(e.file_name());
                if e.file_type()?.is_dir() { copy_dir(&e.path(), &dest)? } else { std::fs::copy(e.path(), dest).map(|_| ())? }
            }
            Ok(())
        }
        let Some(src) = &self.claude_plugin else { return Ok(()) };
        let root = self.dir.join("claude-plugin");
        let disabled = self.settings.lock().unwrap().claude.disabled_skills.clone();
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("skills"))?;
        for e in std::fs::read_dir(src)?.flatten() {
            if e.file_name() != "skills" {
                let dest = root.join(e.file_name());
                if e.file_type()?.is_dir() { copy_dir(&e.path(), &dest)? } else { std::fs::copy(e.path(), dest).map(|_| ())? }
            }
        }
        for skill in self.skills() {
            if !disabled.contains(&skill.name) {
                copy_dir(&src.join("skills").join(&skill.name), &root.join("skills").join(&skill.name))?;
            }
        }
        Ok(())
    }

    fn launcher_file(&self) -> PathBuf {
        self.dir.join(if cfg!(windows) { "claude-launch.ps1" } else { "claude-launch" })
    }

    fn profiles_dir(&self) -> PathBuf {
        self.dir.join("profiles")
    }

    fn claude_functions_file(&self) -> PathBuf {
        self.dir.join(if cfg!(windows) { "claude-functions.ps1" } else { "claude-functions" })
    }

    fn profile_launcher_file(&self, name: &str) -> PathBuf {
        self.profiles_dir().join(if cfg!(windows) { format!("{name}.ps1") } else { name.to_string() })
    }

    /// 프로파일 별칭 함수를 정의하는 셸 스니펫 (zsh · bash). `claude` 는 항상 기본 실행기를 부른다
    #[cfg(not(windows))]
    fn profile_functions(&self, profiles: &[ClaudeProfile]) -> String {
        let mut out = String::from("# thuminal claude 프로파일 함수 (데몬이 만든 파일이다. 고치지 않는다)\n");
        out.push_str(r#"if [ -n "${THUMINAL_CLAUDE_LAUNCH-}" ] && [ -x "$THUMINAL_CLAUDE_LAUNCH" ]; then
  function claude { "$THUMINAL_CLAUDE_LAUNCH" "$@"; }
"#);
        let mut names = std::collections::BTreeSet::new();
        let mut aliases = std::collections::BTreeSet::new();
        for p in profiles {
            if !valid_profile_name(&p.name) || !valid_profile_alias(&p.alias) || !names.insert(p.name.clone()) || !aliases.insert(p.alias.clone()) {
                continue;
            }
            out.push_str(&format!("  function {} {{ \"${{THUMINAL_CLAUDE_PROFILES}}/{}\" \"$@\"; }}\n", p.alias, p.name));
        }
        out.push_str("fi\n");
        out
    }

    /// 프로파일 별칭 함수를 정의하는 PowerShell 스니펫. `claude` 는 항상 기본 실행기를 부른다
    #[cfg(windows)]
    fn profile_functions(&self, profiles: &[ClaudeProfile]) -> String {
        let mut out = String::from("# thuminal claude 프로파일 함수 (데몬이 만든 파일이다. 고치지 않는다)\n");
        out.push_str(r#"if ($env:THUMINAL_CLAUDE_LAUNCH -and (Test-Path -LiteralPath $env:THUMINAL_CLAUDE_LAUNCH)) {
  function global:claude { & $env:THUMINAL_CLAUDE_LAUNCH @args }
"#);
        let mut names = std::collections::BTreeSet::new();
        let mut aliases = std::collections::BTreeSet::new();
        for p in profiles {
            if !valid_profile_name(&p.name) || !valid_profile_alias(&p.alias) || !names.insert(p.name.clone()) || !aliases.insert(p.alias.clone()) {
                continue;
            }
            out.push_str(&format!(
                "  function global:{} {{ & (Join-Path $env:THUMINAL_CLAUDE_PROFILES '{}.ps1') @args }}\n",
                p.alias, p.name
            ));
        }
        out.push_str("}\n");
        out
    }

    /// 프로파일 별칭 명령이면 그 프로파일 이름을 돌려준다. `claude` 는 여기서 고르지 않는다
    fn profile_for_command(&self, settings: &AgentSettings, command: &[String]) -> Option<String> {
        let first = command.first()?;
        if is_claude(first) {
            return None;
        }
        let name = program_name(first);
        settings
            .profiles
            .iter()
            .find(|p| valid_profile_name(&p.name) && valid_profile_alias(&p.alias) && p.alias.as_str() == name)
            .map(|p| p.name.clone())
    }

    fn write_bytes_atomic(&self, p: &Path, body: impl AsRef<[u8]>, exec: bool) -> std::io::Result<()> {
        let tmp = p.with_extension("tmp");
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&tmp, body)?;
        if exec {
            set_exec(&tmp)?;
        }
        std::fs::rename(&tmp, p)
    }

    fn agy_launcher_file(&self) -> PathBuf {
        self.dir.join("agy-launch")
    }

    fn teams_bin(&self) -> PathBuf {
        self.dir.join("teams-bin")
    }

    fn write_launcher(&self) {
        if let Err(e) = self.build_plugin() {
            warn!(event = "claude_plugin_build_failed", error = %e);
        }
        let settings = self.settings.lock().unwrap().clone();
        let p = self.launcher_file();
        if let Err(e) = self.write_bytes_atomic(&p, self.launcher(), true) {
            warn!(event = "claude_launcher_write_failed", path = %p.display(), error = %e);
        }
        // 프로파일별 실행기. 이름은 파일 이름이 되므로 valid_profile_name 인 것만 쓴다 (같은 이름은 처음 것만)
        let dir = self.profiles_dir();
        let _ = std::fs::create_dir_all(&dir);
        let mut expected = Vec::new();
        let mut names = std::collections::BTreeSet::new();
        for p in &settings.profiles {
            if !valid_profile_name(&p.name) || !valid_profile_alias(&p.alias) || !names.insert(p.name.clone()) {
                warn!(event = "claude_profile_skipped", name = %p.name, alias = %p.alias);
                continue;
            }
            let path = self.profile_launcher_file(&p.name);
            if let Err(e) = self.write_bytes_atomic(&path, self.launcher_for(Some(p)), true) {
                warn!(event = "claude_profile_launcher_write_failed", path = %path.display(), error = %e);
                continue;
            }
            if let Some(name) = path.file_name() {
                expected.push(name.to_os_string());
            }
        }
        // 목록에서 빠진 프로파일 파일은 지운다
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                let name = e.file_name();
                if !expected.contains(&name) {
                    let path = e.path();
                    if path.is_file() || path.is_symlink() {
                        let _ = std::fs::remove_file(path);
                    }
                }
            }
        }
        let funcs = self.profile_functions(&settings.profiles);
        let funcs_path = self.claude_functions_file();
        let body = if cfg!(windows) { format!("\u{feff}{funcs}") } else { funcs };
        if let Err(e) = self.write_bytes_atomic(&funcs_path, body, false) {
            warn!(event = "claude_functions_write_failed", path = %funcs_path.display(), error = %e);
        }
    }

    /// 셸 통합 파일을 쓴다. 데몬이 뜰 때마다 다시 써서 데몬 버전과 늘 맞춘다
    pub fn install(&self) {
        let write = |rel: &str, body: &str| {
            let p = self.dir.join(rel);
            if let Some(parent) = p.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            // .ps1 은 BOM 을 붙여야 Windows PowerShell 5.1 이 UTF-8 로 읽는다 (launcher 와 같다)
            let body = if rel.ends_with(".ps1") { format!("\u{feff}{body}") } else { body.to_string() };
            if let Err(e) = std::fs::write(&p, body) {
                warn!(event = "shell_integration_write_failed", path = %p.display(), error = %e);
            }
        };
        write("zsh/.zshenv", ZSHENV);
        write("bash/rc", BASHRC);
        write("pwsh/profile.ps1", PWSH_PROFILE);
        write("teams-bin/tmux", TMUX_SHIM);
        let _ = set_exec(&self.teams_bin().join("tmux"));
        #[cfg(unix)]
        {
            write("agy-launch", AGY_LAUNCH);
            let _ = set_exec(&self.agy_launcher_file());
        }
        #[cfg(windows)]
        self.install_tmux_exe();
        self.write_launcher();
        info!(event = "shell_integration_ready", claude_plugin = ?self.claude_plugin);
    }

    /// Windows 가짜 tmux: claude 는 `tmux` 를 실행 파일로 찾으므로(sh 스크립트 · .cmd 는 인자가 cmd 를 거치며 깨진다)
    /// CLI 사본을 `teams-bin\tmux.exe` 로 둔다. CLI 는 자기 이름이 tmux 면 `thuminal tmux` 로 동작한다.
    /// 크기와 바뀐 때가 같으면 다시 쓰지 않는다 (팀원이 쓰는 중이면 잠겨 있어 덮어쓰지 못한다)
    #[cfg(windows)]
    fn install_tmux_exe(&self) {
        let Some(cli) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("thuminal.exe"))).filter(|p| p.is_file()) else { return };
        let dest = self.teams_bin().join("tmux.exe");
        let stamp = |p: &Path| std::fs::metadata(p).ok().map(|m| (m.len(), m.modified().ok()));
        if stamp(&cli).is_some_and(|a| stamp(&dest).is_some_and(|b| a.0 == b.0 && a.1 <= b.1)) {
            return;
        }
        if let Err(e) = std::fs::copy(&cli, &dest) {
            warn!(event = "tmux_shim_copy_failed", path = %dest.display(), error = %e);
        }
    }

    /// 새 세션에 넣을 환경 변수와, 기본 셸이면 셸 명령을 정한다.
    /// `command` 가 비면 사용자 로그인 셸을 띄우는 자리다.
    pub fn apply(&self, command: &mut Vec<String>, env: &mut BTreeMap<String, String>) {
        if let Some(p) = &self.claude_plugin {
            env.insert("THUMINAL_CLAUDE_PLUGIN".into(), p.to_string_lossy().into_owned());
        }
        env.insert("THUMINAL_CLAUDE_LAUNCH".into(), self.launcher_file().to_string_lossy().into_owned());
        env.insert("THUMINAL_CLAUDE_PROFILES".into(), self.profiles_dir().to_string_lossy().into_owned());
        env.insert("THUMINAL_CLAUDE_FUNCTIONS".into(), self.claude_functions_file().to_string_lossy().into_owned());
        #[cfg(unix)]
        {
            env.insert("THUMINAL_AGY_LAUNCH".into(), self.agy_launcher_file().to_string_lossy().into_owned());
            // `term new -- agy …` 도 실행기로 띄운다
            if command.first().is_some_and(|c| program_name(c) == "agy") {
                command[0] = self.agy_launcher_file().to_string_lossy().into_owned();
            }
        }
        // `term new -- claude …` / 프로파일 별칭 명령을 실행기로 띄운다
        let settings = self.settings.lock().unwrap().clone();
        let selected = self.profile_for_command(&settings, command);
        if let Some(name) = selected.as_deref() {
            let launcher = self.profile_launcher_file(name).to_string_lossy().into_owned();
            #[cfg(windows)]
            {
                let rest = command.split_off(1);
                *command = [powershell(), "-NoLogo".into(), "-NoProfile".into(), "-ExecutionPolicy".into(), "Bypass".into(), "-File".into(), launcher]
                    .into_iter()
                    .chain(rest)
                    .collect();
            }
            #[cfg(not(windows))]
            {
                command[0] = launcher;
            }
        } else if command.first().is_some_and(|c| is_claude(c)) {
            let launcher = self.launcher_file().to_string_lossy().into_owned();
            #[cfg(windows)]
            {
                let rest = command.split_off(1);
                *command = [powershell(), "-NoLogo".into(), "-NoProfile".into(), "-ExecutionPolicy".into(), "Bypass".into(), "-File".into(), launcher]
                    .into_iter()
                    .chain(rest)
                    .collect();
            }
            #[cfg(not(windows))]
            {
                command[0] = launcher;
            }
        }
        // `term new -- zsh` 처럼 셸 이름 하나만 주면 그 셸에도 셸 통합을 넣는다
        let explicit = match command.as_slice() {
            [one] if matches!(one.rsplit('/').next(), Some("zsh" | "bash")) => Some(one.clone()),
            _ => None,
        };
        if !command.is_empty() && explicit.is_none() {
            return;
        }
        #[cfg(windows)]
        if explicit.is_none() {
            let profile = self.dir.join("pwsh/profile.ps1").to_string_lossy().into_owned();
            *command = vec![
                powershell(),
                "-NoLogo".into(),
                "-ExecutionPolicy".into(),
                "Bypass".into(),
                "-NoExit".into(),
                "-Command".into(),
                format!(". {}", ps_quote(&profile)),
            ];
            return;
        }
        let shell = explicit.unwrap_or_else(|| std::env::var("SHELL").unwrap_or_default());
        match shell.rsplit('/').next() {
            Some("zsh") => {
                if let Ok(orig) = std::env::var("ZDOTDIR") {
                    env.insert("THUMINAL_ZDOTDIR_ORIG".into(), orig);
                }
                env.insert("ZDOTDIR".into(), self.dir.join("zsh").to_string_lossy().into_owned());
            }
            Some("bash") => {
                *command = vec![shell.clone(), "--rcfile".into(), self.dir.join("bash/rc").to_string_lossy().into_owned(), "-i".into()];
            }
            _ => {}
        }
    }
}

/// 프로파일의 사용량 조회 주소. `usage_url` 이 비면 OpenCode Go 의 anthropic base URL 에서 추측한다.
/// 다른 공급자는 `usage_url` 을 직접 적어야 한다
fn profile_usage_url(p: &ClaudeProfile) -> Option<String> {
    let explicit = p.usage_url.trim();
    if !explicit.is_empty() {
        return Some(explicit.to_string());
    }
    let base = p.base_url.trim().trim_end_matches('/');
    let root = base.strip_suffix("/anthropic")?;
    root.ends_with("/inference/go").then(|| format!("{root}/v1/usage"))
}

/// 프로파일의 기본 모델. `model` 이 비면 불러온 모델 목록의 첫 id
fn effective_model(p: &ClaudeProfile) -> &str {
    let model = p.model.trim();
    if !model.is_empty() {
        return model;
    }
    p.models.iter().map(|m| m.id.trim()).find(|id| !id.is_empty()).unwrap_or("")
}

/// 프로파일에 불러온 모델 목록을 Claude Code `modelPicker` 로. 기본 4종을 지우고 이 줄들만 `/model` 에 띄운다
fn model_picker_settings(p: &ClaudeProfile) -> Option<serde_json::Value> {
    let mut options = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for m in &p.models {
        let id = m.id.trim();
        if id.is_empty() || !seen.insert(id.to_string()) {
            continue;
        }
        let mut row = serde_json::Map::new();
        row.insert("model".into(), serde_json::Value::String(id.to_string()));
        let name = m.name.trim();
        if !name.is_empty() && name != id {
            row.insert("label".into(), serde_json::Value::String(name.to_string()));
        }
        let description = m.description.trim();
        if !description.is_empty() {
            row.insert("description".into(), serde_json::Value::String(description.to_string()));
        }
        options.push(serde_json::Value::Object(row));
    }
    if options.is_empty() {
        return None;
    }
    Some(serde_json::json!({ "replaceBuiltInOptions": true, "options": options }))
}

/// claude `--settings` 에 줄 상태 줄 설정. 명령의 `$THUMINAL_CLI` 는 claude 가 명령을 돌릴 때 세션 환경에서 풀린다.
/// 사용자가 정한 다시 그리기 주기(`refreshInterval`) · 여백(`padding`)은 그대로 옮긴다
fn statusline_settings() -> String {
    let mut line = serde_json::json!({ "type": "command", "command": "\"$THUMINAL_CLI\" agent statusline" });
    let dir = std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from).or_else(|| thuminal_protocol::paths::user_home().map(|h| h.join(".claude")));
    let user: serde_json::Value = dir.and_then(|d| std::fs::read(d.join("settings.json")).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    for key in ["refreshInterval", "padding"] {
        if let Some(v) = user.pointer(&format!("/statusLine/{key}")).filter(|v| v.is_number()) {
            line[key] = v.clone();
        }
    }
    serde_json::json!({ "statusLine": line }).to_string()
}

/// SKILL.md 머리(`---` 사이)에서 `key: 값` 을 읽는다. 따옴표는 벗기고, 여러 줄 값(`>-`, `|` 처럼 다음 줄들을
/// 들여 쓴 것)은 한 줄로 잇는다
fn frontmatter(md: &str, key: &str) -> Option<String> {
    let body = md.strip_prefix("---")?;
    let head = &body[..body.find("\n---")?];
    let mut lines = head.lines().skip_while(|l| l.strip_prefix(key).and_then(|r| r.strip_prefix(':')).is_none());
    let v = lines.next()?[key.len() + 1..].trim();
    if matches!(v, ">" | ">-" | ">+" | "|" | "|-" | "|+") {
        let parts: Vec<&str> = lines.take_while(|l| l.is_empty() || l.starts_with(' ') || l.starts_with('\t')).map(str::trim).filter(|l| !l.is_empty()).collect();
        return Some(parts.join(" "));
    }
    Some(v.trim_matches(|c| c == '"' || c == '\'').to_string())
}

/// 사용자 로그인 셸의 PATH 에서 찾을 수 있는 명령만 돌려준다.
/// PATH 를 .zshrc 에서 정하는 사람이 많아 대화형 로그인 셸(-ilc)로 묻는다. 3초 안에 답이 없으면 빈 목록이다.
pub fn find_commands(names: &[String]) -> Vec<String> {
    let names: Vec<&String> = names.iter().filter(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')).collect();
    if names.is_empty() {
        return Vec::new();
    }
    find_in_shell(&names)
}

/// Windows 는 로그인 셸이 PATH 를 바꾸는 일이 드물어 데몬의 PATH 에서 PATHEXT 확장자를 붙여 찾는다
#[cfg(windows)]
fn find_in_shell(names: &[&String]) -> Vec<String> {
    let dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    let exts: Vec<String> = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into()).split(';').map(str::to_lowercase).collect();
    names.iter().filter(|n| dirs.iter().any(|d| exts.iter().any(|e| d.join(format!("{n}{e}")).is_file()))).map(|n| n.to_string()).collect()
}

#[cfg(not(windows))]
fn find_in_shell(names: &[&String]) -> Vec<String> {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
    let script = r#"for c in "$@"; do command -v -- "$c" >/dev/null 2>&1 && printf 'thuminal-found:%s\n' "$c"; done"#;
    let child = std::process::Command::new(&shell)
        .args(["-ilc", script, "sh"])
        .args(names.iter().map(|s| s.as_str()))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn();
    let Ok(mut child) = child else { return Vec::new() };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(std::time::Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                return Vec::new();
            }
        }
    }
    let mut out = String::new();
    if let Some(mut so) = child.stdout.take() {
        let _ = std::io::Read::read_to_string(&mut so, &mut out);
    }
    out.lines().filter_map(|l| l.strip_prefix("thuminal-found:")).filter(|n| names.iter().any(|x| x.as_str() == *n)).map(str::to_string).collect()
}

// 유닉스 셸(sh · 실행 비트)을 쓰는 시험이다
#[cfg(all(test, unix))]
mod find_tests {
    #[test]
    fn finds_sh_but_not_nonsense() {
        let found = super::find_commands(&["sh".into(), "thuminal-no-such-cmd".into(), "bad name".into()]);
        assert_eq!(found, vec!["sh".to_string()]);
    }
}

// 유닉스 셸(sh · 실행 비트)을 쓰는 시험이다
#[cfg(all(test, unix))]
mod launcher_tests {
    use super::*;

    /// 가짜 claude 를 PATH 에 두고 실행기를 돌려, claude 가 받은 인자와 팀 환경을 돌려준다
    fn run(shell: &ShellIntegration, home: &Path, extra_env: &[(&str, &str)]) -> String {
        let bin = home.join("fakebin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("claude"), "#!/bin/sh\necho \"$* | TMUX_PANE=${TMUX_PANE-} TEAMS=${CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS-}\"\n").unwrap();
        set_exec(&bin.join("claude")).unwrap();
        let mut command = vec!["claude".to_string(), "--resume".into(), "x".into()];
        shell.apply(&mut command, &mut BTreeMap::new());
        let out = std::process::Command::new(&command[0])
            .args(&command[1..])
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .env_remove("THUMINAL_SESSION_ID")
            .env_remove("THUMINAL_CLI")
            .env_remove("CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS")
            .envs(extra_env.iter().copied())
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    #[test]
    fn launcher_follows_settings() {
        let home = tempfile::tempdir().unwrap();
        let plugin = home.path().join("plugin");
        std::fs::create_dir_all(&plugin).unwrap();
        let shell = ShellIntegration::new(home.path(), Some(plugin.clone()));
        shell.install();
        // 원본 대신 데몬이 짠 플러그인 폴더를 얹는다
        let p = home.path().join("shell/claude-plugin").to_string_lossy().into_owned();
        let in_session = [("THUMINAL_SESSION_ID", "7"), ("THUMINAL_CLI", "/x/thuminal")];
        // 세션 안에서는 상태 줄 명령을 thuminal 것으로 건다 (세션 밖에서는 걸지 않는다)
        let st = statusline_settings();
        assert!(st.contains(r#""command":"\"$THUMINAL_CLI\" agent statusline""#), "{st}");

        // 기본: 권한 확인 없이 + 팀 (세션 안에서만 tmux 흉내)
        assert_eq!(
            run(&shell, home.path(), &in_session),
            format!("--settings {st} --plugin-dir {p} --teammate-mode auto --dangerously-skip-permissions --resume x | TMUX_PANE=%7 TEAMS=1")
        );
        assert_eq!(run(&shell, home.path(), &[]), format!("--plugin-dir {p} --dangerously-skip-permissions --resume x | TMUX_PANE= TEAMS=1"));

        let mut off = AgentSettings::default();
        off.claude.skip_permissions = false;
        off.claude.teams = false;
        shell.set_settings(off.clone());
        assert_eq!(run(&shell, home.path(), &in_session), format!("--settings {st} --plugin-dir {p} --resume x | TMUX_PANE= TEAMS="));
        // 데몬이 다시 떠도 남는다
        assert_eq!(ShellIntegration::new(home.path(), None).settings(), off);
    }

    #[test]
    fn agy_launcher_reports_start_and_end() {
        let home = tempfile::tempdir().unwrap();
        let shell = ShellIntegration::new(home.path(), None);
        shell.install();
        let bin = home.path().join("fakebin");
        std::fs::create_dir_all(&bin).unwrap();
        let log = home.path().join("log");
        // 가짜 agy 는 인자와 받은 세션 표시를, 가짜 CLI 는 불린 인자를 적는다
        std::fs::write(bin.join("agy"), format!("#!/bin/sh\necho \"agy $* AGY_SESSION=${{THUMINAL_AGY_SESSION-}}\" >> {}\nexit 3\n", log.display())).unwrap();
        std::fs::write(bin.join("cli"), format!("#!/bin/sh\necho \"cli $*\" >> {}\n", log.display())).unwrap();
        set_exec(&bin.join("agy")).unwrap();
        set_exec(&bin.join("cli")).unwrap();
        let mut command = vec!["agy".to_string(), "-c".into()];
        let mut env = BTreeMap::new();
        shell.apply(&mut command, &mut env);
        assert_eq!(command[0], env["THUMINAL_AGY_LAUNCH"]);
        let run = |extra: &[(&str, &str)]| {
            let _ = std::fs::remove_file(&log);
            let out = std::process::Command::new(&command[0])
                .args(&command[1..])
                .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
                .env_remove("THUMINAL_SESSION_ID")
                .env_remove("THUMINAL_CLI")
                .env_remove("THUMINAL_AGY_SESSION")
                .env_remove("CLAUDECODE")
                .envs(extra.iter().copied())
                .output()
                .unwrap();
            (out.status.code(), std::fs::read_to_string(&log).unwrap_or_default())
        };
        let cli = bin.join("cli").to_string_lossy().into_owned();
        let (code, got) = run(&[("THUMINAL_SESSION_ID", "7"), ("THUMINAL_CLI", &cli)]);
        assert_eq!(code, Some(3), "agy 의 종료 코드를 그대로 낸다");
        assert_eq!(got, "cli agent agy-start -- -c\nagy -c AGY_SESSION=7\ncli agent report --kind agy --event SessionEnd\n");
        // 세션 밖, claude 가 부른 agy 는 그대로 띄운다
        assert_eq!(run(&[]).1, "agy -c AGY_SESSION=\n");
        assert_eq!(run(&[("THUMINAL_SESSION_ID", "7"), ("THUMINAL_CLI", &cli), ("CLAUDECODE", "1")]).1, "agy -c AGY_SESSION=\n");
    }

    #[test]
    fn plugin_drops_disabled_skills() {
        let home = tempfile::tempdir().unwrap();
        let plugin = home.path().join("plugin");
        for (name, desc) in [("new-work", ">-\n  새 브랜치를 따고\n  claude 를 띄운다\nargument-hint: x"), ("agenda-picker", "\"안건 고르기\"")] {
            std::fs::create_dir_all(plugin.join("skills").join(name)).unwrap();
            std::fs::write(plugin.join("skills").join(name).join("SKILL.md"), format!("---\nname: {name}\ndescription: {desc}\n---\n\n본문\n")).unwrap();
        }
        std::fs::create_dir_all(plugin.join("hooks")).unwrap();
        std::fs::write(plugin.join("hooks/report.sh"), "#!/bin/sh\n").unwrap();
        let shell = ShellIntegration::new(home.path(), Some(plugin.clone()));
        shell.install();

        let names = |s: &ShellIntegration| s.skills().into_iter().map(|k| (k.name, k.description)).collect::<Vec<_>>();
        assert_eq!(names(&shell), [("agenda-picker".to_string(), "안건 고르기".to_string()), ("new-work".into(), "새 브랜치를 따고 claude 를 띄운다".into())]);
        let built = home.path().join("shell/claude-plugin");
        let listed = || {
            let mut v: Vec<String> = std::fs::read_dir(built.join("skills")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
            v.sort();
            v
        };
        assert_eq!(listed(), ["agenda-picker", "new-work"]);
        assert!(built.join("hooks/report.sh").exists(), "스킬 말고는 원본으로 가는 링크다");
        assert!(built.join("skills/new-work/SKILL.md").exists());

        let mut s = AgentSettings::default();
        s.claude.disabled_skills = vec!["agenda-picker".into()];
        shell.set_settings(s.clone());
        assert_eq!(listed(), ["new-work"]);
        // 옛 skills.<번호> 는 남지 않는다
        let gens = std::fs::read_dir(&built).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().starts_with("skills.")).count();
        assert_eq!(gens, 1);

        s.claude.disabled_skills.clear();
        shell.set_settings(s);
        assert_eq!(listed(), ["agenda-picker", "new-work"]);
    }

    #[test]
    fn claude_profiles_launcher_and_functions() {
        let home = tempfile::tempdir().unwrap();
        let token = home.path().join("api-key");
        std::fs::write(&token, "secret-token\n").unwrap();
        let shell = ShellIntegration::new(home.path(), None);
        let mut s = AgentSettings::default();
        s.profiles = vec![ClaudeProfile {
            name: "go".into(),
            label: "OpenCode Go".into(),
            alias: "qgo".into(),
            base_url: "https://example.test/anthropic".into(),
            model: "m-1".into(),
            auth_token_file: token.to_string_lossy().into_owned(),
            statusline: "alt-statusline go".into(),
            usage_url: "https://example.test/usage".into(),
            args: vec!["--mcp-config".into(), "/mcp.json".into()],
            env: BTreeMap::from([("EXTRA".to_string(), "v".to_string()), ("ANTHROPIC_DEFAULT_OPUS_MODEL".to_string(), "override".to_string())]),
            ..Default::default()
        }];
        shell.set_settings(s.clone());
        let launcher = home.path().join("shell/profiles/go");
        assert!(launcher.is_file());
        // 팀원 세션에도 같은 프로필 환경을 넘긴다
        let penv = shell.profile_env("go");
        assert_eq!(penv.get("THUMINAL_AGENT_PROFILE").map(String::as_str), Some("go"));
        assert_eq!(penv.get("THUMINAL_STATUSLINE_COMMAND").map(String::as_str), Some("alt-statusline go"));
        assert_eq!(penv.get("THUMINAL_USAGE_URL").map(String::as_str), Some("https://example.test/usage"));
        assert_eq!(penv.get("ANTHROPIC_BASE_URL").map(String::as_str), Some("https://example.test/anthropic"));
        assert_eq!(penv.get("ANTHROPIC_MODEL").map(String::as_str), Some("m-1"));
        assert_eq!(penv.get("ANTHROPIC_DEFAULT_OPUS_MODEL").map(String::as_str), Some("override"));
        assert_eq!(penv.get("CLAUDE_CODE_SUBAGENT_MODEL").map(String::as_str), Some("m-1"));
        assert_eq!(penv.get("EXTRA").map(String::as_str), Some("v"));
        assert_eq!(penv.get("ANTHROPIC_AUTH_TOKEN").map(String::as_str), Some("secret-token"));
        assert!(shell.profile_env("missing").is_empty());
        let funcs = std::fs::read_to_string(home.path().join("shell/claude-functions")).unwrap();
        assert!(funcs.contains("function qgo"), "{funcs}");
        assert!(!funcs.contains("shift"), "claude 서브커맨드 떼기 로직이 없어야 한다: {funcs}");

        // `claude go …` 는 프로파일로 가지 않는다 (별칭만 프로파일을 고른다). 기본 실행기가 받는다
        let mut plain = vec!["claude".to_string(), "go".into(), "--resume".into(), "x".into()];
        let mut env = BTreeMap::new();
        shell.apply(&mut plain, &mut env);
        assert_eq!(plain, vec![home.path().join("shell/claude-launch").to_string_lossy().into_owned(), "go".into(), "--resume".into(), "x".into()]);
        assert!(env.contains_key("THUMINAL_CLAUDE_PROFILES"));

        // 별칭 명령이 프로파일 실행기로 간다
        let mut command = vec!["qgo".to_string(), "--resume".into(), "x".into()];
        shell.apply(&mut command, &mut BTreeMap::new());
        assert_eq!(command, vec![launcher.to_string_lossy().into_owned(), "--resume".into(), "x".into()]);

        // 가짜 claude 로 실행해 프로파일 env · args 를 본다
        let bin = home.path().join("fakebin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(
            bin.join("claude"),
            "#!/bin/sh\necho \"$* | BASE=${ANTHROPIC_BASE_URL-} MODEL=${ANTHROPIC_MODEL-} HAIKU=${ANTHROPIC_DEFAULT_HAIKU_MODEL-} OPUS=${ANTHROPIC_DEFAULT_OPUS_MODEL-} EXTRA=${EXTRA-} TOKEN=${ANTHROPIC_AUTH_TOKEN-} STATUS=${THUMINAL_STATUSLINE_COMMAND-} PROFILE=${THUMINAL_AGENT_PROFILE-} USAGE=${THUMINAL_USAGE_URL-} APIKEY=${ANTHROPIC_API_KEY-}\"\n",
        )
        .unwrap();
        set_exec(&bin.join("claude")).unwrap();
        let out = std::process::Command::new(&command[0])
            .args(&command[1..])
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env("ANTHROPIC_API_KEY", "old-key")
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .env_remove("THUMINAL_SESSION_ID")
            .env_remove("THUMINAL_CLI")
            .env_remove("ANTHROPIC_BASE_URL")
            .env_remove("ANTHROPIC_MODEL")
            .env_remove("ANTHROPIC_AUTH_TOKEN")
            .env_remove("THUMINAL_STATUSLINE_COMMAND")
            .env_remove("THUMINAL_AGENT_PROFILE")
            .env_remove("THUMINAL_USAGE_URL")
            .output()
            .unwrap();
        let got = String::from_utf8(out.stdout).unwrap().trim().to_string();
        assert!(got.contains("--mcp-config /mcp.json --dangerously-skip-permissions --resume x"), "{got}");
        assert!(got.contains("BASE=https://example.test/anthropic MODEL=m-1 HAIKU=m-1 OPUS=override EXTRA=v"), "{got}");
        assert!(got.contains("TOKEN=secret-token STATUS=alt-statusline go PROFILE=go USAGE=https://example.test/usage APIKEY="), "{got}");
    }

    #[test]
    fn structured_claude_spawn_uses_profile_plan() {
        let home = tempfile::tempdir().unwrap();
        let token = home.path().join("api-key");
        std::fs::write(&token, "secret-token\n").unwrap();
        let shell = ShellIntegration::new(home.path(), None);
        let mut s = AgentSettings::default();
        s.profiles = vec![ClaudeProfile {
            name: "go".into(),
            alias: "qgo".into(),
            base_url: "https://example.test/anthropic".into(),
            model: "m-1".into(),
            auth_token_file: token.to_string_lossy().into_owned(),
            args: vec!["--mcp-config".into(), "/mcp.json".into()],
            env: BTreeMap::from([("EXTRA".to_string(), "v".to_string())]),
            ..Default::default()
        }];
        shell.set_settings(s);
        let base = BTreeMap::from([
            ("PATH".to_string(), "/usr/bin".to_string()),
            ("THUMINAL_SESSION_ID".to_string(), "7".to_string()),
            ("THUMINAL_CLI".to_string(), "/x/thuminal".to_string()),
        ]);
        let profile = shell.profile("go").unwrap();
        let spawn = shell.claude_spawn(Some(&profile), &base);
        assert_eq!(spawn.env.get("THUMINAL_AGENT_PROFILE").map(String::as_str), Some("go"));
        assert_eq!(spawn.env.get("ANTHROPIC_MODEL").map(String::as_str), Some("m-1"));
        assert_eq!(spawn.env.get("ANTHROPIC_AUTH_TOKEN").map(String::as_str), Some("secret-token"));
        assert_eq!(spawn.env.get("EXTRA").map(String::as_str), Some("v"));
        assert_eq!(spawn.env.get("TMUX_PANE").map(String::as_str), Some("%7"));
        assert!(spawn.remove.iter().any(|k| k == "ANTHROPIC_API_KEY"));
        for arg in ["--mcp-config", "/mcp.json", "--output-format", "--replay-user-messages", "--dangerously-skip-permissions"] {
            assert!(spawn.args.iter().any(|a| a == arg), "빠진 인자: {arg} / {:?}", spawn.args);
        }
        assert!(spawn.args.windows(2).any(|w| w[0] == "--output-format" && w[1] == "stream-json"));
        let plain = shell.claude_spawn(None, &base);
        assert!(plain.remove.iter().any(|k| k == "THUMINAL_AGENT_PROFILE"));
        assert!(plain.args.windows(2).any(|w| w[0] == "--permission-mode" && w[1] == "bypassPermissions"));
    }

    #[test]
    fn profile_usage_url_guesses_opencode_go() {
        let go = ClaudeProfile { base_url: "https://opencode.ai/inference/go/anthropic".into(), ..Default::default() };
        assert_eq!(profile_usage_url(&go).as_deref(), Some("https://opencode.ai/inference/go/v1/usage"));
        let explicit = ClaudeProfile { base_url: "https://example.test/anthropic".into(), usage_url: "https://example.test/usage".into(), ..Default::default() };
        assert_eq!(profile_usage_url(&explicit).as_deref(), Some("https://example.test/usage"));
        let other = ClaudeProfile { base_url: "https://example.test/anthropic".into(), ..Default::default() };
        assert_eq!(profile_usage_url(&other), None);
    }

    #[test]
    fn profile_model_picker_replaces_builtin_models() {
        let home = tempfile::tempdir().unwrap();
        let shell = ShellIntegration::new(home.path(), None);
        let mut s = AgentSettings::default();
        s.profiles = vec![ClaudeProfile {
            name: "go".into(),
            alias: "qgo".into(),
            models: vec![
                thuminal_protocol::ClaudeProfileModel { id: "m-1".into(), name: "Model One".into(), description: "first model".into() },
                thuminal_protocol::ClaudeProfileModel { id: "m-2".into(), name: "".into(), description: "".into() },
            ],
            ..Default::default()
        }];
        shell.set_settings(s);
        let script = std::fs::read_to_string(home.path().join("shell/profiles/go")).unwrap();
        assert!(script.contains("export ANTHROPIC_MODEL='m-1'"), "모델이 비면 목록 첫 모델을 기본으로 쓴다: {script}");
        assert!(script.contains("\"replaceBuiltInOptions\":true"), "{script}");
        assert!(script.contains("\"model\":\"m-1\""), "{script}");
        assert!(script.contains("\"label\":\"Model One\""), "{script}");
        assert!(script.contains("\"description\":\"first model\""), "{script}");
        assert!(script.contains("\"model\":\"m-2\""), "{script}");
    }
}

#[cfg(all(test, unix))]
mod prompt_tests {
    use super::prompt_arg;

    #[test]
    fn prompt_becomes_one_argument() {
        for (text, want) in [
            ("로그인이 왜 풀려?\r\n'refresh' 를 봐 줘 $HOME `ls`", "로그인이 왜 풀려?\n'refresh' 를 봐 줘 $HOME `ls`"),
            // 하위 명령 · 옵션으로 읽히지 않게 앞을 띄우고, 자동 완성을 부르는 탭은 빈칸으로
            ("update", " update"),
            ("--help 를 고쳐", " --help 를 고쳐"),
            ("a\tb\u{1b}c", "a bc"),
        ] {
            let out = std::process::Command::new("sh").arg("-c").arg(format!("printf %s {}", prompt_arg(text))).output().unwrap();
            assert_eq!(String::from_utf8_lossy(&out.stdout), want);
        }
    }
}
