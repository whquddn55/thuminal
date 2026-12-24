//! CI 의 `C:\Program Files\Tailscale\tailscale.exe` 자리에 놓는 가짜. 옆에 있는 파일을 그대로 찍는다. `rustc` 로 따로 빌드한다 (setup.ps1).

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let file = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["status", "--json"] => "status.json",
        ["debug", "prefs"] => "prefs.json",
        _ => std::process::exit(2),
    };
    print!("{}", std::fs::read_to_string(std::env::current_exe().unwrap().with_file_name(file)).unwrap());
}
