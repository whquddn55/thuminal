//! `thuminal agent profile …`: claude 프로파일 목록 · 등록 · 고치기 · 지우기 · 모델 불러오기.
//!
//! 프로파일 이름 하나가 곧 셸에서 치는 명령이다. 데몬의 에이전트 설정(`agent-settings.json`)을
//! 읽어 바꾸고 `set_agent_settings` 로 돌려준다. 데몬이 실행기와 셸 함수를 다시 쓰므로
//! 바뀐 프로파일은 다음 `claude` 호출부터 적용된다.

use clap::{Args, Subcommand};
use thuminal_client::Client;
use thuminal_protocol::{
    AgentSettings, CLAUDE_PROFILE_MODELS_PROTOCOL_MINOR, ClaudeProfile, Request, Response,
    valid_profile_alias,
};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

#[derive(Subcommand)]
pub enum ProfileCmd {
    /// 등록한 claude 프로파일 목록
    Ls {
        #[arg(long)]
        json: bool,
    },
    /// 새 claude 프로파일을 등록한다. 이름이 셸에서 치는 명령이 된다 (예: qlaude, qgo)
    Add {
        /// 프로파일 이름이자 셸 명령 (예: qlaude, qgo)
        name: String,
        #[command(flatten)]
        opts: ProfileOpts,
    },
    /// 프로파일을 고친다. 준 항목만 바꾼다
    Set {
        /// 고칠 프로파일 이름
        name: String,
        #[command(flatten)]
        opts: ProfileOpts,
    },
    /// 프로파일을 지운다
    Rm {
        /// 지울 프로파일 이름
        name: String,
    },
    /// 공급자의 모델 목록 API에서 모델을 불러와 프로파일에 저장한다
    Models {
        /// 대상 프로파일 이름
        name: String,
        /// 불러온 모델 목록을 비운다
        #[arg(long)]
        clear: bool,
    },
}

#[derive(Args, Debug, Default)]
pub struct ProfileOpts {
    /// 새 탭 메뉴와 설정에 보일 이름
    #[arg(long)]
    label: Option<String>,
    /// ANTHROPIC_BASE_URL
    #[arg(long)]
    base_url: Option<String>,
    /// 기본 모델. 정하면 모델 env 들을 채운다
    #[arg(long)]
    model: Option<String>,
    /// ANTHROPIC_AUTH_TOKEN 으로 넣을 값
    #[arg(long)]
    auth_token: Option<String>,
    /// ANTHROPIC_AUTH_TOKEN 을 읽을 파일 (`~/` 는 홈 폴더)
    #[arg(long)]
    auth_token_file: Option<String>,
    /// 상태줄 명령 (비우면 ~/.claude/settings.json)
    #[arg(long)]
    statusline: Option<String>,
    /// 모델 목록을 받을 주소 (비우면 base_url 에서 추측)
    #[arg(long)]
    models_url: Option<String>,
    /// 공급자 사용량 조회 주소 (비우면 OpenCode Go base_url 에서 추측)
    #[arg(long)]
    usage_url: Option<String>,
    /// claude 에 넘길 추가 인자 (여러 번. 고칠 때 하나라도 주면 목록을 바꾼다)
    #[arg(long = "arg", value_name = "ARG", allow_hyphen_values = true)]
    args: Vec<String>,
    /// 환경 변수 KEY=VALUE (여러 번. 고칠 때 `KEY=` 는 그 키를 지운다)
    #[arg(long = "env", value_name = "KEY=VALUE")]
    env: Vec<String>,
}

pub async fn run(c: &Client, cmd: ProfileCmd) -> Res<()> {
    match cmd {
        ProfileCmd::Ls { json } => {
            let profiles = load(c).await?.profiles;
            if json {
                println!("{}", serde_json::to_string_pretty(&profiles)?);
            } else {
                print_table(&profiles);
            }
        }
        ProfileCmd::Add { name, opts } => {
            let name = name.trim().to_string();
            if !valid_profile_alias(&name) {
                return Err(format!(
                    "프로파일 이름으로 쓸 수 없다: {name} (글자·숫자·-·_, 글자나 밑줄로 시작, claude·agy 제외)"
                )
                .into());
            }
            let mut settings = load(c).await?;
            if let Some(old) = settings.profiles.iter().find(|p| p.name == name || p.alias == name) {
                return Err(format!("같은 이름의 프로파일이 이미 있다: {}", old.name).into());
            }
            let mut p = ClaudeProfile {
                name: name.clone(),
                alias: name.clone(),
                ..Default::default()
            };
            apply(&mut p, &opts)?;
            settings.profiles.push(p);
            save(c, settings).await?;
            println!("프로파일 {name} 를 등록했다. 셸에서 {name} 로 띄운다");
        }
        ProfileCmd::Set { name, opts } => {
            let mut settings = load(c).await?;
            let index = find_index(&settings.profiles, &name)?;
            apply(&mut settings.profiles[index], &opts)?;
            save(c, settings).await?;
            println!("프로파일 {name} 를 고쳤다");
        }
        ProfileCmd::Rm { name } => {
            let mut settings = load(c).await?;
            let index = find_index(&settings.profiles, &name)?;
            let removed = settings.profiles.remove(index);
            save(c, settings).await?;
            println!("프로파일 {} 를 지웠다", removed.name);
        }
        ProfileCmd::Models { name, clear } => {
            let minor = match &c.daemon {
                Response::Hello { protocol_minor, .. } => *protocol_minor,
                _ => 0,
            };
            let mut settings = load(c).await?;
            let index = find_index(&settings.profiles, &name)?;
            if clear {
                settings.profiles[index].models.clear();
                save(c, settings).await?;
                println!("프로파일 {name} 의 모델 목록을 비웠다");
            } else {
                if minor < CLAUDE_PROFILE_MODELS_PROTOCOL_MINOR {
                    return Err(
                        "데몬이 이전 버전이라 모델 목록을 불러올 수 없다. 데몬을 다시 시작해 달라"
                            .into(),
                    );
                }
                let profile = settings.profiles[index].clone();
                let Response::ClaudeProfileModels { models } =
                    c.request(Request::ClaudeProfileModels { profile }).await?
                else {
                    return Err("뜻밖의 응답이다".into());
                };
                let p = &mut settings.profiles[index];
                if p.model.trim().is_empty() {
                    if let Some(first) = models.iter().find(|m| !m.id.trim().is_empty()) {
                        p.model = first.id.clone();
                    }
                }
                p.models = models;
                let ids: Vec<String> = p.models.iter().map(|m| m.id.clone()).collect();
                save(c, settings).await?;
                println!("모델 {}개를 불러왔다 ({name}): {}", ids.len(), ids.join(", "));
            }
        }
    }
    Ok(())
}

async fn load(c: &Client) -> Res<AgentSettings> {
    match c.request(Request::GetAgentSettings).await? {
        Response::AgentSettings { settings, .. } => Ok(settings),
        other => Err(format!("뜻밖의 응답: {other:?}").into()),
    }
}

async fn save(c: &Client, settings: AgentSettings) -> Res<()> {
    let Response::AgentSettings { .. } = c.request(Request::SetAgentSettings { settings }).await?
    else {
        return Err("뜻밖의 응답이다".into());
    };
    Ok(())
}

fn find_index(profiles: &[ClaudeProfile], name: &str) -> Res<usize> {
    profiles
        .iter()
        .position(|p| p.name == name || p.alias == name)
        .ok_or_else(|| format!("그런 프로파일이 없다: {name}").into())
}

/// `opts` 에 준 값만 프로파일에 넣는다. 인자·환경 변수는 준 것이 있을 때 그 목록으로 바꾼다
fn apply(p: &mut ClaudeProfile, opts: &ProfileOpts) -> Res<()> {
    if let Some(v) = &opts.label {
        p.label = v.clone();
    }
    if let Some(v) = &opts.base_url {
        p.base_url = v.trim().to_string();
    }
    if let Some(v) = &opts.model {
        p.model = v.trim().to_string();
    }
    if let Some(v) = &opts.auth_token {
        p.auth_token = v.clone();
    }
    if let Some(v) = &opts.auth_token_file {
        p.auth_token_file = v.trim().to_string();
    }
    if let Some(v) = &opts.statusline {
        p.statusline = v.clone();
    }
    if let Some(v) = &opts.models_url {
        p.models_url = v.trim().to_string();
    }
    if let Some(v) = &opts.usage_url {
        p.usage_url = v.trim().to_string();
    }
    if !opts.args.is_empty() {
        p.args = opts.args.clone();
    }
    if !opts.env.is_empty() {
        for item in &opts.env {
            let Some((k, v)) = item.split_once('=') else {
                return Err(format!("환경 변수는 KEY=VALUE 꼴이어야 한다: {item}").into());
            };
            let k = k.trim();
            if !valid_env_key(k) {
                return Err(format!("환경 변수 이름으로 쓸 수 없다: {k}").into());
            }
            if v.is_empty() {
                p.env.remove(k);
            } else {
                p.env.insert(k.to_string(), v.to_string());
            }
        }
    }
    Ok(())
}

fn valid_env_key(k: &str) -> bool {
    let mut chars = k.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn print_table(profiles: &[ClaudeProfile]) {
    if profiles.is_empty() {
        println!("등록한 claude 프로파일이 없다");
        return;
    }
    let rows: Vec<[String; 7]> = profiles
        .iter()
        .map(|p| {
            [
                p.name.clone(),
                p.label.clone(),
                p.base_url.clone(),
                p.model.clone(),
                p.models.len().to_string(),
                if p.auth_token.is_empty() {
                    p.auth_token_file.clone()
                } else {
                    "(직접 입력)".to_string()
                },
                p.statusline.clone(),
            ]
        })
        .collect();
    let head = ["NAME", "LABEL", "BASE_URL", "MODEL", "MODELS", "TOKEN", "STATUSLINE"];
    let mut widths: Vec<usize> = head.iter().map(|h| h.chars().count()).collect();
    for row in &rows {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(cell.chars().count());
        }
    }
    let print_row = |cells: &[String]| {
        let line: Vec<String> = cells
            .iter()
            .enumerate()
            .map(|(i, c)| format!("{:<width$}", c, width = widths[i]))
            .collect();
        println!("{}", line.join("  ").trim_end());
    };
    print_row(&head.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    for row in rows {
        print_row(&row);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_add_options() {
        let opts = ProfileOpts {
            label: Some("OpenCode Go".into()),
            base_url: Some("https://example.test/anthropic".into()),
            auth_token: Some("tok".into()),
            usage_url: Some("https://example.test/usage".into()),
            env: vec!["A=1".into(), "B=".into()],
            args: vec!["--mcp-config".into(), "/x.json".into()],
            ..Default::default()
        };
        let mut p = ClaudeProfile {
            name: "qgo".into(),
            alias: "qgo".into(),
            ..Default::default()
        };
        apply(&mut p, &opts).unwrap();
        assert_eq!(
            (p.name.as_str(), p.alias.as_str(), p.label.as_str()),
            ("qgo", "qgo", "OpenCode Go")
        );
        assert_eq!(
            (p.base_url.as_str(), p.auth_token.as_str()),
            ("https://example.test/anthropic", "tok")
        );
        assert_eq!(p.usage_url, "https://example.test/usage");
        assert_eq!(p.env.get("A").map(String::as_str), Some("1"));
        assert_eq!(p.env.get("B"), None);
        assert_eq!(p.args, ["--mcp-config", "/x.json"]);
    }
}
