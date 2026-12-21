use future_computer_use_helper::backend::Backend;
use future_computer_use_helper::protocol::{HELPER_VERSION, PROTOCOL_VERSION};
use future_computer_use_helper::transport;
use future_computer_use_helper::App;

fn usage() -> &'static str {
    "future-computer-use-helper [--serve] [--print-endpoint] [--version] [--request <json>]\n\
\n\
Runs the Computer Use helper daemon on this machine. Normally started automatically\n\
by the FutureOS agent; --request sends one JSON request to an already running helper."
}

fn build_backend() -> impl Backend {
    #[cfg(target_os = "windows")]
    {
        future_computer_use_helper::backend::windows::WindowsBackend::new()
    }
    #[cfg(target_os = "linux")]
    {
        future_computer_use_helper::backend::linux::LinuxBackend::new()
    }
    #[cfg(target_os = "android")]
    {
        future_computer_use_helper::backend::android::AndroidBackend::new()
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "android")))]
    {
        future_computer_use_helper::backend::stub::UnsupportedBackend::new()
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(target_os = "windows")]
    if args.iter().any(|a| a == "--mta-worker") {
        std::process::exit(future_computer_use_helper::backend::windows::run_mta_worker());
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{}", usage());
        return;
    }
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("future-computer-use-helper {HELPER_VERSION} (protocol {PROTOCOL_VERSION})");
        return;
    }
    if args.iter().any(|a| a == "--print-endpoint") {
        println!("{}", transport::endpoint_display());
        return;
    }
    if let Some(pos) = args.iter().position(|a| a == "--request") {
        let payload = match args.get(pos + 1) {
            Some(value) => value.as_str(),
            None => {
                eprintln!("--request requires a JSON payload");
                std::process::exit(2);
            }
        };
        match transport::request_once(payload) {
            Ok(response) => {
                println!("{response}");
                return;
            }
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(1);
            }
        }
    }
    if let Some(other) = args.first() {
        if other != "--serve" {
            eprintln!("unknown option: {other}\n{}", usage());
            std::process::exit(2);
        }
    }

    let backend = build_backend();
    let mut app = App::new(backend);
    if let Err(error) = transport::run_server(&mut app) {
        eprintln!("future-computer-use-helper: {error}");
        std::process::exit(1);
    }
}
