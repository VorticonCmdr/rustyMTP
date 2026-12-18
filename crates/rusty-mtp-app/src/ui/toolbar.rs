use rune::{
    Align, ChromeInsets, Color, ColorScheme, Cursor, El, ScrollSpec, TextStyle, Tx, col, row, text,
};

use crate::config::{DensityPreset, PaneLayout, ThemeMode, ViewMode};
use crate::theme::ThemeColors;
use crate::ui::app::RustyMtpApp;
use crate::updater::{CURRENT_VERSION, UpdateStatus};

pub fn pill_button(
    key: &'static str,
    label: &str,
    active: bool,
    theme: &ThemeColors,
    on_press: impl Fn(&mut RustyMtpApp, &mut Tx) + 'static,
) -> El {
    pill_button_with_tip(key, label, active, None, theme, on_press)
}

fn pill_button_with_tip(
    key: &'static str,
    label: &str,
    active: bool,
    tip: Option<&'static str>,
    theme: &ThemeColors,
    on_press: impl Fn(&mut RustyMtpApp, &mut Tx) + 'static,
) -> El {
    let bg = if active { theme.accent } else { theme.bg_badge };
    let fg = if active {
        theme.accent_text
    } else {
        theme.text_primary
    };
    let hover_bg = if active {
        theme.accent_hover
    } else {
        theme.bg_row_hover
    };

    let mut btn = row()
        .key(key)
        .label(label)
        .focusable(true)
        .px(8.0)
        .py(3.0)
        .radius(4.0)
        .fill(bg)
        .hover_fill(hover_bg)
        .cursor(Cursor::Pointer)
        .center_y()
        .on_press(on_press)
        .child(
            text(label.to_owned())
                .font(TextStyle::new(11.5, 400.0))
                .color(fg)
                .nowrap()
                .a11y_hidden(),
        );
    if let Some(tip) = tip {
        btn = btn.help(tip);
    }
    btn
}

fn segmented_button(
    key: &'static str,
    label: &str,
    active: bool,
    tip: &'static str,
    theme: &ThemeColors,
    on_press: impl Fn(&mut RustyMtpApp, &mut Tx) + 'static,
) -> El {
    let bg = if active {
        theme.accent
    } else {
        Color::TRANSPARENT
    };
    let fg = if active {
        theme.accent_text
    } else {
        theme.text_secondary
    };
    let hover_bg = if active {
        theme.accent_hover
    } else {
        theme.bg_row_hover
    };

    row()
        .key(key)
        .label(label)
        .focusable(true)
        .px(7.0)
        .py(2.0)
        .radius(3.5)
        .fill(bg)
        .hover_fill(hover_bg)
        .cursor(Cursor::Pointer)
        .center_y()
        .help(tip)
        .on_press(on_press)
        .child(
            text(label.to_owned())
                .font(TextStyle::new(11.5, if active { 500.0 } else { 400.0 }))
                .color(fg)
                .nowrap()
                .a11y_hidden(),
        )
}

fn render_checkbox_row(
    key: &'static str,
    label: &str,
    checked: bool,
    theme: &ThemeColors,
    on_toggle: impl Fn(&mut RustyMtpApp, &mut Tx) + 'static,
) -> El {
    row()
        .key(key)
        .role("checkbox")
        .label(label)
        .focusable(true)
        .w_full()
        .px(6.0)
        .py(4.0)
        .radius(5.0)
        .center_y()
        .gap(8.0)
        .hover_fill(theme.bg_row_hover)
        .cursor(Cursor::Pointer)
        .on_press(on_toggle)
        .child(
            row()
                .size(15.0, 15.0)
                .radius(4.0)
                .border(1.0, if checked { theme.accent } else { theme.border_focus })
                .fill(if checked { theme.accent } else { theme.bg_input })
                .center()
                .child(
                    text(if checked { "✓" } else { "" })
                        .font(TextStyle::new(10.0, 600.0))
                        .color(theme.accent_text)
                        .a11y_hidden(),
                ),
        )
        .child(
            text(label.to_owned())
                .font(TextStyle::new(11.5, 400.0))
                .color(theme.text_primary)
                .a11y_hidden(),
        )
}

/// Render the compact unified top toolbar (~38 pt).
pub fn render_toolbar(app: &RustyMtpApp, chrome: ChromeInsets, theme: &ThemeColors) -> El {
    let cfg = &app.config;

    let active_transfers = app
        .transfers
        .iter()
        .filter(|j| j.status.is_active())
        .count();
    let transfers_label = if active_transfers > 0 {
        format!("Transfers ({active_transfers})")
    } else if !app.transfers.is_empty() {
        format!("Transfers ({})", app.transfers.len())
    } else {
        "Transfers".to_owned()
    };

    let has_update = matches!(app.update_status, UpdateStatus::Available { .. });
    let settings_label = if has_update {
        "⚙ Settings •"
    } else {
        "⚙ Settings"
    };

    let layout_segment = row()
        .center_y()
        .gap(2.0)
        .padding(2.0)
        .radius(5.0)
        .fill(theme.bg_input)
        .border(1.0, theme.border)
        .border_layout()
        .child(segmented_button(
            "layout-dual",
            "Dual",
            cfg.pane_layout == PaneLayout::Dual,
            "Dual pane view",
            theme,
            |this, _| this.set_pane_layout(PaneLayout::Dual),
        ))
        .child(segmented_button(
            "layout-local",
            "Mac",
            cfg.pane_layout == PaneLayout::LocalOnly,
            "Mac pane only",
            theme,
            |this, _| this.set_pane_layout(PaneLayout::LocalOnly),
        ))
        .child(segmented_button(
            "layout-device",
            "Device",
            cfg.pane_layout == PaneLayout::DeviceOnly,
            "Device pane only",
            theme,
            |this, _| this.set_pane_layout(PaneLayout::DeviceOnly),
        ));

    let left_group = row()
        .center_y()
        .gap(6.0)
        .no_window_drag()
        .child(pill_button_with_tip(
            "toggle-sidebar",
            "Places",
            cfg.show_sidebar,
            Some("Toggle Places sidebar (⌘B)"),
            theme,
            |this, _| this.toggle_sidebar(),
        ))
        .child(layout_segment)
        .child(pill_button_with_tip(
            "swap-panes",
            "⇄ Swap",
            cfg.swapped,
            Some("Swap left and right panes"),
            theme,
            |this, _| this.toggle_swap_panes(),
        ));

    let view_segment = row()
        .center_y()
        .gap(2.0)
        .padding(2.0)
        .radius(5.0)
        .fill(theme.bg_input)
        .border(1.0, theme.border)
        .border_layout()
        .child(segmented_button(
            "view-list",
            "List",
            cfg.view_mode == ViewMode::List,
            "List view",
            theme,
            |this, _| this.set_view_mode(ViewMode::List),
        ))
        .child(segmented_button(
            "view-grid",
            "Grid",
            cfg.view_mode == ViewMode::Grid,
            "Grid view",
            theme,
            |this, _| this.set_view_mode(ViewMode::Grid),
        ));

    let right_group = row()
        .center_y()
        .gap(6.0)
        .no_window_drag()
        .child(view_segment)
        .child(pill_button_with_tip(
            "toggle-hidden",
            ".* Hidden",
            cfg.show_hidden,
            Some("Toggle hidden files (⌘.)"),
            theme,
            |this, _| this.toggle_show_hidden(),
        ))
        .child(pill_button_with_tip(
            "refresh-all",
            "↻ Refresh",
            false,
            Some("Refresh both panes (⌘R)"),
            theme,
            |this, _| this.refresh_both_panes(),
        ))
        .child(pill_button_with_tip(
            "toggle-transfers",
            &transfers_label,
            app.transfer_drawer_open || active_transfers > 0,
            Some("Toggle Transfer Queue (⌘T)"),
            theme,
            |this, _| {
                this.transfer_drawer_open = !this.transfer_drawer_open;
            },
        ))
        .child(pill_button_with_tip(
            "settings-popover-btn",
            settings_label,
            app.appearance_open || has_update,
            Some("Settings & updates (⌘,)"),
            theme,
            |this, _| {
                this.appearance_open = !this.appearance_open;
            },
        ));

    let bar_h = chrome.height.max(38.0);
    let left_pad = if chrome.leading > 0.0 {
        chrome.leading + 12.0
    } else {
        10.0
    };
    let right_pad = if chrome.trailing > 0.0 {
        chrome.trailing + 12.0
    } else {
        10.0
    };

    row()
        .key("top-toolbar")
        .h(bar_h + chrome.top)
        .pt(chrome.top)
        .w_full()
        .center_y()
        .justify_between()
        .gap(12.0)
        .pl(left_pad)
        .pr(right_pad)
        .fill(theme.bg_toolbar)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.border)
        .window_drag()
        .child(left_group)
        .child(right_group)
}

/// Render the unified Settings popover menu (Theme, Display & Density, Columns, Mock Device, Updates).
pub fn render_settings_popover(app: &RustyMtpApp, max_height: f32, theme: &ThemeColors) -> El {
    let cfg = &app.config;
    let update_is_checking = matches!(app.update_status, UpdateStatus::Checking);
    let update_available = matches!(app.update_status, UpdateStatus::Available { .. });

    let (update_text, update_color) = match &app.update_status {
        UpdateStatus::Idle => (format!("Version v{CURRENT_VERSION}"), theme.text_secondary),
        UpdateStatus::Checking => (
            format!("v{CURRENT_VERSION} · Checking GitHub…"),
            theme.text_secondary,
        ),
        UpdateStatus::UpToDate { latest } => (
            format!("v{CURRENT_VERSION} · Up to date ({latest})"),
            theme.success,
        ),
        UpdateStatus::Available { latest, .. } => (
            format!("New release {latest} available (current v{CURRENT_VERSION})"),
            theme.accent,
        ),
        UpdateStatus::Failed(err) => (
            format!("v{CURRENT_VERSION} · Check failed: {err}"),
            theme.danger,
        ),
    };

    let mut theme_pills = row().gap(4.0);
    for (mode, key, label, scheme) in [
        (ThemeMode::System, "theme-auto", "◐ Auto", ColorScheme::System),
        (ThemeMode::Light, "theme-light", "☀ Light", ColorScheme::Light),
        (ThemeMode::Dark, "theme-dark", "☾ Dark", ColorScheme::Dark),
    ] {
        theme_pills = theme_pills.child(pill_button(key, label, cfg.theme == mode, theme, move |this, tx| {
            this.set_theme_mode(mode);
            tx.set_color_scheme(scheme);
        }));
    }

    let mut density_pills = row().w_full().flex_wrap().gap(4.0);
    for preset in DensityPreset::ALL {
        let key = match preset {
            DensityPreset::UltraCompact => "preset-ultra",
            DensityPreset::Compact => "preset-compact",
            DensityPreset::Comfortable => "preset-comfort",
            DensityPreset::Spacious => "preset-spacious",
        };
        density_pills = density_pills.child(pill_button(
            key,
            preset.label(),
            cfg.density == preset,
            theme,
            move |this, _| this.apply_density_preset(preset),
        ));
    }

    let mut update_btns = row().center_y().gap(4.0);
    if update_available {
        update_btns = update_btns.child(pill_button(
            "settings-download-update",
            "Download ↗",
            true,
            theme,
            |this, tx| this.open_available_update(tx),
        ));
    }
    update_btns = update_btns.child(pill_button(
        "settings-check-updates",
        if update_is_checking { "Checking…" } else { "Check Now" },
        false,
        theme,
        |this, _| this.start_update_check(true),
    ));

    let content = col()
        .w_full()
        .gap(10.0)
        // Header
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    text("Settings")
                        .font(TextStyle::new(13.0, 600.0))
                        .color(theme.text_primary),
                )
                .child(
                    row()
                        .key("close-settings")
                        .label("Close Settings")
                        .px(6.0)
                        .py(2.0)
                        .radius(4.0)
                        .hover_fill(theme.bg_row_hover)
                        .cursor(Cursor::Pointer)
                        .on_press(|this: &mut RustyMtpApp| {
                            this.appearance_open = false;
                        })
                        .child(
                            text("✕")
                                .font(TextStyle::new(11.0, 400.0))
                                .color(theme.text_secondary)
                                .a11y_hidden(),
                        ),
                ),
        )
        // Theme
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    text("Theme")
                        .font(TextStyle::new(11.5, 400.0))
                        .color(theme.text_primary),
                )
                .child(theme_pills),
        )
        // Display & Density
        .child(
            col()
                .w_full()
                .pt(8.0)
                .border_sides([1.0, 0.0, 0.0, 0.0], theme.border)
                .gap(4.0)
                .child(
                    text("Display & Density")
                        .font(TextStyle::new(11.0, 400.0))
                        .color(theme.text_secondary),
                )
                .child(density_pills),
        )
        .child(render_stepper_row(
            "Font Size",
            &format!("{:.1} px", cfg.font_size),
            "font-dec",
            "font-inc",
            theme,
            |this, _| this.adjust_font_size(-0.5),
            |this, _| this.adjust_font_size(0.5),
        ))
        .child(render_stepper_row(
            "List Icon Size",
            &format!("{:.0} px", cfg.list_icon_size),
            "list-icon-dec",
            "list-icon-inc",
            theme,
            |this, _| this.adjust_list_icon_size(-1.0),
            |this, _| this.adjust_list_icon_size(1.0),
        ))
        .child(render_stepper_row(
            "Grid Icon Size",
            &format!("{:.0} px", cfg.grid_icon_size),
            "grid-icon-dec",
            "grid-icon-inc",
            theme,
            |this, _| this.adjust_grid_icon_size(-8.0),
            |this, _| this.adjust_grid_icon_size(8.0),
        ))
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    text("Shortcuts: Cmd +/-/0")
                        .font(TextStyle::new(10.5, 400.0))
                        .color(theme.text_muted),
                )
                .child(pill_button(
                    "reset-scale",
                    "Reset Scale",
                    false,
                    theme,
                    |this, _| this.reset_scale(),
                )),
        )
        // Columns & List Behavior
        .child(
            col()
                .w_full()
                .pt(8.0)
                .border_sides([1.0, 0.0, 0.0, 0.0], theme.border)
                .gap(6.0)
                .child(
                    text("Columns & List Behavior")
                        .font(TextStyle::new(11.0, 400.0))
                        .color(theme.text_secondary),
                )
                .child(
                    row()
                        .w_full()
                        .flex_wrap()
                        .gap(6.0)
                        .child(pill_button(
                            "col-size",
                            "Size",
                            cfg.columns.size,
                            theme,
                            |this, _| this.toggle_col_size(),
                        ))
                        .child(pill_button(
                            "col-mod",
                            "Modified",
                            cfg.columns.modified,
                            theme,
                            |this, _| this.toggle_col_modified(),
                        ))
                        .child(pill_button(
                            "col-kind",
                            "Kind",
                            cfg.columns.kind,
                            theme,
                            |this, _| this.toggle_col_kind(),
                        ))
                        .child(pill_button(
                            "opt-folders-first",
                            "Folders First",
                            cfg.folders_first,
                            theme,
                            |this, _| this.toggle_folders_first(),
                        ))
                        .child(pill_button(
                            "opt-mono",
                            "Tabular Numbers",
                            cfg.mono_numbers,
                            theme,
                            |this, _| this.toggle_mono_numbers(),
                        )),
                ),
        )
        // Developer
        .child(
            col()
                .w_full()
                .pt(8.0)
                .border_sides([1.0, 0.0, 0.0, 0.0], theme.border)
                .gap(4.0)
                .child(
                    text("Developer")
                        .font(TextStyle::new(11.0, 400.0))
                        .color(theme.text_secondary),
                )
                .child(render_checkbox_row(
                    "chk-show-mock",
                    "Show Mock Device option",
                    cfg.show_mock_device,
                    theme,
                    |this, _| this.toggle_show_mock_device(),
                )),
        )
        // Updates
        .child(
            col()
                .w_full()
                .pt(8.0)
                .border_sides([1.0, 0.0, 0.0, 0.0], theme.border)
                .gap(6.0)
                .child(
                    text("Updates")
                        .font(TextStyle::new(11.0, 400.0))
                        .color(theme.text_secondary),
                )
                .child(render_checkbox_row(
                    "chk-auto-updates",
                    "Check for updates on startup",
                    cfg.check_updates_on_startup,
                    theme,
                    |this, _| this.toggle_check_updates_on_startup(),
                ))
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .gap(8.0)
                        .child(
                            text(update_text)
                                .font(TextStyle::new(11.0, 400.0))
                                .color(update_color)
                                .truncate()
                                .grow(1.0)
                                .min_w(0.0),
                        )
                        .child(update_btns),
                ),
        );

    col()
        .key("settings-popover")
        .w(364.0)
        .max_h(max_height)
        .padding(12.0)
        .radius(8.0)
        .fill(theme.bg_popover)
        .border(1.0, theme.border_focus)
        .border_layout()
        .shadow(8.0, 20.0, rune::Color::BLACK.alpha(0.35))
        .on_background_press(|_: &mut RustyMtpApp| {})
        .child(
            col()
                .w_full()
                .shrink()
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(content),
        )
}

fn render_stepper_row(
    label: &str,
    value: &str,
    dec_key: &'static str,
    inc_key: &'static str,
    theme: &ThemeColors,
    on_dec: impl Fn(&mut RustyMtpApp, &mut Tx) + 'static,
    on_inc: impl Fn(&mut RustyMtpApp, &mut Tx) + 'static,
) -> El {
    row()
        .w_full()
        .center_y()
        .justify_between()
        .child(
            text(label.to_owned())
                .font(TextStyle::new(11.5, 400.0))
                .color(theme.text_primary),
        )
        .child(
            row()
                .center_y()
                .gap(6.0)
                .child(pill_button(dec_key, "−", false, theme, on_dec))
                .child(
                    text(value.to_owned())
                        .w(58.0)
                        .align(Align::Center)
                        .font(TextStyle::new(11.5, 400.0))
                        .color(theme.text_secondary),
                )
                .child(pill_button(inc_key, "+", false, theme, on_inc)),
        )
}
