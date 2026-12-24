fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // `service` 는 관리자 · SYSTEM 권한으로 돈다. 실행 파일 옆이나 PATH 에 놓인 DLL 을 시작할 때부터 읽지 않게 한다
    // (0x800 = LOAD_LIBRARY_SEARCH_SYSTEM32). 뒤에 읽는 것은 `only_system_libraries` 가 막는다
    if std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|e| e == "msvc") {
        println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    }
}
