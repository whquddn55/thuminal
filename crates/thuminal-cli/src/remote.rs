//! `--host`(`THUMINAL_HOST`): 이 컴퓨터 앱이 등록한 다른 컴퓨터의 데몬에 원격 접속으로 붙는다. 명령은 로컬과 같다.
//!
//! 주소는 앱이 저장한 `hosts.json` 의 것을 쓴다. 같은 Tailscale 계정이면 토큰이 없어도 붙는다. 원격일 때 이 셸 · 이 폴더를 뜻하는 것(대상 생략, `.`, 지금 폴더)은
//! 그 컴퓨터에서 다른 것을 가리키므로 받지 않는다 (같은 세션 번호가 그 컴퓨터의 엉뚱한 칸일 수 있다).

use std::sync::OnceLock;
use std::time::Duration;

use thuminal_client::Client;
use thuminal_protocol::paths::Paths;

type Res<T> = Result<T, Box<dyn std::error::Error>>;

static HOST: OnceLock<Option<String>> = OnceLock::new();

/// 명령 줄 `--host` 가 먼저, 없으면 `THUMINAL_HOST`
pub fn set(flag: Option<String>) {
    let host = flag.or_else(|| std::env::var("THUMINAL_HOST").ok()).filter(|h| !h.is_empty());
    let _ = HOST.set(host);
}

pub fn host() -> Option<&'static str> {
    HOST.get().and_then(|h| h.as_deref())
}

/// 원격이면 `what`(이 셸 · 이 폴더를 뜻하는 것)을 받지 않는다
pub fn local_only(what: &str) -> Res<()> {
    match host() {
        Some(h) => Err(format!("원격 컴퓨터({h})에서는 {what}").into()),
        None => Ok(()),
    }
}

/// 경로 인자: 로컬이면 절대 경로로 풀고, 원격이면 그 컴퓨터 경로라 그대로 둔다
pub fn path_arg(p: &str) -> Res<String> {
    if host().is_some() {
        return Ok(p.to_string());
    }
    Ok(dunce::canonicalize(p).map_err(|e| format!("{p}: {e}"))?.to_string_lossy().into_owned())
}

#[derive(Debug, Clone)]
pub struct HostEntry {
    pub id: String,
    pub name: String,
    pub base: String,
    /// 예전 접속 토큰. 없으면 비어 있다
    pub token: String,
}

pub const NO_HOSTS: &str = "등록한 컴퓨터가 없다 (같은 Tailscale 계정에서 thuminal 원격 접속을 켠 컴퓨터는 앱이 저절로 등록한다)";

/// 앱이 등록한 원격 컴퓨터 (`hosts.json`). 파일이 없으면 빈 목록
pub fn hosts() -> Res<Vec<HostEntry>> {
    let file = Paths::default_home().home.join("hosts.json");
    let Ok(bytes) = std::fs::read(&file) else { return Ok(vec![]) };
    let v: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| format!("{} 을 읽지 못했다: {e}", file.display()))?;
    Ok(v["hosts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|h| {
            Some(HostEntry {
                id: h["id"].as_str()?.to_string(),
                name: h["name"].as_str().unwrap_or_default().to_string(),
                base: h["base"].as_str()?.to_string(),
                token: h["token"].as_str().unwrap_or_default().to_string(),
            })
        })
        .collect())
}

pub fn find(host: &str) -> Res<HostEntry> {
    let list = hosts()?;
    list.iter().find(|h| h.name == host || h.id == host).cloned().ok_or_else(|| {
        let names: Vec<&str> = list.iter().map(|h| h.name.as_str()).collect();
        let known = if names.is_empty() { NO_HOSTS.to_string() } else { format!("등록한 컴퓨터: {}", names.join(", ")) };
        format!("등록한 원격 컴퓨터가 아니다: {host}. {known}").into()
    })
}

pub async fn connect(host: &str) -> Res<Client> {
    let h = find(host)?;
    connect_entry(&h, Duration::from_secs(10)).await
}

pub async fn connect_entry(h: &HostEntry, limit: Duration) -> Res<Client> {
    match tokio::time::timeout(limit, Client::connect_ws(&h.base, &h.token, "cli")).await {
        Ok(c) => Ok(c.map_err(|e| {
            // claude 샌드박스는 네트워크를 막는다
            let hint = if e.to_string().contains("Operation not permitted") { " (샌드박스 안이면 샌드박스 밖에서 실행한다)" } else { "" };
            format!("{}({}) 에 붙지 못했다: {e}{hint}", h.name, h.base)
        })?),
        Err(_) => Err(format!("{}({}) 에 {}초 안에 붙지 못했다", h.name, h.base, limit.as_secs()).into()),
    }
}

/// 붙은 데몬의 프로토콜 부 버전이 `need` 보다 낮으면 무엇을 못 하는지 알린다
pub fn need_minor(c: &Client, need: u32, what: &str) -> Res<()> {
    let (version, _, minor) = c.hello().unwrap_or(("?", 0, 0));
    if minor >= need {
        return Ok(());
    }
    let place = host().map_or("이 컴퓨터".to_string(), |h| format!("{h} 컴퓨터"));
    Err(format!("{place}의 thuminal({version}, 프로토콜 부 버전 {minor})이 옛 버전이라 `{what}` 명령을 쓸 수 없다 (부 버전 {need} 부터). 그 컴퓨터 앱을 업데이트한다").into())
}
