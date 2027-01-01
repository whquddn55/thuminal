//! 1초에 몇 장을 보내나. 늘 바뀌는 가짜 화면과 가짜 코덱으로, 먼 길은 패킷을 늦게 넘기는 중계로 흉내 낸다.

use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use thuminal_screen_core::host::{Host, Parts};
use thuminal_screen_core::nap::nap;
use thuminal_screen_core::net::Identity;
use thuminal_screen_core::viewer::{Event, Viewer};
use thuminal_screen_core::{Capture, Codec, Codecs, Cursor, Decoded, EncoderConfig, Monitor, Packet, Picture, Result, ScreenError, ScreenSource, VideoDecoder, VideoEncoder};

/// 달라고 할 때마다 바뀌어 있는 화면
struct Busy(f32);

impl ScreenSource for Busy {
    fn monitors(&self) -> Result<Vec<Monitor>> {
        Ok(vec![Monitor { id: 1, name: "가짜".into(), x: 0, y: 0, width: 64, height: 64, scale: 1.0, refresh: self.0, primary: true, extra: false }])
    }

    fn open(&self, _: u32) -> Result<Box<dyn Capture>> {
        Ok(Box::new(Frames(vec![0; 64 * 64 * 4])))
    }
}

struct Frames(Vec<u8>);

impl Capture for Frames {
    fn next(&mut self, _: Duration) -> Result<Option<Picture<'_>>> {
        Ok(self.last())
    }

    fn last(&mut self) -> Option<Picture<'_>> {
        Some(Picture::new(64, 64, 64 * 4, &self.0))
    }

    fn cursor(&mut self) -> Option<Cursor> {
        None
    }
}

/// 정해진 크기의 조각을 만드는 코덱
struct Fake {
    fast: bool,
}

impl Codecs for Fake {
    fn decodes(&self) -> Vec<Codec> {
        vec![Codec::H264]
    }

    fn encoder(&self, _: &[Codec], _: EncoderConfig) -> Result<(Codec, Box<dyn VideoEncoder>)> {
        Ok((Codec::H264, Box::new(Fake { fast: self.fast })))
    }

    fn decoder(&self, _: Codec) -> Result<Box<dyn VideoDecoder>> {
        Ok(Box::new(Fake { fast: self.fast }))
    }
}

impl VideoEncoder for Fake {
    fn encode(&mut self, _: &Picture<'_>, key: bool) -> Result<Option<Packet>> {
        Ok(Some(Packet { key, data: vec![7; 8000] }))
    }

    fn set_bitrate(&mut self, _: u32) -> Result<()> {
        Ok(())
    }

    fn fast(&self) -> bool {
        self.fast
    }
}

impl VideoDecoder for Fake {
    fn decode(&mut self, _: &[u8]) -> Result<Option<Decoded>> {
        Ok(Some(Decoded { width: 64, height: 64, ..Default::default() }))
    }
}

type Pass = Box<dyn Fn(&[u8]) + Send>;

/// `to` 로 가는 길을 `late` 만큼 늦추는 중계의 주소
fn far(to: SocketAddr, late: Duration) -> SocketAddr {
    let front = Arc::new(UdpSocket::bind("127.0.0.1:0").unwrap());
    let back = Arc::new(UdpSocket::bind("127.0.0.1:0").unwrap());
    back.connect(to).unwrap();
    let at = front.local_addr().unwrap();
    let from: Arc<Mutex<Option<SocketAddr>>> = Arc::default();
    let queue = move |send: Pass| {
        let (tx, rx) = mpsc::channel::<(Instant, Vec<u8>)>();
        std::thread::spawn(move || {
            for (when, data) in rx {
                nap(when.saturating_duration_since(Instant::now()));
                send(&data);
            }
        });
        move |data: &[u8]| tx.send((Instant::now() + late, data.to_vec())).is_ok()
    };
    let there = queue(Box::new({ let back = back.clone(); move |d| drop(back.send(d)) }));
    let here = queue(Box::new({ let (front, from) = (front.clone(), from.clone()); move |d| if let Some(a) = *from.lock().unwrap() { drop(front.send_to(d, a)) } }));
    std::thread::spawn(move || {
        let mut buf = [0; 2048];
        while let Ok((n, a)) = front.recv_from(&mut buf) {
            *from.lock().unwrap() = Some(a);
            if !there(&buf[..n]) { break }
        }
    });
    std::thread::spawn(move || {
        let mut buf = [0; 2048];
        while let Ok(n) = back.recv(&mut buf) {
            if !here(&buf[..n]) { break }
        }
    });
    at
}

/// 이 조건으로 붙어 1초에 몇 장이 오는지
fn frames(host_hz: f32, my_hz: u32, fast: bool, late: Duration) -> f32 {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let host = Host::new(Parts {
            screen: Arc::new(Busy(host_hz)),
            input: Arc::new(|| Err(ScreenError::other("없다"))),
            codecs: Arc::new(Fake { fast }),
            audio: None,
            secure_attention: false,
            folders: Arc::new(|_| None),
        });
        let id = Identity::generate().unwrap();
        let door = id.listen(([127, 0, 0, 1], 0).into()).unwrap();
        let mut addr = door.local_addr().unwrap();
        tokio::spawn(host.clone().serve(door));
        if !late.is_zero() {
            addr = far(addr, late);
        }
        host.admit("표".into(), [127, 0, 0, 1].into(), "시험".into());
        let count = Arc::new(AtomicU32::new(0));
        let seen = count.clone();
        let viewer = Viewer::connect(addr, &id.fingerprint, "표".into(), Arc::new(Fake { fast }), Arc::new(move |e| {
            if matches!(e, Event::Frame(_)) {
                seen.fetch_add(1, Ordering::Relaxed);
            }
        }))
        .await
        .unwrap();
        viewer.open(1, my_hz);
        tokio::time::sleep(Duration::from_millis(900) + late * 6).await;
        let (from, at) = (count.load(Ordering::Relaxed), Instant::now());
        tokio::time::sleep(Duration::from_millis(1500)).await;
        (count.load(Ordering::Relaxed) - from) as f32 / at.elapsed().as_secs_f32()
    })
}

/// CI 컴퓨터가 잠깐 바쁠 수 있어 몇 번 해 본다
fn expect(what: &str, range: std::ops::RangeInclusive<f32>, run: impl Fn() -> f32) {
    let got: Vec<f32> = (0..4).map(|_| run()).scan(false, |done, f| (!std::mem::replace(done, range.contains(&f))).then_some(f)).collect();
    println!("{what}: {got:?}");
    assert!(range.contains(got.last().unwrap()), "{what}: {got:?}");
}

#[test]
fn fast_monitors_get_more_only_with_a_fast_encoder() {
    let near = Duration::ZERO;
    std::thread::scope(|s| {
        s.spawn(|| expect("양쪽 120Hz, 그래픽 카드", 85.0..=140.0, || frames(120.0, 120, true, near)));
        s.spawn(|| expect("양쪽 120Hz, 소프트웨어", 45.0..=72.0, || frames(120.0, 120, false, near)));
        s.spawn(|| expect("보는 쪽이 60Hz", 45.0..=72.0, || frames(120.0, 60, true, near)));
        s.spawn(|| expect("보는 쪽을 모른다", 45.0..=72.0, || frames(120.0, 0, true, near)));
    });
}

#[test]
fn a_long_way_does_not_slow_the_picture() {
    // 왕복 150ms. 답을 기다리며 세 장씩만 보내면 1초에 20장이다
    expect("왕복 150ms", 45.0..=72.0, || frames(60.0, 60, false, Duration::from_millis(75)));
}
