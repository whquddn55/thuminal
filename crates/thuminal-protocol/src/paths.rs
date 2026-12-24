//! 데이터 폴더와 그 안의 파일 이름. 데몬과 클라이언트가 같은 곳을 보게 한다.

use std::path::{Path, PathBuf};

use crate::PROTOCOL_MAJOR;

/// 사용자 홈 폴더. 유닉스는 `HOME`, Windows 는 `HOME` 이 보통 없어 `USERPROFILE` 을 본다
pub fn user_home() -> Option<PathBuf> {
    let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    var("HOME").or_else(|| if cfg!(windows) { var("USERPROFILE") } else { None })
}

/// 설치본 옆에서 따로 도는 테스트판인가. 빌드할 때 `THUMINAL_EDITION=test` 를 주면 데이터 폴더 · 포트 · 앱 식별자가 모두 갈라진다
/// (`.github/workflows/test-build.yml`)
pub const TEST_EDITION: bool = option_env!("THUMINAL_EDITION").is_some();

/// 데이터 폴더. `THUMINAL_HOME` 이 있으면 그것을 쓴다 (시험, 여러 벌 띄우기).
/// 없으면 macOS 는 `~/Library/Application Support/thuminal`, Windows 는 `%LOCALAPPDATA%\dev.thuminal.app`,
/// 그 밖은 `$XDG_DATA_HOME/thuminal`(없으면 `~/.local/share/thuminal`)
pub fn home() -> PathBuf {
    let given = std::env::var_os("THUMINAL_HOME").map(PathBuf::from);
    // 설치본의 터미널에서 테스트판을 띄우면 설치본의 폴더를 물려받는다. 그것은 쓰지 않는다
    given.filter(|h| !TEST_EDITION || *h != place(INSTALLED)).unwrap_or_else(standard_home)
}

/// Windows 의 `%LOCALAPPDATA%` 안 데이터 폴더 이름.
/// `%LOCALAPPDATA%\thuminal` 은 NSIS 설치본(사용자 설치)의 프로그램 폴더라 겹치지 않게 앱 식별자를 쓴다.
/// 웹뷰 데이터(EBWebView)도 이 폴더에 있고, 지울 때 "앱 데이터 지우기" 를 고르면 함께 지워진다
pub const WINDOWS_HOME: &str = NAMES.0;

/// Windows 와 그 밖의 OS 에서 데이터 폴더의 이름
type Names = (&'static str, &'static str);
const INSTALLED: Names = ("dev.thuminal.app", "thuminal");
const NAMES: Names = if TEST_EDITION { ("dev.thuminal.app.test", "thuminal-test") } else { INSTALLED };

/// `THUMINAL_HOME` 을 보지 않은, 설치본이 쓰는 자리
pub fn standard_home() -> PathBuf {
    place(NAMES)
}

fn place((windows, other): Names) -> PathBuf {
    if cfg!(windows)
        && let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty())
    {
        return PathBuf::from(local).join(windows);
    }
    let base = user_home().unwrap_or_else(std::env::temp_dir);
    if cfg!(target_os = "macos") {
        base.join("Library/Application Support").join(other)
    } else {
        std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| base.join(".local/share")).join(other)
    }
}

/// 이보다 긴 소켓 경로는 데이터 폴더 밖에 둔다 (`Paths::socket`)
const SOCKET_PATH_MAX: usize = 100;

#[derive(Debug, Clone)]
pub struct Paths {
    pub home: PathBuf,
}

impl Paths {
    pub fn new(home: impl AsRef<Path>) -> Self {
        Self { home: home.as_ref().to_path_buf() }
    }

    pub fn default_home() -> Self {
        Self::new(home())
    }

    /// 주 버전이 이름에 들어간다. 새 주 버전 앱은 새 데몬을 띄우고, 옛 데몬은 그대로 둔다.
    /// 유닉스 소켓 경로는 104바이트(macOS) · 108바이트(Linux)를 넘지 못한다. 데이터 폴더 경로가 길면
    /// `$XDG_RUNTIME_DIR`(없으면 임시 폴더)에 데이터 폴더 경로로 이름을 지은 소켓을 둔다
    pub fn socket(&self) -> PathBuf {
        let name = format!("daemon-v{PROTOCOL_MAJOR}.sock");
        let inside = self.home.join(&name);
        if cfg!(windows) || inside.as_os_str().len() < SOCKET_PATH_MAX {
            return inside;
        }
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in self.home.to_string_lossy().bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        let dir = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        dir.join(format!("thuminal-{h:016x}-v{PROTOCOL_MAJOR}.sock"))
    }

    pub fn lock(&self) -> PathBuf {
        self.home.join(format!("daemon-v{PROTOCOL_MAJOR}.lock"))
    }

    pub fn logs(&self) -> PathBuf {
        self.home.join("logs")
    }

    /// 설치본 밖에서 실행하는 데몬 · CLI 복사본 폴더. 앱 · CLI 가 `runtime/<데몬 빌드 id>/` 를 채우고(thuminal-client `runtime`),
    /// 웹 화면은 `runtime/web` 에 둔다. 다 채운 빌드 폴더에는 [`RUNTIME_READY`] 표시가 있다
    pub fn runtime(&self) -> PathBuf {
        self.home.join("runtime")
    }
}

/// 빌드 폴더가 다 복사됐다는 표시 파일 이름 ([`Paths::runtime`]). 마지막에 쓰고, 지울 때는 맨 먼저 지운다
pub const RUNTIME_READY: &str = ".ready";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_home_moves_socket_out() {
        let short = Paths::new("/tmp/thm");
        assert_eq!(short.socket(), PathBuf::from("/tmp/thm").join(format!("daemon-v{PROTOCOL_MAJOR}.sock")));
        let long = Paths::new(format!("/tmp/{}", "a".repeat(120)));
        let sock = long.socket();
        if cfg!(unix) {
            assert!(sock.as_os_str().len() < SOCKET_PATH_MAX + 20, "{}", sock.display());
            assert!(!sock.starts_with(&long.home));
            assert_eq!(sock, long.socket(), "같은 데이터 폴더면 같은 자리여야 한다");
            assert_ne!(sock, Paths::new(format!("/tmp/{}", "b".repeat(120))).socket());
        }
    }
}
