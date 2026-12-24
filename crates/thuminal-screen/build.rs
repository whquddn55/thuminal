//! ScreenCaptureKit 은 macOS 12.3 부터 있다. 꼭 있어야 하는 것으로 이으면 그보다 낮은 macOS 에서는 보는 창까지 뜨지 않으므로 약하게 잇는다.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg-bins=-Wl,-weak_framework,ScreenCaptureKit");
    }
}
