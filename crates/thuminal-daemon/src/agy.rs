//! Antigravity CLI(`agy`) 대화 기록을 대화 보기용 조각([`ChatItem`])으로 바꾼다.
//!
//! agy 는 대화마다 `~/.gemini/antigravity-cli/brain/<대화 id>/.system_generated/logs/transcript_full.jsonl` 에
//! 단계(step) 하나를 한 줄로 쓴다 (훅 입력의 `transcriptPath` 가 이 파일이다. agy 1.5.21 에서 확인).
//! 줄은 `step_index` · `type` · `status` · `created_at` 과 종류마다 다른 필드를 가진다:
//! - `USER_INPUT`: `content` 가 `<USER_REQUEST>글</USER_REQUEST>` 에 시각 · 설정 바뀜 꼬리를 붙인 것이다 → [`ChatItem::User`]
//! - `PLANNER_RESPONSE`: 모델의 답. `thinking` → [`ChatItem::Thinking`], `content` → [`ChatItem::Assistant`],
//!   `tool_calls`(`name`, `args`) → [`ChatItem::ToolUse`]. `model` · `input_tokens` · `cache_read_tokens` 도 있다
//! - `GENERIC`: 도구 결과. 도구 호출 id 가 없고, 답 하나의 도구 호출 n 개 결과가 바로 뒤 n 단계에 차례로 온다.
//!   그래서 답 단계 P 의 j 번째 도구 호출 id 를 그 결과가 올 단계 `s<P+1+j>` 로 정하고 결과도 자기 단계 `s<N>` 을 id 로 쓴다
//!   (상태 없이 이어 읽어도 짝이 맞는다). `content` 앞의 `Created At:` · `Completed At:` 줄은 뗀다.
//!   Esc 로 멈춘 도구는 `status:"CANCELED"` 로 남는다 ([`interrupted_at`])
//! - `SYSTEM_MESSAGE`: 백그라운드 작업이 끝났다는 알림 등 → 알림(`info`), `ERROR_MESSAGE`(`error`) → 알림(`error`)
//!
//! 화면이 claude 도구 이름으로 그리므로 아는 도구는 claude 모양으로 바꾼다 (`run_command` → `Bash` …).
//! 모르는 도구는 이름 그대로 두고 입력에서 agy 가 화면용으로 붙인 `toolAction` · `toolSummary` 만 뺀다.

use serde_json::{Map, Value, json};
use thuminal_protocol::{AgentChat, ChatItem, ChatStatus};

use crate::chat::{RESULT_MAX, clip, clip_input, notice, read_lines};

/// 기록을 읽는다. 자리 · 끝쪽만 남기기 규칙은 claude 기록과 같다 ([`crate::chat::read`])
pub fn read(path: &str, known: Option<(&str, u64, &str)>, tail: u32) -> std::io::Result<AgentChat> {
    read_lines(path, known, tail, |line, _pos, status| line_items(line, status))
}

/// 기록의 마지막 단계가 멈춘 것(`status:"CANCELED"`)이면 그 시각(유닉스 ms). 도구를 도는 중에 Esc 로 멈추면 agy 는 Stop 훅을
/// 부르지 않고 그 도구 결과 단계를 `CANCELED` 로 남긴다 (agy 1.5.21 에서 확인). 다음 글을 보내면 그 뒤에 단계가 붙는다
pub fn interrupted_at(transcript: &std::path::Path) -> Option<u64> {
    let text = read_tail(transcript, 64 * 1024)?;
    let last = text.lines().rev().find_map(|l| serde_json::from_str::<Value>(l).ok())?;
    if last.get("status").and_then(Value::as_str) != Some("CANCELED") {
        return None;
    }
    // 시각이 초 단위라 그 초의 끝으로 본다 (같은 초에 보낸 프롬프트보다 앞으로 보이지 않게)
    last.get("created_at").and_then(Value::as_str).and_then(crate::images::parse_time_ms).map(|t| t + 999)
}

/// 마지막 턴이 어떻게 끝났는지 (claude 의 `last_turn::read` 와 같은 뜻). 이어 켠 대화가 막 연 것처럼 보이지 않게 한다
pub fn last_turn(transcript: &std::path::Path) -> Option<crate::last_turn::LastTurn> {
    use crate::last_turn::{End, LastTurn};
    let text = read_tail(transcript, 1024 * 1024)?;
    let mut turn: Option<LastTurn> = None;
    for line in text.lines().rev() {
        let canceled = line.contains(r#""status":"CANCELED""#);
        for item in line_items(line.as_bytes(), &mut ChatStatus::default()).into_iter().rev() {
            let (end, at, said) = match item {
                ChatItem::User { at, text, .. } => {
                    let t = turn.get_or_insert(LastTurn { end: End::Interrupted, at, said: None, prompt: None });
                    t.prompt = Some(text);
                    return turn;
                }
                ChatItem::Assistant { at, text, .. } => (End::Done, at, Some(text)),
                ChatItem::ToolUse { at, .. } | ChatItem::ToolResult { at, .. } => (End::Interrupted, at, None),
                ChatItem::Notice { at, kind, text, .. } if kind == "error" => (End::Failed, at, Some(text)),
                _ => continue,
            };
            let end = if canceled { End::Interrupted } else { end };
            turn.get_or_insert(LastTurn { end, at, said: said.filter(|_| end != End::Interrupted), prompt: None });
        }
    }
    turn
}

/// 파일 끝 `tail` 바이트의 글
fn read_tail(path: &std::path::Path, tail: u64) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(tail))).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// `<tag>…</tag>` 안의 글
fn tag<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let a = s.find(&open)? + open.len();
    let b = s[a..].find(&close)? + a;
    Some(&s[a..b])
}

/// 도구 결과 앞의 `Created At:` · `Completed At:` 줄을 떼고 줄바꿈을 `\n` 으로 맞춘다 (같은 머리가 두 번 붙기도 한다)
fn result_body(content: &str) -> String {
    let text = content.replace("\r\n", "\n");
    let mut rest = text.as_str();
    loop {
        let line_end = rest.find('\n').map_or(rest.len(), |i| i + 1);
        let line = &rest[..line_end];
        if line.starts_with("Created At:") || line.starts_with("Completed At:") {
            rest = &rest[line_end..];
        } else {
            break;
        }
    }
    rest.trim().to_string()
}

/// 명령 결과의 종료 코드 (`The command exited with code 1.` · `Command exited with code 1.`)
fn exit_code(body: &str) -> Option<i64> {
    let at = body.find("exited with code ")? + "exited with code ".len();
    let digits: String = body[at..].chars().take_while(|c| c.is_ascii_digit() || *c == '-').collect();
    digits.parse().ok()
}

/// agy 도구 호출을 화면이 아는 claude 모양(이름, 입력)으로
fn tool_input(name: &str, args: &Map<String, Value>) -> (String, Value) {
    let s = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let summary = args.get("toolSummary").or_else(|| args.get("toolAction")).and_then(Value::as_str).unwrap_or("");
    match name {
        "run_command" => {
            let mut v = json!({ "command": s("CommandLine") });
            if !summary.is_empty() {
                v["description"] = summary.into();
            }
            if !s("Cwd").is_empty() {
                v["cwd"] = s("Cwd").into();
            }
            ("Bash".into(), v)
        }
        "view_file" | "read_file" => ("Read".into(), json!({ "file_path": if name == "view_file" { s("AbsolutePath") } else { s("Path") } })),
        "write_to_file" => ("Write".into(), json!({ "file_path": s("TargetFile"), "content": s("CodeContent") })),
        "replace_file_content" => ("Edit".into(), json!({ "file_path": s("TargetFile"), "old_string": s("TargetContent"), "new_string": s("ReplacementContent") })),
        "search_web" => ("WebSearch".into(), json!({ "query": s("query") })),
        _ => {
            let rest: Map<String, Value> = args.iter().filter(|(k, _)| !matches!(k.as_str(), "toolAction" | "toolSummary")).map(|(k, v)| (k.clone(), v.clone())).collect();
            (name.to_string(), Value::Object(rest))
        }
    }
}

/// 기록 한 줄의 조각들. 모르는 줄 · 깨진 줄은 빈 목록이다
pub(crate) fn line_items(line: &[u8], st: &mut ChatStatus) -> Vec<ChatItem> {
    let Ok(v) = serde_json::from_slice::<Value>(line) else { return Vec::new() };
    let Some(step) = v.get("step_index").and_then(Value::as_u64) else { return Vec::new() };
    let id = format!("s{step}");
    let at = v.get("created_at").and_then(Value::as_str).and_then(crate::images::parse_time_ms).unwrap_or(0);
    let content = v.get("content").and_then(Value::as_str).unwrap_or("");
    let mut out = Vec::new();
    match v.get("type").and_then(Value::as_str) {
        Some("USER_INPUT") => {
            let text = tag(content, "USER_REQUEST").unwrap_or(content).trim();
            if !text.is_empty() {
                out.push(ChatItem::User { id, at, text: text.to_string(), images: Vec::new(), parent: None });
            }
        }
        Some("PLANNER_RESPONSE") => {
            if let Some(m) = v.get("model").and_then(Value::as_str).filter(|m| !m.is_empty()) {
                st.model = Some(m.to_string());
            }
            let tokens = |k: &str| v.get(k).and_then(Value::as_u64);
            if let Some(input) = tokens("input_tokens") {
                st.context_tokens = Some(input + tokens("cache_read_tokens").unwrap_or(0));
            }
            if let Some(t) = v.get("thinking").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()) {
                out.push(ChatItem::Thinking { id: format!("{id}:t"), at, text: t.to_string(), output_tokens: None });
            }
            if !content.trim().is_empty() {
                out.push(ChatItem::Assistant { id, at, text: content.trim().to_string(), output_tokens: None });
            }
            for (j, call) in v.get("tool_calls").and_then(Value::as_array).into_iter().flatten().enumerate() {
                let Some(name) = call.get("name").and_then(Value::as_str) else { continue };
                let empty = Map::new();
                let args = call.get("args").and_then(Value::as_object).unwrap_or(&empty);
                let (name, input) = tool_input(name, args);
                out.push(ChatItem::ToolUse { id: format!("s{}", step + 1 + j as u64), at, name, input: clip_input(&input), output_tokens: None });
            }
            if let Some(n) = tokens("output_tokens").filter(|n| *n > 0) {
                crate::chat::attach_tokens(&mut out, n);
            }
        }
        Some("GENERIC") => {
            let body = result_body(content);
            let (text, truncated) = clip(&body, RESULT_MAX);
            let is_error = exit_code(&body).is_some_and(|c| c != 0);
            out.push(ChatItem::ToolResult { id, at, text, is_error, truncated, images: Vec::new() });
        }
        Some("SYSTEM_MESSAGE") => {
            // 머리글 뒤 `<SYSTEM_MESSAGE>[Message] timestamp=… sender=… priority=… content=내용</SYSTEM_MESSAGE>` 꼴. 내용만 보인다
            // (머리글에도 `<SYSTEM_MESSAGE>` 낱말이 있어 마지막 것부터 읽는다)
            let inner = content.rsplit_once("<SYSTEM_MESSAGE>").map_or(content, |(_, b)| b);
            let inner = inner.split_once("</SYSTEM_MESSAGE>").map_or(inner, |(a, _)| a);
            let body = inner.split_once(" content=").map_or(inner, |(_, b)| b).replace("\r\n", "\n");
            if !body.trim().is_empty() {
                out.push(notice(&id, at, "info", clip(body.trim(), RESULT_MAX).0));
            }
        }
        Some("ERROR_MESSAGE") => {
            let msg = v.get("error").and_then(Value::as_str).unwrap_or(content).trim();
            if !msg.is_empty() {
                out.push(notice(&id, at, "error", clip(msg, RESULT_MAX).0));
            }
        }
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 실제 agy 1.5.21 기록 모양을 줄인 고정 입력 (내용은 지어낸 것이다)
    const FIXTURE: &str = concat!(
        r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","created_at":"2026-12-03T03:44:47Z","content":"<USER_REQUEST>\n폴더 목록 보여 줘\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nThe current local time is: 2026-12-03T12:44:47+09:00.\n</ADDITIONAL_METADATA>\n<USER_SETTINGS_CHANGE>\nThe user changed setting `Model Selection` from None to Gemini 4 Hydrogen (High).\n</USER_SETTINGS_CHANGE>"}"#,
        "\n",
        r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-03T03:44:48Z","model":"gemini-4-hydrogen-high","input_tokens":11138,"cache_read_tokens":9000,"output_tokens":91,"thinking":"목록을 먼저 본다.\n\n","tool_calls":[{"name":"run_command","args":{"CommandLine":"ls","Cwd":"/w","WaitMsBeforeAsync":5000,"toolAction":"Listing","toolSummary":"폴더 보기"}},{"name":"search_web","args":{"query":"thuminal","toolAction":"Searching","toolSummary":"검색"}}]}"#,
        "\n",
        r#"{"step_index":2,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-12-03T03:44:50Z","content":"Created At: 2026-12-03T12:44:50+09:00\nCompleted At: 2026-12-03T12:44:51+09:00\nCreated At: 2026-12-03T12:44:50+09:00\nCompleted At: 2026-12-03T12:44:50+09:00\nCommand exited with code 0.\n\nCommand output:\na.txt\r\nb.txt\r\n"}"#,
        "\n",
        r#"{"step_index":3,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-12-03T03:44:52Z","content":"Created At: 2026-12-03T12:44:51+09:00\nCompleted At: 2026-12-03T12:44:52+09:00\nThe search returned the following summary:\n없음"}"#,
        "\n",
        r#"{"step_index":4,"source":"SYSTEM","type":"ERROR_MESSAGE","status":"DONE","error":"API error (attempt 1): UNAVAILABLE (code 503)","created_at":"2026-12-03T03:44:53Z"}"#,
        "\n",
        r#"{"step_index":5,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-03T03:44:54Z","model":"gemini-4-hydrogen-high","input_tokens":2238,"cache_read_tokens":9089,"output_tokens":23,"content":"**a.txt**, b.txt 가 있어요."}"#,
        "\n",
        r#"{"step_index":6,"source":"SYSTEM","type":"SYSTEM_MESSAGE","status":"DONE","created_at":"2026-12-03T03:45:00Z","content":"The following is a <SYSTEM_MESSAGE> not actually sent by the user.\n\n<SYSTEM_MESSAGE>\n[Message] timestamp=2026-12-03T03:45:00Z sender=c/task-7 priority=MESSAGE_PRIORITY_HIGH content=Task id \"c/task-7\" finished with result:\n\nThe command exited with code 2.\r\n</SYSTEM_MESSAGE>"}"#,
        "\n",
        r#"{"step_index":7,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-03T03:45:01Z","tool_calls":[{"name":"run_command","args":{"CommandLine":"false"}},{"name":"manage_task","args":{"Action":"stop","TaskId":"c/task-7","toolSummary":"작업 멈추기"}}]}"#,
        "\n",
        r#"{"step_index":8,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-12-03T03:45:02Z","content":"Created At: 2026-12-03T12:45:02+09:00\nCompleted At: 2026-12-03T12:45:02+09:00\nThe command exited with code 1.\nOutput:\n"}"#,
        "\n",
        r#"{"step_index":9,"source":"MODEL","type":"GENERIC","status":"RUNNING","created_at":"2026-12-03T03:45:03Z","content":"Created At: 2026-12-03T12:45:03+09:00\nTool is running as a background task with task id: c/task-8"}"#,
        "\n",
    );

    fn write(dir: &std::path::Path, body: &str) -> String {
        let p = dir.join("transcript_full.jsonl");
        std::fs::write(&p, body).unwrap();
        p.to_string_lossy().into_owned()
    }

    #[test]
    fn normalizes_transcript() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(dir.path(), FIXTURE);
        let chat = read(&path, None, 0).unwrap();
        assert!(chat.reset && !chat.more);
        assert_eq!(chat.offset, FIXTURE.len() as u64);
        let at = |s: &str| crate::images::parse_time_ms(s).unwrap();
        let mut it = chat.items.into_iter();
        assert_eq!(it.next(), Some(ChatItem::User { id: "s0".into(), at: at("2026-12-03T03:44:47Z"), text: "폴더 목록 보여 줘".into(), images: vec![], parent: None }));
        assert_eq!(it.next(), Some(ChatItem::Thinking { id: "s1:t".into(), at: at("2026-12-03T03:44:48Z"), text: "목록을 먼저 본다.".into(), output_tokens: Some(91) }));
        // 도구 호출 id 는 결과가 올 단계다
        let Some(ChatItem::ToolUse { id, name, input, .. }) = it.next() else { panic!() };
        assert_eq!((id.as_str(), name.as_str()), ("s2", "Bash"));
        assert_eq!(input, json!({"command":"ls","description":"폴더 보기","cwd":"/w"}));
        let Some(ChatItem::ToolUse { id, name, input, .. }) = it.next() else { panic!() };
        assert_eq!((id.as_str(), name.as_str(), input), ("s3", "WebSearch", json!({"query":"thuminal"})));
        let Some(ChatItem::ToolResult { id, text, is_error, .. }) = it.next() else { panic!() };
        assert_eq!((id.as_str(), text.as_str(), is_error), ("s2", "Command exited with code 0.\n\nCommand output:\na.txt\nb.txt", false));
        let Some(ChatItem::ToolResult { id, text, .. }) = it.next() else { panic!() };
        assert_eq!((id.as_str(), text.as_str()), ("s3", "The search returned the following summary:\n없음"));
        assert_eq!(it.next(), Some(notice("s4", at("2026-12-03T03:44:53Z"), "error", "API error (attempt 1): UNAVAILABLE (code 503)")));
        assert_eq!(it.next(), Some(ChatItem::Assistant { id: "s5".into(), at: at("2026-12-03T03:44:54Z"), text: "**a.txt**, b.txt 가 있어요.".into(), output_tokens: Some(23) }));
        let Some(ChatItem::Notice { kind, text, .. }) = it.next() else { panic!() };
        assert_eq!((kind.as_str(), text.as_str()), ("info", "Task id \"c/task-7\" finished with result:\n\nThe command exited with code 2."));
        let Some(ChatItem::ToolUse { id, .. }) = it.next() else { panic!() };
        assert_eq!(id, "s8");
        // 모르는 도구는 이름 그대로, 화면용 필드만 뺀다
        let Some(ChatItem::ToolUse { id, name, input, .. }) = it.next() else { panic!() };
        assert_eq!((id.as_str(), name.as_str(), input), ("s9", "manage_task", json!({"Action":"stop","TaskId":"c/task-7"})));
        let Some(ChatItem::ToolResult { id, is_error, .. }) = it.next() else { panic!() };
        assert_eq!((id.as_str(), is_error), ("s8", true));
        let Some(ChatItem::ToolResult { id, text, is_error, .. }) = it.next() else { panic!() };
        assert_eq!((id.as_str(), text.as_str(), is_error), ("s9", "Tool is running as a background task with task id: c/task-8", false));
        assert_eq!(it.next(), None);
        assert_eq!(chat.status.model.as_deref(), Some("gemini-4-hydrogen-high"));
        assert_eq!(chat.status.context_tokens, Some(2238 + 9089));
    }

    #[test]
    fn reads_on_from_offset() {
        let dir = tempfile::tempdir().unwrap();
        let first: String = FIXTURE.split_inclusive('\n').take(2).collect();
        let path = write(dir.path(), &first);
        let a = read(&path, None, 0).unwrap();
        assert_eq!(a.items.len(), 4);
        // 다 쓰지 않은 줄은 다음에 읽는다
        write(dir.path(), &format!("{first}{{\"step_index\":2,\"type\":\"GEN"));
        let b = read(&path, Some((&path, a.offset, &a.stamp)), 0).unwrap();
        assert!(!b.reset && b.items.is_empty() && b.offset == a.offset);
        write(dir.path(), FIXTURE);
        let c = read(&path, Some((&path, a.offset, &a.stamp)), 0).unwrap();
        assert!(!c.reset);
        assert!(matches!(c.items.first(), Some(ChatItem::ToolResult { id, .. }) if id == "s2"));
        // 끝쪽만
        let d = read(&path, None, 3).unwrap();
        assert!(d.more && d.items.len() == 3);
    }

    #[test]
    fn finds_canceled_step() {
        let dir = tempfile::tempdir().unwrap();
        let first: String = FIXTURE.split_inclusive('\n').take(2).collect();
        let path = write(dir.path(), &first);
        assert_eq!(interrupted_at(std::path::Path::new(&path)), None);
        let canceled = r#"{"step_index":2,"source":"MODEL","type":"GENERIC","status":"CANCELED","created_at":"2026-12-03T04:04:17Z","content":"Created At: 2026-12-03T13:04:17+09:00\nStep was canceled"}"#;
        write(dir.path(), &format!("{first}{canceled}\n"));
        assert_eq!(interrupted_at(std::path::Path::new(&path)), Some(crate::images::parse_time_ms("2026-12-03T04:04:17Z").unwrap() + 999));
        // 다음 글을 보내면 멈춤이 아니다
        write(dir.path(), &format!("{first}{canceled}\n{}", FIXTURE.split_inclusive('\n').next().unwrap()));
        assert_eq!(interrupted_at(std::path::Path::new(&path)), None);
        // 멈춘 단계도 도구 결과로 보인다
        let mut st = ChatStatus::default();
        assert!(matches!(line_items(canceled.as_bytes(), &mut st).as_slice(), [ChatItem::ToolResult { id, text, .. }] if id == "s2" && text == "Step was canceled"));
    }

    #[test]
    fn last_turn_survives_a_restart() {
        use crate::last_turn::End;
        let dir = tempfile::tempdir().unwrap();
        let end = |text: &str| last_turn(std::path::Path::new(&write(dir.path(), text))).map(|t| t.end);
        let user = r#"{"step_index":0,"type":"USER_INPUT","status":"DONE","created_at":"2026-12-03T04:04:10Z","content":"<USER_REQUEST>고쳐 줘</USER_REQUEST>"}"#;
        let said = r#"{"step_index":1,"type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-03T04:04:12Z","content":"다 했어요"}"#;
        let canceled = r#"{"step_index":2,"type":"GENERIC","status":"CANCELED","created_at":"2026-12-03T04:04:17Z","content":"Step was canceled"}"#;
        let error = r#"{"step_index":2,"type":"ERROR_MESSAGE","status":"DONE","error":"API error","created_at":"2026-12-03T04:04:17Z"}"#;
        assert_eq!(end(&format!("{user}\n{said}\n")), Some(End::Done));
        assert_eq!(end(&format!("{user}\n{said}\n{canceled}\n")), Some(End::Interrupted));
        assert_eq!(end(&format!("{user}\n{error}\n")), Some(End::Failed));
        assert_eq!(end(&format!("{user}\n")), Some(End::Interrupted));
        assert_eq!(end(""), None);
        let t = last_turn(std::path::Path::new(&write(dir.path(), &format!("{user}\n{said}\n")))).unwrap();
        assert_eq!((t.said.as_deref(), t.prompt.as_deref()), (Some("다 했어요"), Some("고쳐 줘")));
    }

    #[test]
    fn skips_bad_lines() {
        let mut st = ChatStatus::default();
        assert!(line_items(b"not json", &mut st).is_empty());
        assert!(line_items(br#"{"type":"USER_INPUT","content":"no step"}"#, &mut st).is_empty());
        assert!(line_items(br#"{"step_index":1,"type":"CHECKPOINT"}"#, &mut st).is_empty());
        // 꼬리표 없는 사용자 글은 그대로
        let got = line_items(br#"{"step_index":1,"type":"USER_INPUT","content":" hi "}"#, &mut st);
        assert_eq!(got, vec![ChatItem::User { id: "s1".into(), at: 0, text: "hi".into(), images: vec![], parent: None }]);
    }
}
