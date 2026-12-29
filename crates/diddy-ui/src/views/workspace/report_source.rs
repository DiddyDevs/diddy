//! The report and view-source dialogs of a message, opened from its menu. The
//! workspace owns them because they act on the open room, like the delete
//! dialog next to them.

use gpui::prelude::*;
use gpui::{AnyElement, Entity, Focusable, FontWeight, Window, div, hsla, px};

use super::Workspace;
use crate::assets::MONO_FONT;
use crate::components::{Button, InputEvent, Modal, TextInput, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::native::FieldKind;
use crate::theme::{ActiveTheme as _, fs};
use crate::views::message_actions::copy_text;
use crate::views::message_dialogs::{
    COPY_LABEL, REPORT_FAILED, REPORT_TITLE, REPORT_WARNING, REPORTED, SOURCE_TITLE,
    report_button_label, source_text,
};

const SOURCE_MAX_WIDTH: f32 = 802.;
const SOURCE_MAX_HEIGHT: f32 = 684.;
/// folds `T400`, the size of the viewer's `<pre>`.
const SOURCE_TEXT_SIZE: f32 = 15.;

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

/// The event JSON of a message, shown in the view-source dialog: a read-only
/// field, so that parts of it can be selected and copied.
pub(super) struct SourceView {
    text: String,
    field: Entity<TextInput>,
}

impl Workspace {
    /// Opens the report dialog for a message of the open room.
    pub(super) fn ask_report(
        &mut self,
        event_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let reason = cx.new(|cx| TextInput::new(window, cx).kind(FieldKind::Prose));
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
        let dialog = pending.reason.entity_id();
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
            this.update(cx, |this, cx| {
                this.finish_report(dialog, result.is_ok(), cx)
            })
            .ok();
        })
        .detach();
    }

    fn finish_report(&mut self, dialog: gpui::EntityId, reported: bool, cx: &mut Context<Self>) {
        if !super::actions::same_dialog(
            self.message_ui
                .report
                .as_ref()
                .map(|pending| pending.reason.entity_id()),
            dialog,
        ) {
            return;
        }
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
    /// thread), fetched from the timeline, with its edits.
    pub(super) fn open_source(
        &mut self,
        event_id: String,
        thread_root: Option<String>,
        window: &mut Window,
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
        cx.spawn_in(window, async move |this, cx| {
            let source = match request.await {
                Ok(Some(source)) => source_text(&source),
                Ok(None) => diddy_i18n::t!("This event is not in the timeline (yet).").to_owned(),
                Err(err) => {
                    tracing::warn!("reading the event source failed: {err:#}");
                    diddy_i18n::t!("The event source could not be read.").to_owned()
                }
            };
            this.update_in(cx, |this, window, cx| {
                let field = cx.new(|cx| {
                    TextInput::new(window, cx)
                        .multiline(true)
                        .read_only(true)
                        .bare(true)
                        .text_size(SOURCE_TEXT_SIZE)
                        .default_value(source.clone())
                });
                cx.subscribe_in(&field, window, |this, _, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::PressEscape) {
                        this.close_source(cx);
                    }
                })
                .detach();
                field.focus_handle(cx).focus(window, cx);
                this.message_ui.source = Some(SourceView {
                    text: source,
                    field,
                });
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
        let cancel = Button::new("report-cancel", diddy_i18n::t!("Cancel"))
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
            Modal::new("report-message", diddy_i18n::text(REPORT_TITLE))
                .on_close(cx.listener(|this, _, _, cx| this.close_report(cx)))
                .child(
                    v_flex()
                        .gap_2()
                        .child(
                            div()
                                .text_color(theme.muted_foreground)
                                .child(diddy_i18n::text(REPORT_WARNING)),
                        )
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .child(diddy_i18n::t!("Reason")),
                        )
                        .child(pending.reason.clone())
                        .when(status == ReportStatus::Reported, |el| {
                            el.child(
                                div()
                                    .text_color(theme.success)
                                    .child(diddy_i18n::text(REPORTED)),
                            )
                        }),
                )
                .error(
                    (status == ReportStatus::Failed)
                        .then(|| diddy_i18n::text(REPORT_FAILED).into()),
                )
                .footer(cancel)
                .footer(confirm)
                .into_any_element(),
        )
    }

    pub(super) fn render_source_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let source = self.message_ui.source.as_ref()?;
        let theme = cx.theme().clone();
        let text = source.text.clone();
        let back = div()
            .id("source-close")
            .flex_none()
            .size(px(32.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .cursor_pointer()
            .hover(|el| el.bg(theme.ghost_hover))
            .active(|el| el.bg(theme.ghost_active))
            .child(icon(Icon::ArrowLeft, px(16.)))
            .on_click(cx.listener(|this, _, _, cx| this.close_source(cx)));
        let copy = div()
            .id("source-copy")
            .flex_none()
            .h(px(32.))
            .px(px(8.))
            .flex()
            .items_center()
            .rounded(px(8.))
            .bg(theme.primary)
            .text_color(theme.primary_foreground)
            .text_size(fs(12.))
            .font_weight(FontWeight::MEDIUM)
            .cursor_pointer()
            .hover(|el| el.bg(theme.primary_hover))
            .active(|el| el.bg(theme.primary_active))
            .child(diddy_i18n::text(COPY_LABEL))
            .on_click(cx.listener(move |_, _, _, cx| copy_text(text.clone(), cx)));
        let header = h_flex()
            .flex_none()
            .h(px(48.))
            .px(px(8.))
            .gap(px(8.))
            .border_b_1()
            .border_color(theme.border)
            .child(
                h_flex().flex_1().min_w_0().gap(px(8.)).child(back).child(
                    div()
                        .truncate()
                        .text_size(fs(14.))
                        .child(diddy_i18n::text(SOURCE_TITLE)),
                ),
            )
            .child(copy);
        let body = div()
            .id("message-source-text")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(24.))
            // Last child of the dialog: its fill must follow the dialog's corners.
            .rounded_b(px(8.))
            .bg(theme.background)
            .text_color(theme.foreground)
            .font_family(MONO_FONT)
            .child(source.field.clone());
        Some(
            div()
                .id("message-source")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p(px(16.))
                .occlude()
                .child(crate::views::phone::dim(hsla(
                    0.,
                    0.,
                    0.,
                    if theme.dark { 0.6 } else { 0.4 },
                )))
                .child(
                    v_flex()
                        .w_full()
                        .max_w(px(SOURCE_MAX_WIDTH))
                        .h(px(SOURCE_MAX_HEIGHT))
                        .max_h_full()
                        .overflow_hidden()
                        .rounded(px(8.))
                        .bg(theme.popover)
                        .text_color(theme.foreground)
                        .shadow_lg()
                        .child(header)
                        .child(body),
                )
                .into_any_element(),
        )
    }
}
