//! 권한 높은 도우미는 표를 받은 상대도 스스로 다시 본다.

use std::net::IpAddr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use thuminal_screen_core::host::{Guard, Host, Parts, Vetting};
use thuminal_screen_core::net::Identity;
use thuminal_screen_core::viewer::{Ended, Event, Viewer};
use thuminal_screen_core::{Capture, Codec, Codecs, EncoderConfig, Monitor, Result, ScreenError, ScreenSource, VideoDecoder, VideoEncoder};

struct Nothing;

impl ScreenSource for Nothing {
    fn monitors(&self) -> Result<Vec<Monitor>> {
        Ok(Vec::new())
    }

    fn open(&self, _: u32) -> Result<Box<dyn Capture>> {
        Err(ScreenError::other("없다"))
    }
}

impl Codecs for Nothing {
    fn decodes(&self) -> Vec<Codec> {
        Vec::new()
    }

    fn encoder(&self, _: &[Codec], _: EncoderConfig) -> Result<(Codec, Box<dyn VideoEncoder>)> {
        Err(ScreenError::other("없다"))
    }

    fn decoder(&self, _: Codec) -> Result<Box<dyn VideoDecoder>> {
        Err(ScreenError::other("없다"))
    }
}

/// `vet` 이 n 번째 물음까지 받아 주는 도우미
struct Fixture {
    host: Arc<Host>,
    addr: std::net::SocketAddr,
    fingerprint: String,
    asked: Arc<Mutex<Vec<IpAddr>>>,
}

fn guarded(until: u32) -> Fixture {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let (count, seen) = (Arc::new(AtomicU32::new(0)), asked.clone());
    let parts = Parts {
        screen: Arc::new(Nothing),
        input: Arc::new(|| Err(ScreenError::other("없다"))),
        codecs: Arc::new(Nothing),
        audio: None,
        secure_attention: false,
        folders: Arc::new(|_| None),
    };
    let vet: Arc<dyn Fn(IpAddr) -> Vetting + Send + Sync> = Arc::new(move |from| {
        seen.lock().unwrap().push(from);
        let ok = count.fetch_add(1, Ordering::Relaxed) < until;
        Box::pin(async move { if ok { Ok(()) } else { Err("같은 계정이 아니다".to_string()) } })
    });
    let host = Host::guarded(parts, Guard { vet, as_user: Arc::new(|| Err("없다".into())) });
    let mut id = Identity::generate().unwrap();
    id.roaming = false;
    let door = id.listen(([127, 0, 0, 1], 0).into()).unwrap();
    let addr = door.local_addr().unwrap();
    tokio::spawn(host.clone().serve(door));
    Fixture { host, addr, fingerprint: id.fingerprint.clone(), asked }
}

impl Fixture {
    async fn connect(&self, ticket: &str) -> Result<(Viewer, mpsc::Receiver<Event>)> {
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let v = Viewer::connect(self.addr, &self.fingerprint, ticket.into(), Arc::new(Nothing), Arc::new(move |e| drop(tx.lock().unwrap().send(e)))).await?;
        Ok((v, rx))
    }
}

fn ending(rx: &mpsc::Receiver<Event>, within: Duration) -> Option<Ended> {
    loop {
        if let Event::Disconnected(why) = rx.recv_timeout(within).expect("소식이 온다") {
            return why;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn asks_again_when_the_ticket_is_used() {
    let f = guarded(0);
    f.host.admit("표".into(), [127, 0, 0, 1].into(), "시험".into());
    let (_v, rx) = f.connect("표").await.unwrap();
    assert_eq!(ending(&rx, Duration::from_secs(5)), Some(Ended::Refused));
    assert_eq!(*f.asked.lock().unwrap(), [IpAddr::from([127, 0, 0, 1])]);
    assert!(f.host.watchers().borrow().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn does_not_talk_to_anyone_without_a_ticket() {
    let f = guarded(u32::MAX);
    assert!(f.connect("아무거나").await.is_err());
    // 다른 주소에게 준 표
    f.host.admit("표".into(), [100, 64, 0, 2].into(), "시험".into());
    assert!(f.connect("표").await.is_err());
    assert!(f.asked.lock().unwrap().is_empty(), "묻기도 전에 거절한다");
}

#[tokio::test(flavor = "multi_thread")]
async fn lets_go_when_the_account_changes_while_watching() {
    let f = guarded(1);
    f.host.admit("표".into(), [127, 0, 0, 1].into(), "시험".into());
    let (_v, rx) = f.connect("표").await.unwrap();
    assert!(matches!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), Event::Welcome { .. }));
    assert_eq!(ending(&rx, Duration::from_secs(20)), Some(Ended::Refused));
}
