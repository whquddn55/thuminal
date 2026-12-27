//! 잠긴 맥의 화면이 보이고, 친 글자가 암호 칸에 들어가는지 본다. 사용자 권한 도우미로 된다 (따로 깔 것이 없다).
//!
//! 이 컴퓨터를 실제로 잠그고 풀지 않는다. 그래서 버리는 컴퓨터에서 맨 끝에만 돌린다 (`THUMINAL_LOCK=1`).

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    lock::main()
}

#[cfg(target_os = "macos")]
mod lock {
    use std::path::PathBuf;
    use std::process::Command;
    use std::time::{Duration, Instant};

    use thuminal_screen_core::{Capture, InputSink, ScreenSource};
    use thuminal_screen_macos::{MacInput, Screens, access, app};

    pub fn main() {
        if std::env::var_os("THUMINAL_LOCK").is_none() {
            println!("건너뜀: THUMINAL_LOCK=1 일 때만 돈다");
            return;
        }
        app::run(|| match run() {
            Ok(()) => 0,
            Err(e) => {
                println!("실패: {e}");
                1
            }
        })
    }

    fn text(e: impl std::fmt::Display) -> String {
        e.to_string()
    }

    fn sh(c: &str) -> String {
        let o = Command::new("sh").args(["-c", c]).output().unwrap();
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    }

    fn locked() -> bool {
        sh("ioreg -n Root -d1 -a | grep -A1 CGSSessionScreenIsLocked").contains("true")
    }

    fn lock() -> Result<(), String> {
        // SAFETY: 인자가 없는 함수다. 메뉴의 "화면 잠금" 이 부르는 것과 같다
        unsafe {
            let lib = libc::dlopen(c"/System/Library/PrivateFrameworks/login.framework/Versions/Current/login".as_ptr(), libc::RTLD_NOW);
            let f = libc::dlsym(lib, c"SACLockScreenImmediate".as_ptr());
            if f.is_null() {
                return Err("SACLockScreenImmediate 가 없다".into());
            }
            let f: extern "C" fn() -> i32 = std::mem::transmute(f);
            println!("  잠금 {}", f());
        }
        let at = Instant::now();
        while !locked() {
            if at.elapsed() > Duration::from_secs(12) {
                return Err("잠기지 않았다".into());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        std::thread::sleep(Duration::from_secs(2));
        Ok(())
    }

    /// 3초 동안 받아 마지막 그림을 남기고, 시계가 없는 아래쪽 반의 화소를 준다
    fn shot(c: &mut dyn Capture, name: &str) -> Result<Vec<[u8; 3]>, String> {
        let (at, mut n) = (Instant::now(), 0);
        while at.elapsed() < Duration::from_secs(3) {
            n += c.next(Duration::from_millis(200)).map_err(text)?.is_some() as usize;
        }
        let p = c.last().ok_or("그림이 없다")?;
        let mut buffer = Vec::new();
        let p = p.pixels(&mut buffer).map_err(text)?;
        let mut rgb = Vec::new();
        for row in p.data.chunks(p.stride).take(p.height as usize) {
            rgb.extend(row[..p.width as usize * 4].chunks(4).flat_map(|c| [c[2], c[1], c[0]]));
        }
        if let Some(dir) = std::env::var_os("THUMINAL_PROBE_DIR") {
            let mut e = png::Encoder::new(std::fs::File::create(PathBuf::from(dir).join(name)).unwrap(), p.width, p.height);
            e.set_color(png::ColorType::Rgb);
            e.write_header().unwrap().write_image_data(&rgb).unwrap();
        }
        println!("  {name}: 새 그림 {n}장, 잠김 {}", locked());
        let half = (p.width * (p.height / 2) * 3) as usize;
        Ok(rgb[half..].chunks(3).map(|c| [c[0], c[1], c[2]]).collect())
    }

    /// 눈에 띄게 달라진 화소 수
    fn changed(a: &[[u8; 3]], b: &[[u8; 3]]) -> usize {
        a.iter().zip(b).filter(|(a, b)| a.iter().zip(*b).any(|(a, b)| a.abs_diff(*b) > 40)).count()
    }

    fn run() -> Result<(), String> {
        println!("권한 {:?}, macOS {}", access::now(), sh("sw_vers -productVersion"));
        let id = Screens.monitors().map_err(text)?.into_iter().find(|m| m.primary).ok_or("모니터가 없다")?.id;
        let mut watching = Screens.open(id).map_err(text)?;
        shot(watching.as_mut(), "lock-1-before.png")?;
        lock()?;
        let empty = shot(watching.as_mut(), "lock-2-watching.png")?;
        drop(watching);

        // 잠긴 뒤에 새로 연결해 친다
        let mut fresh = Screens.open(id).map_err(text)?;
        let seen = shot(fresh.as_mut(), "lock-3-fresh.png")?;
        if !seen.iter().any(|p| p.iter().all(|v| *v > 200)) {
            return Err("잠금 화면의 글자가 보이지 않는다".into());
        }
        let mut input = MacInput::new().map_err(text)?;
        for key in 0x04..0x10 {
            for down in [true, false] {
                input.key(key, down).map_err(text)?;
                std::thread::sleep(Duration::from_millis(40));
            }
        }
        let typed = shot(fresh.as_mut(), "lock-4-typed.png")?;
        // 깜빡이는 커서보다 많이 바뀌어야 한다
        let (idle, dots) = (changed(&empty, &seen), changed(&seen, &typed));
        println!("  치기 전 {idle}, 친 뒤 {dots} 화소가 바뀌었다");
        if !locked() || dots < 100 {
            return Err("친 글자가 암호 칸에 보이지 않는다".into());
        }
        Ok(())
    }
}
