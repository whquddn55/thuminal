//! 데몬을 설치본 밖에서 실행한다.
//!
//! 설치본 안 데몬을 그대로 띄우면 업데이트가 데몬을 내려야 한다: Windows 는 떠 있는 `thuminald.exe` 를 덮어쓰지 못하고,
//! Linux AppImage 는 앱이 끝나면 데몬이 돌던 마운트가 사라진다. 그래서 앱 · CLI 는 데몬을 띄우기 전에
//! 데몬 · CLI · 원격 제어 실행 파일과 claude 플러그인을 데이터 폴더 `runtime/<데몬 빌드 id>/` 로 복사하고 그것을 띄운다.
//! 그러면 설치본은 아무도 쓰지 않아 마음대로 바꿀 수 있고, 업데이트한 앱은 OS 와 상관없이 떠 있는 데몬의 빌드 id 가
//! 자기 것과 다를 때만 데몬을 다시 시작한다.
//!
//! - 빌드 폴더 안 차림은 데몬이 리소스를 찾는 자리(실행 파일 옆 `claude-plugin`)와 맞춘다. 데몬은 세션에 옆의 CLI 를 넘기고, 원격 제어 도우미도 옆의 것을 띄운다.
//! - Windows 는 빌드마다 폴더를 나누지 않고 늘 `runtime/daemon/` 에 둔다. 방화벽이 실행 파일의 자리로 허용을 기억해, 자리가 바뀌면
//!   업데이트할 때마다 다시 묻고 그 컴퓨터 앞에서 허용할 때까지 다른 컴퓨터의 연결을 막는다. 도는 옛 데몬은 이름을 비켜 두고 새것을 넣는다.
//! - 웹 화면은 데몬 빌드 id 해시에 들지 않아 빌드 폴더에 두면 웹 화면만 바뀐 업데이트가 닿지 않는다.
//!   그래서 고정 폴더 `runtime/web` 에 두고 앱 버전이 바뀌면 바꿔 끼운다 (데몬은 요청마다 이 폴더에서 읽는다).
//! - 쓰지 않는 옛 빌드 폴더는 새 데몬이 시작할 때 지운다 (thuminald `prune_runtime`. 데몬 동작이라 데몬 빌드 id 에 드는 쪽에 둔다).
//! - 개발 빌드(`debug_assertions`)와 `THUMINAL_DAEMON_BIN` 을 준 경우는 복사하지 않고 실행 파일 옆 데몬을 그대로 띄운다.

use std::path::{Path, PathBuf};

use thuminal_protocol::paths::{Paths, RUNTIME_READY as READY};

/// 데몬 옆에 두지만 데몬 빌드 id 에는 들지 않는 것: CLI 와 원격 제어
const TOOLS: [&str; 2] = ["thuminal", "thuminal-screen"];
/// macOS 의 원격 제어 도우미 앱. 화면 기록 · 손쉬운 사용 권한이 이 앱(번들 id + 인증서)에 붙는다 (scripts/bundle-screen-app.sh).
/// 번들째 복사하므로 서명이 그대로라 복사본도 같은 권한을 쓴다
const SCREEN_APP: &str = "thuminal-screen.app";
/// `runtime/web` 을 채운 앱 버전
const WEB_VERSION: &str = ".version";
/// 고정 폴더에 든 데몬의 빌드 id
const BUILD: &str = ".build";

fn exe(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

/// 설치본 리소스 폴더 안 `name`. Tauri 가 리소스를 두는 곳은 OS 마다 다르다:
/// macOS 는 `Contents/MacOS/../Resources`, Linux(deb · AppImage)는 `usr/bin/../lib/thuminal`, Windows 는 실행 파일 옆이다
fn bundled_resource(exe_dir: &Path, name: &str, marker: &str) -> Option<PathBuf> {
    ["../Resources", "../lib/thuminal", "."].iter().map(|base| exe_dir.join(base).join(name)).find(|p| p.join(marker).is_file())
}

/// 도우미 앱 폴더. 설치본은 `Contents/Helpers` 에, 복사본과 개발 빌드는 데몬 옆에 있다. 없으면(다른 OS) `None`
fn screen_app(dir: &Path) -> Option<PathBuf> {
    [SCREEN_APP, "../Helpers/thuminal-screen.app"].iter().map(|p| dir.join(p)).find(|p| p.is_dir())
}

/// 이 데몬과 짝인 원격 제어 실행 파일. macOS 는 도우미 앱 안의 것이라야 Dock 에 이름과 아이콘이 보이고 권한을 함께 쓴다
pub fn screen_bin(daemon: &Path) -> PathBuf {
    daemon.parent().and_then(screen_app).map_or_else(|| daemon.with_file_name(exe("thuminal-screen")), |app| app.join("Contents/MacOS/thuminal-screen"))
}

/// 띄울 데몬 실행 파일. 릴리스 빌드면 설치본 데몬을 `runtime/<빌드 id>/` 로 복사해 그것을 돌려주고 웹 화면도 맞춘다.
/// 복사하지 못하면 설치본 데몬을 그대로 돌려준다 (예전처럼 동작한다)
pub fn prepare_daemon(paths: &Paths) -> PathBuf {
    let bundled = crate::default_daemon_bin();
    if cfg!(debug_assertions) || std::env::var_os("THUMINAL_DAEMON_BIN").is_some() {
        return bundled;
    }
    let Some(src) = bundled.parent().map(Path::to_path_buf) else { return bundled };
    if !bundled.is_file() {
        return bundled;
    }
    refresh_web(paths, &src);
    match stage(paths, &src) {
        Ok(dir) => dir.join(exe("thuminald")),
        Err(e) => {
            tracing::warn!(event = "daemon_stage_failed", error = %e);
            bundled
        }
    }
}

/// 빌드 폴더를 만든다. 이미 다 복사돼 있으면 그대로 쓴다
fn stage(paths: &Paths, src: &Path) -> std::io::Result<PathBuf> {
    let root = paths.runtime();
    if cfg!(windows) {
        let dir = root.join("daemon");
        return restage(&dir, src, thuminal_protocol::DAEMON_BUILD).map(|_| dir);
    }
    let dir = root.join(thuminal_protocol::DAEMON_BUILD);
    if dir.join(READY).is_file() {
        refresh_tools(&dir, src);
        return Ok(dir);
    }
    std::fs::create_dir_all(&root)?;
    // 반쯤 남은 폴더(복사하다 끊김)는 지우고 새로 만든다
    let _ = std::fs::remove_dir_all(&dir);
    let tmp = root.join(format!(".tmp-{}-{}", thuminal_protocol::DAEMON_BUILD, std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp)?;
    let result = (|| {
        for name in ["thuminald"].into_iter().chain(TOOLS).map(exe) {
            let from = src.join(&name);
            if from.is_file() {
                std::fs::copy(&from, tmp.join(&name))?;
                unquarantine(&tmp.join(&name));
            }
        }
        if let Some(app) = screen_app(src) {
            copy_dir(&app, &tmp.join(SCREEN_APP))?;
        }
        if let Some(plugin) = bundled_resource(src, "claude-plugin", ".claude-plugin/plugin.json") {
            copy_dir(&plugin, &tmp.join("claude-plugin"))?;
        }
        std::fs::write(tmp.join(READY), env!("CARGO_PKG_VERSION"))
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(e);
    }
    if let Err(e) = std::fs::rename(&tmp, &dir) {
        let _ = std::fs::remove_dir_all(&tmp);
        // 다른 앱 · CLI 가 먼저 만들었으면 그것을 쓴다
        if !dir.join(READY).is_file() {
            return Err(e);
        }
    }
    tracing::info!(event = "daemon_staged", dir = %dir.display());
    Ok(dir)
}

/// 고정 폴더(`dir`)의 것을 이 앱의 것으로 바꿔 끼운다. 이미 이 빌드면 CLI 와 원격 제어만 맞춘다
fn restage(dir: &Path, src: &Path, build: &str) -> std::io::Result<()> {
    let same = |a: &Path, b: &Path| matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b);
    // 그 폴더의 CLI 가 데몬을 띄우려 부른 것이다. 옆에 있는 것을 그대로 쓴다
    if same(dir, src) {
        return Ok(());
    }
    if dir.join(READY).is_file() && std::fs::read_to_string(dir.join(BUILD)).is_ok_and(|b| b == build) {
        refresh_tools(dir, src);
        return Ok(());
    }
    std::fs::create_dir_all(dir)?;
    // 반쯤 바꾼 채 끊기면 다음에 처음부터 다시 한다
    let _ = std::fs::remove_file(dir.join(READY));
    for name in ["thuminald"].into_iter().chain(TOOLS).map(exe) {
        if !refresh_tool(dir, src, &name) {
            return Err(std::io::Error::other(format!("{name} 을 바꾸지 못했다")));
        }
    }
    if let Some(plugin) = bundled_resource(src, "claude-plugin", ".claude-plugin/plugin.json") {
        let dest = dir.join("claude-plugin");
        let _ = std::fs::remove_dir_all(&dest);
        copy_dir(&plugin, &dest)?;
    }
    std::fs::write(dir.join(BUILD), build)?;
    std::fs::write(dir.join(READY), env!("CARGO_PKG_VERSION"))?;
    tracing::info!(event = "daemon_staged", dir = %dir.display());
    Ok(())
}

/// 빌드 폴더의 CLI 와 원격 제어를 이 앱의 것으로 바꿔 끼운다. 세션 안 CLI(상태 줄 · 훅 · `THUMINAL_CLI`)와 화면 도우미는
/// 데몬 옆 이 복사본이라, 이것만 바뀐 업데이트는 데몬 빌드 id 가 그대로여서 여기서 바꾸지 않으면 데몬을 다시 시작할 때까지 닿지 않는다.
/// 빌드 id 가 같으니 데몬과 맞는다
fn refresh_tools(dir: &Path, src: &Path) {
    let version = env!("CARGO_PKG_VERSION");
    if std::fs::read_to_string(dir.join(READY)).is_ok_and(|v| v == version) {
        return;
    }
    // 하나라도 바꾸지 못했으면 버전을 적지 않아 다음에 다시 한다
    // 하나가 안 돼도 나머지는 바꾼다
    let missed = TOOLS.iter().filter(|t| !refresh_tool(dir, src, &exe(t))).count();
    if refresh_screen_app(dir, src) && missed == 0 {
        let _ = std::fs::write(dir.join(READY), version);
        tracing::info!(event = "tools_refreshed", dir = %dir.display(), version);
    }
}

/// 도는 것이 있어도 되게 새 파일을 옆에 다 쓴 뒤 이름을 바꿔 끼운다
/// (Windows 는 도는 실행 파일을 덮어쓰지 못해 옛것을 먼저 다른 이름으로 비킨다)
fn refresh_tool(dir: &Path, src: &Path, name: &str) -> bool {
    let from = src.join(name);
    if !from.is_file() {
        return true;
    }
    let dest = dir.join(name);
    let tmp = dir.join(format!(".{name}-new-{}", std::process::id()));
    let old = dir.join(format!(".{name}-old-{}", std::process::id()));
    if let Err(e) = std::fs::copy(&from, &tmp) {
        let _ = std::fs::remove_file(&tmp);
        tracing::warn!(event = "tool_refresh_failed", name, error = %e);
        return false;
    }
    unquarantine(&tmp);
    let moved = cfg!(windows) && dest.exists() && std::fs::rename(&dest, &old).is_ok();
    if let Err(e) = std::fs::rename(&tmp, &dest) {
        if moved {
            let _ = std::fs::rename(&old, &dest);
        }
        let _ = std::fs::remove_file(&tmp);
        tracing::warn!(event = "tool_refresh_failed", name, error = %e);
        return false;
    }
    // Windows 에서 아직 도는 옛것은 지우지 못한다. 다음에 지운다
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            if e.file_name().to_string_lossy().starts_with(&format!(".{name}-old-")) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    true
}

/// 도우미 앱을 통째로 바꿔 끼운다. 떠 있는 도우미는 자기 앱이 바뀐 것을 보고 아무도 보지 않을 때 끝난다 (thuminal-screen `host.rs`)
fn refresh_screen_app(dir: &Path, src: &Path) -> bool {
    let Some(app) = screen_app(src) else { return true };
    let dest = dir.join(SCREEN_APP);
    let tmp = dir.join(format!(".{SCREEN_APP}-new-{}", std::process::id()));
    let old = dir.join(format!(".{SCREEN_APP}-old-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let swapped = copy_dir(&app, &tmp).and_then(|_| {
        let had = dest.exists() && std::fs::rename(&dest, &old).is_ok();
        std::fs::rename(&tmp, &dest).inspect_err(|_| {
            if had {
                let _ = std::fs::rename(&old, &dest);
            }
        })
    });
    let _ = std::fs::remove_dir_all(&old);
    if let Err(e) = &swapped {
        let _ = std::fs::remove_dir_all(&tmp);
        tracing::warn!(event = "tool_refresh_failed", name = SCREEN_APP, error = %e);
    }
    swapped.is_ok()
}

/// 설치본 웹 화면을 `runtime/web` 으로 맞춘다. 앱 버전이 같으면 그대로 둔다.
/// 새 폴더를 다 채운 뒤 바꿔 끼워, 떠 있는 데몬이 반쯤 복사된 파일을 내지 않게 한다
fn refresh_web(paths: &Paths, src: &Path) {
    let Some(web) = bundled_resource(src, "web", "index.html") else { return };
    let root = paths.runtime();
    let dest = root.join("web");
    let version = env!("CARGO_PKG_VERSION");
    if std::fs::read_to_string(dest.join(WEB_VERSION)).is_ok_and(|v| v == version) {
        return;
    }
    let tmp = root.join(format!(".web-tmp-{}", std::process::id()));
    let old = root.join(format!(".web-old-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let filled = std::fs::create_dir_all(&root).and_then(|_| copy_dir(&web, &tmp)).and_then(|_| std::fs::write(tmp.join(WEB_VERSION), version));
    if let Err(e) = filled {
        let _ = std::fs::remove_dir_all(&tmp);
        tracing::warn!(event = "web_stage_failed", error = %e);
        return;
    }
    let had = dest.exists() && std::fs::rename(&dest, &old).is_ok();
    if std::fs::rename(&tmp, &dest).is_err() {
        // 바꿔 끼우지 못했으면 옛것을 돌려놓는다
        if had {
            let _ = std::fs::rename(&old, &dest);
        }
        let _ = std::fs::remove_dir_all(&tmp);
        return;
    }
    let _ = std::fs::remove_dir_all(&old);
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let target = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_dir(&e.path(), &target)?;
        } else {
            std::fs::copy(e.path(), &target)?;
            unquarantine(&target);
        }
    }
    Ok(())
}

/// 브라우저로 받은 설치본이면 복사본에도 격리 표시가 따라와 Gatekeeper 가 실행을 막을 수 있어 뗀다 (macOS)
fn unquarantine(_path: &Path) {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;
        if let Ok(p) = std::ffi::CString::new(_path.as_os_str().as_bytes()) {
            // SAFETY: 살아 있는 C 문자열 두 개를 넘긴다
            unsafe { libc::removexattr(p.as_ptr(), c"com.apple.quarantine".as_ptr(), 0) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refreshes_tools_when_app_version_changed() {
        let t = tempfile::tempdir().unwrap();
        let (dir, src) = (t.path().join("build"), t.path().join("app"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(dir.join(READY), "0.0.1").unwrap();
        std::fs::write(dir.join(exe("thuminal")), "old").unwrap();
        std::fs::write(src.join(exe("thuminal")), "new").unwrap();
        // 옛 폴더에 없던 것도 채운다
        std::fs::write(src.join(exe("thuminal-screen")), "screen").unwrap();
        refresh_tools(&dir, &src);
        assert_eq!(std::fs::read_to_string(dir.join(exe("thuminal-screen"))).unwrap(), "screen");
        assert_eq!(std::fs::read_to_string(dir.join(exe("thuminal"))).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(dir.join(READY)).unwrap(), env!("CARGO_PKG_VERSION"));
        // 같은 버전이면 건드리지 않는다
        std::fs::write(src.join(exe("thuminal")), "newer").unwrap();
        refresh_tools(&dir, &src);
        assert_eq!(std::fs::read_to_string(dir.join(exe("thuminal"))).unwrap(), "new");
    }

    #[test]
    fn keeps_the_daemon_in_one_place() {
        let t = tempfile::tempdir().unwrap();
        let (dir, src) = (t.path().join("runtime/daemon"), t.path().join("app"));
        let read = |p: &str| std::fs::read_to_string(dir.join(p)).unwrap();
        let put = |text: &str| {
            std::fs::create_dir_all(src.join("claude-plugin/.claude-plugin")).unwrap();
            for name in ["thuminald", "thuminal", "thuminal-screen"] {
                std::fs::write(src.join(exe(name)), text).unwrap();
            }
            std::fs::write(src.join("claude-plugin/.claude-plugin/plugin.json"), text).unwrap();
        };
        put("one");
        restage(&dir, &src, "b1").unwrap();
        assert_eq!((read(&exe("thuminald")), read("claude-plugin/.claude-plugin/plugin.json")), ("one".into(), "one".into()));
        std::fs::write(dir.join("claude-plugin/gone"), "x").unwrap();
        // 같은 빌드면 데몬을 건드리지 않는다
        put("two");
        restage(&dir, &src, "b1").unwrap();
        assert_eq!(read(&exe("thuminald")), "one");
        // 다른 빌드면 같은 자리에서 바꾼다. 지금 도는 것이 있어도 된다
        #[cfg(windows)]
        let mut running = {
            std::fs::copy(std::env::var("COMSPEC").unwrap(), dir.join("thuminald.exe")).unwrap();
            std::process::Command::new(dir.join("thuminald.exe")).args(["/c", "pause"]).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null()).spawn().unwrap()
        };
        restage(&dir, &src, "b2").unwrap();
        assert_eq!((read(&exe("thuminald")), read(&exe("thuminal")), read(BUILD)), ("two".into(), "two".into(), "b2".into()));
        assert!(!dir.join("claude-plugin/gone").exists());
        #[cfg(windows)]
        {
            assert!(running.try_wait().unwrap().is_none(), "돌던 것이 끝났다");
            running.kill().unwrap();
            running.wait().unwrap();
        }
        // 그 폴더의 CLI 가 부르면 제 것을 제 위에 복사하지 않는다
        restage(&dir, &dir, "b3").unwrap();
        assert_eq!((read(&exe("thuminald")), read(BUILD)), ("two".into(), "b2".into()));
    }

    #[test]
    fn swaps_the_whole_screen_app() {
        let t = tempfile::tempdir().unwrap();
        // 설치본 차림: Contents/MacOS 옆 Contents/Helpers
        let (dir, src) = (t.path().join("build"), t.path().join("Contents/MacOS"));
        let bin = "Contents/MacOS/thuminal-screen";
        let write = |app: &Path, text: &str| {
            std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
            std::fs::write(app.join(bin), text).unwrap();
        };
        std::fs::create_dir_all(&src).unwrap();
        assert_eq!(screen_bin(&src.join("thuminald")), src.join(exe("thuminal-screen")));
        write(&t.path().join("Contents/Helpers").join(SCREEN_APP), "new");
        write(&dir.join(SCREEN_APP), "old");
        // 옛 앱에만 있던 파일은 남지 않는다. 남으면 서명이 깨진다
        std::fs::write(dir.join(SCREEN_APP).join("Contents/stale"), "x").unwrap();
        refresh_tools(&dir, &src);
        assert_eq!(std::fs::read_to_string(screen_bin(&dir.join("thuminald"))).unwrap(), "new");
        assert!(!dir.join(SCREEN_APP).join("Contents/stale").exists());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "임시 폴더가 남지 않는다");
    }
}
