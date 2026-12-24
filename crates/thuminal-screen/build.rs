fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let is = |what: &str, value: &str| std::env::var(format!("CARGO_CFG_TARGET_{what}")).as_deref() == Ok(value);
    // ScreenCaptureKit 은 macOS 12.3 부터 있다. 꼭 있어야 하는 것으로 이으면 그보다 낮은 macOS 에서는 보는 창까지 뜨지 않으므로 약하게 잇는다
    if is("OS", "macos") {
        println!("cargo:rustc-link-arg-bins=-Wl,-weak_framework,ScreenCaptureKit");
    }
    // `service` 는 관리자 · SYSTEM 권한으로 돈다. 실행 파일 옆이나 PATH 에 놓인 DLL 을 시작할 때부터 읽지 않게 한다
    // (0x800 = LOAD_LIBRARY_SEARCH_SYSTEM32). 뒤에 읽는 것은 `only_system_libraries` 가 막는다
    if is("ENV", "msvc") {
        println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    }
}
