mod cache;
mod config;
mod fs_source;
mod theme;
mod transfer;
mod ui;
mod worker;

use gpui::{App, Bounds, WindowBounds, WindowOptions, prelude::*, px, size};

use crate::ui::app::RustyMtpApp;

fn main() {
    let start_mock = std::env::args().any(|arg| arg == "--mock");

    gpui_platform::application().run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1220.0), px(780.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(gpui::TitlebarOptions {
                    title: Some("rustyMTP".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |window, cx| {
                let view = cx.new(|cx| RustyMtpApp::new(start_mock, cx));
                let focus = view.read(cx).focus_handle.clone();
                window.focus(&focus, cx);
                view
            },
        )
        .detach_and_log_err(cx);

        cx.activate(true);
    });
}
