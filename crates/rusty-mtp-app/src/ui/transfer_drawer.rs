use rune::{Cursor, El, ScrollSpec, TextStyle, col, el, row, text};

use crate::config::ConflictPolicy;
use crate::fs_source::format_size;
use crate::theme::ThemeColors;
use crate::transfer::{TransferJob, TransferStatus, format_eta, format_speed};
use crate::ui::app::RustyMtpApp;

/// Render the collapsible bottom Transfer Queue drawer.
pub fn render_transfer_drawer(app: &RustyMtpApp, theme: &ThemeColors) -> El {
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

    let mut conflict_pills = row().center_y().gap(6.0).child(
        text("On conflict:")
            .font(TextStyle::new(11.0, 400.0))
            .color(theme.text_muted)
            .nowrap(),
    );
    for policy in ConflictPolicy::ALL {
        let active = app.config.conflict_policy == policy;
        let key = match policy {
            ConflictPolicy::Rename => "conflict-rename",
            ConflictPolicy::Overwrite => "conflict-overwrite",
            ConflictPolicy::Skip => "conflict-skip",
            ConflictPolicy::SkipIfSameSize => "conflict-skip-same-size",
        };
        conflict_pills = conflict_pills.child(
            row()
                .key(key)
                .label(policy.label())
                .focusable(true)
                .px(6.0)
                .py(1.5)
                .radius(4.0)
                .fill(if active { theme.accent } else { theme.bg_badge })
                .hover_fill(if active {
                    theme.accent_hover
                } else {
                    theme.bg_row_hover
                })
                .cursor(Cursor::Pointer)
                .on_press(move |this: &mut RustyMtpApp| {
                    this.set_conflict_policy(policy);
                })
                .child(
                    text(policy.label())
                        .font(TextStyle::new(11.0, 400.0))
                        .color(if active {
                            theme.accent_text
                        } else {
                            theme.text_secondary
                        })
                        .nowrap()
                        .a11y_hidden(),
                ),
        );
    }

    let header_controls = conflict_pills
        .child(
            row()
                .key("pause-resume-transfers")
                .label(if paused { "Resume" } else { "Pause" })
                .focusable(true)
                .ml(8.0)
                .px(8.0)
                .py(1.5)
                .radius(4.0)
                .fill(if paused {
                    theme.warning
                } else {
                    theme.bg_badge
                })
                .hover_fill(if paused {
                    theme.warning
                } else {
                    theme.bg_row_hover
                })
                .cursor(Cursor::Pointer)
                .on_press(|this: &mut RustyMtpApp| this.toggle_queue_paused())
                .child(
                    text(if paused { "▶ Resume" } else { "⏸ Pause" })
                        .font(TextStyle::new(11.0, 400.0))
                        .color(if paused {
                            theme.accent_text
                        } else {
                            theme.text_primary
                        })
                        .nowrap()
                        .a11y_hidden(),
                ),
        )
        .child({
            let mut btn = row()
                .key("retry-failed-transfers")
                .label("Retry Failed")
                .focusable(has_failed)
                .px(8.0)
                .py(1.5)
                .radius(4.0)
                .fill(theme.bg_badge)
                .child(
                    text("Retry Failed")
                        .font(TextStyle::new(11.0, 400.0))
                        .color(if has_failed {
                            theme.text_primary
                        } else {
                            theme.text_muted
                        })
                        .nowrap()
                        .a11y_hidden(),
                );
            if has_failed {
                btn = btn
                    .hover_fill(theme.bg_row_hover)
                    .cursor(Cursor::Pointer)
                    .on_press(|this: &mut RustyMtpApp| this.retry_failed_transfers());
            }
            btn
        })
        .child({
            let mut btn = row()
                .key("clear-finished-transfers")
                .label("Clear Done")
                .focusable(has_finished)
                .px(8.0)
                .py(1.5)
                .radius(4.0)
                .fill(theme.bg_badge)
                .child(
                    text("Clear Done")
                        .font(TextStyle::new(11.0, 400.0))
                        .color(if has_finished {
                            theme.text_primary
                        } else {
                            theme.text_muted
                        })
                        .nowrap()
                        .a11y_hidden(),
                );
            if has_finished {
                btn = btn
                    .hover_fill(theme.bg_row_hover)
                    .cursor(Cursor::Pointer)
                    .on_press(|this: &mut RustyMtpApp| this.clear_finished_transfers());
            }
            btn
        })
        .child(
            row()
                .key("hide-transfer-drawer")
                .label("Hide")
                .focusable(true)
                .px(8.0)
                .py(1.5)
                .radius(4.0)
                .fill(theme.bg_badge)
                .hover_fill(theme.bg_row_hover)
                .cursor(Cursor::Pointer)
                .on_press(|this: &mut RustyMtpApp| {
                    this.transfer_drawer_open = false;
                })
                .child(
                    text("Hide")
                        .font(TextStyle::new(11.0, 400.0))
                        .color(theme.text_secondary)
                        .nowrap()
                        .a11y_hidden(),
                ),
        );

    let header = row()
        .h(30.0)
        .w_full()
        .center_y()
        .justify_between()
        .px(10.0)
        .fill(theme.bg_pane_header)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.border)
        .child(
            text(format!(
                "Transfer Queue ({active_count} active / {total_count} total)"
            ))
            .font(TextStyle::new(11.5, 600.0))
            .color(theme.text_primary)
            .nowrap(),
        )
        .child(header_controls);

    let body = if app.transfers.is_empty() {
        row()
            .w_full()
            .py(24.0)
            .center()
            .child(
                text("No transfers yet. Drag files between panes or press F5.")
                    .font(TextStyle::new(12.0, 400.0))
                    .color(theme.text_muted),
            )
    } else {
        let mut rows = col().w_full().gap(4.0);
        for job in app.transfers.iter().rev() {
            rows = rows.child(render_job_row(job, theme));
        }
        rows
    };

    col()
        .key("transfer-drawer")
        .h(188.0)
        .w_full()
        .fill(theme.bg_surface)
        .border_sides([1.0, 0.0, 0.0, 0.0], theme.border_focus)
        .child(header)
        .child(
            col()
                .key("transfer-list-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .padding(6.0)
                .child(body),
        )
}

fn render_job_row(job: &TransferJob, theme: &ThemeColors) -> El {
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
            let line = format!(
                "{} / {} · {}{}",
                format_size(*bytes_transferred),
                format_size(total),
                format_speed(*speed_bps),
                eta
            );
            (frac, line, theme.accent)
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

    let mut right_row = row().center_y().gap(8.0).child(
        text(status_text)
            .font(TextStyle::new(11.0, 400.0))
            .color(status_color)
            .nowrap(),
    );
    if is_active {
        right_row = right_row.child(
            row()
                .key(format!("cancel-job-{job_id}"))
                .label("Cancel")
                .px(6.0)
                .py(1.0)
                .radius(3.0)
                .fill(theme.bg_badge)
                .hover_fill(theme.bg_row_hover)
                .cursor(Cursor::Pointer)
                .on_press(move |this: &mut RustyMtpApp| this.cancel_transfer(job_id))
                .child(
                    text("Cancel")
                        .font(TextStyle::new(10.5, 400.0))
                        .color(theme.danger)
                        .a11y_hidden(),
                ),
        );
    } else if can_retry {
        right_row = right_row.child(
            row()
                .key(format!("retry-job-{job_id}"))
                .label("Retry")
                .px(6.0)
                .py(1.0)
                .radius(3.0)
                .fill(theme.bg_badge)
                .hover_fill(theme.bg_row_hover)
                .cursor(Cursor::Pointer)
                .on_press(move |this: &mut RustyMtpApp| this.retry_transfer(job_id))
                .child(
                    text("Retry")
                        .font(TextStyle::new(10.5, 400.0))
                        .color(theme.accent)
                        .a11y_hidden(),
                ),
        );
    }

    let left_row = row()
        .center_y()
        .gap(6.0)
        .grow(1.0)
        .min_w(0.0)
        .clip_x()
        .child(
            row()
                .px(4.0)
                .radius(3.0)
                .fill(theme.bg_badge)
                .child(
                    text(job.direction.arrow())
                        .font(TextStyle::new(11.0, 700.0))
                        .color(theme.text_primary),
                ),
        )
        .child(
            text(job.name.clone())
                .font(TextStyle::new(11.5, 500.0))
                .color(theme.text_primary)
                .truncate()
                .shrink(),
        )
        .child(
            text(format!("{} → {}", job.source_display, job.dest_display))
                .font(TextStyle::new(11.0, 400.0))
                .color(theme.text_muted)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        );

    col()
        .key(format!("xfer-job-{job_id}"))
        .w_full()
        .px(8.0)
        .py(4.0)
        .radius(4.0)
        .fill(theme.bg_pane_header)
        .border(1.0, theme.border)
        .gap(4.0)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .gap(8.0)
                .child(left_row)
                .child(right_row),
        )
        .child(
            row()
                .h(4.0)
                .w_full()
                .radius(2.0)
                .fill(theme.bg_input)
                .clip_x()
                .child(el().h_full().w_frac(fraction).fill(status_color)),
        )
}
