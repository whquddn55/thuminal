use std::path::Path;
use std::sync::Arc;

use thuminal_codec_openh264::OpenH264;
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
pub fn prepare_view() {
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

/// 화면 기록 · 입력 권한이 있는지. `ask` 면 없는 것의 권한 창을 띄운다
pub fn permissions(ask: bool) -> (bool, bool) {
    let mut a = access::now();
    if ask {
        a.screen = a.screen || access::ask_screen();
        a.input = a.input || access::ask_input();
    }
    (a.screen, a.input)
}
