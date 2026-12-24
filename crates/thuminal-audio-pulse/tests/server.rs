//! 따로 띄운 소리 서버에 가짜 출력 장치를 두고, 우리가 튼 소리를 우리가 잡아 본다.
//! pulseaudio 가 없는 컴퓨터에서는 건너뛴다 (CI 의 Ubuntu 에는 깐다). 이 컴퓨터의 진짜 소리 서버는 건드리지 않는다.
#![cfg(target_os = "linux")]

use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use thuminal_audio_pulse::Pulse;
use thuminal_screen_core::sound::{AudioOutput, CHANNELS};
use thuminal_screen_core::{AUDIO_RATE, AudioCapture, AudioSource};

struct Server {
    child: Child,
    dir: tempfile::TempDir,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    fn start() -> Option<Self> {
        let dir = tempfile::Builder::new().prefix("tm").tempdir_in("/tmp").unwrap();
        let native = format!("module-native-protocol-unix auth-anonymous=1 socket={}/native", dir.path().display());
        let spawned = Command::new("pulseaudio")
            .args(["-n", "--daemonize=no", "--use-pid-file=no", "--exit-idle-time=-1", "--disable-shm=yes"])
            .args(["-L", &native, "-L", "module-null-sink sink_name=one", "-L", "module-null-sink sink_name=two"])
            .env("HOME", dir.path())
            .env("XDG_RUNTIME_DIR", dir.path())
            .env("PULSE_RUNTIME_PATH", dir.path().join("run"))
            .env_remove("DISPLAY")
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let child = match spawned {
            Ok(c) => c,
            Err(_) if std::env::var_os("CI").is_none() => {
                eprintln!("pulseaudio 가 없어 건너뛴다");
                return None;
            }
            Err(e) => panic!("CI 에는 pulseaudio 가 있어야 한다: {e}"),
        };
        let me = Self { child, dir };
        let until = Instant::now() + Duration::from_secs(10);
        while !me.dir.path().join("native").exists() {
            assert!(Instant::now() < until, "소리 서버가 뜨지 않았다");
            std::thread::sleep(Duration::from_millis(20));
        }
        Some(me)
    }

    fn pulse(&self) -> Pulse {
        Pulse::at(self.dir.path().join("native"))
    }

    fn default_sink(&self, name: &str) {
        let socket = std::os::unix::net::UnixStream::connect(self.dir.path().join("native")).unwrap();
        let client = pulseaudio::Client::new_unix(c"test", socket, Some([0u8; 256])).unwrap();
        futures::executor::block_on(client.set_default_sink(std::ffi::CString::new(name).unwrap())).unwrap();
    }
}

/// 왼쪽에만 440Hz 를 튼다
fn tone() -> Box<dyn FnMut(&mut [f32]) + Send> {
    let mut i = 0u32;
    Box::new(move |out| {
        for f in out.chunks_exact_mut(CHANNELS) {
            f[0] = (i as f32 * 440.0 * std::f32::consts::TAU / AUDIO_RATE as f32).sin() * 0.5;
            f[1] = 0.0;
            i = (i + 1) % AUDIO_RATE;
        }
    })
}

/// 소리가 들릴 때까지 기다렸다가 0.5초를 듣고, 왼쪽의 높이(Hz)와 오른쪽의 가장 큰 값을 준다.
/// 바쁜 컴퓨터에서는 소리가 잠깐 끊기기도 해서, 떨림 수가 아니라 떨림 사이의 가운뎃값으로 잰다
fn hear(c: &mut dyn AudioCapture) -> (u32, f32) {
    let until = Instant::now() + Duration::from_secs(10);
    let mut pcm = Vec::new();
    while pcm.len() < AUDIO_RATE as usize {
        assert!(Instant::now() < until, "소리가 들리지 않는다");
        if let Some(p) = c.next(Duration::from_millis(100)).unwrap()
            && (!pcm.is_empty() || p.iter().any(|s| s.abs() > 0.1))
        {
            pcm.extend_from_slice(p);
        }
    }
    let left: Vec<f32> = pcm.iter().step_by(CHANNELS).copied().collect();
    let right = pcm.iter().skip(1).step_by(CHANNELS).fold(0f32, |m, s| m.max(s.abs()));
    let rises: Vec<usize> = (1..left.len()).filter(|&i| left[i - 1] < 0.0 && left[i] >= 0.0).collect();
    let mut gaps: Vec<usize> = rises.windows(2).map(|w| w[1] - w[0]).collect();
    gaps.sort();
    println!("떨림 {}번 (끊기지 않으면 220번)", rises.len());
    (AUDIO_RATE / gaps[gaps.len() / 2] as u32, right)
}

#[test]
fn hears_what_is_played_and_follows_the_default_device() {
    let Some(server) = Server::start() else { return };
    let pulse = server.pulse();
    server.default_sink("one");
    let mut capture = pulse.open().unwrap();
    let playing = pulse.play(tone());
    let (hz, right) = hear(capture.as_mut());
    assert!((435..=445).contains(&hz), "{hz}");
    assert!(right < 0.01, "{right}");

    // 기본 장치를 바꾸면 듣는 것도 트는 것도 따라간다
    server.default_sink("two");
    std::thread::sleep(Duration::from_millis(1200));
    let (hz, _) = hear(capture.as_mut());
    assert!((435..=445).contains(&hz), "{hz}");

    // 버리면 멈춘다
    drop(playing);
    std::thread::sleep(Duration::from_millis(1500));
    while capture.next(Duration::ZERO).unwrap().is_some() {}
    std::thread::sleep(Duration::from_millis(200));
    let quiet = capture.next(Duration::from_millis(100)).unwrap().is_none_or(|p| p.iter().all(|s| s.abs() < 0.001));
    assert!(quiet, "멈춘 뒤에도 소리가 난다");
}
