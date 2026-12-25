//! Windows 클립보드 어댑터. 다른 OS 에서는 빈 크레이트다. 지킬 것은 `thuminal-clipboard` 의 모듈 설명에 있다.
//!
//! Windows 는 넣은 내용을 스스로 들고 있어, 넣은 프로그램이 끝나도 붙여 넣을 수 있다. 대신 한 번에 한 프로그램만 열 수 있다.
//! 바뀔 때마다 여러 프로그램이 열어 보므로 열지 못하면 잠깐씩 다시 해 본다.
//!
//! - **우리가 넣은 것**은 클립보드의 주인이 우리 창인지로 가른다. 순번(`GetClipboardSequenceNumber`)만 보면 넣은 바로 뒤에
//!   사용자가 복사한 것까지 우리 것으로 알 수 있다. 순번은 같은 바뀜을 두 번 알리지 않는 데와, 넣으려고 기다리는 사이
//!   사용자가 복사했으면 그만두는 데 쓴다.
//! - **그림**은 등록 형식 `PNG` 를 먼저 읽고 없으면 비트맵을 PNG 로 바꾼다. 넣을 때는 PNG 를 모르는 프로그램을 위해 둘 다 넣는다.
//! - **Windows 의 클립보드 기록(Win+V)에는 남기고, 클라우드 클립보드에는 올리지 않게 표시한다** (`CanUploadToCloudClipboard` = 0).
//!   기록은 이 컴퓨터에서 방금 붙여 넣을 수 있는 것을 보이는 곳이라 다른 컴퓨터에서 온 것도 있는 편이 자연스럽다. 클라우드는
//!   이미 우리가 나눈 것을 Microsoft 서버로 한 번 더 보내고, 거기서 다른 컴퓨터로 되돌아올 뿐이다. 사용자가 직접 복사한 것을
//!   Windows 가 클라우드에 올리는 것은 사용자의 설정이라 건드리지 않는다.
//!   우리 기록에서 지워도 Windows 의 기록에 남은 것은 지우지 못한다 (맨 앞의 창만 할 수 있다).

#[cfg(windows)]
mod board;
#[cfg(any(windows, test))]
mod dib;
#[cfg(windows)]
mod window;
#[cfg(any(windows, test))]
mod wire;

#[cfg(windows)]
pub use os::Clipboard;

#[cfg(windows)]
mod os {

    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, OnceLock, mpsc};
    use std::time::{Duration, Instant};

    use thuminal_clipboard::{Changed, ClipboardBackend, ClipboardError, Content, Reading, Result};
    use tracing::debug;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Globalization::{CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS, MultiByteToWideChar};
    use windows::Win32::System::DataExchange::CountClipboardFormats;
    use windows::Win32::System::Ole::{CF_BITMAP, CF_DIB, CF_DIBV5, CF_HDROP, CF_UNICODETEXT, DROPEFFECT_COPY};
    use windows::Win32::UI::WindowsAndMessaging::IsHungAppWindow;

    use crate::board::{self, Open, names};
    use crate::window::Window;
    use crate::{dib, wire};

    /// 읽는 데 이보다 오래 걸리면 그만둔다 (복사한 프로그램이 멈췄다)
    const SILENT: Duration = Duration::from_secs(8);

    #[derive(Default)]
    pub struct Clipboard {
        window: OnceLock<Window>,
        reading: Arc<AtomicBool>,
    }

    impl ClipboardBackend for Clipboard {
        fn start(&self, changed: Changed) -> Result<bool> {
            let window = Window::open(changed)?;
            self.window.set(window).map_err(|_| ClipboardError::Failed("이미 지켜보고 있어요".into()))?;
            // SAFETY: 인자가 없다
            Ok(unsafe { CountClipboardFormats() } == 0)
        }

        /// 복사한 프로그램이 형식을 그때 만들어 주기도 하는데, 멈춰 있으면 Windows 는 우리 스레드를 함께 세운다.
        /// 그래서 따로 띄운 스레드가 읽고, 여기서는 정한 만큼만 기다린다
        fn read(&self) -> Result<Reading> {
            if self.reading.swap(true, Ordering::Acquire) {
                return Err(silent());
            }
            let reading = Reset(self.reading.clone());
            let (tx, rx) = mpsc::sync_channel(1);
            let read = move || {
                let _reading = reading;
                let _ = tx.send(read());
            };
            std::thread::Builder::new().name("clipboard-read".into()).spawn(read).map_err(ClipboardError::other)?;
            rx.recv_timeout(SILENT).unwrap_or_else(|_| Err(silent()))
        }

        fn write(&self, content: Content) -> Result<()> {
            let window = self.window.get().ok_or_else(|| ClipboardError::Failed("아직 지켜보고 있지 않아요".into()))?;
            let before = board::sequence();
            let offers = Arc::new(offers(content));
            let start = Instant::now();
            loop {
                let offers = offers.clone();
                match window.run(move |w| put(w, &offers, before))?? {
                    Put::Done => return Ok(()),
                    Put::Busy if start.elapsed() < board::BUSY => std::thread::sleep(board::RETRY),
                    Put::Busy => return Err(board::busy()),
                }
            }
        }

        fn ready(&self) -> bool {
            // 창 없이 열면 창 없이 연 다른 프로그램의 것을 빼앗는다 (Windows 는 창이 같은지로 가른다)
            self.window.get().is_some_and(|w| w.run(|w| Open::now(Some(w)).is_some()).unwrap_or(false))
        }
    }

    struct Reset(Arc<AtomicBool>);

    impl Drop for Reset {
        fn drop(&mut self) {
            self.0.store(false, Ordering::Release);
        }
    }

    fn silent() -> ClipboardError {
        ClipboardError::Failed("복사한 프로그램이 내용을 주지 않아요".into())
    }

    // ---- 읽기 ----

    fn read() -> Result<Reading> {
        // 멈춘 프로그램에게 내용을 청하면 그동안 아무도 클립보드를 쓰지 못한다
        // SAFETY: 창이 이미 닫혔으면 거짓이 온다
        if board::owner().is_some_and(|w| unsafe { IsHungAppWindow(w) }.as_bool()) {
            return Err(silent());
        }
        let names = names();
        let open = Open::wait()?;
        let formats = open.formats();
        let has = |f: u32| formats.contains(&f);
        let get = |f: u32| has(f).then(|| open.get(f)).flatten();
        let no = |f: u32| get(f).is_some_and(|b| b.first_chunk::<4>() == Some(&[0; 4]));
        if names.hidden.iter().any(|f| has(*f)) || no(names.history) || no(names.cloud) {
            return Ok(Reading::Secret);
        }
        // 클립보드를 오래 쥐지 않도록 베끼기만 하고 닫은 뒤에 푼다
        let files = get(CF_HDROP.0.into());
        let text = get(CF_UNICODETEXT.0.into());
        let html = text.is_some().then(|| get(names.html)).flatten();
        let (mut png, mut bitmap) = (None, None);
        if files.is_none() && text.is_none() {
            png = get(names.png).or_else(|| get(names.image_png));
            if png.as_deref().and_then(wire::png_from).is_none() {
                // 프로그램이 넣은 것이 먼저 온다. Windows 가 바꿔 만든 것은 투명도를 잃었거나 지어냈다
                let first = formats.iter().find(|f| [CF_DIBV5.0, CF_DIB.0, CF_BITMAP.0].iter().any(|b| **f == u32::from(*b)));
                bitmap = first.and_then(|f| open.get(if *f == u32::from(CF_DIBV5.0) { *f } else { CF_DIB.0.into() }));
            }
        }
        drop(open);

        let png = png.as_deref().and_then(wire::png_from).map(<[u8]>::to_vec);
        let got = Content {
            text: text.map(|b| wire::text_from(&b)).filter(|t| !t.is_empty()),
            html: html.and_then(|b| wire::html_from(&b)),
            png: png.or_else(|| {
                let made = bitmap.as_deref().and_then(dib::to_png);
                if made.is_none() && bitmap.is_some() {
                    debug!(event = "clipboard_bitmap_unknown");
                }
                made
            }),
            files: files.map(|b| wire::files_from(&b, ansi)).unwrap_or_default().into_iter().filter(|p| p.is_absolute() && p.exists()).collect(),
        };
        Ok(if got.is_empty() { Reading::Nothing } else { Reading::Content(got) })
    }

    /// 시스템 코드 페이지의 글
    fn ansi(b: &[u8]) -> String {
        // SAFETY: 받은 조각의 길이만큼만 읽고, 잡아 둔 길이만큼만 쓴다
        let convert = |out: Option<&mut [u16]>| unsafe { MultiByteToWideChar(CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), b, out) };
        let mut wide = vec![0; convert(None).max(0) as usize];
        let n = convert(Some(&mut wide)).max(0) as usize;
        String::from_utf16_lossy(&wide[..n.min(wide.len())])
    }

    // ---- 쓰기 ----

    enum Put {
        Done,
        Busy,
    }

    /// 넣을 형식과 내용. 빈 것이면 빈 목록이다
    fn offers(c: Content) -> Vec<(u32, Vec<u8>)> {
        let names = names();
        let mut out = Vec::new();
        if !c.files.is_empty() {
            out.push((CF_HDROP.0.into(), wire::files_to(&c.files)));
            // 잘라 낸 것이 아니다
            out.push((names.effect, DROPEFFECT_COPY.0.to_le_bytes().to_vec()));
        }
        if let Some(html) = c.html {
            out.push((names.html, wire::html_to(&html)));
        }
        if let Some(text) = c.text.filter(|t| !t.is_empty()) {
            out.push((CF_UNICODETEXT.0.into(), wire::text_to(&text)));
        }
        if let Some(png) = c.png {
            let bitmap = dib::from_png(&png);
            out.push((names.png, png));
            out.extend(bitmap.map(|b| (CF_DIBV5.0.into(), b)));
        }
        if !out.is_empty() {
            out.push((names.cloud, vec![0; 4]));
        }
        out
    }

    /// `before` 는 넣기로 한 때의 순번이다
    fn put(window: HWND, offers: &[(u32, Vec<u8>)], before: u32) -> Result<Put> {
        let Some(open) = Open::now(Some(window)) else { return Ok(Put::Busy) };
        if offers.is_empty() {
            if board::owner() == Some(window) {
                open.clear()?;
            }
            return Ok(Put::Done);
        }
        // 준비하고 기다리는 사이 다른 프로그램이 복사했으면 그것이 새것이다
        if board::sequence() != before {
            return Err(ClipboardError::Failed("그사이 다른 것을 복사했어요".into()));
        }
        open.clear()?;
        let mut put = Err(ClipboardError::Failed("넣을 것이 없어요".into()));
        for (format, bytes) in offers {
            match open.set(*format, bytes) {
                Ok(()) => put = Ok(Put::Done),
                Err(e) => {
                    debug!(event = "clipboard_format_failed", format, error = %e);
                    if put.is_err() {
                        put = Err(e);
                    }
                }
            }
        }
        put
    }
}
