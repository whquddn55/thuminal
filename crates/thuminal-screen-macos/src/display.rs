//! 모니터 목록과 해상도 바꾸기.
//!
//! macOS 의 화면 자리는 점(pt)이고 모니터마다 배율이 다르다. 와이어의 자리 · 크기는 화소라서 여기서 바꾼다.

use std::collections::HashMap;
use std::ptr::NonNull;

use objc2::runtime::NSObjectProtocol;
use objc2::sel;
use objc2_app_kit::NSScreen;
use objc2_core_foundation::{CFBoolean, CFRetained, CFUUID, CGRect};
use objc2_core_graphics::{
    CGBeginDisplayConfiguration, CGCancelDisplayConfiguration, CGCompleteDisplayConfiguration, CGConfigureDisplayWithDisplayMode, CGConfigureOption, CGDirectDisplayID,
    CGDisplayBounds, CGDisplayCopyAllDisplayModes, CGDisplayCopyDisplayMode, CGDisplayIsBuiltin, CGDisplayMode, CGDisplayModelNumber, CGDisplaySerialNumber, CGDisplayVendorNumber,
    CGError, CGGetActiveDisplayList, CGMainDisplayID, kCGDisplayShowDuplicateLowResolutionModes,
};
use objc2_foundation::{NSNumber, NSString};
use thuminal_screen_core::{Capture, ExtraMonitors, Monitor, Result, ScreenError, ScreenSource, closest_mode};

use crate::cf::{Carry, dict};
use crate::{access, app, awake, capture, virtuals};

#[link(name = "ColorSync", kind = "framework")]
unsafe extern "C-unwind" {
    /// `ColorSync/ColorSyncDevice.h`. 바인딩 크레이트에 없다
    fn CGDisplayCreateUUIDFromDisplayID(display: CGDirectDisplayID) -> Option<NonNull<CFUUID>>;
}

/// 이 컴퓨터의 모니터들
#[derive(Default)]
pub struct Screens;

/// 모니터 하나와 macOS 가 부르는 번호. 그 번호는 꽂고 빼면 바뀌므로 와이어에는 내지 않는다
pub struct Display {
    pub id: CGDirectDisplayID,
    pub monitor: Monitor,
    /// 화면 공간에서 차지한 자리 (pt)
    pub bounds: CGRect,
}

/// 켜진 모니터들, 왼쪽 위부터
pub fn displays() -> Result<Vec<Display>> {
    let mut ids = [0 as CGDirectDisplayID; 32];
    let mut count = 0u32;
    // SAFETY: 배열과 그 길이, 개수를 받을 변수를 넘긴다
    let done = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
    if done != CGError::Success {
        return Err(ScreenError::Unavailable("그 맥의 모니터를 읽지 못했어요. 맥에 로그인돼 있는지 확인해 주세요".into()));
    }
    let known = named();
    let main = CGMainDisplayID();
    let mut out: Vec<Display> = ids[..count as usize]
        .iter()
        .enumerate()
        .filter_map(|(i, &id)| {
            let mode = CGDisplayCopyDisplayMode(id)?;
            let bounds = CGDisplayBounds(id);
            let (width, height) = pixels(&mode, &bounds);
            let (name, fps) = known.get(&id).cloned().unwrap_or_else(|| {
                let name = if CGDisplayIsBuiltin(id) { "내장 디스플레이".to_string() } else { format!("디스플레이 {}", i + 1) };
                (name, 0.0)
            });
            let refresh = CGDisplayMode::refresh_rate(Some(&mode)) as f32;
            let monitor = Monitor {
                id: stable_id(id),
                name,
                x: 0,
                y: 0,
                width,
                height,
                scale: width as f32 / bounds.size.width.max(1.0) as f32,
                // 내장 화면은 0 을 주기도 한다
                refresh: if refresh > 0.0 { refresh } else { fps },
                primary: id == main,
                extra: virtuals::is_ours(id),
            };
            Some(Display { id, monitor, bounds })
        })
        .collect();
    // 자리에는 가장 큰 배율을 곱한다. 배율이 섞여 있어도 모니터끼리 겹치지 않고 차례가 지켜진다
    let scale = unit(&out);
    for d in &mut out {
        d.monitor.x = (d.bounds.origin.x * scale).round() as i32;
        d.monitor.y = (d.bounds.origin.y * scale).round() as i32;
    }
    out.sort_by_key(|d| (d.monitor.x, d.monitor.y));
    if out.is_empty() {
        return Err(ScreenError::Unavailable("그 맥에 켜진 모니터가 없어요".into()));
    }
    Ok(out)
}

/// 와이어의 자리 1 이 몇 분의 1pt 인가
pub fn unit(all: &[Display]) -> f64 {
    all.iter().map(|d| d.monitor.scale).fold(1.0, f32::max) as f64
}

pub fn find(monitor: u32) -> Result<Display> {
    displays()?.into_iter().find(|d| d.monitor.id == monitor).ok_or_else(|| ScreenError::Unavailable("모니터가 꺼졌거나 빠졌어요".into()))
}

/// 화소 크기. 세워 둔 모니터는 모드가 눕힌 크기를 주기도 해서 자리의 모양에 맞춘다
pub fn pixels(mode: &CGDisplayMode, bounds: &CGRect) -> (u32, u32) {
    let (w, h) = (CGDisplayMode::pixel_width(Some(mode)) as u32, CGDisplayMode::pixel_height(Some(mode)) as u32);
    if (w > h) != (bounds.size.width > bounds.size.height) && w != h { (h, w) } else { (w, h) }
}

/// 이름과 최대 주사율. 주 스레드에 앱 루프가 있을 때만 안다
fn named() -> HashMap<CGDirectDisplayID, (String, f32)> {
    app::on_main(|mtm| {
        let key = NSString::from_str("NSScreenNumber");
        NSScreen::screens(mtm)
            .iter()
            .filter_map(|s| {
                let id = s.deviceDescription().objectForKey(&key)?.downcast::<NSNumber>().ok()?.as_u32();
                // macOS 12 부터
                let fps = if s.respondsToSelector(sel!(maximumFramesPerSecond)) { s.maximumFramesPerSecond() as f32 } else { 0.0 };
                Some((id, (s.localizedName().to_string(), fps)))
            })
            .collect()
    })
    .unwrap_or_default()
}

/// 꽂고 빼거나 다시 켜도 같은 번호 (UUID 의 FNV-1a). UUID 가 없으면 제조사 · 모델 · 일련번호로 만든다
fn stable_id(id: CGDirectDisplayID) -> u32 {
    // SAFETY: 켜진 모니터의 번호를 넘긴다. 받은 것은 우리가 놓는다 (Create 규칙)
    let uuid = unsafe { CGDisplayCreateUUIDFromDisplayID(id).map(|u| CFRetained::from_raw(u)) };
    let bytes: Vec<u8> = match uuid {
        Some(u) => <[u8; 16]>::from(u.uuid_bytes()).to_vec(),
        None => [CGDisplayVendorNumber(id), CGDisplayModelNumber(id), CGDisplaySerialNumber(id)].iter().flat_map(|n| n.to_be_bytes()).collect(),
    };
    bytes.iter().fold(0x811c_9dc5, |h, b| (h ^ *b as u32).wrapping_mul(0x0100_0193))
}

impl ScreenSource for Screens {
    /// 화면 기록 권한이 없으면 목록도 주지 않는다. 보는 쪽은 무엇을 켜야 하는지 보이고 기다린다
    fn monitors(&self) -> Result<Vec<Monitor>> {
        access::need_screen()?;
        // 가상 모니터를 다시 만드는 동안에는 빠진 목록이 나간다
        let _settled = virtuals::settled();
        Ok(displays()?.into_iter().map(|d| d.monitor).collect())
    }

    fn open(&self, monitor: u32) -> Result<Box<dyn Capture>> {
        access::need_screen()?;
        let _settled = virtuals::settled();
        Ok(Box::new(capture::MacCapture::new(find(monitor)?)?))
    }

    fn keep_awake(&self) -> Box<dyn Send> {
        Box::new(awake::Awake::new())
    }

    fn fit(&self, monitor: u32, width: u32, height: u32) -> Result<Box<dyn Send>> {
        let d = find(monitor)?;
        let before = CGDisplayCopyDisplayMode(d.id).ok_or_else(|| ScreenError::Unavailable("지금 해상도를 읽지 못했어요".into()))?;
        let modes = modes(d.id);
        let sizes: Vec<Mode> = modes.iter().map(|m| Mode::of(m)).collect();
        let best = choose(&sizes, (width, height), d.monitor.scale).ok_or_else(|| ScreenError::Unavailable("이 모니터는 해상도를 바꿀 수 없어요".into()))?;
        if sizes[best] != Mode::of(&before) {
            switch(d.id, &modes[best])?;
        }
        Ok(Box::new(Fitted { id: d.id, before: Carry(before) }))
    }

    fn takes_text(&self) -> bool {
        true
    }

    fn extra(&self) -> Option<&dyn ExtraMonitors> {
        virtuals::possible().then_some(&virtuals::Virtuals)
    }

    fn can_fit(&self) -> bool {
        displays().is_ok_and(|all| all.iter().any(|d| modes(d.id).len() > 1))
    }
}

/// 바꾼 해상도. 버리면 되돌린다. 도우미가 죽어도 macOS 가 되돌린다 (`ForAppOnly`)
struct Fitted {
    id: CGDirectDisplayID,
    before: Carry<CFRetained<CGDisplayMode>>,
}

impl Drop for Fitted {
    fn drop(&mut self) {
        if let Err(e) = switch(self.id, &self.before.0) {
            tracing::warn!(event = "display_restore_failed", error = %e);
        }
    }
}

/// 고를 수 있는 해상도. Retina 의 배율 모드까지 넣는다
pub fn modes(id: CGDirectDisplayID) -> Vec<CFRetained<CGDisplayMode>> {
    // SAFETY: 살아 있는 상수 글이다
    let all = dict(&[(unsafe { kCGDisplayShowDuplicateLowResolutionModes }, CFBoolean::new(true))]);
    // SAFETY: 문서가 정한 열쇠 하나를 담은 사전이다
    let Some(list) = (unsafe { CGDisplayCopyAllDisplayModes(id, Some(all.as_opaque())) }) else { return Vec::new() };
    // SAFETY: 이 함수가 주는 배열에는 CGDisplayMode 만 들어 있다
    let list = unsafe { CFRetained::cast_unchecked::<objc2_core_foundation::CFArray<CGDisplayMode>>(list) };
    list.iter().filter(|m| CGDisplayMode::is_usable_for_desktop_gui(Some(m))).collect()
}

pub fn switch(id: CGDirectDisplayID, mode: &CGDisplayMode) -> Result<()> {
    let mut config = std::ptr::null_mut();
    // SAFETY: 받을 자리를 넘겨 설정을 시작하고, 성공했을 때만 그것으로 바꾸고 마친다(실패하면 버린다)
    let done = unsafe {
        let mut e = CGBeginDisplayConfiguration(&mut config);
        if e == CGError::Success {
            e = CGConfigureDisplayWithDisplayMode(config, id, Some(mode), None);
            if e == CGError::Success {
                e = CGCompleteDisplayConfiguration(config, CGConfigureOption::ForAppOnly);
            } else {
                CGCancelDisplayConfiguration(config);
            }
        }
        e
    };
    if done == CGError::Success { Ok(()) } else { Err(ScreenError::Unavailable(format!("해상도를 바꾸지 못했어요 ({})", done.0))) }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mode {
    /// 화소와 점
    pub pixels: (u32, u32),
    points: (u32, u32),
    refresh: f64,
}

impl Mode {
    pub fn of(m: &CGDisplayMode) -> Self {
        let m = Some(m);
        Self {
            pixels: (CGDisplayMode::pixel_width(m) as u32, CGDisplayMode::pixel_height(m) as u32),
            points: (CGDisplayMode::width(m) as u32, CGDisplayMode::height(m) as u32),
            refresh: CGDisplayMode::refresh_rate(m),
        }
    }

    pub fn scale(&self) -> f32 {
        self.pixels.0 as f32 / self.points.0.max(1) as f32
    }
}

/// 보는 창에 가장 잘 맞는 화소 크기의 모드. 그 크기가 여럿이면 글씨가 너무 커지지 않는 것(가로 1024pt 이상), 지금 배율과 같은 것,
/// 주사율이 높은 것 차례로 고른다
fn choose(modes: &[Mode], want: (u32, u32), scale: f32) -> Option<usize> {
    let size = closest_mode(modes.iter().map(|m| m.pixels), want)?;
    let rank = |i: &usize| (modes[*i].points.0 >= 1024, (modes[*i].scale() - scale).abs() < 0.1);
    let same = (0..modes.len()).filter(|&i| modes[i].pixels == size);
    same.max_by(|a, b| rank(a).cmp(&rank(b)).then(modes[*a].refresh.total_cmp(&modes[*b].refresh)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(pixels: (u32, u32), scale: u32, refresh: f64) -> Mode {
        Mode { pixels, points: (pixels.0 / scale, pixels.1 / scale), refresh }
    }

    #[test]
    fn picks_the_closest_mode() {
        let modes = [m((3840, 2160), 2, 60.0), m((3840, 2160), 1, 60.0), m((1920, 1080), 1, 60.0), m((1920, 1080), 1, 120.0), m((1920, 1080), 2, 120.0), m((1280, 800), 1, 60.0)];
        // 같은 크기면 지금 배율을 지킨다
        assert_eq!(choose(&modes, (3800, 2100), 2.0), Some(0));
        assert_eq!(choose(&modes, (3800, 2100), 1.0), Some(1));
        // 1920 을 2배로 그리면 960pt 라 너무 크다. 주사율은 높은 쪽
        assert_eq!(choose(&modes, (1900, 1060), 2.0), Some(3));
        assert_eq!(choose(&modes, (1300, 800), 1.0), Some(5));
        assert_eq!(choose(&[], (1300, 780), 1.0), None);
    }

    #[test]
    fn lists_monitors_with_stable_ids() {
        let once = displays().unwrap();
        let again = displays().unwrap();
        for (a, b) in once.iter().zip(&again) {
            eprintln!("모니터 {} {:?} {:?}", a.id, a.monitor, a.bounds);
            assert_eq!(a.monitor, b.monitor);
            assert!(a.monitor.width > 0 && a.monitor.scale >= 1.0);
        }
        assert_eq!(once.iter().filter(|d| d.monitor.primary).count(), 1);
        eprintln!("해상도 {:?}", modes(once[0].id).iter().map(|m| Mode::of(m)).collect::<Vec<_>>());
    }
}
