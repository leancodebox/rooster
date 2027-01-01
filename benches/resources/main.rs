#[cfg(target_os = "macos")]
#[path = "../../tests/common/mod.rs"]
pub mod common;
#[cfg(target_os = "macos")]
mod macos;

fn main() {
    // cargo test --all-targets also invokes harness-free bench binaries.
    if !std::env::args().any(|arg| arg == "--bench") {
        return;
    }
    #[cfg(target_os = "macos")]
    {
        if cfg!(feature = "desktop") {
            panic!("use the default features and TRAY=1 for the packaged app");
        }
        macos::measure();
    }
    #[cfg(not(target_os = "macos"))]
    panic!("resources requires macOS libproc");
}
