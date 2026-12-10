//! The report and view-source dialogs of a message, opened from its menu. The
//! workspace owns them because they act on the open room, like the delete
//! dialog next to them.

use gpui::prelude::*;
use gpui::{AnyElement, Entity, Focusable, FontWeight, Window, div, px};

use super::Workspace;
use crate::assets::MONO_FONT;
use crate::components::{Button, InputEvent, Modal, TextInput, v_flex};
use crate::theme::{ActiveTheme as _, font_size};
use crate::views::message_actions::copy_text;
use crate::views::message_dialogs::{
    COPY_LABEL, REPORT_FAILED, REPORT_TITLE, REPORT_WARNING, REPORTED, SOURCE_TITLE, pretty_source,
    report_button_label,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(super) enum ReportStatus {
    #[default]
    Idle,
    Reporting,
    Reported,
    Failed,
}

/// A message the user is reporting; the dialog stays open to show the result.
pub(super) struct PendingReport {
    event_id: String,
    reason: Entity<TextInput>,
    status: ReportStatus,
}

/// The event JSON of a message, shown in the view-source dialog.
pub(super) struct SourceView {
    text: String,
}

impl Workspace {
    /// Opens the report dialog for a message of the open room.
    pub(super) fn ask_report(
        &mut self,
        event_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let reason = cx.new(|cx| TextInput::new(window, cx));
        cx.subscribe_in(
            &reason,
            window,
            |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::PressEnter { .. } => this.confirm_report(cx),
                InputEvent::PressEscape => this.close_report(cx),
                _ => {}
            },
        )
        .detach();
        reason.focus_handle(cx).focus(window, cx);
        self.message_ui.report = Some(PendingReport {
            event_id,
            reason,
            status: ReportStatus::Idle,
        });
        cx.notify();
    }

    fn close_report(&mut self, cx: &mut Context<Self>) {
        self.message_ui.report = None;
        cx.notify();
    }

    fn confirm_report(&mut self, cx: &mut Context<Self>) {
        let Some(room_id) = self.message_ui.room.clone() else {
            return;
        };
        let Some(pending) = self.message_ui.report.as_mut() else {
            return;
        };
        let reason = pending.reason.read(cx).value().trim().to_owned();
        // A report is sent once; the reason is optional (a blank one gets the
        // core's fallback).
        if matches!(
            pending.status,
            ReportStatus::Reporting | ReportStatus::Reported
        ) {
            return;
        }
        pending.status = ReportStatus::Reporting;
        let request =
            self.state
                .read(cx)
                .core()
                .report_message(room_id, pending.event_id.clone(), reason);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = request.await;
            if let Err(err) = &result {
                tracing::warn!("reporting the message failed: {err:#}");
            }
            this.update(cx, |this, cx| this.finish_report(result.is_ok(), cx))
                .ok();
        })
        .detach();
    }

    fn finish_report(&mut self, reported: bool, cx: &mut Context<Self>) {
        if let Some(pending) = self.message_ui.report.as_mut() {
            pending.status = if reported {
                ReportStatus::Reported
            } else {
                ReportStatus::Failed
            };
        }
        cx.notify();
    }

    /// Opens the event JSON of a message of the open room (or of its open
    /// thread), fetched from the timeline.
    pub(super) fn open_source(
        &mut self,
        event_id: String,
        thread_root: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(room_id) = self.message_ui.room.clone() else {
            return;
        };
        let request = self
            .state
            .read(cx)
            .core()
            .message_source(room_id, thread_root, event_id);
        cx.spawn(async move |this, cx| {
            let source = match request.await {
                Ok(Some(raw)) => pretty_source(&raw),
                Ok(None) => "This event is not in the timeline (yet).".to_owned(),
                Err(err) => {
                    tracing::warn!("reading the event source failed: {err:#}");
                    "The event source could not be read.".to_owned()
                }
            };
            this.update(cx, |this, cx| {
                this.message_ui.source = Some(SourceView { text: source });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn close_source(&mut self, cx: &mut Context<Self>) {
        self.message_ui.source = None;
        cx.notify();
    }

    /// The report dialog, to be the last child of the workspace.
    pub(super) fn render_report_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pending = self.message_ui.report.as_ref()?;
        let theme = cx.theme().clone();
        let status = pending.status;
        let cancel = Button::new("report-cancel", "Cancel")
            .ghost()
            .on_click(cx.listener(|this, _, _, cx| this.close_report(cx)));
        let confirm = Button::new(
            "report-confirm",
            report_button_label(status == ReportStatus::Reporting),
        )
        .danger()
        .loading(status == ReportStatus::Reporting)
        .disabled(matches!(
            status,
            ReportStatus::Reporting | ReportStatus::Reported
        ))
        .on_click(cx.listener(|this, _, _, cx| this.confirm_report(cx)));
        Some(
            Modal::new("report-message", REPORT_TITLE)
                .child(
                    v_flex()
                        .gap_2()
                        .child(
                            div()
                                .text_color(theme.muted_foreground)
                                .child(REPORT_WARNING),
                        )
                        .child(div().font_weight(FontWeight::MEDIUM).child("Reason"))
                        .child(pending.reason.clone())
                        .when(status == ReportStatus::Failed, |el| {
                            el.child(div().text_color(theme.danger).child(REPORT_FAILED))
                        })
                        .when(status == ReportStatus::Reported, |el| {
                            el.child(div().text_color(theme.success).child(REPORTED))
                        }),
                )
                .footer(cancel)
                .footer(confirm)
                .into_any_element(),
        )
    }

    /// The view-source dialog, to be the last child of the workspace.
    pub(super) fn render_source_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let source = self.message_ui.source.as_ref()?;
        let theme = cx.theme().clone();
        let text = source.text.clone();
        let copy = Button::new("source-copy", COPY_LABEL)
            .ghost()
            .on_click(cx.listener(move |_, _, _, cx| copy_text(text.clone(), cx)));
        let close = Button::new("source-close", "Close")
            .primary()
            .on_click(cx.listener(|this, _, _, cx| this.close_source(cx)));
        Some(
            Modal::new("message-source", SOURCE_TITLE)
                .width(px(640.))
                .child(
                    div()
                        .id("message-source-text")
                        .max_h(px(420.))
                        .overflow_y_scroll()
                        .p_3()
                        .rounded_md()
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.list_hover)
                        .font_family(MONO_FONT)
                        .text_size(px(font_size::BODY))
                        .child(source.text.clone()),
                )
                .footer(copy)
                .footer(close)
                .into_any_element(),
        )
    }
}
