//! 이 컴퓨터에서 440Hz 를 잠깐 내고 그것이 잡히는지 본다. CI 에는 소리 장치가 없어 가상 장치를 깔고 돈다 (screen.yml).
#![cfg(windows)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use thuminal_screen_core::{AUDIO_RATE, AudioSource};
use thuminal_screen_windows::Loopback;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};

const FORMAT: WAVEFORMATEX = WAVEFORMATEX { wFormatTag: 3, nChannels: 2, nSamplesPerSec: AUDIO_RATE, nAvgBytesPerSec: AUDIO_RATE * 8, nBlockAlign: 8, wBitsPerSample: 32, cbSize: 0 };

/// 왼쪽에만 440Hz 를 낸다. 출력 장치가 없으면 거짓
fn play(stop: Arc<AtomicBool>) -> windows::core::Result<()> {
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let client: IAudioClient = devices.GetDefaultAudioEndpoint(eRender, eConsole)?.Activate(CLSCTX_ALL, None)?;
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, 1_000_000, 0, &FORMAT, None)?;
        let render: IAudioRenderClient = client.GetService()?;
        let size = client.GetBufferSize()?;
        client.Start()?;
        let mut n = 0u32;
        while !stop.load(Ordering::Relaxed) {
            let free = size - client.GetCurrentPadding()?;
            if free > 0 {
                let to = std::slice::from_raw_parts_mut(render.GetBuffer(free)?.cast::<f32>(), free as usize * 2);
                for f in to.as_chunks_mut::<2>().0 {
                    f[0] = (n as f32 * 440.0 * std::f32::consts::TAU / AUDIO_RATE as f32).sin() * 0.25;
                    f[1] = 0.0;
                    n += 1;
                }
                render.ReleaseBuffer(free, 0)?;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        client.Stop()
    }
}

#[test]
fn hears_what_this_computer_plays() {
    // 장치가 없어도 열리고, 기다리라는 만큼만 기다린다
    let mut ear = Loopback.open().unwrap();
    let from = Instant::now();
    ear.next(Duration::from_millis(100)).unwrap();
    assert!(from.elapsed() < Duration::from_millis(400), "{:?}", from.elapsed());

    let stop = Arc::new(AtomicBool::new(false));
    let player = std::thread::spawn({
        let stop = stop.clone();
        move || play(stop)
    });
    let (from, mut first, mut heard) = (Instant::now(), None, Vec::new());
    while from.elapsed() < Duration::from_secs(4) && heard.len() < AUDIO_RATE as usize * 2 && !player.is_finished() {
        if let Some(pcm) = ear.next(Duration::from_millis(100)).unwrap() {
            assert_eq!(pcm.len() % 2, 0);
            if pcm.iter().any(|s| s.abs() > 0.01) {
                first.get_or_insert(from.elapsed());
            }
            if first.is_some() {
                heard.extend_from_slice(pcm);
            }
        }
    }
    stop.store(true, Ordering::Relaxed);
    if let Err(e) = player.join().unwrap() {
        println!("소리는 시험하지 못했다. 이 컴퓨터에 출력 장치가 없다: {e}");
        return;
    }
    let left: Vec<f32> = heard.iter().step_by(2).copied().collect();
    let right = heard.iter().skip(1).step_by(2).fold(0f32, |a, s| a.max(s.abs()));
    let peak = left.iter().fold(0f32, |a, s| a.max(s.abs()));
    let rises = left.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
    let hz = rises as f32 * AUDIO_RATE as f32 / left.len().max(1) as f32;
    println!("첫 소리까지 {first:?}, {}장, 왼쪽 최대 {peak:.3}, 오른쪽 최대 {right:.3}, {hz:.1}Hz", left.len());
    assert!(left.len() >= AUDIO_RATE as usize / 2, "소리가 잡히지 않았다");
    assert!((hz - 440.0).abs() < 5.0 && right < peak / 10.0);
}
