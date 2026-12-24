//! OS 권한: 앱에 붙는 알림 권한을 읽고 묻고, 시스템 설정에서 그 권한이 있는 곳을 연다.
//!
//! 원격 제어와 클립보드 공유에 필요한 권한은 도우미(`thuminal-screen`)에 붙으므로 데몬이 답한다 (`screen_access` 요청).

use tauri::AppHandle;

type CmdResult<T> = Result<T, String>;

/// 알림을 띄워도 되는지: `granted` · `denied` · `unasked`(아직 묻지 않았다). 따로 허락받지 않는 OS 와 알 수 없을 때는 없다
#[tauri::command]
pub async fn notify_permission(app: AppHandle) -> Option<&'static str> {
    #[cfg(target_os = "macos")]
    {
        let _ = app;
        crate::notify::mac::permission().await
    }
    #[cfg(windows)]
    {
        use windows::UI::Notifications::{NotificationSetting, ToastNotificationManager};
        // 설치하지 않은 개발 앱은 Windows 가 id 를 몰라 오류를 준다
        let setting = ToastNotificationManager::CreateToastNotifierWithId(&app.config().identifier.as_str().into()).and_then(|n| n.Setting()).ok()?;
        Some(if setting == NotificationSetting::Enabled { "granted" } else { "denied" })
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = app;
        None
    }
}

/// 알림 권한을 묻는 창을 띄우고 답을 기다린다 (macOS). 이미 답했으면 창이 뜨지 않는다
#[tauri::command]
pub async fn notify_ask() {
    #[cfg(target_os = "macos")]
    crate::notify::mac::ask().await;
}

/// 시스템 설정에서 그 권한을 켜는 곳을 연다. `id` 는 화면의 `PermissionId` 다
#[tauri::command]
pub async fn open_permission_settings(app: AppHandle, id: String) -> CmdResult<()> {
    let url = if cfg!(target_os = "macos") {
        match id.as_str() {
            "notify" => format!("x-apple.systempreferences:com.apple.Notifications-Settings.extension?id={}", app.config().identifier),
            "screen" => "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture".into(),
            "input" => "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility".into(),
            "clipboard" => "x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension?Privacy_Pasteboard".into(),
            _ => return Err("열 설정이 없어요".into()),
        }
    } else if cfg!(windows) {
        match id.as_str() {
            "notify" => "ms-settings:notifications".into(),
            // "앱이 Windows 방화벽을 통해 통신하도록 허용" 은 주소가 없어 제어판으로 연다
            "inbound" => {
                let page = ["/name", "Microsoft.WindowsFirewall", "/page", "pageConfigureApps"];
                return std::process::Command::new("control.exe").args(page).spawn().map(drop).map_err(|e| e.to_string());
            }
            _ => return Err("열 설정이 없어요".into()),
        }
    } else {
        return Err("열 설정이 없어요".into());
    };
    tauri_plugin_opener::open_url(url, None::<&str>).map_err(|e| e.to_string())
}
