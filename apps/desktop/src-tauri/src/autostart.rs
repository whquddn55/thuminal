//! 컴퓨터에 로그인하면 앱을 저절로 켠다. OS 마다 사용자 것인 자리에 적고, 관리자 권한은 쓰지 않는다.
//!
//! 앱이 켜져야 데몬이 뜨고 원격으로 들어올 수 있다. 모니터 없는 Linux 는 가상 화면의 데스크톱이 이것을 읽어 앱을 켠다
//! (`crates/thuminal-screen/src/virtual_screen.rs`).

type CmdResult<T> = Result<T, String>;

/// 켜져 있는지. 설치본이 아니면(개발 앱) 없다
#[tauri::command]
pub fn autostart_get() -> Option<bool> {
    os::target().map(|_| os::is_on())
}

#[tauri::command]
pub fn autostart_set(on: bool) -> CmdResult<bool> {
    let target = os::target().ok_or("설치한 앱에서만 켤 수 있어요")?;
    if on != os::is_on() {
        os::set(on.then_some(target.as_path())).map_err(|e| format!("자동 실행을 바꾸지 못했어요: {e}"))?;
    }
    Ok(os::is_on())
}

#[cfg(target_os = "linux")]
mod os {
    use std::path::{Path, PathBuf};

    pub fn target() -> Option<PathBuf> {
        if cfg!(debug_assertions) {
            return None;
        }
        // AppImage 는 실행할 때마다 다른 자리에 풀린다
        std::env::var_os("APPIMAGE").map(PathBuf::from).or_else(|| std::env::current_exe().ok())
    }

    fn file() -> Option<PathBuf> {
        let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
        Some(config.or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")))?.join("autostart/thuminal.desktop"))
    }

    /// 데스크톱의 시작 프로그램 설정에서 끄면 파일은 두고 이 줄들을 넣는다
    pub fn enabled(entry: &str) -> bool {
        !entry.lines().map(|l| l.replace(' ', "").to_lowercase()).any(|l| l == "hidden=true" || l == "x-gnome-autostart-enabled=false")
    }

    pub fn is_on() -> bool {
        file().and_then(|f| std::fs::read_to_string(f).ok()).is_some_and(|t| enabled(&t))
    }

    pub fn entry(app: &Path) -> String {
        // Exec 의 따옴표 안에서는 " ` $ \ 앞에 \ 를 붙이고, 값 자체의 \ 가 한 번 더 풀린다. % 는 %% 다
        let mut path = String::new();
        for c in app.display().to_string().chars() {
            match c {
                '"' | '`' | '$' => path.extend(['\\', '\\', c]),
                '\\' => path.push_str("\\\\\\\\"),
                '%' => path.push_str("%%"),
                c => path.push(c),
            }
        }
        format!("[Desktop Entry]\nType=Application\nName=thuminal\nExec=\"{path}\"\nIcon=thuminal-desktop\nTerminal=false\n")
    }

    pub fn set(app: Option<&Path>) -> std::io::Result<()> {
        let file = file().ok_or(std::io::ErrorKind::NotFound)?;
        match app {
            Some(app) => {
                std::fs::create_dir_all(file.parent().unwrap_or(Path::new("/")))?;
                std::fs::write(file, entry(app))
            }
            None => std::fs::remove_file(file),
        }
    }
}

#[cfg(target_os = "macos")]
mod os {
    use std::path::{Path, PathBuf};

    /// 앱 번들. 내려받은 자리에서 바로 켜면 macOS 가 읽기 전용 임시 자리에서 돌리므로 뺀다
    pub fn target() -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?;
        let app = exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app"))?.to_path_buf();
        (!cfg!(debug_assertions) && !app.to_string_lossy().contains("/AppTranslocation/")).then_some(app)
    }

    fn file() -> Option<PathBuf> {
        Some(PathBuf::from(std::env::var_os("HOME")?).join("Library/LaunchAgents/dev.thuminal.app.login.plist"))
    }

    pub fn is_on() -> bool {
        file().is_some_and(|f| f.exists())
    }

    /// launchd 가 앱을 바로 띄우면 앱이 끝날 때 데몬까지 정리하므로 `open` 으로 켠다
    pub fn entry(app: &Path) -> String {
        let app = app.display().to_string().replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
             <plist version=\"1.0\">\n<dict>\n  <key>Label</key>\n  <string>dev.thuminal.app.login</string>\n  <key>AssociatedBundleIdentifiers</key>\n  <string>dev.thuminal.app</string>\n\
             \x20 <key>ProgramArguments</key>\n  <array>\n    <string>/usr/bin/open</string>\n    <string>{app}</string>\n  </array>\n\
             \x20 <key>RunAtLoad</key>\n  <true/>\n  <key>LimitLoadToSessionType</key>\n  <string>Aqua</string>\n</dict>\n</plist>\n"
        )
    }

    /// 다음 로그인부터 듣는다. 지금은 앱이 켜져 있어 launchd 에 바로 올릴 까닭이 없다
    pub fn set(app: Option<&Path>) -> std::io::Result<()> {
        let file = file().ok_or(std::io::ErrorKind::NotFound)?;
        match app {
            Some(app) => {
                std::fs::create_dir_all(file.parent().unwrap_or(Path::new("/")))?;
                std::fs::write(file, entry(app))
            }
            None => std::fs::remove_file(file),
        }
    }
}

#[cfg(windows)]
mod os {
    use std::path::{Path, PathBuf};

    use windows_registry::CURRENT_USER;

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const NAME: &str = "thuminal";

    pub fn target() -> Option<PathBuf> {
        if cfg!(debug_assertions) { None } else { std::env::current_exe().ok() }
    }

    /// 사용자가 시작프로그램 폴더에 직접 넣어 둔 바로 가기
    fn shortcut() -> Option<PathBuf> {
        let f = PathBuf::from(std::env::var_os("APPDATA")?).join(r"Microsoft\Windows\Start Menu\Programs\Startup\thuminal.lnk");
        f.exists().then_some(f)
    }

    fn registered() -> bool {
        CURRENT_USER.open(RUN).and_then(|k| k.get_string(NAME)).is_ok()
    }

    pub fn is_on() -> bool {
        shortcut().is_some() || registered()
    }

    pub fn entry(app: &Path) -> String {
        format!("\"{}\"", app.display())
    }

    fn other(e: impl std::fmt::Display) -> std::io::Error {
        std::io::Error::other(e.to_string())
    }

    pub fn set(app: Option<&Path>) -> std::io::Result<()> {
        let run = CURRENT_USER.create(RUN).map_err(other)?;
        match app {
            Some(app) => run.set_string(NAME, entry(app)).map_err(other),
            None => {
                if let Some(f) = shortcut() {
                    std::fs::remove_file(f)?;
                }
                if registered() { run.remove_value(NAME).map_err(other) } else { Ok(()) }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    #[test]
    fn entry_names_the_app() {
        let e = super::os::entry(Path::new("/opt/a b/thuminal"));
        assert!(e.contains("/opt/a b/thuminal"), "{e}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reads_what_desktops_write() {
        use super::os::{enabled, entry};
        assert!(enabled(&entry(Path::new("/usr/bin/thuminal-desktop"))));
        assert!(!enabled("[Desktop Entry]\nHidden=true\n") && !enabled("X-GNOME-Autostart-enabled = false\n"));
        assert!(entry(Path::new("/a%b$c")).contains(r#"Exec="/a%%b\\$c""#));
    }
}
