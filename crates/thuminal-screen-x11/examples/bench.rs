//! 화면 하나를 잡아 인코딩 · 전송 · 풀기까지 얼마나 걸리는지 잰다: `cargo run --release --example bench -- <화면 번호> [초]`
#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
#[tokio::main]
async fn main() {
    use std::sync::{Arc, Mutex};
    use thuminal_screen_core::{ScreenError, ScreenSource, host, net, viewer};
    let arg = |n: usize| std::env::args().nth(n).and_then(|a| a.parse::<u64>().ok());
    let number = arg(1).expect("화면 번호") as u32;
    let source = Arc::new(thuminal_screen_x11::X11::only(vec![number]));
    let monitor = source.monitors().unwrap().into_iter().find(|m| m.primary).unwrap();
    println!("{monitor:?}");
    let codecs = Arc::new(thuminal_codec_openh264::OpenH264);
    let input: host::InputFactory = Arc::new(|| Err(ScreenError::Unavailable("재기만 한다".into())));
    let h = host::Host::new(host::Parts { screen: source, input, codecs: codecs.clone(), audio: None, secure_attention: false, folders: Arc::new(|_| None) });
    let id = net::Identity::generate().unwrap();
    let endpoint = id.listen("127.0.0.1:0".parse().unwrap()).unwrap();
    let addr = endpoint.local_addr().unwrap();
    tokio::spawn(h.clone().serve(endpoint));
    h.admit("t".into(), addr.ip(), "bench".into());
    let seen = Arc::new(Mutex::new(Vec::<(f64, usize)>::new()));
    let s = seen.clone();
    let v = viewer::Viewer::connect(addr, &id.fingerprint, "t".into(), codecs, Arc::new(move |e| if let viewer::Event::Frame(f) = e {
        s.lock().unwrap().push((f.latency.map_or(0.0, |d| d.as_secs_f64() * 1e3), f.bytes));
    }))
    .await
    .unwrap();
    v.open(monitor.id, 0);
    let secs = arg(2).unwrap_or(8);
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    seen.lock().unwrap().clear();
    tokio::time::sleep(std::time::Duration::from_secs(secs)).await;
    let mut got = std::mem::take(&mut *seen.lock().unwrap());
    let (n, bytes) = (got.len(), got.iter().map(|g| g.1).sum::<usize>());
    got.sort_by(|a, b| a.0.total_cmp(&b.0));
    let at = |p: f64| got.get((n as f64 * p) as usize).map_or(0.0, |g| g.0);
    println!("{:.1} fps · {:.1} Mbps · 지연 가운데 {:.1}ms · 95% {:.1}ms · 최대 {:.1}ms", n as f64 / secs as f64, bytes as f64 * 8e-6 / secs as f64, at(0.5), at(0.95), got.last().map_or(0.0, |g| g.0));
}
