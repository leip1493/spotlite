//! Binario `spotlite`: overlay estilo Spotlight para Windows.
//!
//! En release no abre ventana de consola (`windows_subsystem = "windows"`);
//! en debug conserva la consola para ver logs y `--selftest`.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod actions;
mod app;
mod args;
mod filters;
mod highlight;
mod log;
mod platform;
mod preview;
mod ranking;
mod state;
mod updater;
mod view;

fn main() {
    log::install_panic_hook();
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if raw.first().map(String::as_str) == Some(updater::APPLY_UPDATE_FLAG) {
        if let Err(e) = updater::run_apply_update(&raw[1..]) {
            log::line(&format!("apply-update falló: {e}"));
            std::process::exit(1);
        }
        return;
    }
    let parsed = match args::parse_args(raw) {
        Ok(parsed) => parsed,
        Err(e) => {
            log::line(&format!("argumento inválido: {e}"));
            std::process::exit(2);
        }
    };
    if let Err(e) = app::run(parsed) {
        log::line(&format!("error fatal: {e}"));
        std::process::exit(1);
    }
}
