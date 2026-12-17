use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};

use crate::config::ConflictPolicy;
use crate::fs_source::format_size;
use crate::theme::ThemeColors;
use crate::transfer::{TransferJob, TransferStatus, format_eta, format_speed};
use crate::ui::app::RustyMtpApp;

/// Render the collapsible bottom Transfer Queue drawer.
pub fn render_transfer_drawer(
    app: &RustyMtpApp,
    theme: &ThemeColors,
    cx: &mut Context<RustyMtpApp>,
) -> AnyElement {
    let active_count = app
        .transfers
        .iter()
        .filter(|j| j.status.is_active())
        .count();
    let total_count = app.transfers.len();
    let has_finished = app.transfers.iter().any(|j| j.status.is_finished());
    let has_failed = app.transfers.iter().any(|j| {
        matches!(
            j.status,
            TransferStatus::Failed { .. } | TransferStatus::Cancelled
        ) && j.retry_template.is_some()
    });
    let paused = app.queue_paused;

    div()
        .h(px(188.0))
        .w_full()
        .flex()
        .flex_col()
        .bg(theme.bg_surface)
        .border_t_1()
        .border_color(theme.border_focus)
        .child(
            // Drawer header
            div()
                .h(px(30.0))
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .px_2p5()
                .bg(theme.bg_pane_header)
                .border_b_1()
                .border_color(theme.border)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.text_primary)
                                .child(format!(
                                    "Transfer Queue ({active_count} active / {total_count} total)"
                                )),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.text_muted)
                                .child("On conflict:"),
                        )
                        .children(ConflictPolicy::ALL.into_iter().map(|policy| {
                            let active = app.config.conflict_policy == policy;
                            let id = match policy {
                                ConflictPolicy::Rename => "conflict-rename",
                                ConflictPolicy::Overwrite => "conflict-overwrite",
                                ConflictPolicy::Skip => "conflict-skip",
                                ConflictPolicy::SkipIfSameSize => "conflict-skip-same-size",
                            };
                            div()
                                .id(id)
                                .px_1p5()
                                .py(px(1.5))
                                .rounded(px(4.0))
                                .bg(if active { theme.accent } else { theme.bg_badge })
                                .text_color(if active {
                                    theme.accent_text
                                } else {
                                    theme.text_secondary
                                })
                                .text_size(px(11.0))
                                .cursor_pointer()
                                .hover(|s| {
                                    s.bg(if active {
                                        theme.accent_hover
                                    } else {
                                        theme.bg_row_hover
                                    })
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_conflict_policy(policy, cx);
                                }))
                                .child(policy.label())
                        }))
                        .child(
                            div()
                                .id("pause-resume-transfers")
                                .ml_2()
                                .px_2()
                                .py(px(1.5))
                                .rounded(px(4.0))
                                .bg(if paused {
                                    theme.warning
                                } else {
                                    theme.bg_badge
                                })
                                .text_color(if paused {
                                    theme.accent_text
                                } else {
                                    theme.text_primary
                                })
                                .text_size(px(11.0))
                                .cursor_pointer()
                                .hover(|s| s.bg(if paused { theme.warning } else { theme.bg_row_hover }))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_queue_paused(cx);
                                }))
                                .child(if paused { "▶ Resume" } else { "⏸ Pause" }),
                        )
                        .child(
                            div()
                                .id("retry-failed-transfers")
                                .px_2()
                                .py(px(1.5))
                                .rounded(px(4.0))
                                .bg(theme.bg_badge)
                                .text_color(if has_failed {
                                    theme.text_primary
                                } else {
                                    theme.text_muted
                                })
                                .text_size(px(11.0))
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.bg_row_hover))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.retry_failed_transfers(cx);
                                }))
                                .child("Retry Failed"),
                        )
                        .child(
                            div()
                                .id("clear-finished-transfers")
                                .px_2()
                                .py(px(1.5))
                                .rounded(px(4.0))
                                .bg(theme.bg_badge)
                                .text_color(if has_finished {
                                    theme.text_primary
                                } else {
                                    theme.text_muted
                                })
                                .text_size(px(11.0))
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.bg_row_hover))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.clear_finished_transfers(cx);
                                }))
                                .child("Clear Done"),
                        )
                        .child(
                            div()
                                .id("hide-transfer-drawer")
                                .px_2()
                                .py(px(1.5))
                                .rounded(px(4.0))
                                .bg(theme.bg_badge)
                                .text_color(theme.text_secondary)
                                .text_size(px(11.0))
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.bg_row_hover))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.transfer_drawer_open = false;
                                    cx.notify();
                                }))
                                .child("Hide"),
                        ),
                ),
        )
        .child(
            // Scrollable job rows
            div()
                .id("transfer-list-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_1p5()
                .flex()
                .flex_col()
                .gap_1()
                .child(if app.transfers.is_empty() {
                    div()
                        .py_6()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.0))
                        .text_color(theme.text_muted)
                        .child("No transfers yet. Drag files between panes or press F5.")
                        .into_any_element()
                } else {
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .children(
                            app.transfers
                                .iter()
                                .rev()
                                .map(|job| render_job_row(job, theme, cx)),
                        )
                        .into_any_element()
                }),
        )
        .into_any_element()
}

fn render_job_row(
    job: &TransferJob,
    theme: &ThemeColors,
    cx: &mut Context<RustyMtpApp>,
) -> AnyElement {
    let (fraction, status_text, status_color) = match &job.status {
        TransferStatus::Queued => (0.0f32, "Queued".to_owned(), theme.text_muted),
        TransferStatus::InProgress {
            bytes_transferred,
            total_bytes,
            speed_bps,
        } => {
            let total = (*total_bytes).max(job.total_bytes);
            let frac = if total > 0 {
                (*bytes_transferred as f64 / total as f64).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
            let remaining = total.saturating_sub(*bytes_transferred);
            let eta = format_eta(remaining, *speed_bps)
                .map(|e| format!(" · {e} left"))
                .unwrap_or_default();
            let text = format!(
                "{} / {} · {}{}",
                format_size(*bytes_transferred),
                format_size(total),
                format_speed(*speed_bps),
                eta
            );
            (frac, text, theme.accent)
        }
        TransferStatus::Completed { bytes } => (
            1.0,
            format!("Completed · {}", format_size(*bytes)),
            theme.success,
        ),
        TransferStatus::Skipped { reason } => (1.0, format!("Skipped ({reason})"), theme.warning),
        TransferStatus::Cancelled => (0.0, "Cancelled".to_owned(), theme.warning),
        TransferStatus::Failed { error } => (0.0, format!("Failed: {error}"), theme.danger),
    };

    let job_id = job.id;
    let is_active = job.status.is_active();
    let can_retry = matches!(
        job.status,
        TransferStatus::Failed { .. } | TransferStatus::Cancelled
    ) && job.retry_template.is_some();

    div()
        .px_2()
        .py_1()
        .rounded(px(4.0))
        .bg(theme.bg_pane_header)
        .border_1()
        .border_color(theme.border)
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .child(
                            div()
                                .px_1()
                                .flex_shrink_0()
                                .rounded(px(3.0))
                                .bg(theme.bg_badge)
                                .text_size(px(11.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(theme.text_primary)
                                .child(job.direction.arrow()),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.text_primary)
                                .truncate()
                                .child(job.name.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(11.0))
                                .text_color(theme.text_muted)
                                .truncate()
                                .child(format!("{} → {}", job.source_display, job.dest_display)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .flex_shrink_0()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(status_color)
                                .whitespace_nowrap()
                                .child(status_text),
                        )
                        .child(if is_active {
                            div()
                                .id(SharedString::from(format!("cancel-job-{job_id}")))
                                .px_1p5()
                                .py(px(1.0))
                                .rounded(px(3.0))
                                .bg(theme.bg_badge)
                                .text_size(px(10.5))
                                .text_color(theme.danger)
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.bg_row_hover))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.cancel_transfer(job_id, cx);
                                }))
                                .child("Cancel")
                                .into_any_element()
                        } else if can_retry {
                            div()
                                .id(SharedString::from(format!("retry-job-{job_id}")))
                                .px_1p5()
                                .py(px(1.0))
                                .rounded(px(3.0))
                                .bg(theme.bg_badge)
                                .text_size(px(10.5))
                                .text_color(theme.accent)
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.bg_row_hover))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.retry_transfer(job_id, cx);
                                }))
                                .child("Retry")
                                .into_any_element()
                        } else {
                            div().into_any_element()
                        }),
                ),
        )
        .child(
            div()
                .h(px(4.0))
                .w_full()
                .rounded(px(2.0))
                .bg(theme.bg_input)
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(gpui::relative(fraction))
                        .bg(status_color),
                ),
        )
        .into_any_element()
}
