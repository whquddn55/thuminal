//! X 서버 찾기 · 붙기와 모니터 목록.

use std::collections::BTreeSet;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use thuminal_screen_core::{Capture, Monitor, Result, ScreenError, ScreenSource};
use tracing::debug;
use x11rb::connection::Connection;
use x11rb::protocol::randr::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, Screen};
use x11rb::rust_connection::{DefaultStream, RustConnection};

/// 우리가 만든 가상 화면의 열쇠 파일 이름. 시험용 Xvfb 와 이것으로 가른다
pub const VIRTUAL_AUTH: &str = "thuminal-virtual.Xauthority";

/// X 서버에 붙은 연결 하나
pub struct Display {
    pub number: u32,
    pub conn: RustConnection,
    pub screen: usize,
}

impl Display {
    pub fn open(number: u32, keys: &mut Keys) -> Result<Self> {
        let mut last = ScreenError::Unavailable(format!("X 서버 :{number} 에 붙지 못했어요"));
        for find in [Keys::near, Keys::running] {
            for auth in find(keys, number) {
                let (name, data) = auth.unwrap_or_default();
                // 꺼진 서버의 소켓 파일이 남아 있기도 하다. 그러면 열쇠를 더 찾지 않고 여기서 끝난다
                let stream = UnixStream::connect(format!("/tmp/.X11-unix/X{number}")).map_err(ScreenError::other)?;
                let (stream, _) = DefaultStream::from_unix_stream(stream).map_err(ScreenError::other)?;
                match RustConnection::connect_to_stream_with_auth_info(stream, 0, name, data) {
                    Ok(conn) => return Ok(Self { number, conn, screen: 0 }),
                    Err(e) => last = ScreenError::Unavailable(format!("X 서버 :{number} 에 붙지 못했어요: {e}")),
                }
            }
        }
        Err(last)
    }

    pub fn screen(&self) -> &Screen {
        &self.conn.setup().roots[self.screen]
    }

    pub fn root(&self) -> u32 {
        self.screen().root
    }

    /// Wayland 데스크톱이 X11 앱에 내주는 서버인지. 화면은 검게 잡히고 입력도 듣지 않아 쓰지 않는다
    fn is_xwayland(&self) -> bool {
        let c = &self.conn;
        // 확장 이름은 21.1 부터 있다. 그 전 것은 모니터 이름(XWAYLAND0 …)으로 안다
        let named = || {
            let list = randr::get_monitors(c, self.root(), true).ok()?.reply().ok()?;
            let name = c.get_atom_name(list.monitors.first()?.name).ok()?.reply().ok()?;
            Some(name.name.starts_with(b"XWAYLAND"))
        };
        c.query_extension(b"XWAYLAND").is_ok_and(|r| r.reply().is_ok_and(|r| r.present)) || named().unwrap_or(false)
    }

    /// 창 관리자가 떠 있다 (EWMH 의 `_NET_SUPPORTING_WM_CHECK`. 가리키는 창이 살아 있어야 한다)
    fn has_desktop(&self) -> bool {
        let check = || {
            let c = &self.conn;
            let name = c.intern_atom(true, b"_NET_SUPPORTING_WM_CHECK").ok()?.reply().ok()?.atom;
            let window = |on: u32| c.get_property(false, on, name, AtomEnum::WINDOW, 0, 1).ok()?.reply().ok()?.value32()?.next();
            let keeper = window(self.root())?;
            (window(keeper)? == keeper).then_some(())
        };
        check().is_some()
    }

    pub fn monitors(&self) -> Result<Vec<Monitor>> {
        let c = &self.conn;
        c.randr_query_version(1, 5).map_err(ScreenError::other)?.reply().map_err(ScreenError::other)?;
        let list = randr::get_monitors(c, self.root(), true).map_err(ScreenError::other)?.reply().map_err(ScreenError::other)?;
        let res = randr::get_screen_resources_current(c, self.root()).map_err(ScreenError::other)?.reply().map_err(ScreenError::other)?;
        let refresh = |output: Option<&u32>| -> Option<f32> {
            let output = c.randr_get_output_info(*output?, res.config_timestamp).ok()?.reply().ok()?;
            let crtc = c.randr_get_crtc_info(output.crtc, res.config_timestamp).ok()?.reply().ok()?;
            let mode = res.modes.iter().find(|m| m.id == crtc.mode)?;
            let total = mode.htotal as f32 * mode.vtotal as f32;
            (total > 0.0).then(|| mode.dot_clock as f32 / total)
        };
        let mut out = Vec::new();
        for m in &list.monitors {
            let name = c.get_atom_name(m.name).map_err(ScreenError::other)?.reply().map_err(ScreenError::other)?;
            let name = String::from_utf8_lossy(&name.name).into_owned();
            out.push(Monitor {
                id: monitor_id(self.number, &name),
                name: format!("{name} (:{})", self.number),
                x: m.x as i32,
                y: m.y as i32,
                width: m.width as u32,
                height: m.height as u32,
                scale: 1.0,
                refresh: refresh(m.outputs.first()).unwrap_or(0.0),
                primary: m.primary,
                extra: false,
            });
        }
        // X 서버는 주 모니터부터 준다. 사람이 보는 차례(왼쪽 위부터)로 바꾼다
        out.sort_by_key(|m| (m.x, m.y));
        Ok(out)
    }
}

/// 그 번호의 X 서버가 Xvfb 면 실행 인자. 소켓을 연 프로세스를 본다
fn xvfb_args(number: u32) -> Option<String> {
    let stream = UnixStream::connect(format!("/tmp/.X11-unix/X{number}")).ok()?;
    let mut peer = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut len = size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: 커널은 len 만큼만 peer 에 쓴다
    let ok = unsafe { libc::getsockopt(stream.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut peer).cast(), &mut len) } == 0;
    let read = |what: &str| std::fs::read(format!("/proc/{}/{what}", peer.pid)).ok();
    if !ok || read("comm")?.trim_ascii_end() != b"Xvfb" {
        return None;
    }
    Some(String::from_utf8_lossy(&read("cmdline")?).into_owned())
}

/// 사람에게 보이는 이름(`HDMI-1 (:0)`)에서 뒤에 붙인 서버 번호를 뗀 것
pub(crate) fn randr_name(m: &Monitor) -> &str {
    m.name.rsplit_once(" (:").map_or(&m.name, |(name, _)| name)
}

/// 서버 번호와 모니터 이름으로 만든 번호. 꽂고 빼거나 자리가 바뀌어도 같다 (FNV-1a)
fn monitor_id(display: u32, name: &str) -> u32 {
    let mut h = 0x811c_9dc5u32;
    for b in display.to_be_bytes().iter().chain(name.as_bytes()) {
        h = (h ^ *b as u32).wrapping_mul(0x0100_0193);
    }
    h
}

/// 이 컴퓨터의 X 서버들
pub struct X11 {
    /// 정했으면 그 서버들만 본다 (시험용)
    only: Option<Vec<u32>>,
}

impl X11 {
    /// 떠 있는 X 서버를 모두 본다
    pub fn all() -> Self {
        Self { only: None }
    }

    pub fn only(displays: Vec<u32>) -> Self {
        Self { only: Some(displays) }
    }

    pub fn numbers(&self) -> Vec<u32> {
        if let Some(only) = &self.only {
            return only.clone();
        }
        let mut found: BTreeSet<u32> = std::fs::read_dir("/tmp/.X11-unix")
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().to_str()?.strip_prefix('X')?.parse().ok())
            .collect();
        // 지금 쓰는 서버를 맨 앞에 둔다. 첫 모니터가 처음 열 화면이 된다
        let here = std::env::var("DISPLAY").ok().and_then(|d| display_number(&d)).filter(|n| found.remove(n));
        here.into_iter().chain(found).collect()
    }

    /// 프로그램이 시험하려고 띄운 가상 화면(Xvfb)인지. 우리가 만든 것과 Xorg 로 만든 것은 사람이 쓴다. 볼 서버를 정했으면 모두 아니다
    pub fn is_throwaway(&self, number: u32) -> bool {
        self.only.is_none() && xvfb_args(number).is_some_and(|a| !a.contains(VIRTUAL_AUTH))
    }

    /// 우리가 만든 가상 화면(`thuminal-screen virtual run`)의 번호
    pub fn virtual_display(&self) -> Option<u32> {
        self.numbers().into_iter().find(|n| xvfb_args(*n).is_some_and(|a| a.contains(VIRTUAL_AUTH)))
    }

    /// 사람이 쓸 수 있는 화면이 있는지. 시험용 Xvfb 와 모니터 없는 서버는 치지 않는다
    pub fn has_screen(&self) -> bool {
        self.displays().is_ok_and(|all| all.iter().any(|(d, _)| !self.is_throwaway(d.number)))
    }

    /// 볼 수 있는 서버마다 모니터 목록
    pub(crate) fn displays(&self) -> Result<Vec<(Display, Vec<Monitor>)>> {
        let mut out = Vec::new();
        let mut last = ScreenError::Unavailable("이 컴퓨터에 X11 화면이 없어요".into());
        let mut keys = Keys::default();
        for n in self.numbers() {
            match Display::open(n, &mut keys).and_then(|d| if d.is_xwayland() { Ok((d, Vec::new())) } else { d.monitors().map(|m| (d, m)) }) {
                Ok((d, m)) if !m.is_empty() => out.push((d, m)),
                Ok(_) => debug!(event = "x11_no_monitor", display = n),
                Err(e) => {
                    debug!(event = "x11_unreachable", display = n, error = %e);
                    last = e;
                }
            }
        }
        // 다른 프로그램이 시험하려고 띄운 빈 화면은 까맣기만 하다. 볼 것이 그것뿐이면 그대로 둔다
        let empty: Vec<bool> = out.iter().map(|(d, _)| self.is_throwaway(d.number) && !d.has_desktop()).collect();
        if empty.contains(&false) {
            let mut empty = empty.into_iter();
            out.retain(|_| empty.next() == Some(false));
        }
        if out.is_empty() { Err(last) } else { Ok(out) }
    }
}

impl ScreenSource for X11 {
    fn monitors(&self) -> Result<Vec<Monitor>> {
        let displays = self.displays()?;
        let mut all: Vec<Monitor> = displays.into_iter().flat_map(|(_, m)| m).collect();
        // 주 모니터는 하나만 둔다. 정한 것이 없으면 첫 모니터다
        let main = all.iter().position(|m| m.primary).unwrap_or(0);
        for (i, m) in all.iter_mut().enumerate() {
            m.primary = i == main;
        }
        Ok(all)
    }

    fn open(&self, monitor: u32) -> Result<Box<dyn Capture>> {
        for (display, monitors) in self.displays()? {
            if let Some(m) = monitors.into_iter().find(|m| m.id == monitor) {
                return Ok(Box::new(crate::capture::X11Capture::new(display, m)?));
            }
        }
        Err(ScreenError::Unavailable("그 모니터를 찾지 못했어요".into()))
    }

    fn keep_awake(&self) -> Box<dyn Send> {
        Box::new(crate::awake::Awake::new(self.numbers()))
    }

    fn fit(&self, monitor: u32, width: u32, height: u32) -> Result<Box<dyn Send>> {
        for (display, monitors) in self.displays()? {
            if let Some(m) = monitors.iter().find(|m| m.id == monitor) {
                let name = randr_name(m).to_string();
                return Ok(Box::new(crate::fit::Fitted::new(display, &name, width, height)?));
            }
        }
        Err(ScreenError::Unavailable("그 모니터를 찾지 못했어요".into()))
    }

    fn takes_text(&self) -> bool {
        true
    }

    fn can_fit(&self) -> bool {
        self.displays().is_ok_and(|all| all.iter().any(|(d, monitors)| monitors.iter().any(|m| crate::fit::possible(d, randr_name(m)))))
    }
}

/// `:99.0` · `unix:0` 의 번호. 다른 컴퓨터의 X 서버(`host:0`)는 보지 않는다
fn display_number(display: &str) -> Option<u32> {
    let (host, rest) = display.rsplit_once(':')?;
    if !(host.is_empty() || host == "unix") {
        return None;
    }
    rest.split('.').next()?.parse().ok()
}

type Auth = (Vec<u8>, Vec<u8>);

/// X 서버에 붙을 때 쓸 열쇠를 찾는다
#[derive(Default)]
pub struct Keys {
    /// 도는 프로세스가 쓰는 서버 번호와 열쇠 파일. 프로세스가 많으면 훑는 데 0.1초쯤 걸려, 필요할 때 한 번만 읽고 서버들이 함께 쓴다
    running: Option<Vec<(u32, PathBuf)>>,
}

impl Keys {
    /// 가까이 있는 열쇠들. 마지막은 열쇠 없이다
    fn near(&mut self, display: u32) -> Vec<Option<Auth>> {
        let home = std::env::var_os("HOME").map(|h| Path::new(&h).join(".Xauthority"));
        let files: Vec<PathBuf> = std::env::var_os("XAUTHORITY").map(PathBuf::from).into_iter().chain(home).collect();
        read_cookies(files.iter(), display).map(Some).chain([None]).collect()
    }

    /// 같은 사용자의 프로세스가 그 서버에 쓰는 열쇠들. 데몬은 데스크톱 세션 밖(systemd · ssh)에서 뜰 수 있다
    fn running(&mut self, display: u32) -> Vec<Option<Auth>> {
        let all = self.running.get_or_insert_with(running_keys);
        read_cookies(all.iter().filter(|(n, _)| *n == display).map(|(_, file)| file), display).map(Some).collect()
    }
}

fn read_cookies<'a>(files: impl Iterator<Item = &'a PathBuf>, display: u32) -> impl Iterator<Item = Auth> {
    files.filter_map(|f| std::fs::read(f).ok()).flat_map(move |b| cookies(&b, display))
}

fn running_keys() -> Vec<(u32, PathBuf)> {
    let mut found = BTreeSet::new();
    // SAFETY: 언제나 성공하는 시스템 호출이다
    let me = unsafe { libc::getuid() };
    for e in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        if e.metadata().map(|m| m.uid()).ok() != Some(me) || !e.file_name().to_string_lossy().starts_with(|c: char| c.is_ascii_digit()) {
            continue;
        }
        let Ok(env) = std::fs::read(e.path().join("environ")) else { continue };
        let var = |name: &str| env.split(|b| *b == 0).filter_map(|v| std::str::from_utf8(v).ok()).find_map(|v| v.strip_prefix(name)?.strip_prefix('=').map(str::to_string));
        if let (Some(display), Some(file)) = (var("DISPLAY").and_then(|d| display_number(&d)), var("XAUTHORITY")) {
            found.insert((display, PathBuf::from(file)));
        }
    }
    found.into_iter().collect()
}

/// `.Xauthority` 에서 이 서버에 맞는 쿠키. 줄마다 `종류 · 주소 · 번호 · 이름 · 값` 이고 모두 앞에 길이(u16)가 붙는다
fn cookies(mut b: &[u8], display: u32) -> Vec<Auth> {
    fn field<'a>(b: &mut &'a [u8]) -> Option<&'a [u8]> {
        let (len, rest) = b.split_at_checked(2)?;
        let (v, rest) = rest.split_at_checked(u16::from_be_bytes([len[0], len[1]]) as usize)?;
        *b = rest;
        Some(v)
    }
    let mut out = Vec::new();
    while let Some((_family, rest)) = b.split_at_checked(2) {
        b = rest;
        let (Some(_address), Some(number), Some(name), Some(data)) = (field(&mut b), field(&mut b), field(&mut b), field(&mut b)) else { break };
        if name == b"MIT-MAGIC-COOKIE-1" && (number.is_empty() || number == display.to_string().as_bytes()) {
            out.push((name.to_vec(), data.to_vec()));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_display_names_and_cookies() {
        assert_eq!(display_number(":99.0"), Some(99));
        assert_eq!(display_number("unix:1"), Some(1));
        assert_eq!(display_number("server:0"), None);
        let mut file = Vec::new();
        for (number, data) in [("0", b"aaaa"), ("99", b"bbbb"), ("", b"cccc")] {
            file.extend_from_slice(&256u16.to_be_bytes());
            for f in [b"host".as_slice(), number.as_bytes(), b"MIT-MAGIC-COOKIE-1", data] {
                file.extend_from_slice(&(f.len() as u16).to_be_bytes());
                file.extend_from_slice(f);
            }
        }
        let got: Vec<_> = cookies(&file, 99).into_iter().map(|c| c.1).collect();
        assert_eq!(got, [b"bbbb".to_vec(), b"cccc".to_vec()]);
        // 잘린 파일에도 멈추지 않는다
        assert_eq!(cookies(&file[..file.len() - 3], 99).len(), 1);
    }
}
