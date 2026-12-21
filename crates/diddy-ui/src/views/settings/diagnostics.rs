//! Settings → About → Diagnostics → "Save diagnostic report…" (#686): a copy
//! of the log files without what identifies people, rooms and servers, shown
//! before it is saved.

use diddy_core::log_redact::{Report, build_report};
use gpui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, SharedString, Window, div, px};

use super::SettingsView;
use super::kit::fs;
use crate::components::{Button, Modal, Toggle, h_flex, v_flex};
use crate::theme::ActiveTheme as _;
use diddy_i18n::{t, t_mark};

/// What the Diagnostics section says about the log files.
pub const HELP: &str = t_mark!(
    "Logs stay on this device. Diddy keeps the current log (app.log) and the one before it (app.log.old); each file is replaced when it reaches 2 MB, so only the most recent events are kept. They hold technical events and errors, no message texts, but also server names, room and user IDs and web addresses. Anyone who can open a file you attach to a public issue can read it. \"Save diagnostic report…\" writes a copy in which these details are replaced by placeholders, and shows it first. Verbose logging (DIDDY_LOG, see the README) writes more detail: look at the report before you share it."
);

/// What the dialog says when the details are kept in the report.
pub const WARNING: &str = t_mark!(
    "Without this the report keeps server names, room and user IDs, web addresses and other details of your account. Do not attach it to a public issue."
);

/// How many lines of the report the dialog shows.
const PREVIEW_LINES: usize = 200;

/// The file name offered by the save dialog.
pub fn file_name(redacted: bool) -> &'static str {
    if redacted {
        "diddy-diagnostic-report.txt"
    } else {
        "diddy-diagnostic-report-unredacted.txt"
    }
}

/// The first `max` lines of `text`, and how many lines are left out.
pub fn preview(text: &str, max: usize) -> (Vec<&str>, usize) {
    let total = text.lines().count();
    (text.lines().take(max).collect(), total.saturating_sub(max))
}

/// "1 line", "2,345 lines".
pub fn lines_label(lines: usize) -> String {
    let digits = lines.to_string();
    let mut grouped = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    if lines == 1 {
        t!("{{count}} line", count = 1)
    } else {
        t!("{{count}} lines", count = grouped)
    }
}

/// The dialog while it is open.
pub struct ReportDialog {
    /// Both versions, once the logs are read.
    reports: Option<Reports>,
    /// Replace the identifying details; on by default.
    redact: bool,
    saving: bool,
    error: Option<SharedString>,
}

struct Reports {
    redacted: Report,
    plain: Report,
}

impl ReportDialog {
    fn new() -> Self {
        Self {
            reports: None,
            redact: true,
            saving: false,
            error: None,
        }
    }

    fn shown(&self) -> Option<&Report> {
        let reports = self.reports.as_ref()?;
        Some(if self.redact {
            &reports.redacted
        } else {
            &reports.plain
        })
    }
}

impl SettingsView {
    /// Reads the logs and opens the dialog.
    pub(super) fn open_report(&mut self, cx: &mut Context<Self>) {
        if self.about.report.is_some() {
            return;
        }
        self.about.report = Some(ReportDialog::new());
        self.about.notice = None;
        cx.notify();
        let read = cx.background_spawn(async move {
            let files = diddy_core::log_file::read_recent().map_err(|err| format!("{err}"))?;
            Ok::<_, String>(Reports {
                redacted: build_report(&files, true),
                plain: build_report(&files, false),
            })
        });
        cx.spawn(async move |this, cx| {
            let result = read.await;
            this.update(cx, |this, cx| {
                let Some(dialog) = this.about.report.as_mut() else {
                    return;
                };
                match result {
                    Ok(reports) => dialog.reports = Some(reports),
                    Err(err) => {
                        this.about.report = None;
                        this.about.error = Some(
                            t!("The log files could not be read: {{error}}", error = err).into(),
                        );
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn close_report(&mut self, cx: &mut Context<Self>) {
        if self.about.report.take().is_some() {
            cx.notify();
        }
    }

    /// Asks where to save the report shown, then writes it.
    fn save_report(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.about.report.as_mut() else {
            return;
        };
        let Some(report) = dialog.shown() else {
            return;
        };
        if dialog.saving {
            return;
        }
        let text = report.text.clone();
        let name = file_name(dialog.redact);
        dialog.saving = true;
        dialog.error = None;
        let directory = diddy_core::default_download_dir();
        let prompt = cx.prompt_for_new_path(&directory, Some(name));
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let path = match prompt.await {
                Ok(Ok(Some(path))) => Ok(Some(path)),
                Ok(Err(err)) => Err(t!(
                    "Could not open the file dialog: {{error}}",
                    error = format!("{err:#}")
                )),
                // Cancelled: the dialog stays, to change the choice.
                _ => Ok(None),
            };
            let result = match path {
                Ok(Some(path)) => {
                    let shown = path.clone();
                    cx.background_spawn(async move {
                        diddy_core::private_file::write(&path, text)
                            .map(|()| Some(shown))
                            .map_err(|err| {
                                t!("The file could not be saved: {{error}}", error = err)
                            })
                    })
                    .await
                }
                Ok(None) => Ok(None),
                Err(err) => Err(err),
            };
            this.update(cx, |this, cx| {
                match result {
                    Ok(Some(path)) => {
                        this.about.report = None;
                        this.about.notice =
                            Some(t!("Saved to {{path}}.", path = path.display()).into());
                    }
                    Ok(None) => {
                        if let Some(dialog) = this.about.report.as_mut() {
                            dialog.saving = false;
                        }
                    }
                    Err(err) => {
                        if let Some(dialog) = this.about.report.as_mut() {
                            dialog.saving = false;
                            dialog.error = Some(err.into());
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The dialog, if it is open.
    pub(super) fn report_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.about.report.as_ref()?;
        let theme = cx.theme().clone();
        let view = cx.weak_entity();

        let summary: SharedString = match dialog.shown() {
            Some(report) => format!(
                "{} · {}",
                lines_label(report.lines),
                if dialog.redact {
                    t!("identifying details replaced")
                } else {
                    t!("NOT redacted")
                }
            )
            .into(),
            None => t!("Reading the log files…").into(),
        };
        let preview_box = dialog.shown().map(|report| {
            let (lines, hidden) = preview(&report.text, PREVIEW_LINES);
            v_flex()
                .id("report-preview")
                .h(px(260.))
                .w_full()
                .overflow_y_scroll()
                .p(px(8.))
                .rounded(px(8.))
                .border_1()
                .border_color(theme.card_line)
                .bg(theme.background)
                .font_family(crate::assets::MONO_FONT)
                .text_size(fs(11.))
                .line_height(fs(15.))
                .children(lines.into_iter().map(|line| {
                    div()
                        .w_full()
                        .truncate()
                        .child(SharedString::from(if line.is_empty() {
                            " ".to_owned()
                        } else {
                            line.to_owned()
                        }))
                }))
                .when(hidden > 0, |el| {
                    el.child(
                        div()
                            .pt(px(6.))
                            .text_color(theme.muted_foreground)
                            .child(t!(
                                "… and {{count}} more. The saved file has all of them.",
                                count = lines_label(hidden)
                            )),
                    )
                })
        });

        let redact = h_flex()
            .gap(px(12.))
            .items_center()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child(t!("Replace identifying details")),
                    )
                    .child(
                        div()
                            .text_size(fs(12.))
                            .text_color(theme.muted_foreground)
                            .child(
                                t!("User and room IDs, server names, web addresses, e-mail addresses, IP addresses and tokens become placeholders such as @user1, !room1 and server1."),
                            ),
                    ),
            )
            .child({
                let view = view.clone();
                Toggle::new("report-redact", dialog.redact).on_change(move |on, _, cx| {
                    view.update(cx, |this, cx| {
                        if let Some(dialog) = this.about.report.as_mut() {
                            dialog.redact = on;
                            dialog.error = None;
                        }
                        cx.notify();
                    })
                    .ok();
                })
            });

        let save = {
            let view = view.clone();
            Button::new("report-save", t!("Save…"))
                .primary()
                .disabled(dialog.reports.is_none())
                .loading(dialog.saving)
                .on_click(move |_, window, cx| {
                    view.update(cx, |this, cx| this.save_report(window, cx))
                        .ok();
                })
        };
        let cancel = {
            let view = view.clone();
            Button::new("report-cancel", t!("Cancel"))
                .secondary()
                .on_click(move |_, _, cx| {
                    view.update(cx, |this, cx| this.close_report(cx)).ok();
                })
        };

        Some(
            Modal::new("diagnostic-report", t!("Save diagnostic report"))
                .width(px(560.))
                .on_escape({
                    let view = view.clone();
                    move |_, _, cx| {
                        view.update(cx, |this, cx| this.close_report(cx)).ok();
                    }
                })
                .child(
                    div()
                        .text_size(fs(12.))
                        .text_color(theme.muted_foreground)
                        .child(
                            t!("This is exactly what will be saved: the current and the previous log file. Nothing is sent anywhere."),
                        ),
                )
                .child(redact)
                .when(!dialog.redact, |el| {
                    el.child(
                        div()
                            .text_size(fs(12.))
                            .text_color(theme.danger)
                            .font_weight(FontWeight::MEDIUM)
                            .child(diddy_i18n::text(WARNING)),
                    )
                })
                .child(
                    div()
                        .text_size(fs(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(summary),
                )
                .children(preview_box)
                .children(dialog.error.clone().map(|error| {
                    div()
                        .text_size(fs(12.))
                        .text_color(theme.danger)
                        .child(error)
                }))
                .footer(cancel)
                .footer(save)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_preview_cuts_after_the_limit_and_counts_the_rest() {
        let text = "a\nb\nc\nd\n";
        assert_eq!(preview(text, 10), (vec!["a", "b", "c", "d"], 0));
        assert_eq!(preview(text, 3), (vec!["a", "b", "c"], 1));
        assert_eq!(preview("", 3), (Vec::<&str>::new(), 0));
    }

    #[test]
    fn line_counts_read_naturally() {
        assert_eq!(lines_label(0), "0 lines");
        assert_eq!(lines_label(1), "1 line");
        assert_eq!(lines_label(999), "999 lines");
        assert_eq!(lines_label(1_000), "1,000 lines");
        assert_eq!(lines_label(1_234_567), "1,234,567 lines");
    }

    #[test]
    fn an_unredacted_file_says_so_in_its_name() {
        assert_eq!(file_name(true), "diddy-diagnostic-report.txt");
        assert!(file_name(false).contains("unredacted"));
    }

    #[test]
    fn the_help_text_covers_retention_rotation_and_public_issues() {
        for needle in [
            "stay on this device",
            "2 MB",
            "app.log.old",
            "public issue",
            "no message texts",
        ] {
            assert!(HELP.contains(needle), "{needle}");
        }
        assert!(WARNING.contains("public issue"));
    }
}
