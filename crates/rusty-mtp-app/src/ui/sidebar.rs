use std::path::PathBuf;

use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};

use crate::config::PaneLayout;
use crate::theme::ThemeColors;
use crate::ui::app::RustyMtpApp;

struct MacPlace {
    label: &'static str,
    path: PathBuf,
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
pub fn render_sidebar(
    app: &RustyMtpApp,
    theme: &ThemeColors,
    cx: &mut Context<RustyMtpApp>,
) -> AnyElement {
    let show_mac_places = app.config.pane_layout != PaneLayout::DeviceOnly;
    let mac_places = if show_mac_places {
        collect_mac_places()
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

    div()
        .w(px(156.0))
        .h_full()
        .flex_shrink_0()
        .bg(theme.bg_pane_header)
        .border_1()
        .border_color(theme.border)
        .rounded(px(6.0))
        .p_1p5()
        .flex()
        .flex_col()
        .gap_2()
        .overflow_hidden()
        .when(show_mac_places, |el| {
            el.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .px_1p5()
                            .py(px(2.0))
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_muted)
                            .child("Mac Places"),
                    )
                    .children(mac_places.into_iter().enumerate().map(|(i, place)| {
                        let active = app.local_pane.local_path == place.path;
                        let target = place.path;
                        div()
                            .id(SharedString::from(format!("sb-mac-{i}")))
                            .px_2()
                            .py(px(4.0))
                            .rounded(px(4.0))
                            .text_size(px(11.5))
                            .truncate()
                            .bg(if active {
                                theme.bg_row_selected
                            } else {
                                gpui::rgba(0x00000000)
                            })
                            .text_color(if active {
                                theme.text_primary
                            } else {
                                theme.text_secondary
                            })
                            .font_weight(if active {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .cursor_pointer()
                            .hover(|s| {
                                if active {
                                    s.bg(theme.bg_row_selected)
                                } else {
                                    s.bg(theme.bg_row_hover).text_color(theme.text_primary)
                                }
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.navigate_local(target.clone(), true, cx);
                            }))
                            .child(place.label)
                    })),
            )
        })
        .when(show_mac_places && device_connected, |el| {
            el.child(div().h(px(1.0)).w_full().bg(theme.border))
        })
        .when(device_connected, |el| {
            el.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .px_1p5()
                            .py(px(2.0))
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_muted)
                            .child("Device Shortcuts"),
                    )
                    .children(DEVICE_SHORTCUTS.iter().enumerate().map(|(i, item)| {
                        let active = current_device_segments.len() == item.segments.len()
                            && current_device_segments
                                .iter()
                                .zip(item.segments.iter())
                                .all(|(a, b)| a.eq_ignore_ascii_case(b));
                        let segments: Vec<String> =
                            item.segments.iter().map(|s| (*s).to_owned()).collect();
                        div()
                            .id(SharedString::from(format!("sb-dev-{i}")))
                            .px_2()
                            .py(px(4.0))
                            .rounded(px(4.0))
                            .text_size(px(11.5))
                            .truncate()
                            .bg(if active {
                                theme.bg_row_selected
                            } else {
                                gpui::rgba(0x00000000)
                            })
                            .text_color(if active {
                                theme.text_primary
                            } else {
                                theme.text_secondary
                            })
                            .font_weight(if active {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .cursor_pointer()
                            .hover(|s| {
                                if active {
                                    s.bg(theme.bg_row_selected)
                                } else {
                                    s.bg(theme.bg_row_hover).text_color(theme.text_primary)
                                }
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.navigate_device_shortcut(segments.clone(), cx);
                            }))
                            .child(item.label)
                    })),
            )
        })
        .into_any_element()
}
