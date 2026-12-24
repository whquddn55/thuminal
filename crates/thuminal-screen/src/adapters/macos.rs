use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use thuminal_clipboard::ClipboardBackend;
use thuminal_clipboard_macos::Clipboard;
use thuminal_codec_openh264::OpenH264;
use thuminal_protocol::{ScreenAccess, ScreenGrant};
use thuminal_screen_core::host::InputFactory;
use thuminal_screen_core::{AudioSource, Codecs, ScreenSource};
use thuminal_screen_macos::{MacInput, Screens, Sounds, VideoToolbox, access, app};

pub fn codecs() -> Arc<dyn Codecs> {
    Arc::new(VideoToolbox::new(Arc::new(OpenH264)))
}

pub fn screen() -> Arc<dyn ScreenSource> {
    Arc::new(Screens)
}

pub fn input() -> InputFactory {
    Arc::new(|| Ok(Box::new(MacInput::new()?)))
}

pub fn audio() -> Option<Arc<dyn AudioSource>> {
    Some(Arc::new(Sounds))
}

/// 주 스레드는 앱 루프가 쓰므로 일은 다른 스레드에서 하고, 끝나면 프로세스를 끝낸다
pub fn run(work: impl FnOnce() -> Result<(), String> + Send + 'static) -> Result<(), String> {
    app::run(|| match work() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    })
}

/// 보는 창을 시작하기 전에. 띄운 앱이 아니라 도우미 앱의 권한을 쓰게 한다. 스레드를 만들기 전에 부른다
pub fn own_permissions() {
    app::own_permissions();
}

/// 보는 창이 시스템 단축키를 끌 수 있는지. `ask` 면 권한 창을 띄운다
pub fn may_grab_keys(ask: bool) -> bool {
    access::trusted() || (ask && access::ask_input())
}

/// 화면 기록을 허락받았으면 바로, 앱이 업데이트됐으면 보는 사람이 없을 때 다시 뜬다
pub fn stale(watching: bool) -> bool {
    access::granted_since() || (!watching && app::replaced())
}

pub fn log_to(path: &Path) -> Result<(), String> {
    app::log_to(path).map_err(|e| format!("로그 파일을 열지 못했다: {e}"))
}

/// 화면 기록 · 입력 · 클립보드 읽기 권한이 있는지. `ask` 를 주면 그 권한이 없을 때 묻는 창을 띄운다
pub fn permissions(ask: Option<ScreenGrant>) -> ScreenAccess {
    let now = access::now();
    let asked = match ask {
        Some(ScreenGrant::Screen) if !now.screen => !access::ask_screen(),
        Some(ScreenGrant::Input) if !now.input => !access::ask_input(),
        _ => false,
    };
    if asked {
        // 창은 시스템이 띄운다. 물은 프로세스가 곧바로 끝나 창이 사라지지 않게 잠깐 있는다
        std::thread::sleep(Duration::from_secs(1));
    }
    let now = access::now();
    ScreenAccess { screen: Some(now.screen), input: Some(now.input), inbound: None, clipboard: may_paste() }
}

/// 다른 앱이 복사한 것을 묻지 않고 읽어도 되는지. 앱 루프가 도는 주 스레드에서만 물을 수 있다
fn may_paste() -> Option<bool> {
    app::on_main(|_| thuminal_clipboard_macos::allowed()).flatten()
}

pub fn clipboard() -> Arc<dyn ClipboardBackend> {
    Arc::new(Clipboard::new(may_paste))
}
