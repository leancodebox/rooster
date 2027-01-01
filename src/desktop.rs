use std::ffi::{CString, c_char};
unsafe extern "C" {
    fn desktop_init(port: u16);
    fn desktop_run();
    fn desktop_end();
    fn desktop_failure(key: *const c_char, name: *const c_char, reason: *const c_char);
}
pub fn failure(key: &str, name: &str, reason: &str) {
    let (Ok(key), Ok(name), Ok(reason)) =
        (CString::new(key), CString::new(name), CString::new(reason))
    else {
        return;
    };
    unsafe { desktop_failure(key.as_ptr(), name.as_ptr(), reason.as_ptr()) }
}
pub fn run(
    port: u16,
    worker: impl FnOnce() -> Result<(), String> + Send + 'static,
) -> Result<(), String> {
    if !std::env::current_exe().is_ok_and(|p| p.ends_with("Contents/MacOS/rooster")) {
        return Err("Launch the packaged Rooster.app for native notifications".into());
    }
    unsafe { desktop_init(port) }
    let handle = std::thread::spawn(move || {
        struct Stop;
        impl Drop for Stop {
            fn drop(&mut self) {
                unsafe { desktop_end() }
            }
        }
        let _stop = Stop;
        worker()
    });
    unsafe { desktop_run() }
    handle.join().map_err(|_| "scheduler thread failed")?
}
