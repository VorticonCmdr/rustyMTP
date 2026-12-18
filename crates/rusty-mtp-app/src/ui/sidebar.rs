use std::path::PathBuf;

use rune::{Color, Cursor, El, TextStyle, Tx, col, el, row, text};

use crate::config::PaneLayout;
use crate::theme::ThemeColors;
use crate::ui::app::RustyMtpApp;

struct MacPlace {
    label: &'static str,
    path: PathBuf,
}

fn demo_mac_places() -> Vec<MacPlace> {
    let demo = PathBuf::from("/Users/demo");
    vec![
        MacPlace {
            label: "Home",
            path: demo.clone(),
        },
        MacPlace {
            label: "Desktop",
            path: demo.join("Desktop"),
        },
        MacPlace {
            label: "Downloads",
            path: demo.join("Downloads"),
        },
        MacPlace {
            label: "Documents",
            path: demo.join("Documents"),
        },
        MacPlace {
            label: "Pictures",
            path: demo.join("Pictures"),
        },
        MacPlace {
            label: "Movies",
            path: demo.join("Movies"),
        },
    ]
}

fn collect_mac_places() -> Vec<MacPlace> {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return Vec::new();
    };
    let candidates = [
        ("Home", home.clone()),
        ("Desktop", home.join("Desktop")),
        ("Downloads", home.join("Downloads")),
        ("Documents", home.join("Documents")),
        ("Pictures", home.join("Pictures")),
        ("Movies", home.join("Movies")),
    ];
    candidates
        .into_iter()
        .filter(|(_, p)| p.is_dir())
        .map(|(label, path)| MacPlace { label, path })
        .collect()
}

struct DeviceShortcut {
    label: &'static str,
    segments: &'static [&'static str],
}

const DEVICE_SHORTCUTS: &[DeviceShortcut] = &[
    DeviceShortcut {
        label: "Storage Root",
        segments: &[],
    },
    DeviceShortcut {
        label: "DCIM",
        segments: &["DCIM"],
    },
    DeviceShortcut {
        label: "Camera",
        segments: &["DCIM", "Camera"],
    },
    DeviceShortcut {
        label: "Download",
        segments: &["Download"],
    },
    DeviceShortcut {
        label: "Documents",
        segments: &["Documents"],
    },
    DeviceShortcut {
        label: "Pictures",
        segments: &["Pictures"],
    },
    DeviceShortcut {
        label: "Music",
        segments: &["Music"],
    },
    DeviceShortcut {
        label: "Movies",
        segments: &["Movies"],
    },
];

/// Render the collapsible Quick Places & Device Shortcuts sidebar.
pub fn render_sidebar(app: &RustyMtpApp, theme: &ThemeColors) -> El {
    let show_mac_places = app.config.pane_layout != PaneLayout::DeviceOnly;
    let mac_places = if show_mac_places {
        if app.local_pane.local_path.starts_with("/Users/demo") {
            demo_mac_places()
        } else {
            collect_mac_places()
        }
    } else {
        Vec::new()
    };
    let device_connected =
        app.connected_device_label.is_some() && app.device_pane.active_storage_id.is_some();

    let current_device_segments: Vec<&str> = app
        .device_pane
        .device_path
        .iter()
        .map(|c| c.name.as_str())
        .collect();

    let mut root = col()
        .key("places-sidebar")
        .w(156.0)
        .h_full()
        .fill(theme.bg_pane_header)
        .border(1.0, theme.border)
        .border_layout()
        .radius(6.0)
        .padding(6.0)
        .gap(8.0)
        .clip_soft(0.0);

    if show_mac_places {
        let mut mac_col = col().w_full().gap(2.0).child(
            row().px(6.0).py(2.0).child(
                text("Mac Places")
                    .font(TextStyle::new(10.5, 600.0))
                    .color(theme.text_muted),
            ),
        );
        for (i, place) in mac_places.into_iter().enumerate() {
            let active = app.local_pane.local_path == place.path;
            let target = place.path;
            let mut item = row()
                .key(format!("sb-mac-{i}"))
                .label(place.label)
                .w_full()
                .px(8.0)
                .py(4.0)
                .radius(4.0)
                .fill(if active {
                    theme.bg_row_selected
                } else {
                    Color::TRANSPARENT
                })
                .cursor(Cursor::Pointer)
                .on_press(move |this: &mut RustyMtpApp, tx: &mut Tx| {
                    this.navigate_local(target.clone(), true, tx);
                })
                .child(
                    text(place.label)
                        .font(TextStyle::new(
                            11.5,
                            if active { 500.0 } else { 400.0 },
                        ))
                        .color(if active {
                            theme.text_primary
                        } else {
                            theme.text_secondary
                        })
                        .truncate()
                        .w_full(),
                );
            if !active {
                item = item.hover_fill(theme.bg_row_hover);
            }
            mac_col = mac_col.child(item);
        }
        root = root.child(mac_col);
    }

    if show_mac_places && device_connected {
        root = root.child(el().h(1.0).w_full().fill(theme.border));
    }

    if device_connected {
        let mut dev_col = col().w_full().gap(2.0).child(
            row().px(6.0).py(2.0).child(
                text("Device Shortcuts")
                    .font(TextStyle::new(10.5, 600.0))
                    .color(theme.text_muted),
            ),
        );
        for (i, item_spec) in DEVICE_SHORTCUTS.iter().enumerate() {
            let active = current_device_segments.len() == item_spec.segments.len()
                && current_device_segments
                    .iter()
                    .zip(item_spec.segments.iter())
                    .all(|(a, b)| a.eq_ignore_ascii_case(b));
            let segments: Vec<String> =
                item_spec.segments.iter().map(|s| (*s).to_owned()).collect();
            let mut item = row()
                .key(format!("sb-dev-{i}"))
                .label(item_spec.label)
                .w_full()
                .px(8.0)
                .py(4.0)
                .radius(4.0)
                .fill(if active {
                    theme.bg_row_selected
                } else {
                    Color::TRANSPARENT
                })
                .cursor(Cursor::Pointer)
                .on_press(move |this: &mut RustyMtpApp| {
                    this.navigate_device_shortcut(segments.clone());
                })
                .child(
                    text(item_spec.label)
                        .font(TextStyle::new(
                            11.5,
                            if active { 500.0 } else { 400.0 },
                        ))
                        .color(if active {
                            theme.text_primary
                        } else {
                            theme.text_secondary
                        })
                        .truncate()
                        .w_full(),
                );
            if !active {
                item = item.hover_fill(theme.bg_row_hover);
            }
            dev_col = dev_col.child(item);
        }
        root = root.child(dev_col);
    }

    root
}
