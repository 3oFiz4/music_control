#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use music_control::config::Config;
use std::path::PathBuf;

fn parse_config_arg() -> Option<PathBuf> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--config" || arg == "-c" {
            return args.next().map(PathBuf::from);
        }
        if let Some(rest) = arg.strip_prefix("--config=") {
            if !rest.is_empty() {
                return Some(PathBuf::from(rest));
            }
        }
    }
    None
}

fn main() {
    let config_path = parse_config_arg().unwrap_or_else(Config::default_path);
    let config = Config::load_or_create(&config_path);

    #[cfg(windows)]
    {
        if let Err(err) = music_control::ui::run_overlay(config) {
            eprintln!("music-control error: {err}");
            std::process::exit(1);
        }
    }

    #[cfg(not(windows))]
    {
        let _ = config;
        eprintln!("music-control requires Windows 10 or Windows 11.");
        std::process::exit(1);
    }
}
