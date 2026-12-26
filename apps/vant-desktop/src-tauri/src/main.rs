#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    let mut builder = env_logger::Builder::from_default_env();
    let _ = builder.try_init();
    vant_desktop_lib::run();
}
