mod cache;
mod config;
mod fs_source;
mod theme;
mod transfer;
mod ui;
mod updater;
mod worker;

use rune::{App, AppSpec, ColorScheme, Titlebar};

use crate::config::{AppConfig, ThemeMode};
use crate::ui::app::RustyMtpApp;

fn main() {
    rune::prewarm_gpu();

    let mut start_mock = false;
    let mut device_only = false;
    let mut rune_args = Vec::new();
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--mock" => start_mock = true,
            "--device-only" => device_only = true,
            _ => rune_args.push(arg),
        }
    }

    let cfg = AppConfig::load();
    let initial_size = (cfg.window_width, cfg.window_height);
    let initial_scheme = match cfg.theme {
        ThemeMode::System => ColorScheme::System,
        ThemeMode::Dark => ColorScheme::Dark,
        ThemeMode::Light => ColorScheme::Light,
    };

    let spec = AppSpec::<RustyMtpApp> {
        min_size: Some((820.0, 480.0)),
        setup: Some(RustyMtpApp::setup),
        poll: Some(RustyMtpApp::poll),
        on_key: Some(RustyMtpApp::on_key),
        scenes: RustyMtpApp::SCENES,
        ..AppSpec::new(
            "rustyMTP",
            initial_size,
            || RustyMtpApp::new(false, false),
            RustyMtpApp::view,
        )
    };

    let mut app = App::new(spec)
        .args(rune_args)
        .titlebar(Titlebar::new(38.0))
        .color_scheme(initial_scheme)
        .init(move || RustyMtpApp::new(start_mock, device_only))
        .on_placement(RustyMtpApp::on_placement)
        .on_quit(RustyMtpApp::on_quit);

    for item in RustyMtpApp::native_menu_items() {
        app = app.menu_item(item);
    }

    app.run();
}
