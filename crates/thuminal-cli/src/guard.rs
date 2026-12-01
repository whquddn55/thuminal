//! thuminal 이 실행한 claude 의 Bash 훅 (`agent guard`, `agent context`).
//!
//! 다른 컴퓨터는 ssh 대신 `thuminal --host` 로 다룬다. PreToolUse(Bash) 에서 ssh · scp · sftp · mosh 와 원격 경로를 쓰는 rsync 를
//! 막고 대신 쓸 명령을 알려 준다. git 서버(github.com 등)로 가는 ssh 는 막지 않는다. 명령 글을 셸처럼 낱말로 나눠
//! 명령 자리에 있는 낱말만 본다 (`echo "ssh x"` 나 `grep ssh` 는 걸리지 않는다).

/// 막는 프로그램
const BLOCKED: &[&str] = &["ssh", "scp", "sftp", "mosh", "autossh", "sshpass", "ssh-copy-id"];
/// 이 주소로 가는 ssh 는 git 원격 서버라 둔다
const GIT_HOSTS: &[&str] = &["github.com", "gitlab.com", "bitbucket.org", "ssh.dev.azure.com", "vs-ssh.visualstudio.com"];
/// 뒤 낱말을 명령으로 돌리는 앞머리
const WRAPPERS: &[&str] = &["sudo", "env", "command", "exec", "nohup", "time", "nice", "xargs", "caffeinate", "doas"];

#[derive(Debug, PartialEq)]
enum Tok {
    Word(String),
    /// `;` `&&` `||` `|` `&` 줄바꿈 `(` `)` `` ` `` `$(` `{` `}`
    Sep,
}

/// 셸 낱말 나누기 (따옴표 · 역슬래시를 풀고, 따옴표 밖의 구분자에서 명령을 나눈다). 정확한 셸 문법이 아니라 명령 자리를 찾을 만큼만
fn lex(s: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut has = false;
    let mut chars = s.chars().peekable();
    let flush = |out: &mut Vec<Tok>, cur: &mut String, has: &mut bool| {
        if *has {
            out.push(Tok::Word(std::mem::take(cur)));
            *has = false;
        }
    };
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                has = true;
                for c in chars.by_ref() {
                    if c == '\'' {
                        break;
                    }
                    cur.push(c);
                }
            }
            '"' => {
                has = true;
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => {
                            if let Some(n) = chars.next() {
                                cur.push(n);
                            }
                        }
                        _ => cur.push(c),
                    }
                }
            }
            '\\' => {
                has = true;
                if let Some(n) = chars.next()
                    && n != '\n'
                {
                    cur.push(n);
                }
            }
            ' ' | '\t' => flush(&mut out, &mut cur, &mut has),
            ';' | '&' | '|' | '\n' | '(' | ')' | '`' | '{' | '}' => {
                flush(&mut out, &mut cur, &mut has);
                out.push(Tok::Sep);
            }
            '$' if chars.peek() == Some(&'(') => {
                chars.next();
                flush(&mut out, &mut cur, &mut has);
                out.push(Tok::Sep);
            }
            _ => {
                has = true;
                cur.push(c);
            }
        }
    }
    flush(&mut out, &mut cur, &mut has);
    out
}

fn base(word: &str) -> &str {
    let b = word.rsplit(['/', '\\']).next().unwrap_or(word);
    b.strip_suffix(".exe").unwrap_or(b)
}

/// 명령 글에서 막을 프로그램을 찾는다 (찾은 프로그램 이름)
pub fn blocked(command: &str) -> Option<String> {
    blocked_in(command, 0)
}

fn blocked_in(command: &str, depth: u8) -> Option<String> {
    let toks = lex(command);
    let mut segments: Vec<Vec<String>> = vec![vec![]];
    for t in toks {
        match t {
            Tok::Sep => segments.push(vec![]),
            Tok::Word(w) => segments.last_mut().unwrap().push(w),
        }
    }
    for seg in segments {
        let mut words = seg.iter().map(String::as_str).peekable();
        // 앞의 변수 대입 (`FOO=1 ssh …`) 과 감싸는 명령 (`sudo`, `env -i`, `timeout 5`) 을 건너뛴다
        let mut prog = None;
        while let Some(w) = words.next() {
            if w.contains('=') && !w.starts_with('-') && !w.starts_with('=') {
                continue;
            }
            let b = base(w);
            if WRAPPERS.contains(&b) {
                while words.peek().is_some_and(|n| n.starts_with('-')) {
                    words.next();
                }
                continue;
            }
            if b == "timeout" {
                while words.peek().is_some_and(|n| n.starts_with('-')) {
                    words.next();
                }
                words.next();
                continue;
            }
            prog = Some(b.to_string());
            break;
        }
        let Some(prog) = prog else { continue };
        let args: Vec<&str> = words.collect();
        // `bash -c "ssh …"` 처럼 셸에 넘긴 글도 본다
        if matches!(prog.as_str(), "sh" | "bash" | "zsh" | "dash" | "fish" | "pwsh" | "powershell")
            && depth < 3
            && let Some(i) = args.iter().position(|a| matches!(*a, "-c" | "-lc" | "-ic" | "-Command" | "-command"))
            && let Some(inner) = args.get(i + 1)
            && let Some(hit) = blocked_in(inner, depth + 1)
        {
            return Some(hit);
        }
        if prog == "tailscale" && args.first() == Some(&"ssh") {
            return Some("tailscale ssh".into());
        }
        if prog == "rsync" && rsync_remote(&args) {
            return Some("rsync".into());
        }
        if BLOCKED.contains(&prog.as_str()) && !args.iter().any(|a| GIT_HOSTS.iter().any(|h| a.contains(h))) {
            return Some(prog);
        }
    }
    None
}

/// rsync 가 다른 컴퓨터로 가는지: `-e`/`--rsh` 가 있거나, 옵션이 아닌 인자가 `호스트:경로` 꼴이다
fn rsync_remote(args: &[&str]) -> bool {
    args.iter().any(|a| {
        if *a == "-e" || a.starts_with("--rsh") {
            return true;
        }
        !a.starts_with('-') && a.find(':').is_some_and(|i| i > 0 && !a[..i].contains('/') && !(i == 1 && matches!(a.as_bytes().get(2), Some(b'\\' | b'/'))))
    })
}

/// 막을 때 claude 에게 보일 글 (대신 쓸 명령과 등록한 컴퓨터)
pub fn deny_reason(prog: &str, hosts: &[String]) -> String {
    let known = if hosts.is_empty() { "앱에 등록한 컴퓨터가 아직 없다 (앱 설정 · 원격 컴퓨터).".to_string() } else { format!("등록한 컴퓨터: {}.", hosts.join(", ")) };
    format!(
        "thuminal 에서는 {prog} 로 다른 컴퓨터에 붙지 않는다. 대신 thuminal CLI 를 `--host` 와 쓴다: 명령 한 줄은 \
         `\"$THUMINAL_CLI\" --host <컴퓨터> run --cwd <폴더> -- <명령>` (출력 · 종료 코드가 그대로 온다), 터미널 · 탭 · 칸 · 워크트리는 \
         로컬과 같은 명령에 `--host <컴퓨터>` 를 붙인다. 네트워크를 쓰므로 샌드박스 밖에서 실행한다. {known}"
    )
}

/// SessionStart 에 넣을 안내. 등록한 컴퓨터가 없으면 None
pub fn context(hosts: &[String]) -> Option<String> {
    if hosts.is_empty() {
        return None;
    }
    Some(format!(
        "# thuminal 다른 컴퓨터\n\n\
         - 앱에 등록한 다른 컴퓨터: {}. 이 컴퓨터들은 ssh · scp 대신 thuminal CLI(`\"$THUMINAL_CLI\"`, PATH 에는 없다)를 `--host <컴퓨터>` 와 써서 다룬다. thuminal 에서 ssh 는 막혀 있다.\n\
         - 네트워크로 붙으므로 샌드박스 밖에서 실행한다 (샌드박스 안이면 `Operation not permitted` 로 붙지 못한다).\n\
         - 명령 한 줄: `\"$THUMINAL_CLI\" --host <컴퓨터> run --cwd ~/폴더 -- git status`. 출력과 종료 코드가 그대로 온다. 표준 입력을 넘기려면 `--stdin`.\n\
         - 터미널 · 탭 · 칸 · 워크트리 · 대화: 로컬과 같은 명령에 `--host <컴퓨터>` 만 붙인다 (`term ls`, `term send <세션> '…' --enter`, `term read <세션>`, `tab new --in <워크트리> -- claude`, `wt ls`, `agent chat <세션>`).\n\
         - 원격에서는 대상을 생략하거나 `.` 을 쓸 수 없다. 세션 · 칸 · 탭 번호나 `--in <워크트리>` 를 적는다. 연결 상태와 버전은 `\"$THUMINAL_CLI\" host ls`.\n",
        hosts.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_remote_shells() {
        for c in [
            "ssh 서버 'ls'",
            "ssh -p 22 user@100.89.174.126 uptime",
            "cd x && scp a.txt host:/tmp/",
            "FOO=1 sudo -E ssh host",
            "timeout 5 ssh host true",
            "bash -lc 'ssh host ls'",
            "echo hi | /usr/bin/ssh host",
            "out=$(ssh host cat f)",
            "rsync -av ./dist/ host:/srv/",
            "rsync -e ssh a b",
            "tailscale ssh host",
            "sftp host",
            "mosh host",
        ] {
            assert!(blocked(c).is_some(), "{c}");
        }
    }

    #[test]
    fn allows_the_rest() {
        for c in [
            "git push origin main",
            "ssh -T git@github.com",
            "grep -r ssh src/",
            "echo \"ssh host\"",
            "ls ~/.ssh",
            "cat ~/.ssh/config",
            "rsync -av ./a/ ./b/",
            "rsync -av 'C:\\a' D:/b",
            "thuminal --host 서버 run -- ls",
            "man ssh",
            "which ssh",
        ] {
            assert_eq!(blocked(c), None, "{c}");
        }
    }

    #[test]
    fn lexes_quotes_and_separators() {
        assert_eq!(lex("a 'b c'&&\"d\\\"e\""), vec![Tok::Word("a".into()), Tok::Word("b c".into()), Tok::Sep, Tok::Sep, Tok::Word("d\"e".into())]);
    }
}
