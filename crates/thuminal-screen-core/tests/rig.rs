//! 가상 모니터를 더하고 옮기고 지운다. 가짜 컴퓨터로 차례와 소식을 본다.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use thuminal_screen_core::host::{Host, Parts};
use thuminal_screen_core::net::Identity;
use thuminal_screen_core::viewer::{Event, Viewer};
use thuminal_screen_core::{
    Capture, Codec, Codecs, Cursor, Decoded, EncoderConfig, ExtraMonitors, Monitor, Packet, Picture, Result, ScreenError, ScreenSource, Spot, VideoDecoder, VideoEncoder,
};

/// 진짜 모니터 하나가 있는 컴퓨터. 다시 만들 때마다 `made` 가 늘고, 그 전에 연 잡기는 죽는다
#[derive(Default)]
struct Computer {
    all: Mutex<Vec<Monitor>>,
    made: Arc<AtomicU32>,
    /// 다시 만든 바로 뒤에는 이만큼 열지 못한다
    late: AtomicU32,
}

fn monitor(id: u32, x: i32, width: u32, height: u32, scale: f32) -> Monitor {
    Monitor { id, name: format!("모니터 {id}"), x, y: 0, width, height, scale, refresh: 60.0, primary: id == 1, extra: id != 1 }
}

impl ScreenSource for Computer {
    fn monitors(&self) -> Result<Vec<Monitor>> {
        Ok(self.all.lock().unwrap().clone())
    }

    fn open(&self, id: u32) -> Result<Box<dyn Capture>> {
        if id != 1 && self.late.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok() {
            return Err(ScreenError::Unavailable("아직 만드는 중이다".into()));
        }
        self.all.lock().unwrap().iter().find(|m| m.id == id).ok_or(ScreenError::Unavailable("없다".into()))?;
        Ok(Box::new(Frames { pixels: vec![0; 64 * 64 * 4], from: (id != 1).then(|| (self.made.clone(), self.made.load(Ordering::SeqCst))) }))
    }

    fn extra(&self) -> Option<&dyn ExtraMonitors> {
        Some(self)
    }
}

impl ExtraMonitors for Computer {
    fn add(&self, width: u32, height: u32, scale: f32) -> Result<u32> {
        let mut all = self.all.lock().unwrap();
        if all.len() > 2 {
            return Err(ScreenError::Unavailable("더 못 더해요".into()));
        }
        self.made.fetch_add(1, Ordering::SeqCst);
        if all.len() > 1 {
            self.late.store(2, Ordering::SeqCst);
        }
        let id = all.iter().map(|m| m.id).max().unwrap_or(0) + 1;
        all.push(monitor(id, 1000 * id as i32, width, height, scale));
        Ok(id)
    }

    fn resize(&self, id: u32, width: u32, height: u32, scale: f32) -> Result<()> {
        self.made.fetch_add(1, Ordering::SeqCst);
        let mut all = self.all.lock().unwrap();
        let m = all.iter_mut().find(|m| m.id == id && m.extra).ok_or(ScreenError::Unavailable("없다".into()))?;
        (m.width, m.height, m.scale) = (width, height, scale);
        Ok(())
    }

    fn remove(&self, id: Option<u32>) -> Result<()> {
        self.all.lock().unwrap().retain(|m| !m.extra || id.is_some_and(|id| id != m.id));
        Ok(())
    }

    fn arrange(&self, spots: &[Spot]) -> Result<()> {
        for m in self.all.lock().unwrap().iter_mut() {
            if let Some(s) = spots.iter().find(|s| s.monitor == m.id) {
                (m.x, m.y) = (s.x, s.y);
            }
        }
        Ok(())
    }

    fn count(&self) -> usize {
        self.all.lock().unwrap().iter().filter(|m| m.extra).count()
    }
}

struct Frames {
    pixels: Vec<u8>,
    from: Option<(Arc<AtomicU32>, u32)>,
}

impl Capture for Frames {
    fn next(&mut self, _: Duration) -> Result<Option<Picture<'_>>> {
        if self.from.as_ref().is_some_and(|(now, was)| now.load(Ordering::SeqCst) != *was) {
            return Err(ScreenError::Unavailable("모니터가 빠졌다".into()));
        }
        Ok(self.last())
    }

    fn last(&mut self) -> Option<Picture<'_>> {
        Some(Picture::new(64, 64, 64 * 4, &self.pixels))
    }

    fn cursor(&mut self) -> Option<Cursor> {
        None
    }
}

struct Fake;

impl Codecs for Fake {
    fn decodes(&self) -> Vec<Codec> {
        vec![Codec::H264]
    }

    fn encoder(&self, _: &[Codec], _: EncoderConfig) -> Result<(Codec, Box<dyn VideoEncoder>)> {
        Ok((Codec::H264, Box::new(Fake)))
    }

    fn decoder(&self, _: Codec) -> Result<Box<dyn VideoDecoder>> {
        Ok(Box::new(Fake))
    }
}

impl VideoEncoder for Fake {
    fn encode(&mut self, _: &Picture<'_>, key: bool) -> Result<Option<Packet>> {
        Ok(Some(Packet { key, data: vec![7; 100] }))
    }

    fn set_bitrate(&mut self, _: u32) -> Result<()> {
        Ok(())
    }
}

impl VideoDecoder for Fake {
    fn decode(&mut self, _: &[u8]) -> Result<Option<Decoded>> {
        Ok(Some(Decoded { width: 64, height: 64, ..Default::default() }))
    }
}

struct Seen(mpsc::Receiver<Event>);

impl Seen {
    fn wait<T>(&self, what: &str, mut f: impl FnMut(Event) -> Option<T>) -> T {
        loop {
            match self.0.recv_timeout(Duration::from_secs(5)) {
                Ok(e) => {
                    if let Some(t) = f(e) {
                        return t;
                    }
                }
                Err(_) => panic!("오지 않는다: {what}"),
            }
        }
    }

    /// 다 됐다는 답과, 그보다 먼저 온 마지막 목록
    fn done(&self) -> (Option<u32>, Vec<Monitor>) {
        let mut list = None;
        self.wait("답", |e| match e {
            Event::Monitors(m) => {
                list = Some(m);
                None
            }
            Event::MonitorsDone { added } => Some((added, list.take().expect("목록이 먼저 와야 한다"))),
            Event::MonitorsFailed(why) => panic!("{why}"),
            _ => None,
        })
    }

    fn frames(&self, id: u32, n: usize) {
        let mut left = n;
        self.wait("그림", |e| match e {
            Event::Frame(f) if f.monitor == id => {
                left -= 1;
                (left == 0).then_some(())
            }
            Event::Closed { monitor, message } if monitor == id => panic!("끊겼다: {message}"),
            _ => None,
        })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn adds_arranges_and_removes_monitors() {
    let computer = Arc::new(Computer::default());
    computer.all.lock().unwrap().push(monitor(1, 0, 1920, 1080, 1.0));
    let host = Host::new(Parts {
        screen: computer.clone(),
        input: Arc::new(|| Err(ScreenError::other("없다"))),
        codecs: Arc::new(Fake),
        audio: None,
        secure_attention: false,
        folders: Arc::new(|_| None),
    });
    let id = Identity::generate().unwrap();
    let door = id.listen(([127, 0, 0, 1], 0).into()).unwrap();
    let addr = door.local_addr().unwrap();
    tokio::spawn(host.clone().serve(door));
    let join = async |ticket: &str| {
        host.admit(ticket.into(), addr.ip(), "시험".into());
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let v = Viewer::connect(addr, &id.fingerprint, ticket.into(), Arc::new(Fake), Arc::new(move |e| drop(tx.lock().unwrap().send(e)))).await.unwrap();
        (v, Seen(rx))
    };
    let (viewer, seen) = join("하나").await;
    let (_other, other) = join("둘").await;
    let can = seen.wait("인사", |e| if let Event::Welcome { can, .. } = e { Some(can) } else { None });
    assert!(can.monitors);
    other.wait("인사", |e| matches!(e, Event::Welcome { .. }).then_some(()));

    viewer.add_monitor(3840, 2160, 2.0);
    let (added, list) = seen.done();
    assert_eq!(added, Some(2));
    assert_eq!(list[1], monitor(2, 2000, 3840, 2160, 2.0));
    // 같이 보던 쪽도 알게 된다
    other.wait("다른 쪽의 목록", |e| matches!(e, Event::Monitors(m) if m.len() == 2).then_some(()));
    viewer.open(2, 0);
    seen.frames(2, 3);

    // 다른 것을 더하느라 다시 만들어져도, 보던 화면은 이어진다
    viewer.add_monitor(1280, 720, 0.0);
    let (added, list) = seen.done();
    assert_eq!((added, list[2].scale), (Some(3), 1.0));
    seen.frames(2, 3);
    viewer.resize_monitor(2, 10, 9_999_999, 1.0);
    assert_eq!((seen.done().1[1].width, computer.monitors().unwrap()[1].height), (640, 7680));
    seen.frames(2, 3);

    viewer.arrange_monitors(vec![Spot { monitor: 2, x: -3840, y: 5 }, Spot { monitor: 1, x: 0, y: 0 }]);
    assert_eq!({ let m = seen.done().1; (m[1].x, m[1].y, m[2].x) }, (-3840, 5, 3000));

    // 못 하면 까닭이 온다
    viewer.add_monitor(1280, 720, 1.0);
    assert_eq!(seen.wait("까닭", |e| if let Event::MonitorsFailed(m) = e { Some(m) } else { None }), "더 못 더해요");

    viewer.remove_monitor(2);
    assert_eq!(seen.done().1.iter().map(|m| m.id).collect::<Vec<_>>(), [1, 3]);
    assert_eq!(host.extra_monitors(), 1);

    // 그 컴퓨터에서 모두 지우면 보던 쪽에도 알린다. 연결은 그대로다
    host.remove_extra_monitors();
    seen.wait("모두 지운 목록", |e| matches!(e, Event::Monitors(m) if m.len() == 1).then_some(()));
    assert_eq!(host.extra_monitors(), 0);
}
