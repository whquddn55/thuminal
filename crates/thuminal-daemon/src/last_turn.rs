//! claude 대화 기록의 끝에서 마지막 턴이 어떻게 끝났는지 읽는다.
//!
//! 껐다 켠 대화(`claude --resume`, `-c`, `/resume`, 데몬 다시 시작)는 SessionStart 훅만 오고 지난 턴이 어떻게 끝났는지는
//! 알려 주지 않는다. 그대로 두면 답을 마친 대화도 막 연 것처럼 보이므로 기록에서 되살린다.
//! - 답을 마쳤다: 마지막 대화 줄이 `assistant` 이고 글로 끝난다
//! - 오류: `isApiErrorMessage` 가 붙은 `assistant` 줄 (모델은 `<synthetic>`)
//! - 멈춤: 멈춤 표시(`[Request interrupted by user`), 또는 일하다 끊긴 것 (도구 호출 · 도구 결과 · 답 없는 사용자 글로 끝난다)
//!
//! 턴이 아닌 줄(서브에이전트, 스킬 본문, 압축 요약, 슬래시 명령과 그 출력, 셸 모드, 백그라운드 작업이 끝났다는 알림)은 건너뛴다.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use serde_json::Value;

use crate::interrupt::{has_mark, parse_rfc3339_ms};

/// 기록 끝에서 읽을 바이트. 이 안에 대화 줄이 없으면(큰 첨부가 끝에 있다) 더 읽는다
const TAILS: [u64; 3] = [256 * 1024, 2 * 1024 * 1024, 16 * 1024 * 1024];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Done,
    Failed,
    Interrupted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastTurn {
    pub end: End,
    /// 마지막 대화 줄을 쓴 때 (유닉스 ms)
    pub at: u64,
    /// 마지막 답 (오류면 오류 글)
    pub said: Option<String>,
    /// 마지막으로 시킨 말. 읽은 끝부분에 없으면 None
    pub prompt: Option<String>,
}

/// 마지막 턴. 기록이 없거나 주고받은 말이 없으면 None
pub fn read(transcript: &Path) -> Option<LastTurn> {
    let mut f = std::fs::File::open(transcript).ok()?;
    let len = f.metadata().ok()?.len();
    for tail in TAILS {
        let from = len.saturating_sub(tail);
        f.seek(SeekFrom::Start(from)).ok()?;
        let mut buf = Vec::new();
        f.read_to_end(&mut buf).ok()?;
        let turn = parse(&String::from_utf8_lossy(&buf));
        if turn.is_some() || from == 0 {
            return turn;
        }
    }
    None
}

fn parse(text: &str) -> Option<LastTurn> {
    let mut turn: Option<LastTurn> = None;
    for line in text.lines().rev() {
        // 풀기 전에 바이트로 거른다 (끝부분에는 큰 첨부 · 파일 사본 줄이 많다)
        if !line.contains(r#""type":"user""#) && !line.contains(r#""type":"assistant""#) {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let flag = |k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(false);
        if flag("isSidechain") || flag("isMeta") || flag("isCompactSummary") {
            continue;
        }
        let Some(content) = v.pointer("/message/content") else { continue };
        let at = || v.get("timestamp").and_then(Value::as_str).and_then(parse_rfc3339_ms).unwrap_or(0);
        let ended = |end, said| LastTurn { end, at: at(), said, prompt: None };
        match v.get("type").and_then(Value::as_str) {
            Some("assistant") if turn.is_none() => {
                if flag("isApiErrorMessage") {
                    turn = Some(ended(End::Failed, texts(content)));
                } else if v.pointer("/message/model").and_then(Value::as_str) != Some("<synthetic>") {
                    let finished = content.as_array().and_then(|c| c.last()).is_none_or(|c| c.get("type").and_then(Value::as_str) == Some("text"));
                    turn = Some(ended(if finished { End::Done } else { End::Interrupted }, finished.then(|| texts(content)).flatten()));
                }
            }
            Some("user") => {
                if has_mark(content) {
                    turn.get_or_insert_with(|| ended(End::Interrupted, None));
                    continue;
                }
                let has_result = content.as_array().is_some_and(|c| c.iter().any(|p| p.get("type").and_then(Value::as_str) == Some("tool_result")));
                if has_result {
                    turn.get_or_insert_with(|| ended(End::Interrupted, None));
                    continue;
                }
                let said = texts(content);
                if said.as_deref().is_some_and(is_not_typed) {
                    continue;
                }
                let t = turn.get_or_insert_with(|| ended(End::Interrupted, None));
                t.prompt = said;
                break;
            }
            _ => {}
        }
    }
    turn
}

/// 사용자가 시킨 말이 아닌 사용자 줄: 슬래시 명령과 그 출력, 셸 모드, 백그라운드 작업 알림, 팀원이 보낸 글
pub(crate) fn is_not_typed(text: &str) -> bool {
    let t = text.trim_start();
    ["<command-name>", "<command-message>", "<local-command", "<bash-", "<task-notification>", "<teammate-message"].iter().any(|p| t.starts_with(p))
}

fn texts(content: &Value) -> Option<String> {
    let joined = match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts.iter().filter_map(|p| p.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    };
    Some(joined).filter(|s| !s.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn log(lines: &[Value]) -> String {
        let mut out = String::from("잘린 줄\"}}\n");
        for (i, l) in lines.iter().enumerate() {
            let mut l = l.clone();
            l["timestamp"] = json!(format!("1970-01-01T00:00:{i:02}.000Z"));
            out.push_str(&format!("{l}\n"));
        }
        out
    }
    fn user(text: &str) -> Value {
        json!({"type":"user","message":{"role":"user","content":text}})
    }
    fn answer(part: Value) -> Value {
        json!({"type":"assistant","message":{"model":"claude-opus","content":[part]}})
    }
    fn said(text: &str) -> Value {
        answer(json!({"type":"text","text":text}))
    }
    fn tool() -> Value {
        answer(json!({"type":"tool_use","name":"Bash","input":{}}))
    }
    fn result(text: &str) -> Value {
        json!({"type":"user","message":{"content":[{"type":"tool_result","content":text}]}})
    }
    fn end(lines: &[Value]) -> Option<(End, u64)> {
        parse(&log(lines)).map(|t| (t.end, t.at))
    }

    #[test]
    fn finished_answers_stay_finished() {
        let t = parse(&log(&[user("고쳐 줘"), tool(), result("ok"), said("다 했어요"), json!({"type":"system","subtype":"turn_duration"})])).unwrap();
        assert_eq!(t, LastTurn { end: End::Done, at: 3000, said: Some("다 했어요".into()), prompt: Some("고쳐 줘".into()) });
        // 답 뒤에 남는 것들은 턴이 아니다
        for after in [
            user("<command-name>/model</command-name>"),
            user("<local-command-stdout>Set model</local-command-stdout>"),
            user("<task-notification>\n<task-id>b1</task-id>\n<status>completed</status>\n</task-notification>"),
            json!({"type":"user","isMeta":true,"message":{"content":"스킬 본문"}}),
            json!({"type":"user","isCompactSummary":true,"message":{"content":"요약"}}),
            json!({"type":"user","isSidechain":true,"message":{"content":"서브에이전트에게 시킨 말"}}),
            json!({"type":"assistant","message":{"model":"<synthetic>","content":[{"type":"text","text":"No response requested."}]}}),
        ] {
            assert_eq!(end(&[user("고쳐 줘"), said("다 했어요"), after.clone()]), Some((End::Done, 1000)), "{after}");
        }
    }

    #[test]
    fn cut_off_turns_are_interrupted() {
        assert_eq!(end(&[user("고쳐 줘")]), Some((End::Interrupted, 0)));
        assert_eq!(end(&[user("고쳐 줘"), tool()]), Some((End::Interrupted, 1000)));
        assert_eq!(end(&[user("고쳐 줘"), said("볼게요"), tool(), result("ok")]), Some((End::Interrupted, 3000)));
        let esc = json!({"type":"user","message":{"content":[{"type":"text","text":"[Request interrupted by user]"}]}});
        let t = parse(&log(&[user("고쳐 줘"), said("볼게요"), esc])).unwrap();
        assert_eq!((t.end, t.at, t.prompt.as_deref()), (End::Interrupted, 2000, Some("고쳐 줘")));
    }

    #[test]
    fn api_errors_fail() {
        let error = json!({"type":"assistant","isApiErrorMessage":true,"message":{"model":"<synthetic>","content":[{"type":"text","text":"API Error: 529"}]}});
        let t = parse(&log(&[user("고쳐 줘"), error])).unwrap();
        assert_eq!((t.end, t.said.as_deref()), (End::Failed, Some("API Error: 529")));
    }

    #[test]
    fn nothing_said_is_none() {
        assert_eq!(end(&[json!({"type":"summary","summary":"제목"}), user("<command-name>/clear</command-name>")]), None);
        assert_eq!(read(Path::new("/nonexistent/t.jsonl")), None);
        // 끝부분에 대화가 없으면 더 앞까지 읽는다
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("t.jsonl");
        let big = format!("{{\"type\":\"attachment\",\"data\":\"{}\"}}\n", "x".repeat(300 * 1024));
        std::fs::write(&p, log(&[user("고쳐 줘"), said("다 했어요")]) + &big).unwrap();
        assert_eq!(read(&p).unwrap().end, End::Done);
    }
}
