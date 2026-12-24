//! tailnet 의 다른 기기 노릇을 하는 컨테이너 안에서 돈다. 7000 으로 온 것을 이쪽 주소로 도우미에게 넘기고, 답을 돌려준다.
//! 도우미의 주소는 7001 로 받는다. `rustc` 로 따로 빌드한다 (setup.ps1).

use std::net::{SocketAddr, UdpSocket};
use std::sync::{Arc, Mutex};

fn main() {
    let open = |port: u16| Arc::new(UdpSocket::bind(("0.0.0.0", port)).unwrap());
    let (front, back, orders) = (open(7000), open(0), open(7001));
    let viewer: Arc<Mutex<Option<SocketAddr>>> = Arc::default();
    let helper: Arc<Mutex<Option<SocketAddr>>> = Arc::default();
    println!("준비");
    std::thread::spawn({
        let (front, back, viewer, helper) = (front.clone(), back.clone(), viewer.clone(), helper.clone());
        move || pass(&front, &back, &viewer, &helper)
    });
    std::thread::spawn({
        let (viewer, helper) = (viewer.clone(), helper.clone());
        move || pass(&back, &front, &helper, &viewer)
    });
    let mut buf = [0; 128];
    loop {
        let Ok((n, asked)) = orders.recv_from(&mut buf) else { continue };
        let to = std::str::from_utf8(&buf[..n]).unwrap().parse().unwrap();
        // 앞의 연결에 갈 것이 새 연결로 가지 않게 보는 쪽도 잊는다
        *viewer.lock().unwrap() = None;
        *helper.lock().unwrap() = Some(to);
        println!("{to}");
        let _ = orders.send_to(b"ok", asked);
    }
}

fn pass(from: &UdpSocket, out: &UdpSocket, sender: &Mutex<Option<SocketAddr>>, to: &Mutex<Option<SocketAddr>>) {
    let mut buf = [0; 65536];
    loop {
        // 받을 곳이 닫혔다는 소식(WSAECONNRESET)도 여기로 온다
        let Ok((n, who)) = from.recv_from(&mut buf) else { continue };
        if from.local_addr().is_ok_and(|a| a.port() == 7000) {
            *sender.lock().unwrap() = Some(who);
        }
        let to = *to.lock().unwrap();
        if let Some(to) = to {
            let _ = out.send_to(&buf[..n], to);
        }
    }
}
