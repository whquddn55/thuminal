//! 창들이 함께 쓰는 설정. 고른 것은 데이터 폴더의 `screen-view.json` 에 남아 다음 창도 그대로 시작한다.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quality {
    #[default]
    Auto,
    Medium,
    Low,
}

impl Quality {
    /// 와이어의 최대 비트레이트. 0 이면 길에 맞춰 알아서 한다
    pub fn max_bitrate(self) -> u32 {
        match self {
            Quality::Auto => 0,
            Quality::Medium => 8_000_000,
            Quality::Low => 3_000_000,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Quality::Auto => "자동",
            Quality::Medium => "보통 (최대 8Mbps)",
            Quality::Low => "데이터 절약 (최대 3Mbps)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub quality: Quality,
    /// 시스템 단축키(Alt+Tab · Super 등)도 상대에게 보낸다
    pub system_keys: bool,
    pub sound: bool,
    /// ⌘ 와 Ctrl 을 맞바꾼다. 상대 OS 에 따라 다르므로 남기지 않는다
    #[serde(skip)]
    pub swap: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self { quality: Quality::Auto, system_keys: true, sound: true, swap: false }
    }
}

pub struct Store(PathBuf);

impl Store {
    pub fn new(file: PathBuf) -> Self {
        Self(file)
    }

    pub fn load(&self) -> Prefs {
        std::fs::read(&self.0).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save(&self, prefs: &Prefs) {
        let write = || std::fs::write(&self.0, serde_json::to_vec_pretty(prefs)?);
        if let Err(e) = write() {
            tracing::warn!(event = "screen_prefs_failed", error = %e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_choices_but_not_the_swap() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("screen-view.json"));
        assert_eq!(store.load(), Prefs::default());
        store.save(&Prefs { quality: Quality::Low, system_keys: false, sound: false, swap: true });
        assert_eq!(store.load(), Prefs { quality: Quality::Low, system_keys: false, sound: false, swap: false });
        // 깨졌거나 모르는 값이면 처음 값으로
        std::fs::write(dir.path().join("screen-view.json"), r#"{"quality":"ultra"}"#).unwrap();
        assert_eq!(store.load(), Prefs::default());
    }
}
