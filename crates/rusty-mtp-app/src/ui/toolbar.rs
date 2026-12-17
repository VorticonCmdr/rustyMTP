use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, px,
};

use crate::config::{AppConfig, DensityPreset, PaneLayout, ThemeMode, ViewMode};
use crate::theme::ThemeColors;
use crate::ui::app::RustyMtpApp;

fn pill_button(
    id: &'static str,
    label: &str,
    active: bool,
    theme: &ThemeColors,
) -> gpui::Stateful<gpui::Div> {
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

    div()
        .id(id)
        .px_2()
        .py(px(3.0))
        .rounded(px(4.0))
        .bg(bg)
        .text_color(fg)
        .text_size(px(11.5))
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .child(label.to_owned())
}

/// Render the compact top toolbar (~36px).
pub fn render_toolbar(
    app: &RustyMtpApp,
    theme: &ThemeColors,
    cx: &mut Context<RustyMtpApp>,
) -> AnyElement {
    let cfg = &app.config;
    let scale_label = format!(
        "{} · {:.1}px / {:.0}px",
        cfg.density.label(),
        cfg.font_size,
        match cfg.view_mode {
            ViewMode::List => cfg.list_icon_size,
            ViewMode::Grid => cfg.grid_icon_size,
        }
    );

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

    div()
        .h(px(36.0))
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .px_2p5()
        .bg(theme.bg_toolbar)
        .border_b_1()
        .border_color(theme.border)
        .child(
            // Left group: app title + pane layout + swap
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.text_primary)
                        .mr_1()
                        .child("rustyMTP"),
                )
                .child(
                    pill_button("toggle-sidebar", "Places", cfg.show_sidebar, theme).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.toggle_sidebar(cx);
                        }),
                    ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(
                            pill_button(
                                "layout-dual",
                                "Dual",
                                cfg.pane_layout == PaneLayout::Dual,
                                theme,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_pane_layout(PaneLayout::Dual, cx);
                            })),
                        )
                        .child(
                            pill_button(
                                "layout-local",
                                "Mac",
                                cfg.pane_layout == PaneLayout::LocalOnly,
                                theme,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_pane_layout(PaneLayout::LocalOnly, cx);
                            })),
                        )
                        .child(
                            pill_button(
                                "layout-device",
                                "Device",
                                cfg.pane_layout == PaneLayout::DeviceOnly,
                                theme,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_pane_layout(PaneLayout::DeviceOnly, cx);
                            })),
                        ),
                )
                .child(
                    pill_button("swap-panes", "⇄ Swap", cfg.swapped, theme).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.toggle_swap_panes(cx);
                        }),
                    ),
                ),
        )
        .child(
            // Right group: view mode, hidden, refresh, transfers, appearance popover, theme
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .child(
                    pill_button(
                        "view-list",
                        "List",
                        cfg.view_mode == ViewMode::List,
                        theme,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_view_mode(ViewMode::List, cx);
                    })),
                )
                .child(
                    pill_button(
                        "view-grid",
                        "Grid",
                        cfg.view_mode == ViewMode::Grid,
                        theme,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_view_mode(ViewMode::Grid, cx);
                    })),
                )
                .child(
                    pill_button("toggle-hidden", ".* Hidden", cfg.show_hidden, theme).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.toggle_show_hidden(cx);
                        }),
                    ),
                )
                .child(
                    pill_button("refresh-all", "↻ Refresh", false, theme).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.refresh_both_panes(cx);
                        },
                    )),
                )
                .child(
                    pill_button(
                        "toggle-transfers",
                        &transfers_label,
                        app.transfer_drawer_open || active_transfers > 0,
                        theme,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.transfer_drawer_open = !this.transfer_drawer_open;
                        cx.notify();
                    })),
                )
                .child(
                    pill_button(
                        "appearance-popover-btn",
                        &scale_label,
                        app.appearance_open,
                        theme,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.column_menu_pos = None;
                        this.context_menu = None;
                        this.appearance_open = !this.appearance_open;
                        cx.notify();
                    })),
                )
                .child(
                    pill_button(
                        "toggle-theme",
                        match cfg.theme {
                            ThemeMode::System => "◐ Auto",
                            ThemeMode::Dark => "☀ Light",
                            ThemeMode::Light => "☾ Dark",
                        },
                        false,
                        theme,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_theme(cx);
                    })),
                ),
        )
        .into_any_element()
}

/// Render the floating Appearance & Density customization popover.
pub fn render_appearance_popover(
    cfg: &AppConfig,
    theme: &ThemeColors,
    cx: &mut Context<RustyMtpApp>,
) -> AnyElement {
    div()
        .id("appearance-popover")
        .w(px(336.0))
        .p_3()
        .rounded(px(8.0))
        .bg(theme.bg_popover)
        .border_1()
        .border_color(theme.border_focus)
        .shadow_lg()
        .flex()
        .flex_col()
        .gap_2p5()
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.text_primary)
                        .child("Display & Density"),
                )
                .child(
                    div()
                        .id("close-appearance")
                        .px_1p5()
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .text_size(px(11.0))
                        .text_color(theme.text_secondary)
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.bg_row_hover))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.appearance_open = false;
                            cx.notify();
                        }))
                        .child("✕"),
                ),
        )
        // Presets
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.text_secondary)
                        .child("Density Preset"),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_1()
                        .children(DensityPreset::ALL.into_iter().map(|preset| {
                            let id = match preset {
                                DensityPreset::UltraCompact => "preset-ultra",
                                DensityPreset::Compact => "preset-compact",
                                DensityPreset::Comfortable => "preset-comfort",
                                DensityPreset::Spacious => "preset-spacious",
                            };
                            pill_button(id, preset.label(), cfg.density == preset, theme).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.apply_density_preset(preset, cx);
                                }),
                            )
                        })),
                ),
        )
        // Font & Icon size steppers
        .child(render_stepper_row(
            "Font Size",
            &format!("{:.1} px", cfg.font_size),
            "font-dec",
            "font-inc",
            theme,
            cx,
            |this, cx| this.adjust_font_size(-0.5, cx),
            |this, cx| this.adjust_font_size(0.5, cx),
        ))
        .child(render_stepper_row(
            "List Icon Size",
            &format!("{:.0} px", cfg.list_icon_size),
            "list-icon-dec",
            "list-icon-inc",
            theme,
            cx,
            |this, cx| this.adjust_list_icon_size(-1.0, cx),
            |this, cx| this.adjust_list_icon_size(1.0, cx),
        ))
        .child(render_stepper_row(
            "Grid Icon Size",
            &format!("{:.0} px", cfg.grid_icon_size),
            "grid-icon-dec",
            "grid-icon-inc",
            theme,
            cx,
            |this, cx| this.adjust_grid_icon_size(-8.0, cx),
            |this, cx| this.adjust_grid_icon_size(8.0, cx),
        ))
        // Columns
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.text_secondary)
                        .child("Visible Columns"),
                )
                .child(
                    div()
                        .flex()
                        .gap_1p5()
                        .child(
                            pill_button("col-size", "Size", cfg.columns.size, theme).on_click(
                                cx.listener(|this, _, _, cx| this.toggle_col_size(cx)),
                            ),
                        )
                        .child(
                            pill_button("col-mod", "Modified", cfg.columns.modified, theme)
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.toggle_col_modified(cx)),
                                ),
                        )
                        .child(
                            pill_button("col-kind", "Kind", cfg.columns.kind, theme).on_click(
                                cx.listener(|this, _, _, cx| this.toggle_col_kind(cx)),
                            ),
                        ),
                ),
        )
        // Sorting & formatting toggles
        .child(
            div()
                .flex()
                .gap_1p5()
                .child(
                    pill_button("opt-folders-first", "Folders First", cfg.folders_first, theme)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_folders_first(cx))),
                )
                .child(
                    pill_button("opt-mono", "Tabular Numbers", cfg.mono_numbers, theme)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_mono_numbers(cx))),
                ),
        )
        .child(
            div()
                .pt_1()
                .border_t_1()
                .border_color(theme.border)
                .flex()
                .justify_between()
                .items_center()
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(theme.text_muted)
                        .child("Shortcuts: Cmd +/-/0"),
                )
                .child(
                    pill_button("reset-scale", "Reset Scale", false, theme).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.reset_scale(cx);
                        },
                    )),
                ),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_stepper_row<DecFn, IncFn>(
    label: &str,
    value: &str,
    dec_id: &'static str,
    inc_id: &'static str,
    theme: &ThemeColors,
    cx: &mut Context<RustyMtpApp>,
    on_dec: DecFn,
    on_inc: IncFn,
) -> gpui::Div
where
    DecFn: Fn(&mut RustyMtpApp, &mut Context<RustyMtpApp>) + 'static,
    IncFn: Fn(&mut RustyMtpApp, &mut Context<RustyMtpApp>) + 'static,
{
    div()
        .flex()
        .items_center()
        .justify_between()
        .child(
            div()
                .text_size(px(11.5))
                .text_color(theme.text_primary)
                .child(label.to_owned()),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .child(
                    pill_button(dec_id, "−", false, theme).on_click(cx.listener(
                        move |this, _, _, cx| {
                            on_dec(this, cx);
                        },
                    )),
                )
                .child(
                    div()
                        .w(px(58.0))
                        .text_center()
                        .text_size(px(11.5))
                        .text_color(theme.text_secondary)
                        .child(value.to_owned()),
                )
                .child(
                    pill_button(inc_id, "+", false, theme).on_click(cx.listener(
                        move |this, _, _, cx| {
                            on_inc(this, cx);
                        },
                    )),
                ),
        )
}
