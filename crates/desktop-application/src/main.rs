#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]

mod preview_worker;

fn main() {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--pdf-preview")) {
        if preview_worker::run().is_err() {
            std::process::exit(1);
        }
        return;
    }
    desktop_application::run();
}
