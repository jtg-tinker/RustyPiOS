#[cfg(target_os = "linux")]
use smithay as _;

fn main() {
    eprintln!(
        "rros-compositor {}: compositor not implemented yet (milestone 1)",
        env!("CARGO_PKG_VERSION")
    );
    std::process::exit(1);
}
