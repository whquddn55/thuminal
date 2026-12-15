//! 프로파일 공급자에서 모델 목록을 불러온다 (`/v1/models`).
//!
//! OpenCode Go는 `/inference/go/v1/models`(OpenAI list 모양 + name·description·limit·type), Anthropic
//! 호환 서버는 `{base}/v1/models`(data[] + display_name), llama-server는 `/v1/models`(data[]/models[])를
//! 준다. `models_url`을 정하면 그 주소를, 비우면 `base_url`에서 `/anthropic`을 뗀 `/v1/models` 등을
//! 차례로 시도해 처음 받은 목록을 공통 모양으로 돌려준다. `/model`에 넣을 수 있는 chat 모델만 남긴다.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::Duration;

use thuminal_protocol::{ClaudeProfile, ClaudeProfileModel, clip_text};

const MAX_MODELS: usize = 500;
const DESCRIPTION_MAX: usize = 300;

/// 프로파일의 모델 목록을 받아 온다. 실패하면 사람이 읽을 오류 글
pub async fn fetch(profile: &ClaudeProfile) -> Result<Vec<ClaudeProfileModel>, String> {
    let urls = candidate_urls(profile);
    if urls.is_empty() {
        return Err("모델 목록 주소가 없어요. base URL 이나 모델 목록 URL 을 적어 주세요".into());
    }
    let token = token_of(profile);
    // reqwest 는 rustls 암호 구현을 고르지 않고 받는다 (push.rs 와 같다)
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder().timeout(Duration::from_secs(6)).build().map_err(|e| e.to_string())?;
    let mut last_error = String::new();
    for url in urls {
        let mut req = client
            .get(&url)
            .header(reqwest::header::ACCEPT, "application/json")
            .header(reqwest::header::USER_AGENT, "Mozilla/5.0")
            .header("anthropic-version", "2023-06-01");
        if let Some(t) = token.as_deref() {
            req = req.header(reqwest::header::AUTHORIZATION, format!("Bearer {t}")).header("x-api-key", t);
        }
        let res = match req.send().await {
            Ok(r) => r,
            Err(e) => {
                last_error = format!("{url}: {e}");
                continue;
            }
        };
        if !res.status().is_success() {
            last_error = format!("{url}: HTTP {}", res.status().as_u16());
            continue;
        }
        let body = match res.json::<serde_json::Value>().await {
            Ok(v) => v,
            Err(e) => {
                last_error = format!("{url}: {e}");
                continue;
            }
        };
        match parse_models(&body) {
            Ok(models) if !models.is_empty() => return Ok(models),
            Ok(_) => last_error = format!("{url}: 모델이 없어요"),
            Err(e) => last_error = format!("{url}: {e}"),
        }
    }
    Err(format!("모델 목록을 받지 못했어요 ({last_error})"))
}

/// 목록을 받아 볼 주소들. `models_url`이 있으면 그것을 먼저 쓴다
pub(crate) fn candidate_urls(profile: &ClaudeProfile) -> Vec<String> {
    fn add(out: &mut Vec<String>, u: String) {
        let u = u.trim().trim_end_matches('/').to_string();
        if !u.is_empty() && !out.contains(&u) {
            out.push(u);
        }
    }
    let mut out = Vec::new();
    let explicit = profile.models_url.trim();
    if !explicit.is_empty() {
        add(&mut out, explicit.to_string());
    }
    let base = profile.base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return out;
    }
    if let Some(root) = base.strip_suffix("/anthropic") {
        add(&mut out, format!("{root}/v1/models"));
    }
    if base.ends_with("/v1") {
        add(&mut out, format!("{base}/models"));
    } else {
        add(&mut out, format!("{base}/v1/models"));
    }
    add(&mut out, format!("{base}/models"));
    if let Ok(url) = reqwest::Url::parse(base)
        && let Some(host) = url.host_str()
    {
        let host = if host.contains(':') && !host.starts_with('[') { format!("[{host}]") } else { host.to_string() };
        let port = url.port().map(|p| format!(":{p}")).unwrap_or_default();
        add(&mut out, format!("{}://{host}{port}/v1/models", url.scheme()));
    }
    out
}

/// 프로파일의 인증 토큰 (직접 값이 파일보다 먼저)
fn token_of(profile: &ClaudeProfile) -> Option<String> {
    let direct = profile.auth_token.trim();
    if !direct.is_empty() {
        return Some(direct.to_string());
    }
    let path = profile.auth_token_file.trim();
    if path.is_empty() {
        return None;
    }
    let path = match path.strip_prefix("~/") {
        Some(rest) => thuminal_protocol::paths::user_home()?.join(rest),
        None => PathBuf::from(path),
    };
    std::fs::read_to_string(path).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// 응답 JSON을 공통 모델 목록으로 바꾼다. OpenAI·Anthropic(`data`) · Ollama(`models`) 모양을 받는다.
/// decision · embedding 모델은 Claude Code `/model`에 쓸 수 없어 뺀다
pub(crate) fn parse_models(body: &serde_json::Value) -> Result<Vec<ClaudeProfileModel>, String> {
    let entries = body
        .get("data")
        .and_then(|v| v.as_array())
        .or_else(|| body.get("models").and_then(|v| v.as_array()))
        .or_else(|| body.as_array())
        .ok_or_else(|| "모델 목록 배열이 없어요".to_string())?;
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for item in entries {
        if matches!(item.get("type").and_then(|v| v.as_str()), Some("decision" | "embedding")) {
            continue;
        }
        if matches!(item.get("recommended_api").and_then(|v| v.as_str()), Some("systemone" | "embeddings")) {
            continue;
        }
        let Some(id) = item
            .get("id")
            .or_else(|| item.get("model"))
            .or_else(|| item.get("name"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if !seen.insert(id.to_string()) {
            continue;
        }
        let name = item
            .get("display_name")
            .or_else(|| item.get("name"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != id)
            .unwrap_or("")
            .to_string();
        let description = item
            .get("description")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|s| clip_text(s, DESCRIPTION_MAX))
            .unwrap_or_default();
        out.push(ClaudeProfileModel { id: id.to_string(), name, description });
        if out.len() >= MAX_MODELS {
            break;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_try_richer_list_first() {
        let go = ClaudeProfile { base_url: "https://opencode.ai/inference/go/anthropic".into(), ..Default::default() };
        let urls = candidate_urls(&go);
        assert_eq!(urls[0], "https://opencode.ai/inference/go/v1/models");
        assert!(urls.contains(&"https://opencode.ai/inference/go/anthropic/v1/models".to_string()));
        let qwen = ClaudeProfile { base_url: "http://100.106.246.64:8080".into(), ..Default::default() };
        assert_eq!(candidate_urls(&qwen)[0].as_str(), "http://100.106.246.64:8080/v1/models");
        let direct = ClaudeProfile {
            base_url: "http://x".into(),
            models_url: "https://example.test/custom/models".into(),
            ..Default::default()
        };
        assert_eq!(candidate_urls(&direct)[0].as_str(), "https://example.test/custom/models");
    }

    #[test]
    fn parses_and_filters_openai_and_anthropic_shapes() {
        let openai = serde_json::json!({"data": [
            {"id": "deepseek-v4.1-flash", "name": "DeepSeek V4.1 Flash 1214", "description": "chat", "type": "chat"},
            {"id": "jev-1.14", "name": "Jev", "type": "decision"},
            {"id": "qwen3-embedding-8b", "name": "Embed", "type": "embedding"},
            {"id": "kimi-k3", "name": "kimi-k3", "type": "chat"},
            {"id": "deepseek-v4.1-flash", "name": "dup", "type": "chat"}
        ]});
        let models = parse_models(&openai).unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!((models[0].id.as_str(), models[0].name.as_str(), models[0].description.as_str()), ("deepseek-v4.1-flash", "DeepSeek V4.1 Flash 1214", "chat"));
        assert_eq!((models[1].id.as_str(), models[1].name.as_str()), ("kimi-k3", ""));
        let anthropic = serde_json::json!({"data": [{"type": "model", "id": "glm-5.3", "display_name": "GLM 5.3", "created_at": "2026-08-14T00:00:00Z"}]});
        let models = parse_models(&anthropic).unwrap();
        assert_eq!((models[0].id.as_str(), models[0].name.as_str()), ("glm-5.3", "GLM 5.3"));
        let ollama = serde_json::json!({"models": [{"name": "Qwen4", "model": "Qwen4"}]});
        let models = parse_models(&ollama).unwrap();
        assert_eq!(models[0].id.as_str(), "Qwen4");
    }
}
