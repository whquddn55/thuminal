//! 진짜 화면에서 하는 시험. 자기 창을 하나 띄워 잡고, 그 창에 입력을 넣는다. `THUMINAL_PROBE_DIR` 에 잡은 그림을 남긴다.
//!
//! 화면 기록 · 손쉬운 사용 권한이 없는 컴퓨터에서는 그 시험을 건너뛰고 그렇게 적는다.
//! 창을 띄우고 포인터를 움직이고 입력 소스를 바꾸므로 쓰고 있는 맥에서는 돌리지 않는다 (`THUMINAL_LIVE=1` 이나 CI 에서만 돈다).
//! 이름을 주면 그것만 한다: `cargo test -p thuminal-screen-macos --test live -- "다른 앱"`

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    live::main()
}

#[cfg(target_os = "macos")]
mod live {
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::{Duration, Instant};

    use objc2::rc::{Allocated, Retained};
    use objc2::runtime::{AnyClass, NSObject};
    use objc2::{MainThreadMarker, MainThreadOnly, msg_send};
    use objc2_app_kit::{NSApplication, NSBackingStoreType, NSColor, NSEvent, NSEventMask, NSFloatingWindowLevel, NSPasteboard, NSTextView, NSWindow, NSWindowStyleMask};
    use objc2_application_services::{AXError, AXUIElement};
    use objc2_core_foundation::{CFArray, CFBoolean, CFDictionary, CFRetained, CFString, CFType, CGPoint, CGRect, CGSize};
    use objc2_core_graphics::{
        CGDisplayBounds, CGDisplayCopyAllDisplayModes, CGDisplayMode, CGDisplaySetDisplayMode, CGEvent, CGMainDisplayID, kCGDisplayShowDuplicateLowResolutionModes,
    };
    use objc2_foundation::{NSArray, NSString};
    use thuminal_audio_opus::Opus;
    use thuminal_codec_openh264::OpenH264;
    use thuminal_screen_core::convert::rgb_at;
    use thuminal_screen_core::host::{Host, Parts};
    use thuminal_screen_core::net::Identity;
    use thuminal_screen_core::viewer::{Event, Viewer};
    use thuminal_screen_core::{AudioSource, Capture, Codec, Codecs, EncoderConfig, InputSink, Monitor, MouseButton, ScreenSource, Spot, keys};
    use thuminal_screen_macos::hotkeys::Grab;
    use thuminal_screen_macos::{MacInput, Screens, Sounds, VideoToolbox, access, app, source};

    /// 창의 색 (sRGB). 넓은 색 화면에서도 이 값으로 잡혀야 한다
    const COLOR: [u8; 3] = [200, 40, 90];
    const FRAME: CGRect = CGRect { origin: CGPoint { x: 120.0, y: 200.0 }, size: CGSize { width: 640.0, height: 360.0 } };

    struct Stage {
        window: Retained<NSWindow>,
        text: Retained<NSTextView>,
        seen: std::rc::Rc<RefCell<Vec<String>>>,
    }

    thread_local! {
        static STAGE: RefCell<Option<Stage>> = const { RefCell::new(None) };
    }

    fn stage<R: Send>(f: impl FnOnce(&Stage, MainThreadMarker) -> R + Send) -> R {
        app::on_main(|mtm| STAGE.with_borrow(|s| f(s.as_ref().unwrap(), mtm))).unwrap()
    }

    pub fn main() {
        if std::env::var_os("CI").is_none() && std::env::var_os("THUMINAL_LIVE").is_none() {
            println!("건너뜀: THUMINAL_LIVE=1 일 때만 돈다");
            return;
        }
        app::run(|| {
            let steps: [(&str, fn() -> Outcome); 15] = [
                ("화면", screen),
                ("화면 → 코덱", encoded),
                ("소리", sound),
                ("포인터 · 단추 · 휠", pointer),
                ("키", typing),
                ("한/영", hangul),
                ("전환 단축키가 듣는 때", shortcut_timing),
                ("한/영 되풀이", hangul_again),
                ("뭉쳐 온 ⌃Space", bunched),
                ("시스템 단축키 잡기", system_keys),
                ("해상도", fit),
                ("끝에서 끝까지", whole),
                ("배율 2 인 둘째 모니터", second),
                ("가상 모니터 더하기", extra),
                ("다른 앱에 한글", other_app),
            ];
            // 도우미가 무엇을 했는지 함께 본다
            let filter = tracing_subscriber::EnvFilter::new("info,thuminal_screen_core=debug,thuminal_screen_macos=debug");
            tracing_subscriber::fmt().with_env_filter(filter).with_ansi(false).with_writer(std::io::stdout).init();
            println!("권한: {:?}", access::now());
            open_window();
            let mut bad = 0;
            let only: Vec<String> = std::env::args().skip(1).filter(|a| !a.starts_with('-')).collect();
            for (name, step) in steps.into_iter().filter(|(name, _)| only.is_empty() || only.iter().any(|o| name.contains(o.as_str()))) {
                let done = std::panic::catch_unwind(step).unwrap_or_else(|_| Err("터졌다".into()));
                match done {
                    Ok(Some(why)) => println!("== {name}: 건너뜀 ({why})"),
                    Ok(None) => println!("== {name}: 됨"),
                    Err(e) => {
                        bad += 1;
                        println!("== {name}: 실패 ({e})");
                    }
                }
            }
            if bad == 0 { 0 } else { 1 }
        })
    }

    /// 됐으면 `None`, 이 컴퓨터에서 할 수 없으면 그 까닭
    type Outcome = Result<Option<String>, String>;

    fn text(e: impl std::fmt::Display) -> String {
        e.to_string()
    }

    fn open_window() {
        app::on_main(|mtm| {
            // SAFETY: 우리가 들고 있는 창이다. 닫힐 때 스스로 놓지 않게 한다
            let window = unsafe {
                let w = NSWindow::initWithContentRect_styleMask_backing_defer(
                    NSWindow::alloc(mtm),
                    FRAME,
                    NSWindowStyleMask::Titled,
                    NSBackingStoreType::Buffered,
                    false,
                );
                w.setReleasedWhenClosed(false);
                w
            };
            window.setLevel(NSFloatingWindowLevel);
            window.setTitle(&NSString::from_str("thuminal live"));
            let [r, g, b] = COLOR.map(|c| c as f64 / 255.0);
            window.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 1.0)));
            let content = window.contentView().unwrap();
            let left = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(320.0, 360.0));
            let text = NSTextView::initWithFrame(NSTextView::alloc(mtm), left);
            text.setRichText(false);
            text.setAutomaticSpellingCorrectionEnabled(false);
            text.setAutomaticTextReplacementEnabled(false);
            content.addSubview(&text);
            window.makeKeyAndOrderFront(None);
            #[expect(deprecated)]
            NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
            window.makeFirstResponder(Some(&text));

            let seen = std::rc::Rc::new(RefCell::new(Vec::new()));
            let mine = seen.clone();
            let look = block2::RcBlock::new(move |e: std::ptr::NonNull<NSEvent>| -> *mut NSEvent {
                // SAFETY: 콜백 동안 살아 있는 이벤트다
                let ev = unsafe { e.as_ref() };
                mine.borrow_mut().push(describe(ev));
                e.as_ptr()
            });
            // SAFETY: 주 스레드에서 불리는 블록이고, 받은 이벤트를 그대로 돌려준다
            let monitor = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::Any, &look) };
            std::mem::forget(monitor);
            STAGE.with_borrow_mut(|s| *s = Some(Stage { window, text, seen }));
        });
        std::thread::sleep(Duration::from_millis(800));
    }

    fn describe(e: &NSEvent) -> String {
        use objc2_app_kit::NSEventType as T;
        let t = e.r#type();
        let mods = e.modifierFlags().0;
        match t {
            T::LeftMouseDown | T::LeftMouseUp | T::RightMouseDown | T::RightMouseUp | T::OtherMouseDown | T::OtherMouseUp => {
                format!("단추 {} 종류 {} 횟수 {} 보조 {mods:#x}", e.buttonNumber(), t.0, e.clickCount())
            }
            T::ScrollWheel => format!("휠 {} {}", e.scrollingDeltaX(), e.scrollingDeltaY()),
            T::KeyDown | T::KeyUp => format!("키 {} 종류 {} 되풀이 {} 보조 {mods:#x}", e.keyCode(), t.0, e.isARepeat()),
            T::FlagsChanged => format!("보조 키 {} {mods:#x}", e.keyCode()),
            _ => format!("그 밖 {}", t.0),
        }
    }

    fn take_seen() -> Vec<String> {
        stage(|s, _| s.seen.borrow_mut().drain(..).filter(|l| !l.starts_with("그 밖")).collect())
    }

    fn primary() -> Result<Monitor, String> {
        Screens.monitors().map_err(text)?.into_iter().find(|m| m.primary).ok_or("주 모니터가 없다".into())
    }

    fn save(name: &str, width: u32, height: u32, rgba: &[u8]) {
        let Some(dir) = std::env::var_os("THUMINAL_PROBE_DIR") else { return };
        let file = std::fs::File::create(PathBuf::from(dir).join(name)).unwrap();
        let mut e = png::Encoder::new(file, width, height);
        e.set_color(png::ColorType::Rgba);
        e.set_depth(png::BitDepth::Eight);
        e.write_header().unwrap().write_image_data(rgba).unwrap();
    }

    /// 한 장을 받아 RGBA 로 저장하고 그 바이트를 준다
    fn shot(c: &mut dyn Capture, name: &str) -> Result<(u32, u32, Vec<u8>), String> {
        let until = Instant::now() + Duration::from_secs(5);
        while c.next(Duration::from_millis(200)).map_err(text)?.is_none() {
            if Instant::now() > until {
                return Err("5초 동안 그림이 오지 않았다".into());
            }
        }
        // 가장 새 그림까지 받는다
        while c.next(Duration::from_millis(100)).map_err(text)?.is_some() && Instant::now() < until {}
        let p = c.last().ok_or("그림이 없다")?;
        let mut buffer = Vec::new();
        let p = p.pixels(&mut buffer).map_err(text)?;
        let mut rgba = Vec::with_capacity((p.width * p.height * 4) as usize);
        for row in p.data.chunks(p.stride).take(p.height as usize) {
            rgba.extend(row[..p.width as usize * 4].chunks(4).flat_map(|c| [c[2], c[1], c[0], 255]));
        }
        save(name, p.width, p.height, &rgba);
        Ok((p.width, p.height, rgba))
    }

    fn screen() -> Outcome {
        if !access::now().screen {
            let refused = Screens.monitors().err().map(text).ok_or("권한이 없는데 모니터를 줬다")?;
            return Ok(Some(refused));
        }
        for m in Screens.monitors().map_err(text)? {
            println!("  {m:?}");
        }
        let m = primary()?;
        let at = Instant::now();
        let mut c = Screens.open(m.id).map_err(text)?;
        println!("  여는 데 {}ms, {}", at.elapsed().as_millis(), c.name());
        let (w, h, rgba) = shot(c.as_mut(), "mac-screen.png")?;
        if (w, h) != (m.width, m.height) {
            return Err(format!("모니터는 {}×{} 인데 그림은 {w}×{h} 다", m.width, m.height));
        }
        // 창의 오른쪽 가운데. AppKit 은 아래에서부터 센다
        let (px, py) = (FRAME.origin.x + 480.0, screen_height() - FRAME.origin.y - 180.0);
        let i = (((py * m.scale as f64) as u32 * w + (px * m.scale as f64) as u32) * 4) as usize;
        println!("  창 색: {:?} (넣은 것 {COLOR:?})", &rgba[i..i + 3]);
        if rgba[i..i + 3].iter().zip(COLOR).any(|(a, b)| a.abs_diff(b) > 4) {
            return Err("창의 색이 다르다".into());
        }
        if let Some(p) = c.cursor() {
            println!("  포인터 {}×{} 끝 ({}, {})", p.width, p.height, p.hot_x, p.hot_y);
            save("mac-cursor.png", p.width as u32, p.height as u32, &p.rgba);
        }
        // 창의 색을 계속 바꾸며 몇 장이 오는지 센다
        let (started, mut frames, mut gaps, mut last) = (Instant::now(), 0, Vec::new(), Instant::now());
        while started.elapsed() < Duration::from_secs(2) {
            let v = (frames % 20) as f64 / 20.0;
            stage(move |s, _| s.window.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(v, 1.0 - v, 0.5, 1.0))));
            if c.next(Duration::from_millis(50)).map_err(text)?.is_some() {
                frames += 1;
                gaps.push(last.elapsed().as_micros());
                last = Instant::now();
            }
        }
        gaps.sort();
        println!("  2초에 {frames}장, 간격 가운데값 {}us", gaps.get(gaps.len() / 2).copied().unwrap_or(0));
        Ok(None)
    }

    /// 잡은 그림을 내려받지 않고 인코딩해, 다른 디코더로 풀어도 색이 같은지
    fn encoded() -> Outcome {
        if !access::now().screen {
            return Ok(Some("화면 기록 권한이 없다".into()));
        }
        let [r, g, b] = COLOR.map(|c| c as f64 / 255.0);
        stage(move |s, _| s.window.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 1.0))));
        settle();
        let m = primary()?;
        let mut c = Screens.open(m.id).map_err(text)?;
        shot(c.as_mut(), "mac-again.png")?;
        let vt = VideoToolbox::new(Arc::new(OpenH264));
        let (px, py) = (FRAME.origin.x + 480.0, screen_height() - FRAME.origin.y - 180.0);
        let (px, py) = ((px * m.scale as f64) as usize, (py * m.scale as f64) as usize);
        for (codec, other) in [(Codec::H264, &OpenH264 as &dyn Codecs), (Codec::Hevc, &vt)] {
            let config = EncoderConfig { width: m.width, height: m.height, fps: 60.0, bitrate: 20_000_000 };
            let (made, mut enc) = vt.encoder(&[codec], config).map_err(text)?;
            let mut dec = other.decoder(made).map_err(text)?;
            let (mut last, mut spent) = (None, Vec::new());
            for i in 0..10 {
                let p = c.last().ok_or("그림이 없다")?;
                let at = Instant::now();
                let packet = enc.encode(&p, i == 0).map_err(text)?;
                spent.push(at.elapsed().as_micros());
                if let Some(p) = packet {
                    last = dec.decode(&p.data).map_err(text)?.or(last);
                }
            }
            spent.sort();
            let d = last.ok_or("풀린 그림이 없다")?;
            let got = rgb_at(&d, px, py);
            println!("  {codec:?} {} → {}: {got:?} (넣은 것 {COLOR:?}), 인코딩 가운데값 {}us", enc.name(), dec.name(), spent[5]);
            if got.iter().zip(COLOR).any(|(a, b)| a.abs_diff(b) > 6) {
                return Err(format!("{codec:?} 로 보낸 색이 다르다"));
            }
        }
        Ok(None)
    }

    fn screen_height() -> f64 {
        CGDisplayBounds(CGMainDisplayID()).size.height
    }

    fn sound() -> Outcome {
        if !access::now().screen {
            return Ok(Some("화면 기록 권한이 없다".into()));
        }
        let mut a = match Sounds.open() {
            Ok(a) => a,
            Err(e) => return Ok(Some(e.to_string())),
        };
        let mut child = Command::new("afplay").arg("/System/Library/Sounds/Submarine.aiff").spawn().map_err(text)?;
        let (mut peak, mut n) = (0f32, 0usize);
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(3) {
            if let Some(s) = a.next(Duration::from_millis(100)).map_err(text)? {
                n += s.len();
                peak = s.iter().fold(peak, |p, v| p.max(v.abs()));
            }
        }
        let played = child.wait().map(|s| s.success()).unwrap_or(false);
        println!("  3초에 표본 {n}개 (초당 {}), 가장 큰 값 {peak}, afplay {played}", n / 3);
        if n == 0 || peak == 0.0 {
            return Ok(Some("소리가 오지 않았다. 출력 장치가 없는 컴퓨터일 수 있다".into()));
        }
        Ok(None)
    }

    /// 창 안 자리(왼쪽 위에서부터 pt)를 모니터 안 0~1 로. 해상도를 바꾸면 macOS 가 창을 옮기므로 지금 자리를 본다
    fn spot(x: f64, y: f64) -> (f32, f32) {
        let b = CGDisplayBounds(CGMainDisplayID()).size;
        let f = stage(|s, _| s.window.contentRectForFrameRect(s.window.frame()));
        (((f.origin.x + x) / b.width) as f32, ((b.height - f.origin.y - f.size.height + y) / b.height) as f32)
    }

    fn settle() {
        std::thread::sleep(Duration::from_millis(250));
    }

    fn input() -> Result<Option<(MacInput, u32)>, String> {
        let mut i = MacInput::new().map_err(text)?;
        let m = primary()?;
        if !access::trusted() {
            return match i.key(0x04, true) {
                Ok(()) => Err("권한이 없는데 넣었다고 한다".into()),
                Err(e) => {
                    println!("  {e}");
                    Ok(None)
                }
            };
        }
        // 글 칸을 눌러 창을 앞으로 낸다
        let (x, y) = spot(160.0, 180.0);
        i.move_to(m.id, x, y).map_err(text)?;
        i.button(MouseButton::Left, true).map_err(text)?;
        i.button(MouseButton::Left, false).map_err(text)?;
        settle();
        std::thread::sleep(Duration::from_millis(600));
        take_seen();
        Ok(Some((i, m.id)))
    }

    const DENIED: &str = "손쉬운 사용 권한이 없다";

    fn pointer() -> Outcome {
        let Some((mut i, m)) = input()? else { return Ok(Some(DENIED.into())) };
        for (x, y) in [(0.25f32, 0.25f32), (0.5, 0.75), (1.0, 1.0), (0.0, 0.0)] {
            i.move_to(m, x, y).map_err(text)?;
            settle();
            let at = CGEvent::location(CGEvent::new(None).as_deref());
            let b = CGDisplayBounds(CGMainDisplayID()).size;
            println!("  ({x}, {y}) → ({:.1}, {:.1}) / {}×{}", at.x, at.y, b.width, b.height);
            if (at.x - x as f64 * b.width).abs() > 1.5 || (at.y - y as f64 * b.height).abs() > 1.5 {
                return Err("포인터가 다른 자리에 있다".into());
            }
        }
        // 글 위에서 두 번 누르면 낱말이, 끌면 지나간 만큼 골라진다
        stage(|s, _| s.text.setString(&NSString::from_str(&"remote control works\n".repeat(20))));
        let (x, y) = spot(20.0, 100.0);
        i.move_to(m, x, y).map_err(text)?;
        for _ in 0..2 {
            i.button(MouseButton::Left, true).map_err(text)?;
            i.button(MouseButton::Left, false).map_err(text)?;
        }
        settle();
        let (clicks, word) = (take_seen(), selected());
        println!("  더블 클릭: {clicks:?}, 고른 글 {word:?}");
        if !clicks.iter().any(|l| l.contains("횟수 2")) || word != "remote" {
            return Err("더블 클릭이 되지 않는다".into());
        }
        std::thread::sleep(Duration::from_millis(600));
        i.button(MouseButton::Left, true).map_err(text)?;
        for step in 1..=5 {
            let (x, y) = spot(20.0 + 14.0 * step as f64, 100.0);
            i.move_to(m, x, y).map_err(text)?;
            std::thread::sleep(Duration::from_millis(20));
        }
        i.button(MouseButton::Left, false).map_err(text)?;
        settle();
        let dragged = selected();
        println!("  끌어서 고른 글: {dragged:?}");
        if dragged.len() < 5 || dragged == "remote" {
            return Err("끌기가 되지 않는다".into());
        }
        i.button(MouseButton::Back, true).map_err(text)?;
        i.button(MouseButton::Back, false).map_err(text)?;
        i.wheel(0.0, 1.0).map_err(text)?;
        i.wheel(0.5, 0.01).map_err(text)?;
        settle();
        let seen = take_seen();
        println!("  뒤로 · 휠: {seen:?}");
        if !seen.iter().any(|l| l.starts_with("단추 3")) {
            return Err("뒤로 단추가 오지 않았다".into());
        }
        // 앱이 바쁘면 macOS 가 잇단 휠을 하나로 합쳐 준다. 그래서 합을 본다
        let turned = seen.iter().filter_map(|l| l.strip_prefix("휠 ")?.split_once(' ')).fold((0.0, 0.0), |(x, y), (dx, dy)| (x + dx.parse::<f64>().unwrap(), y + dy.parse::<f64>().unwrap()));
        if turned != (-20.0, -40.0) {
            return Err(format!("휠이 다르게 왔다: {turned:?}"));
        }
        Ok(None)
    }

    fn clear() {
        stage(|s, _| s.text.setString(&NSString::from_str("")));
        take_seen();
    }

    fn selected() -> String {
        stage(|s, _| s.text.string().substringWithRange(s.text.selectedRange()).to_string())
    }

    fn written() -> String {
        stage(|s, _| s.text.string().to_string())
    }

    /// 자판에서 이 글쇠들을 차례로 누른다
    fn tap(i: &mut MacInput, code: &str) -> Result<(), String> {
        let hid = keys::by_code(code).unwrap().hid;
        i.key(hid, true).map_err(text)?;
        i.key(hid, false).map_err(text)
    }

    fn letters(i: &mut MacInput, word: &str) -> Result<(), String> {
        for c in word.chars() {
            tap(i, &if c == ' ' { "Space".to_string() } else { format!("Key{}", c.to_ascii_uppercase()) })?;
            std::thread::sleep(Duration::from_millis(15));
        }
        Ok(())
    }

    fn typing() -> Outcome {
        let Some((mut i, _)) = input()? else { return Ok(Some(DENIED.into())) };
        source::select("com.apple.keylayout.ABC");
        source::select("com.apple.keylayout.US");
        settle();
        clear();
        letters(&mut i, "hello")?;
        i.key(0xe1, true).map_err(text)?;
        letters(&mut i, "w")?;
        i.key(0xe1, false).map_err(text)?;
        settle();
        println!("  친 글: {:?}", written());
        if written() != "helloW" {
            return Err("글이 다르다".into());
        }
        clear();
        i.text("한글 aZ!😀").map_err(text)?;
        settle();
        println!("  글자 그대로: {:?}", written());
        if written() != "한글 aZ!😀" {
            return Err("글자를 그대로 넣지 못했다".into());
        }
        clear();
        letters(&mut i, "hello")?;
        settle();
        take_seen();
        // 누르고 있으면 되풀이된다. 화살표에는 숫자판 · Fn 플래그가 붙는다
        i.key(0x50, true).map_err(text)?;
        let wait = NSEvent::keyRepeatDelay() + NSEvent::keyRepeatInterval() * 3.0;
        println!("  되풀이 설정: {}초 뒤 {}초마다", NSEvent::keyRepeatDelay(), NSEvent::keyRepeatInterval());
        std::thread::sleep(Duration::from_secs_f64(wait.min(5.0) + 0.1));
        i.key(0x50, false).map_err(text)?;
        settle();
        let seen = take_seen();
        let times = seen.iter().filter(|l| l.contains("되풀이 true")).count();
        println!("  왼쪽 화살표: 되풀이 {times}번 (설정대로면 4~5번), {seen:?}");
        if !seen.iter().any(|l| l.contains("되풀이 true")) || !seen[0].ends_with("0xa00100") {
            return Err("되풀이나 플래그가 없다".into());
        }
        // ⌘A 다음 글자가 모두를 바꾼다 (메뉴가 없는 앱이라 ⌘A 는 먹지 않는다. 플래그만 본다)
        i.key(0xe3, true).map_err(text)?;
        tap(&mut i, "KeyA")?;
        i.key(0xe3, false).map_err(text)?;
        settle();
        println!("  ⌘A: {:?}", take_seen());
        Ok(None)
    }

    const KOREAN: &str = "com.apple.inputmethod.Korean.2SetKorean";

    /// 이 맥의 전환 단축키(⌃Space)를 켜고 끈다. 설정을 바꾸므로 CI 에서만
    fn set_shortcut(on: bool) -> bool {
        if std::env::var_os("CI").is_none() {
            return false;
        }
        let entry = |mods: u32| {
            format!(
                "<dict><key>enabled</key><{on}/><key>value</key><dict><key>parameters</key><array><integer>32</integer><integer>49</integer><integer>{mods}</integer></array><key>type</key><string>standard</string></dict></dict>"
            )
        };
        let wrote = Command::new("defaults")
            .args(["write", "com.apple.symbolichotkeys", "AppleSymbolicHotKeys", "-dict-add", "60", &entry(262_144), "61", &entry(786_432)])
            .status();
        // 떠 있는 세션이 새 설정을 읽게 한다
        let told = Command::new("/System/Library/PrivateFrameworks/SystemAdministration.framework/Resources/activateSettings").arg("-u").status();
        std::thread::sleep(Duration::from_secs(1));
        [wrote, told].into_iter().all(|s| s.is_ok_and(|s| s.success()))
    }

    fn has_korean() -> bool {
        let has = || source::enabled(false).iter().any(|s| s == KOREAN);
        if !has() {
            println!("  한글을 켬: {} {}", source::enable("com.apple.inputmethod.Korean"), source::enable(KOREAN));
            std::thread::sleep(Duration::from_secs(1));
            println!("  켜 둔 입력 소스: {:?}", source::enabled(false));
        }
        has()
    }

    fn hangul() -> Outcome {
        println!("  켜 둔 입력 소스: {:?}, 지금: {:?}", source::enabled(false), source::current());
        println!("  이 맥에 있는 한글: {:?}", source::enabled(true).into_iter().filter(|s| source::is_korean(s)).collect::<Vec<_>>());
        if !has_korean() {
            return Ok(Some("이 컴퓨터에서 한글 입력 소스를 켜지 못했다".into()));
        }
        if std::env::var_os("CI").is_none() {
            return write_hangul("mac-hangul.png");
        }
        // 전환 단축키로 바꾸는 길과, 단축키가 없어 직접 고르는 길을 둘 다 본다
        let (mut bad, mut skipped) = (Vec::new(), None);
        for (on, file) in [(true, "mac-hangul.png"), (false, "mac-hangul-select.png")] {
            println!("  전환 단축키 {}: {}, {:?}", if on { "켬" } else { "끔" }, set_shortcut(on), source::switching());
            match write_hangul(file) {
                Ok(why) => skipped = skipped.or(why),
                Err(e) => bad.push(format!("단축키 {on}: {e}")),
            }
        }
        if bad.is_empty() { Ok(skipped) } else { Err(bad.join(", ")) }
    }

    fn write_hangul(file: &str) -> Outcome {
        source::select("com.apple.keylayout.US");
        source::select("com.apple.keylayout.ABC");
        settle();
        let Some((mut i, _)) = input()? else { return Ok(Some(DENIED.into())) };
        clear();
        let hangul = |i: &mut MacInput| -> Result<Duration, String> {
            let at = Instant::now();
            i.key(keys::HANGUL, true).map_err(text)?;
            let spent = at.elapsed();
            i.key(keys::HANGUL, false).map_err(text)?;
            Ok(spent)
        };
        // 바꾼 직후 바로 친다. 여기서 첫 글자가 영문으로 새거나 조합이 깨지면 안 된다
        letters(&mut i, "ab")?;
        let spent = hangul(&mut i)?;
        println!("  한/영 뒤: {:?} ({}ms)", source::current(), spent.as_millis());
        letters(&mut i, "dkssudgktpdy")?;
        settle();
        if let Ok(m) = primary()
            && access::now().screen
            && let Ok(mut c) = Screens.open(m.id)
        {
            let _ = shot(c.as_mut(), file);
        }
        let spent = hangul(&mut i)?;
        println!("  다시: {:?} ({}ms)", source::current(), spent.as_millis());
        letters(&mut i, "cd")?;
        settle();
        let got = written();
        println!("  친 글: {got:?}");
        if got == "ab안녕하세요cd" { Ok(None) } else { Err(format!("한글이 다르다: {got}")) }
    }

    /// 다른 OS 의 자판에서 사람이 친 ⌃Space 가 길에서 뭉쳐 한꺼번에 와도, 바뀐 소스가 그대로 있는지
    fn bunched() -> Outcome {
        if std::env::var_os("CI").is_none() || !set_shortcut(true) || !source::enabled(false).iter().any(|s| s == KOREAN) {
            return Ok(Some("CI 에서 한글을 켰을 때만 한다".into()));
        }
        let Some((mut i, _)) = input()? else { return Ok(Some(DENIED.into())) };
        source::select("com.apple.keylayout.US");
        settle();
        let (mut back, mut never) = (Vec::new(), 0);
        for _ in 0..40 {
            let before = source::current();
            for (key, down) in [(0xe0, true), (0x2c, true), (0x2c, false), (0xe0, false)] {
                i.key(key, down).map_err(text)?;
            }
            let at = Instant::now();
            while source::current() == before && at.elapsed() < Duration::from_millis(600) {
                std::thread::sleep(Duration::from_millis(3));
            }
            if source::current() == before {
                never += 1;
                continue;
            }
            let at = Instant::now();
            while at.elapsed() < Duration::from_millis(200) {
                if source::current() == before {
                    back.push(at.elapsed().as_millis());
                    break;
                }
                std::thread::sleep(Duration::from_millis(3));
            }
        }
        source::select("com.apple.keylayout.US");
        println!("  40번 가운데 되돌아감 {} {back:?}, 바뀌지 않음 {never}", back.len());
        if back.is_empty() && never == 0 { Ok(None) } else { Err("입력 소스가 제대로 바뀌지 않는다".into()) }
    }

    /// 한/영을 바꾸자마자 치기를 되풀이한다. 두 번에 한 번은 한글 입력기를 끝내 새로 뜨는 동안에도 맞는지 본다
    fn hangul_again() -> Outcome {
        if std::env::var_os("CI").is_none() || !set_shortcut(true) || !source::enabled(false).iter().any(|s| s == KOREAN) {
            return Ok(Some("CI 에서 한글을 켰을 때만 한다".into()));
        }
        let Some((mut i, _)) = input()? else { return Ok(Some(DENIED.into())) };
        let rounds = 40;
        let (mut wrong, mut slow) = (Vec::new(), Vec::new());
        for round in 0..rounds {
            let fresh = round % 2 == 1;
            source::select("com.apple.keylayout.US");
            source::select("com.apple.keylayout.ABC");
            if fresh {
                let _ = Command::new("killall").arg("KoreanIM").stderr(std::process::Stdio::null()).status();
            }
            settle();
            clear();
            // 소스가 언제 바뀌는지 옆에서 적는다
            let (begun, stop) = (Instant::now(), Arc::new(std::sync::atomic::AtomicBool::new(false)));
            let log = Arc::new(Mutex::new(Vec::<(u128, String)>::new()));
            let watcher = std::thread::spawn({
                let (stop, log) = (stop.clone(), log.clone());
                move || {
                    let mut last = None;
                    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                        let now = source::current();
                        if now != last {
                            let name = now.as_deref().and_then(|n| n.rsplit('.').next()).unwrap_or("?").to_string();
                            log.lock().unwrap().push((begun.elapsed().as_millis(), name));
                            last = now;
                        }
                        std::thread::sleep(Duration::from_millis(3));
                    }
                }
            });
            let mark = |what: &str| log.lock().unwrap().push((begun.elapsed().as_millis(), what.into()));
            letters(&mut i, "ab")?;
            for (after, word) in [("한", "dkssud"), ("영", "cd")] {
                mark("누름");
                let at = Instant::now();
                i.key(keys::HANGUL, true).map_err(text)?;
                i.key(keys::HANGUL, false).map_err(text)?;
                slow.push(at.elapsed().as_millis());
                mark(after);
                letters(&mut i, word)?;
                mark("침");
                std::thread::sleep(Duration::from_millis(if after == "한" { 120 } else { 400 }));
            }
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            let _ = watcher.join();
            let got = written();
            if got != "ab안녕cd" {
                println!("  {round}번째 (입력기 새로 뜸 {fresh}): {got:?} {:?}", log.lock().unwrap());
                wrong.push(round);
            }
        }
        slow.sort();
        println!("  {rounds}번 가운데 틀린 것 {wrong:?}, 전환에 걸린 시간 가운데값 {}ms · 가장 길게 {}ms", slow[slow.len() / 2], slow[slow.len() - 1]);
        // 틈을 두고 누르는 데만 60ms 가 든다. 그보다 빠르면 단축키를 포기하고 직접 고른 것이고, 300ms 를 넘으면 단축키가 듣지 않은 것이다
        let usual = slow[slow.len() / 2];
        if !(60..300).contains(&usual) {
            return Err(format!("단축키로 바뀌지 않는다 ({usual}ms)"));
        }
        if wrong.is_empty() { Ok(None) } else { Err(format!("{}번 틀렸다", wrong.len())) }
    }

    /// 지금 키를 받는 곳. 손쉬운 사용으로 보므로 키도 클립보드도 거치지 않는다
    struct Focus {
        pid: i32,
        role: String,
        text: String,
    }

    fn focus() -> Option<Focus> {
        let get = |of: &AXUIElement, name: &'static str| -> Option<CFRetained<CFType>> {
            let mut value = std::ptr::null();
            // SAFETY: 받은 값은 우리가 놓을 책임이 있는 것이고, 성공했을 때만 쓴다
            unsafe {
                let done = of.copy_attribute_value(&CFString::from_static_str(name), std::ptr::NonNull::from(&mut value));
                (done == AXError::Success).then(|| std::ptr::NonNull::new(value.cast_mut()).map(|v| CFRetained::from_raw(v)))?
            }
        };
        let string = |of: &AXUIElement, name| Some(get(of, name)?.downcast::<CFString>().ok()?.to_string());
        // SAFETY: 인자가 없고, 받은 것을 이 함수 안에서만 쓴다
        let whole = unsafe { AXUIElement::new_system_wide() };
        let at = get(&whole, "AXFocusedUIElement")?.downcast::<AXUIElement>().ok()?;
        let mut pid = 0;
        // SAFETY: 부르는 동안 살아 있는 변수다
        unsafe { at.pid(std::ptr::NonNull::from(&mut pid)) };
        Some(Focus { pid, role: string(&at, "AXRole")?, text: string(&at, "AXValue").unwrap_or_default() })
    }

    /// `until` 이 될 때까지 기다린 시간. 되지 않으면 `None`
    fn wait(limit: Duration, until: impl Fn() -> bool) -> Option<Duration> {
        let start = Instant::now();
        while !until() {
            if start.elapsed() > limit {
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Some(start.elapsed())
    }

    /// 다른 앱(TextEdit)이 앞에 있을 때. 실제 도우미는 늘 이렇다
    fn other_app() -> Outcome {
        if std::env::var_os("CI").is_none() || !has_korean() {
            return Ok(Some("CI 에서 한글을 켰을 때만 한다".into()));
        }
        let Some((mut i, m)) = input()? else { return Ok(Some(DENIED.into())) };
        let file = std::env::temp_dir().join("thuminal-live.txt");
        std::fs::write(&file, "").map_err(text)?;
        stage(|s, _| s.window.orderOut(None));
        let done = open_elsewhere(&file).and_then(|()| write_elsewhere(&mut i));
        if let Ok(mut c) = Screens.open(m) {
            let _ = shot(c.as_mut(), "mac-textedit.png");
        }
        let _ = Command::new("killall").arg("TextEdit").status();
        stage(|s, _| s.window.makeKeyAndOrderFront(None));
        done
    }

    /// TextEdit 를 띄우고 그 글 칸이 키를 받을 때까지 기다린다.
    /// 자동 고침 · 예측은 끈다. 켜 두면 늦게 온 자동 대문자가 ⌘A 로 고른 것을 풀어 되읽기의 ⌘C 가 빈손이 되곤 한다
    /// (40번에 7번. System Events 로 넣은 ⌘A ⌘C 도 20번에 17번 그랬다. 끄면 60번에 0번)
    fn open_elsewhere(file: &Path) -> Result<(), String> {
        let mut open = Command::new("open");
        open.args(["-a", "TextEdit"]).arg(file).arg("--args");
        for auto in ["NSAutomaticCapitalizationEnabled", "NSAutomaticSpellingCorrectionEnabled", "NSAutomaticTextCompletionEnabled", "NSAutomaticInlinePredictionEnabled", "CheckSpellingWhileTyping"] {
            open.args([format!("-{auto}"), "NO".into()]);
        }
        if !open.status().map_err(text)?.success() {
            return Err("TextEdit 를 열지 못했다".into());
        }
        let ready = wait(Duration::from_secs(60), || {
            let app = Command::new("pgrep").args(["-x", "TextEdit"]).output().ok().and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok());
            focus().is_some_and(|f| Some(f.pid) == app && f.role == "AXTextArea")
        });
        println!("  TextEdit 가 키를 받기까지 {ready:?}");
        ready.map(|_| settle()).ok_or_else(|| "TextEdit 가 앞에 오지 않는다".into())
    }

    /// 설정은 그대로 둔 채 ⌃Space 만 듣거나 듣지 않게 한다. macOS 가 단축키를 흘린 것과 같다
    fn hear_shortcut(on: bool) -> bool {
        type SetEnabled = unsafe extern "C" fn(i32, bool) -> i32;
        // SAFETY: 이름으로 찾은 함수를 알려진 서명으로 부른다 (source.rs 의 Lent 와 같다)
        unsafe {
            let found = libc::dlsym(libc::RTLD_DEFAULT, c"CGSSetSymbolicHotKeyEnabled".as_ptr());
            !found.is_null() && std::mem::transmute::<*mut libc::c_void, SetEnabled>(found)(60, on) == 0
        }
    }

    /// 친 글을 두 길로 본다: 손쉬운 사용으로 그대로, 그리고 ⌘A ⌘C 로 되읽어
    fn write_elsewhere(i: &mut MacInput) -> Outcome {
        const COMMAND: u16 = 0xe3;
        const WANT: &str = "ab안녕cd";
        let with_command = |i: &mut MacInput, code: &str| -> Result<(), String> {
            i.key(COMMAND, true).map_err(text)?;
            tap(i, code)?;
            i.key(COMMAND, false).map_err(text)
        };
        let now = || focus().map(|f| f.text).unwrap_or_else(|| "(글 칸이 없다)".into());
        let board = NSPasteboard::generalPasteboard();
        // 전환에 걸린 시간들을 준다. `lose` 면 첫 단축키를 macOS 가 흘리게 한다
        let round = |i: &mut MacInput, name: &str, lose: bool| -> Result<(bool, [u128; 2]), String> {
            source::select("com.apple.keylayout.US");
            settle();
            with_command(i, "KeyA")?;
            tap(i, "Backspace")?;
            let cleared = wait(Duration::from_secs(1), || now().is_empty()).is_some();
            letters(i, "ab")?;
            let mut took = [0; 2];
            for (n, word) in ["dkssud", "cd"].into_iter().enumerate() {
                let found = lose && n == 0 && {
                    std::thread::spawn(|| {
                        std::thread::sleep(Duration::from_millis(500));
                        hear_shortcut(true)
                    });
                    hear_shortcut(false)
                };
                if lose && n == 0 && !found {
                    return Err("단축키를 끄는 함수가 없다".into());
                }
                let at = Instant::now();
                i.key(keys::HANGUL, true).map_err(text)?;
                i.key(keys::HANGUL, false).map_err(text)?;
                took[n] = at.elapsed().as_millis();
                letters(i, word)?;
                std::thread::sleep(Duration::from_millis(150));
            }
            wait(Duration::from_secs(1), || now() == WANT);
            let typed = now();
            // 앞 회에 복사한 것이 남아 있으면 ⌘C 가 듣지 않은 것을 알 수 없다
            let before = board.clearContents();
            with_command(i, "KeyA")?;
            with_command(i, "KeyC")?;
            let copied = wait(Duration::from_secs(2), || board.changeCount() != before);
            // 비운 뒤 넣기 전에 읽지 않는다
            settle();
            // SAFETY: AppKit 이 내는 바뀌지 않는 이름이다
            let got = board.stringForType(unsafe { objc2_app_kit::NSPasteboardTypeString }).map(|s| s.to_string());
            let good = cleared && typed == WANT && got.as_deref() == Some(WANT);
            if !good {
                println!("  {name}: 지워짐 {cleared}, 친 글 {typed:?}, ⌘C 까지 {copied:?}, 복사된 것 {got:?}, 전환 {took:?}ms, 지금 소스 {:?}", source::current());
            }
            Ok((good, took))
        };
        let mut bad = Vec::new();
        for on in [true, false] {
            set_shortcut(on);
            let (mut wrong, mut slow) = (0, Vec::new());
            for n in 1..=15 {
                let (good, took) = round(i, &format!("단축키 {on} {n}번째"), false)?;
                wrong += !good as u32;
                slow.extend(took);
            }
            slow.sort();
            println!("  단축키 {on}: 15번 가운데 틀린 것 {wrong}, 전환 가운데값 {}ms · 가장 길게 {}ms", slow[slow.len() / 2], slow[slow.len() - 1]);
            if wrong > 0 {
                bad.push(format!("단축키 {on}: {wrong}번 틀렸다"));
            }
            if !on {
                // 사용자가 꺼 둔 것은 다시 꺼져 있어야 한다
                source::select("com.apple.keylayout.US");
                settle();
                let before = source::current();
                for (key, down) in [(0xe0, true), (0x2c, true), (0x2c, false), (0xe0, false)] {
                    i.key(key, down).map_err(text)?;
                }
                settle();
                println!("  꺼 둔 ⌃Space 를 누른 뒤: {before:?} → {:?}", source::current());
                if source::current() != before {
                    bad.push("꺼 둔 단축키가 켜진 채로 남았다".into());
                }
            }
        }
        set_shortcut(true);
        let mut took = Vec::new();
        for n in 1..=5 {
            let (good, [first, _]) = round(i, &format!("흘린 단축키 {n}번째"), true)?;
            took.push(first);
            if !good {
                bad.push("단축키를 한 번 흘리면 한글이 들어가지 않는다".into());
            }
        }
        println!("  흘린 단축키: 다시 눌러 바뀌기까지 {took:?}ms");
        source::select("com.apple.keylayout.US");
        if bad.is_empty() { Ok(None) } else { Err(bad.join(", ")) }
    }

    /// ⌃Space(이전 소스) · ⌃⌥Space(다음 소스)를 눌러 몇 ms 만에 바뀌는지 잰다. 재기만 한다
    fn shortcut_timing() -> Outcome {
        let Some((mut i, _)) = input()? else { return Ok(Some(DENIED.into())) };
        if !set_shortcut(true) || source::enabled(false).len() < 2 {
            return Ok(Some("CI 에서만 잰다".into()));
        }
        let mut press = |name: &str, held: &[u16]| -> Result<(), String> {
            let (before, at) = (source::current(), Instant::now());
            for h in held {
                i.key(*h, true).map_err(text)?;
            }
            tap(&mut i, "Space")?;
            for h in held {
                i.key(*h, false).map_err(text)?;
            }
            while source::current() == before && at.elapsed() < Duration::from_millis(1500) {
                std::thread::sleep(Duration::from_millis(5));
            }
            let now = source::current();
            println!("  {name}: {} {}ms", if now == before { "그대로".into() } else { format!("→ {}", now.unwrap_or_default()) }, at.elapsed().as_millis());
            std::thread::sleep(Duration::from_millis(400));
            Ok(())
        };
        for round in ["그냥", "직접 고른 뒤"] {
            println!("  {round}");
            for _ in 0..3 {
                press("이전 ⌃Space", &[0xe0])?;
            }
            for _ in 0..3 {
                press("다음 ⌃⌥Space", &[0xe0, 0xe2])?;
            }
            source::select(KOREAN);
            settle();
            source::select("com.apple.keylayout.US");
            source::select("com.apple.keylayout.ABC");
            settle();
        }
        Ok(None)
    }

    /// 보는 창이 시스템 단축키를 끄면 ⌃Space 가 이 맥의 입력 소스를 바꾸지 않고 창으로 온다
    fn system_keys() -> Outcome {
        thread_local! {
            static GRAB: RefCell<Option<Grab>> = const { RefCell::new(None) };
        }
        let Some((mut i, _)) = input()? else { return Ok(Some(DENIED.into())) };
        let press = |i: &mut MacInput| -> Result<(), String> {
            i.key(0xe0, true).map_err(text)?;
            tap(i, "Space")?;
            i.key(0xe0, false).map_err(text)?;
            settle();
            Ok(())
        };
        // 잡지 않으면 macOS 가 먹고 입력 소스를 바꾼다
        println!("  전환 단축키 켬: {}, {:?}", set_shortcut(true), source::switching());
        let first = source::current();
        press(&mut i)?;
        println!("  잡기 전: 온 것 {:?}, 입력 소스 {first:?} → {:?}", take_seen(), source::current());
        let whole = stage(|_, _| {
            let g = Grab::new();
            let whole = g.as_ref().is_some_and(Grab::whole);
            GRAB.set(g);
            whole
        });
        let before = source::current();
        press(&mut i)?;
        let (seen, after) = (take_seen(), source::current());
        stage(|_, _| GRAB.set(None));
        println!("  잡음 {whole}, 온 것 {seen:?}, 입력 소스 {before:?} → {after:?}");
        if whole && before == after && seen.iter().any(|l| l.starts_with("키 49 종류 10")) { Ok(None) } else { Err("⌃Space 가 창으로 오지 않았다".into()) }
    }

    /// 도우미가 하는 그대로: 잡기 → 하드웨어 인코딩 → QUIC → 풀기, 거꾸로 입력. 해상도도 맞췄다가 끊어서 되돌린다
    fn whole() -> Outcome {
        if !access::now().screen || input()?.is_none() {
            return Ok(Some("권한이 없다".into()));
        }
        clear();
        source::select("com.apple.keylayout.US");
        source::select("com.apple.keylayout.ABC");
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().map_err(text)?;
        let codecs: Arc<dyn Codecs> = Arc::new(VideoToolbox::new(Arc::new(OpenH264)));
        let host = Host::new(Parts {
            screen: Arc::new(Screens),
            input: Arc::new(|| Ok(Box::new(MacInput::new()?) as Box<dyn InputSink>)),
            codecs: codecs.clone(),
            audio: Some((Arc::new(Sounds), Arc::new(Opus))),
            secure_attention: false,
            folders: Arc::new(|_| None),
        });
        let _guard = rt.enter();
        let id = Identity::generate().map_err(text)?;
        let door = id.listen(([127, 0, 0, 1], 0).into()).map_err(text)?;
        let addr = door.local_addr().map_err(text)?;
        rt.spawn(host.clone().serve(door));
        host.admit("표".into(), addr.ip(), "시험".into());
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let viewer = rt.block_on(Viewer::connect(addr, &id.fingerprint, "표".into(), codecs, Arc::new(move |e| drop(tx.lock().unwrap().send(e))))).map_err(text)?;

        let next = |wait: u64| match rx.recv_timeout(Duration::from_millis(wait)) {
            Ok(Event::Disconnected(why)) => Err(format!("연결이 끊겼다: {why:?}")),
            Ok(e) => Ok(e),
            Err(_) => Err(format!("{wait}ms 동안 소식이 없다")),
        };
        let (m, can) = loop {
            if let Event::Welcome { monitors, can, .. } = next(5000)? {
                break (monitors.into_iter().find(|m| m.primary).ok_or("주 모니터가 없다")?, can);
            }
        };
        println!("  할 수 있는 것: {can:?}");
        viewer.open(m.id, 0);
        viewer.audio(true);
        let mut child = Command::new("afplay").arg("/System/Library/Sounds/Submarine.aiff").spawn().map_err(text)?;
        let (mut late, mut sounds, mut codec, mut turn, mut bytes) = (Vec::new(), 0, None, 0u32, 0);
        // 소식을 기다리지 않고 스스로 창을 바꾼다. 소식이 올 때만 바꾸면, 한 장이 늦는 동안 서로 기다린다
        let (asked, mut started, mut newest) = (Instant::now(), None::<Instant>, Instant::now());
        while started.is_none_or(|t| t.elapsed() < Duration::from_secs(3)) {
            let v = (turn % 20) as f64 / 20.0;
            stage(move |s, _| s.window.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(v, 1.0 - v, 0.5, 1.0))));
            turn += 1;
            let limit = if started.is_some() { 2 } else { 10 };
            if newest.elapsed() > Duration::from_secs(limit) {
                stacks("mac-stall.txt");
                return Err(format!("화면이 {limit}초 동안 오지 않는다. 화면 {}장, 소리 {sounds}조각, {codec:?}, 창을 {turn}번 바꿨다", late.len()));
            }
            let until = Instant::now() + Duration::from_millis(16);
            while let Ok(event) = rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
                match event {
                    Event::Frame(f) => {
                        if started.is_none() {
                            started = Some(Instant::now());
                            println!("  첫 화면까지 {}ms", asked.elapsed().as_millis());
                        }
                        newest = Instant::now();
                        bytes += f.bytes;
                        late.push(f.latency.map_or(0, |l| l.as_micros()));
                    }
                    Event::Sound(_) => sounds += 1,
                    Event::Opened { codec: c, .. } => codec = Some(c),
                    Event::Closed { message, .. } | Event::Notice(message) => return Err(message),
                    Event::Disconnected(why) => return Err(format!("연결이 끊겼다: {why:?}")),
                    Event::Cursor(_) => {}
                    e => println!("  {e:?}"),
                }
            }
        }
        let _ = child.wait();
        late.sort();
        let at = |f: f64| late.get((late.len() as f64 * f) as usize).copied().unwrap_or(0);
        println!("  {codec:?}, 3초에 {}장, 잡기부터 풀기까지 가운데값 {}us · 95% {}us, 초당 {}KB, 소리 {sounds}조각", late.len(), at(0.5), at(0.95), bytes / 3000);
        if late.len() < 30 || (can.audio && sounds == 0) {
            return Err("화면이나 소리가 오지 않는다".into());
        }

        // 입력: 글 칸을 누르고 친다
        let (x, y) = spot(160.0, 180.0);
        viewer.move_to(m.id, x, y);
        viewer.button(m.id, x, y, MouseButton::Left, true);
        viewer.button(m.id, x, y, MouseButton::Left, false);
        for code in ["KeyO", "KeyK"] {
            let hid = keys::by_code(code).unwrap().hid;
            viewer.key(hid, true);
            viewer.key(hid, false);
        }
        let at = Instant::now();
        while written() != "ok" && at.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        println!("  친 글: {:?} ({}ms), 창 {:?}, 온 것 {:?}", written(), at.elapsed().as_millis(), stage(|s, _| s.window.frame()), take_seen());
        if written() != "ok" {
            let news: Vec<_> = rx.try_iter().filter(|e| !matches!(e, Event::Frame(_) | Event::Sound(_) | Event::Cursor(_))).collect();
            return Err(format!("입력이 들어가지 않았다. 입력 소스 {:?}, 소식 {news:?}", source::current()));
        }

        // 해상도를 맞추면 그 크기로 오고, 도우미가 끝나면 되돌아간다
        let size = || CGDisplayBounds(CGMainDisplayID()).size;
        let before = size();
        viewer.fit(m.id, 1280, 720);
        let until = Instant::now() + Duration::from_secs(8);
        loop {
            match next(4000)? {
                Event::Frame(f) if f.picture.width != m.width => {
                    println!("  맞춘 뒤 그림 {}×{}, 화면 {:?}", f.picture.width, f.picture.height, size());
                    break;
                }
                Event::FitFailed { message, .. } => return Err(message),
                _ if Instant::now() > until => return Err("맞춘 크기로 오지 않는다".into()),
                _ => {}
            }
        }
        rt.block_on(host.shut());
        settle();
        if size() != before { Err(format!("해상도가 되돌아오지 않았다: {:?}", size())) } else { Ok(None) }
    }

    /// 시험하는 동안만 있는 Retina 모니터. 버리면 빠진다. macOS 가 문서에 적지 않은 클래스라 시험에서만 쓴다
    struct Plugged {
        _display: Retained<NSObject>,
        id: u32,
    }

    /// 다른 스레드에서 만들고 버린다
    fn plug() -> Result<Plugged, String> {
        let class = |name: &std::ffi::CStr| AnyClass::get(name).ok_or("가상 모니터 클래스가 없다");
        let (about, settings, mode, display) =
            (class(c"CGVirtualDisplayDescriptor")?, class(c"CGVirtualDisplaySettings")?, class(c"CGVirtualDisplayMode")?, class(c"CGVirtualDisplay")?);
        let queue = dispatch2::DispatchQueue::new("dev.thuminal.screen.test", None);
        // SAFETY: 위에서 있는지 본 클래스들이고, 서명은 디버그 빌드의 objc2 가 부를 때마다 실제 메서드와 맞는지 본다
        unsafe {
            let a: Retained<NSObject> = msg_send![about, new];
            let _: () = msg_send![&*a, setQueue: &*queue];
            let _: () = msg_send![&*a, setName: &*NSString::from_str("시험 모니터")];
            let _: () = msg_send![&*a, setMaxPixelsWide: 2560u32];
            let _: () = msg_send![&*a, setMaxPixelsHigh: 1600u32];
            let _: () = msg_send![&*a, setSizeInMillimeters: CGSize::new(300.0, 188.0)];
            let _: () = msg_send![&*a, setVendorID: 0x7468u32];
            let _: () = msg_send![&*a, setProductID: 0x6d6fu32];
            let _: () = msg_send![&*a, setSerialNum: 7u32];
            let empty: Allocated<NSObject> = msg_send![display, alloc];
            let d: Option<Retained<NSObject>> = msg_send![empty, initWithDescriptor: &*a];
            let d = d.ok_or("가상 모니터를 만들지 못했다")?;
            let modes: Vec<Retained<NSObject>> = [(2560u32, 1600u32), (1280, 800)]
                .into_iter()
                .filter_map(|(w, h)| {
                    let empty: Allocated<NSObject> = msg_send![mode, alloc];
                    msg_send![empty, initWithWidth: w, height: h, refreshRate: 60.0f64]
                })
                .collect();
            let c: Retained<NSObject> = msg_send![settings, new];
            let _: () = msg_send![&*c, setHiDPI: 1u32];
            let _: () = msg_send![&*c, setModes: &*NSArray::from_retained_slice(&modes)];
            let ok: bool = msg_send![&*d, applySettings: &*c];
            let id: u32 = msg_send![&*d, displayID];
            if ok && id != 0 { Ok(Plugged { _display: d, id }) } else { Err(format!("가상 모니터를 켜지 못했다 ({ok}, {id})")) }
        }
    }

    impl Plugged {
        /// 배율 2 로 둔다
        fn retina(&self) -> Result<(), String> {
            // SAFETY: 살아 있는 상수 글이다
            let all = CFDictionary::<CFString, CFType>::from_slices(&[unsafe { kCGDisplayShowDuplicateLowResolutionModes }], &[CFBoolean::new(true)]);
            // SAFETY: 문서가 정한 열쇠 하나를 담은 사전이고, 이 배열에는 CGDisplayMode 만 들어 있다
            let modes = unsafe { CGDisplayCopyAllDisplayModes(self.id, Some(all.as_opaque())).map(|l| CFRetained::cast_unchecked::<CFArray<CGDisplayMode>>(l)) }.ok_or("해상도 목록이 없다")?;
            let size = |m: &CGDisplayMode| (CGDisplayMode::pixel_width(Some(m)), CGDisplayMode::width(Some(m)));
            println!("  해상도 (화소, 점): {:?}", modes.iter().map(|m| size(&m)).collect::<Vec<_>>());
            let two = modes.iter().filter(|m| size(m).0 == size(m).1 * 2).max_by_key(|m| size(m).0).ok_or("배율 2 인 해상도가 없다")?;
            // SAFETY: 이 모니터가 준 모드다
            let done = unsafe { CGDisplaySetDisplayMode(self.id, Some(&two), None) };
            if done.0 == 0 { Ok(()) } else { Err(format!("해상도를 바꾸지 못했다 ({})", done.0)) }
        }
    }

    fn monitors_become(count: usize) -> Result<Vec<Monitor>, String> {
        let at = Instant::now();
        loop {
            let now = Screens.monitors().map_err(text)?;
            if now.len() == count || at.elapsed() > Duration::from_secs(5) {
                return if now.len() == count { Ok(now) } else { Err(format!("모니터가 {count}개가 되지 않는다: {now:?}")) };
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Retina 모니터를 하나 더 꽂아 자리 · 화소 · 포인터 · 키가 맞는지, 뺐다 꽂아도 이어지는지
    fn second() -> Outcome {
        if input()?.is_none() || !access::now().screen {
            return Ok(Some("권한이 없다".into()));
        }
        let before = Screens.monitors().map_err(text)?.len();
        let plugged = match plug() {
            Ok(p) => p,
            Err(why) => return Ok(Some(why)),
        };
        monitors_become(before + 1)?;
        if let Err(why) = plugged.retina() {
            return Ok(Some(why));
        }
        std::thread::sleep(Duration::from_secs(1));
        let all = monitors_become(before + 1)?;
        for m in &all {
            println!("  {m:?}");
        }
        let bounds = CGDisplayBounds(plugged.id);
        println!("  둘째의 자리 (점) {bounds:?}");
        let m = all.iter().find(|m| !m.primary).ok_or("둘째 모니터가 없다")?.clone();
        if (m.scale, m.width, m.x) != (2.0, bounds.size.width as u32 * 2, bounds.origin.x as i32 * 2) {
            return Err("배율이나 자리가 다르다".into());
        }

        // 창을 그리로 옮긴다. AppKit 은 주 모니터의 왼쪽 아래에서부터 센다
        let corner = CGPoint::new(bounds.origin.x + 100.0, screen_height() - bounds.origin.y - bounds.size.height + 100.0);
        let [r, g, b] = COLOR.map(|c| c as f64 / 255.0);
        stage(move |s, _| {
            s.window.setFrameOrigin(corner);
            s.window.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 1.0)));
            s.text.setString(&NSString::from_str(""));
        });
        settle();
        let (inside, scale) = stage(|s, _| (s.window.contentRectForFrameRect(s.window.frame()), s.window.backingScaleFactor()));
        // 창 내용의 왼쪽 위. 화면 공간의 점, 아래로 커진다
        let top = CGPoint::new(inside.origin.x, screen_height() - inside.origin.y - inside.size.height);
        let mut c = Screens.open(m.id).map_err(text)?;
        let (w, h, rgba) = shot(c.as_mut(), "mac-retina.png")?;
        let (px, py) = ((top.x - bounds.origin.x + 480.0) * 2.0, (top.y - bounds.origin.y + 180.0) * 2.0);
        let i = ((py as u32 * w + px as u32) * 4) as usize;
        println!("  그림 {w}×{h}, 창 배율 {scale}, 창 색 {:?} (넣은 것 {COLOR:?})", &rgba[i..i + 3]);
        if (w, h) != (m.width, m.height) || rgba[i..i + 3].iter().zip(COLOR).any(|(a, b)| a.abs_diff(b) > 4) {
            return Err("그림이 다르다".into());
        }

        let mut to = MacInput::new().map_err(text)?;
        let whole = |x: f64, y: f64| (((top.x - bounds.origin.x + x) / bounds.size.width) as f32, ((top.y - bounds.origin.y + y) / bounds.size.height) as f32);
        let (x, y) = whole(160.0, 180.0);
        to.move_to(m.id, x, y).map_err(text)?;
        settle();
        let at = CGEvent::location(CGEvent::new(None).as_deref());
        // 보는 창이 끌어 놓을 자리를 묻는 셈법 (`view/pointer/macos.rs`): 창 안 화소
        let within = (at.x * scale - top.x * scale, at.y * scale - top.y * scale);
        println!("  포인터 {at:?}, 창 안 화소 {within:?} (넣은 것 320, 360)");
        if (within.0 - 320.0).abs() > 2.0 || (within.1 - 360.0).abs() > 2.0 {
            return Err("포인터가 다른 자리에 있다".into());
        }
        to.button(MouseButton::Left, true).map_err(text)?;
        to.button(MouseButton::Left, false).map_err(text)?;
        settle();
        for code in ["KeyT", "KeyW", "KeyO"] {
            tap(&mut to, code)?;
        }
        settle();
        println!("  친 글: {:?}", written());
        if written() != "two" {
            return Err("둘째 모니터의 창에 글이 들어가지 않는다".into());
        }
        if let Some(p) = c.cursor() {
            println!("  글 위의 포인터 {}×{} 끝 ({}, {})", p.width, p.height, p.hot_x, p.hot_y);
            save("mac-cursor-retina.png", p.width as u32, p.height as u32, &p.rgba);
        }

        // 뺐다 다시 꽂는다. 번호가 같고, 열어 둔 화면이 이어져야 한다
        drop(plugged);
        monitors_become(before)?;
        let gone = Instant::now();
        while gone.elapsed() < Duration::from_secs(2) {
            c.next(Duration::from_millis(50)).map_err(|e| format!("모니터를 빼자마자 끝났다: {e}"))?;
        }
        let back = plug()?;
        let again = monitors_become(before + 1)?;
        let same = again.iter().any(|n| n.id == m.id);
        let (at, mut came) = (Instant::now(), false);
        while !came && at.elapsed() < Duration::from_secs(8) {
            came = c.next(Duration::from_millis(100)).map_err(|e| format!("다시 꽂아도 이어지지 않는다: {e}"))?.is_some();
        }
        println!("  다시 꽂은 뒤: 번호 같음 {same}, 화면이 이어짐 {came} ({}ms)", at.elapsed().as_millis());
        drop(back);
        if same && came { Ok(None) } else { Err("뺐다 꽂으면 이어지지 않는다".into()) }
    }

    /// 시험 창을 이 모니터 안으로 옮기고 이 색으로 칠한다
    fn carry(m: &Monitor, all: &[Monitor], color: [u8; 3]) {
        let unit = f64::from(all.iter().map(|m| m.scale).fold(1.0, f32::max));
        let corner = CGPoint::new(f64::from(m.x) / unit + 60.0, screen_height() - f64::from(m.y) / unit - f64::from(m.height) / f64::from(m.scale) + 60.0);
        let [r, g, b] = color.map(|c| c as f64 / 255.0);
        stage(move |s, _| {
            s.window.setFrameOrigin(corner);
            s.window.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 1.0)));
        });
    }

    /// 보는 창이 하듯 연결 너머에서 모니터를 더하고 · 옮기고 · 보고 · 누르고 · 지운다
    fn extra() -> Outcome {
        if !access::now().screen || input()?.is_none() {
            return Ok(Some("권한이 없다".into()));
        }
        const OTHER: [u8; 3] = [30, 160, 60];
        let before = Screens.monitors().map_err(text)?;
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().map_err(text)?;
        let codecs: Arc<dyn Codecs> = Arc::new(VideoToolbox::new(Arc::new(OpenH264)));
        let host = Host::new(Parts {
            screen: Arc::new(Screens),
            input: Arc::new(|| Ok(Box::new(MacInput::new()?) as Box<dyn InputSink>)),
            codecs: codecs.clone(),
            audio: None,
            secure_attention: false,
            folders: Arc::new(|_| None),
        });
        let _guard = rt.enter();
        let id = Identity::generate().map_err(text)?;
        let door = id.listen(([127, 0, 0, 1], 0).into()).map_err(text)?;
        let addr = door.local_addr().map_err(text)?;
        rt.spawn(host.clone().serve(door));
        host.admit("표".into(), addr.ip(), "시험".into());
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let viewer = rt.block_on(Viewer::connect(addr, &id.fingerprint, "표".into(), codecs, Arc::new(move |e| drop(tx.lock().unwrap().send(e))))).map_err(text)?;
        // 답이 올 때까지 기다려 (더한 모니터, 목록) 을 준다
        let done = |what: &str| -> Result<(Option<u32>, Vec<Monitor>), String> {
            let (at, mut list) = (Instant::now(), None);
            loop {
                match rx.recv_timeout(Duration::from_secs(30)).map_err(|_| format!("{what}: 답이 없다"))? {
                    Event::Monitors(m) => list = Some(m),
                    Event::MonitorsDone { added } => {
                        let list = list.ok_or("목록이 먼저 와야 한다")?;
                        println!("  {what} ({}ms)", at.elapsed().as_millis());
                        list.iter().for_each(|m| println!("    {m:?}"));
                        return Ok((added, list));
                    }
                    Event::MonitorsFailed(why) => return Err(format!("{what}: {why}")),
                    Event::Disconnected(why) => return Err(format!("{what}: 연결이 끊겼다 {why:?}")),
                    _ => {}
                }
            }
        };
        // 이 모니터의 그림 가운데 이 색이 차지하는 비율이 `wanted` 쪽이 될 때까지 본다
        let look = |m: &Monitor, color: [u8; 3], wanted: bool, name: &str| -> Result<(), String> {
            let (until, mut last) = (Instant::now() + Duration::from_secs(10), None);
            while Instant::now() < until {
                match rx.recv_timeout(Duration::from_millis(500)) {
                    Ok(Event::Frame(f)) if f.monitor == m.id && (f.picture.width, f.picture.height) == (m.width, m.height) => {
                        let d = &f.picture;
                        let spots: Vec<_> = (0..40 * 40).map(|n| (d.width as usize * (n % 40) / 40, d.height as usize * (n / 40) / 40)).collect();
                        let hits = spots.iter().filter(|(x, y)| rgb_at(d, *x, *y).iter().zip(color).all(|(a, b)| a.abs_diff(b) < 12)).count();
                        last = Some(hits);
                        if (hits >= 8) == wanted {
                            println!("  {name}: 그림 {}×{}, 색이 맞는 자리 {hits}/1600", d.width, d.height);
                            return Ok(());
                        }
                    }
                    Ok(Event::Closed { monitor, message }) if monitor == m.id => return Err(format!("{name}: {message}")),
                    Ok(Event::Disconnected(why)) => return Err(format!("{name}: 연결이 끊겼다 {why:?}")),
                    _ => {}
                }
            }
            Err(format!("{name}: 그림이 다르다 (색이 맞는 자리 {last:?}, 있어야 하나 {wanted})"))
        };
        let of = |all: &[Monitor], id: Option<u32>| all.iter().find(|m| Some(m.id) == id).cloned().ok_or("더한 모니터가 목록에 없다".to_string());
        let run = || -> Result<(), String> {
            viewer.add_monitor(1920, 1080, 1.0);
            let (a, _) = done("더하기 1920×1080")?;
            viewer.add_monitor(2560, 1600, 2.0);
            let (b, all) = done("더하기 2560×1600 @2")?;
            for (id, want) in [(a, (1920, 1080, 1.0)), (b, (2560, 1600, 2.0))] {
                let m = of(&all, id)?;
                if (m.width, m.height, m.scale) != want || !m.extra || !m.name.starts_with("가상 모니터") {
                    return Err(format!("모양이 다르다: {m:?}"));
                }
            }
            if host.extra_monitors() != 2 || all.iter().filter(|m| m.extra).count() != 2 {
                return Err("가상 모니터 수가 다르다".into());
            }
            settle();
            if let Some(dir) = std::env::var_os("THUMINAL_PROBE_DIR") {
                let _ = Command::new("screencapture").args(["-x", "-m"]).arg(PathBuf::from(dir).join("mac-extra-menu.png")).status();
            }

            // 주 모니터 왼쪽으로 옮긴다
            let (m, main) = (of(&all, a)?, all.iter().find(|m| m.primary).ok_or("주 모니터가 없다")?.clone());
            let unit = all.iter().map(|m| m.scale).fold(1.0, f32::max);
            let left = -((m.width as f32 / m.scale * unit) as i32);
            viewer.arrange_monitors(vec![Spot { monitor: m.id, x: left, y: 0 }, Spot { monitor: main.id, x: main.x, y: main.y }]);
            let (_, all) = done("왼쪽으로 옮기기")?;
            let m = of(&all, a)?;
            if (m.x, m.y) != (left, 0) || all.iter().find(|m| m.primary).map(|m| (m.id, m.x, m.y)) != Some((main.id, 0, 0)) {
                return Err("자리가 다르다".into());
            }

            // 거기에 놓은 창이 보이고, 눌러 글을 넣을 수 있다
            clear();
            source::select("com.apple.keylayout.US");
            source::select("com.apple.keylayout.ABC");
            viewer.open(m.id, 0);
            carry(&m, &all, COLOR);
            look(&m, COLOR, true, "더한 모니터의 창")?;
            settle();
            let inside = stage(|s, _| s.window.contentRectForFrameRect(s.window.frame()));
            let (px, py) = (inside.origin.x + 160.0, screen_height() - inside.origin.y - inside.size.height + 180.0);
            let (x, y) = ((px - f64::from(m.x) / f64::from(unit)) as f32 * m.scale / m.width as f32, (py - f64::from(m.y) / f64::from(unit)) as f32 * m.scale / m.height as f32);
            viewer.move_to(m.id, x, y);
            viewer.button(m.id, x, y, MouseButton::Left, true);
            viewer.button(m.id, x, y, MouseButton::Left, false);
            for code in ["KeyO", "KeyK"] {
                let hid = keys::by_code(code).unwrap().hid;
                viewer.key(hid, true);
                viewer.key(hid, false);
            }
            let typed = wait(Duration::from_secs(5), || written() == "ok");
            println!("  친 글: {:?} ({typed:?})", written());
            if typed.is_none() {
                return Err("더한 모니터의 창에 글이 들어가지 않는다".into());
            }

            // 하나를 빼고 새로 더해도 각자 자기 그림이 온다. 그냥 더하면 macOS 가 다른 가상 모니터의 그림을 준다
            viewer.open(b.unwrap_or(0), 0);
            viewer.remove_monitor(m.id);
            done("지우기")?;
            viewer.add_monitor(3840, 2160, 1.0);
            let (c, all) = done("더하기 3840×2160")?;
            let (c, b) = (of(&all, c)?, of(&all, b)?);
            if (c.width, c.height, c.scale) != (3840, 2160, 1.0) {
                return Err(format!("모양이 다르다: {c:?}"));
            }
            viewer.open(c.id, 0);
            carry(&c, &all, OTHER);
            look(&c, OTHER, true, "새로 더한 모니터")?;
            look(&b, OTHER, false, "그대로 둔 모니터")?;
            carry(&b, &all, COLOR);
            look(&b, COLOR, true, "그대로 둔 모니터로 옮긴 창")?;
            look(&c, COLOR, false, "새로 더한 모니터")?;

            // 주 모니터 왼쪽에 둔 것을 키워도 겹치지 않는다
            viewer.resize_monitor(c.id, 1280, 720, 1.0);
            let (_, all) = done("줄이기 1280×720")?;
            let c = of(&all, Some(c.id))?;
            if (c.width, c.height) != (1280, 720) {
                return Err(format!("크기가 다르다: {c:?}"));
            }
            carry(&c, &all, OTHER);
            look(&c, OTHER, true, "줄인 모니터")?;
            viewer.arrange_monitors(vec![Spot { monitor: c.id, x: -((c.width as f32 * unit) as i32), y: 0 }]);
            done("왼쪽으로 옮기기")?;
            viewer.resize_monitor(c.id, 1920, 1080, 1.0);
            let (_, all) = done("키우기 1920×1080")?;
            let size = |m: &Monitor| ((m.width as f32 / m.scale * unit) as i32, (m.height as f32 / m.scale * unit) as i32);
            for (i, a) in all.iter().enumerate() {
                for b in &all[i + 1..] {
                    let ((aw, ah), (bw, bh)) = (size(a), size(b));
                    if a.x < b.x + bw && b.x < a.x + aw && a.y < b.y + bh && b.y < a.y + ah {
                        return Err(format!("겹쳤다: {a:?} {b:?}"));
                    }
                }
            }
            // 진짜 모니터는 지우지 못한다
            viewer.remove_monitor(main.id);
            match done("진짜 모니터 지우기") {
                Err(why) => println!("  {why}"),
                Ok(_) => return Err("진짜 모니터를 지웠다고 한다".into()),
            }
            Ok(())
        };
        let went = run();
        host.remove_extra_monitors();
        let left = wait(Duration::from_secs(10), || host.extra_monitors() == 0 && Screens.monitors().is_ok_and(|m| m.len() == before.len()));
        println!("  모두 지움: {left:?}");
        let frame = FRAME.origin;
        stage(move |s, _| s.window.setFrameOrigin(frame));
        rt.block_on(host.shut());
        settle();
        went?;
        if left.is_some() { Ok(None) } else { Err("가상 모니터가 남았다".into()) }
    }

    /// 모든 스레드가 어디에 있는지 남긴다
    fn stacks(name: &str) {
        let Some(dir) = std::env::var_os("THUMINAL_PROBE_DIR") else { return };
        let _ = Command::new("sample").args([std::process::id().to_string().as_str(), "1", "-file"]).arg(PathBuf::from(dir).join(name)).status();
    }

    fn fit() -> Outcome {
        let m = primary()?;
        if !Screens.can_fit() {
            return Ok(Some("고를 해상도가 없다".into()));
        }
        let held = Screens.fit(m.id, 1280, 800).map_err(text)?;
        std::thread::sleep(Duration::from_secs(1));
        let now = primary()?;
        println!("  {}×{} → {}×{}", m.width, m.height, now.width, now.height);
        drop(held);
        std::thread::sleep(Duration::from_secs(1));
        let after = primary()?;
        println!("  되돌림 {}×{}", after.width, after.height);
        if (after.width, after.height, after.id) == (m.width, m.height, m.id) { Ok(None) } else { Err("되돌리지 못했다".into()) }
    }
}
