//! 모니터 목록과 해상도 맞추기.

use std::collections::HashMap;
use std::time::Duration;

use thuminal_screen_core::{Capture, Monitor, Result, ScreenError, ScreenSource, closest_mode};
use tracing::{info, warn};
use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::{LPARAM, LUID, RECT};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;
use windows::core::{BOOL, PCWSTR};

use crate::awake::Awake;
use crate::capture::{MonitorCapture, Way};
use crate::system::{hidden, input_desktop, physical, text};

/// 모니터 하나와, 이 OS 에서 그것을 가리키는 것들
#[derive(Clone)]
pub struct Display {
    pub monitor: Monitor,
    pub handle: HMONITOR,
    /// GDI 장치 이름 (`\\.\DISPLAY1`). 0 으로 끝난다
    pub device: [u16; 32],
    /// 흰색의 밝기를 물을 때 쓰는 번호
    target: Option<(LUID, u32)>,
}

/// 지금 켜진 모니터들. 왼쪽 위부터
pub fn displays() -> Result<Vec<Display>> {
    let _physical = physical();
    let mut handles: Vec<HMONITOR> = Vec::new();
    // SAFETY: `add` 는 이 호출이 끝날 때까지만 불리고, 그동안 `handles` 는 살아 있다
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(add), LPARAM(&raw mut handles as isize)) };
    let targets = targets();
    let mut out = Vec::new();
    for handle in handles {
        let mut info = MONITORINFOEXW { monitorInfo: MONITORINFO { cbSize: size_of::<MONITORINFOEXW>() as u32, ..Default::default() }, ..Default::default() };
        // SAFETY: 크기를 적은 MONITORINFOEXW 다. 그 사이 빠진 모니터면 실패하고 건너뛴다
        if !unsafe { GetMonitorInfoW(handle, (&raw mut info).cast()) }.as_bool() {
            continue;
        }
        let device = info.szDevice;
        let r = info.monitorInfo.rcMonitor;
        let mode = current_mode(&device);
        let target = targets.get(&text(&device));
        let (mut dpi, mut dpi_y) = (96, 96);
        // SAFETY: 지역 변수에 받는다
        let _ = unsafe { GetDpiForMonitor(handle, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y) };
        let id = target.map(|t| t.path.as_str()).filter(|p| !p.is_empty()).map_or_else(|| number(&text(&device)), number);
        out.push(Display {
            monitor: Monitor {
                id,
                name: target.map(|t| t.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| text(&device).trim_start_matches(r"\\.\").to_string()),
                x: r.left,
                y: r.top,
                width: (r.right - r.left) as u32,
                height: (r.bottom - r.top) as u32,
                scale: dpi as f32 / 96.0,
                refresh: target.map(|t| t.refresh).filter(|r| *r > 1.0).or_else(|| mode.map(|m| m.dmDisplayFrequency as f32).filter(|r| *r > 1.0)).unwrap_or(0.0),
                primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
                extra: false,
            },
            handle,
            device,
            target: target.map(|t| (t.adapter, t.id)),
        });
    }
    if out.is_empty() {
        return Err(ScreenError::Unavailable("이 컴퓨터에 켜진 모니터가 없어요".into()));
    }
    out.sort_by_key(|d| (d.monitor.x, d.monitor.y));
    Ok(out)
}

pub fn find(id: u32) -> Result<Display> {
    displays()?.into_iter().find(|d| d.monitor.id == id).ok_or_else(|| ScreenError::Unavailable("그 모니터를 찾지 못했어요".into()))
}

unsafe extern "system" fn add(monitor: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> BOOL {
    // SAFETY: `displays` 가 넘긴 Vec 의 주소다
    unsafe { (*(list.0 as *mut Vec<HMONITOR>)).push(monitor) };
    true.into()
}

/// 모니터의 이름과 변하지 않는 경로
struct Target {
    name: String,
    /// 만든 곳 · 모델 · 꽂은 자리가 든 장치 경로. 꽂고 빼도 같다
    path: String,
    refresh: f32,
    adapter: LUID,
    id: u32,
}

/// GDI 장치 이름마다 진짜 모니터. 화면을 복제하면 첫 모니터의 이름을 쓴다
fn targets() -> HashMap<String, Target> {
    let mut out = HashMap::new();
    for p in active_paths() {
        let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
        source.header = DISPLAYCONFIG_DEVICE_INFO_HEADER { r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, size: size_of_val(&source) as u32, adapterId: p.sourceInfo.adapterId, id: p.sourceInfo.id };
        let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
        target.header = DISPLAYCONFIG_DEVICE_INFO_HEADER { r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, size: size_of_val(&target) as u32, adapterId: p.targetInfo.adapterId, id: p.targetInfo.id };
        // SAFETY: 종류와 크기를 머리에 적은 구조체들이다
        let read = unsafe { DisplayConfigGetDeviceInfo(&mut source.header) == 0 && DisplayConfigGetDeviceInfo(&mut target.header) == 0 };
        if !read {
            continue;
        }
        let inside = [DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED];
        let name = match text(&target.monitorFriendlyDeviceName) {
            n if n.is_empty() && inside.contains(&target.outputTechnology) => "내장 디스플레이".into(),
            n => n,
        };
        let r = p.targetInfo.refreshRate;
        out.entry(text(&source.viewGdiDeviceName)).or_insert(Target {
            name,
            path: text(&target.monitorDevicePath),
            refresh: if r.Denominator == 0 { 0.0 } else { (f64::from(r.Numerator) / f64::from(r.Denominator)) as f32 },
            adapter: p.targetInfo.adapterId,
            id: p.targetInfo.id,
        });
    }
    out
}

fn active_paths() -> Vec<DISPLAYCONFIG_PATH_INFO> {
    let (mut paths, mut modes) = (0, 0);
    // SAFETY: 개수를 받아 그만큼의 자리를 만들고 함께 넘긴다. 그 사이 늘었으면 실패하고, 이름 없이 목록을 만든다
    unsafe {
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths, &mut modes).is_err() {
            return Vec::new();
        }
        let mut list = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
        let mut mode_list = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
        if QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut paths, list.as_mut_ptr(), &mut modes, mode_list.as_mut_ptr(), None).is_err() {
            return Vec::new();
        }
        list.truncate(paths as usize);
        list
    }
}

/// 이름으로 만든 번호 (FNV-1a)
fn number(name: &str) -> u32 {
    name.bytes().fold(0x811c_9dc5, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193))
}

impl Display {
    /// SDR 흰색의 밝기(nit). HDR 화면에서 보통 글과 창이 이 밝기로 나온다
    pub fn sdr_white(&self) -> f32 {
        const DEFAULT: f32 = 200.0;
        let Some((adapter, id)) = self.target else { return DEFAULT };
        let mut level = DISPLAYCONFIG_SDR_WHITE_LEVEL::default();
        level.header = DISPLAYCONFIG_DEVICE_INFO_HEADER { r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL, size: size_of_val(&level) as u32, adapterId: adapter, id };
        // SAFETY: 종류와 크기를 머리에 적은 구조체다
        let read = unsafe { DisplayConfigGetDeviceInfo(&mut level.header) == 0 };
        // 1000 이 80nit 다
        if read && level.SDRWhiteLevel > 0 { level.SDRWhiteLevel as f32 * 80.0 / 1000.0 } else { DEFAULT }
    }
}

fn blank_mode() -> DEVMODEW {
    DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() }
}

fn current_mode(device: &[u16; 32]) -> Option<DEVMODEW> {
    let mut mode = blank_mode();
    // SAFETY: 이름은 0 으로 끝나고, 크기를 적은 DEVMODEW 에 받는다
    unsafe { EnumDisplaySettingsW(PCWSTR(device.as_ptr()), ENUM_CURRENT_SETTINGS, &mut mode) }.as_bool().then_some(mode)
}

/// 이 모니터가 지원하는 모드들 (32비트 색만)
fn modes(device: &[u16; 32]) -> Vec<DEVMODEW> {
    let mut out = Vec::new();
    for n in 0.. {
        let mut mode = blank_mode();
        // SAFETY: 위와 같다. 돌아간 모니터(세로)도 지금 방향의 모드를 준다
        if !unsafe { EnumDisplaySettingsExW(PCWSTR(device.as_ptr()), ENUM_DISPLAY_SETTINGS_MODE(n), &mut mode, ENUM_DISPLAY_SETTINGS_FLAGS(0)) }.as_bool() {
            break;
        }
        if mode.dmBitsPerPel == 32 {
            out.push(mode);
        }
    }
    out
}

/// 바라는 크기에 가장 잘 맞는 모드의 번호. 크기가 같으면 지금 주사율에 가까운 것을 고른다
fn nearest(modes: &[(u32, u32, u32)], want: (u32, u32), refresh: u32) -> Option<usize> {
    let size = closest_mode(modes.iter().map(|m| (m.0, m.1)), want)?;
    (0..modes.len()).filter(|n| (modes[*n].0, modes[*n].1) == size).min_by_key(|n| modes[*n].2.abs_diff(refresh))
}

/// 바꾼 해상도. 버리면 설정에 적힌 해상도로 되돌린다.
/// 임시 모드(CDS_FULLSCREEN)라 설정에 남지 않고, 이 프로세스가 죽으면 Windows 가 되돌린다
struct Fitted {
    device: [u16; 32],
}

impl Drop for Fitted {
    fn drop(&mut self) {
        // SAFETY: 이름은 0 으로 끝난다. 모드를 주지 않으면 설정에 적힌 것으로 돌아간다
        let done = unsafe { ChangeDisplaySettingsExW(PCWSTR(self.device.as_ptr()), None, None, CDS_TYPE(0), None) };
        info!(event = "screen_mode_restored", device = text(&self.device), result = done.0);
    }
}

/// 이 컴퓨터의 모니터들
#[derive(Default)]
pub struct Screens {
    /// 정했으면 이 길로만 잡는다 (시험 · 진단용)
    only: Option<Way>,
}

impl Screens {
    pub fn only(way: Option<Way>) -> Self {
        Self { only: way }
    }
}

impl ScreenSource for Screens {
    fn monitors(&self) -> Result<Vec<Monitor>> {
        if input_desktop().is_none() {
            return Err(hidden());
        }
        Ok(displays()?.into_iter().map(|d| d.monitor).collect())
    }

    fn open(&self, monitor: u32) -> Result<Box<dyn Capture>> {
        Ok(Box::new(MonitorCapture::new(monitor, self.only)?))
    }

    fn keep_awake(&self) -> Box<dyn Send> {
        Box::new(Awake::new())
    }

    fn fit(&self, monitor: u32, width: u32, height: u32) -> Result<Box<dyn Send>> {
        let _physical = physical();
        let d = find(monitor)?;
        let list = modes(&d.device);
        let now = current_mode(&d.device);
        let sizes: Vec<_> = list.iter().map(|m| (m.dmPelsWidth, m.dmPelsHeight, m.dmDisplayFrequency)).collect();
        let at = nearest(&sizes, (width, height), now.map_or(60, |m| m.dmDisplayFrequency)).ok_or_else(|| ScreenError::Unavailable("이 모니터는 해상도를 바꿀 수 없어요".into()))?;
        let (w, h, refresh) = sizes[at];
        if now.is_some_and(|m| (m.dmPelsWidth, m.dmPelsHeight) == (w, h)) {
            return Ok(Box::new(()));
        }
        let mut mode = list[at];
        mode.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY;
        // SAFETY: 이름은 0 으로 끝나고, 모드는 이 모니터가 지원한다고 준 것이다
        let done = unsafe { ChangeDisplaySettingsExW(PCWSTR(d.device.as_ptr()), Some(&mode), None, CDS_FULLSCREEN, None) };
        if done != DISP_CHANGE_SUCCESSFUL {
            warn!(event = "screen_mode_failed", monitor, w, h, refresh, result = done.0);
            return Err(ScreenError::Unavailable("이 모니터의 해상도를 바꾸지 못했어요".into()));
        }
        info!(event = "screen_mode_changed", monitor, w, h, refresh);
        // 창들이 다시 놓이는 동안 잡으면 반쯤 바뀐 화면이 나간다
        std::thread::sleep(Duration::from_millis(200));
        Ok(Box::new(Fitted { device: d.device }))
    }

    fn takes_text(&self) -> bool {
        true
    }

    fn can_fit(&self) -> bool {
        displays().is_ok_and(|list| {
            list.iter().any(|d| {
                let modes = modes(&d.device);
                modes.iter().any(|m| (m.dmPelsWidth, m.dmPelsHeight) != (modes[0].dmPelsWidth, modes[0].dmPelsHeight))
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_refresh_rate_when_picking_a_mode() {
        let modes = [(1024, 768, 60), (1280, 720, 60), (1920, 1080, 144), (1920, 1080, 60), (2560, 1440, 60)];
        assert_eq!(nearest(&modes, (1900, 1060), 60), Some(3));
        assert_eq!(nearest(&modes, (1900, 1060), 144), Some(2));
        assert_eq!(nearest(&modes, (1000, 750), 60), Some(0));
        assert_eq!(nearest(&[], (900, 700), 60), None);
    }
}
