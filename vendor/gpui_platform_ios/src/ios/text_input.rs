use super::rules;
use super::window::{self, IosWindowState, WindowReference};
use gpui::{
    Autocapitalize, PlatformInputHandler, TextInputAction, TextInputConfiguration,
    TextInputStateChange, px,
};
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSArray, NSAttributedStringKey, NSComparisonResult, NSCopying, NSDictionary,
    NSObjectNSDelayedPerforming, NSObjectProtocol, NSRange, NSString,
};
use objc2_ui_kit::*;
use std::{
    cell::{Cell, OnceCell, RefCell},
    ops::Range,
    rc::Rc,
};

/// Diddy patch: what is typed into the focused field. GPUI's `TextInputConfiguration` says
/// nothing of it, so the app does, each time it draws the field.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextFieldKind {
    /// Whatever `TextInputConfiguration` asks for.
    #[default]
    Text,
    Search,
    Username,
    Password,
    NewPassword,
    Email,
    Url,
    OneTimeCode,
    /// Letter by letter as typed: no quotes or dashes made pretty either.
    Exact,
}

/// Diddy patch: `field` has the keyboard while the focused field of the app has it, instead of the
/// view here, or that view again. For fields iOS only knows as its own.
pub fn set_keyboard_field(field: Option<Retained<UITextField>>) {
    with_input(|view| {
        if view.ivars().stand_in.borrow().as_deref().map(std::ptr::from_ref)
            != field.as_deref().map(std::ptr::from_ref)
        {
            let left = view.ivars().stand_in.replace(field.clone());
            view.ivars().stood_in.replace(left);
            view.refresh_keyboard();
        }
    });
}

/// Diddy patch: iOS gave the keyboard to `field` by itself, as a password manager does that fills
/// one after the other.
pub fn keyboard_field_began(field: &Retained<UITextField>) {
    with_input(|view| {
        view.ivars().stand_in.replace(Some(field.clone()));
        view.ivars().keyboard_desired.set(true);
    });
}

/// Diddy patch: `field` lost the keyboard. Unless the app wanted that, it stays away.
pub fn keyboard_field_ended(field: &UITextField) {
    with_input(|view| {
        let current = view.ivars().stand_in.borrow().as_deref().map(std::ptr::from_ref);
        if current == Some(std::ptr::from_ref(field)) && !view.ivars().reconciling_responder.get() {
            view.ivars().keyboard_desired.set(false);
        }
    });
}

fn with_input(call: impl Fn(&TextInputView)) {
    if let Some(platform) = super::application::current_platform() {
        platform
            .application
            .with_windows(|window| call(window.text_input_view()));
    }
}

/// Diddy patch: the focused field takes `kind`, and shows bullets if it is `secret`.
pub fn set_text_field(kind: TextFieldKind, secret: bool) {
    with_input(|view| view.set_field(kind, secret));
}

/// Diddy patch: opens the system's menu for the text of the focused field, `field` in the
/// window, over the place `at`.
pub fn show_edit_menu(at: gpui::Point<gpui::Pixels>, field: gpui::Bounds<gpui::Pixels>) {
    with_input(|view| view.show_edit_menu(at, field));
}

struct TextPositionIvars {
    offset: usize,
    session: Rc<()>,
}

define_class!(
    #[unsafe(super = UITextPosition)]
    #[thread_kind = MainThreadOnly]
    #[name = "GPUITextPosition"]
    #[ivars = TextPositionIvars]
    struct TextPosition;
    unsafe impl NSObjectProtocol for TextPosition {}
);

impl TextPosition {
    fn new(
        offset: usize,
        session: Rc<()>,
        main_thread: MainThreadMarker,
    ) -> Retained<UITextPosition> {
        let this = Self::alloc(main_thread).set_ivars(TextPositionIvars { offset, session });
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        this.into_super()
    }
}

struct TextRangeIvars {
    range: Range<usize>,
    session: Rc<()>,
}

define_class!(
    #[unsafe(super = UITextRange)]
    #[thread_kind = MainThreadOnly]
    #[name = "GPUITextRange"]
    #[ivars = TextRangeIvars]
    struct TextRange;
    unsafe impl NSObjectProtocol for TextRange {}
    impl TextRange {
        #[unsafe(method_id(start))]
        fn start(&self) -> Retained<UITextPosition> {
            TextPosition::new(self.ivars().range.start, self.ivars().session.clone(), self.mtm())
        }
        #[unsafe(method_id(end))]
        fn end(&self) -> Retained<UITextPosition> {
            TextPosition::new(self.ivars().range.end, self.ivars().session.clone(), self.mtm())
        }
        #[unsafe(method(isEmpty))]
        fn is_empty(&self) -> bool { self.ivars().range.is_empty() }
    }
);

impl TextRange {
    fn new(
        range: Range<usize>,
        session: Rc<()>,
        main_thread: MainThreadMarker,
    ) -> Retained<UITextRange> {
        let this = Self::alloc(main_thread).set_ivars(TextRangeIvars { range, session });
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        this.into_super()
    }
}

struct SelectionRectIvars {
    rect: CGRect,
    contains_start: bool,
    contains_end: bool,
}

define_class!(
    #[unsafe(super = UITextSelectionRect)]
    #[thread_kind = MainThreadOnly]
    #[name = "GPUITextSelectionRect"]
    #[ivars = SelectionRectIvars]
    struct SelectionRect;
    unsafe impl NSObjectProtocol for SelectionRect {}
    impl SelectionRect {
        #[unsafe(method(rect))]
        fn rect(&self) -> CGRect { self.ivars().rect }
        #[unsafe(method(containsStart))]
        fn contains_start(&self) -> bool { self.ivars().contains_start }
        #[unsafe(method(containsEnd))]
        fn contains_end(&self) -> bool { self.ivars().contains_end }
        #[unsafe(method(isVertical))]
        fn is_vertical(&self) -> bool { false }
        #[unsafe(method(writingDirection))]
        fn writing_direction(&self) -> NSWritingDirection { NSWritingDirection::Natural }
    }
);

pub(super) struct TextInputIvars {
    window: WindowReference,
    input_field: Cell<Option<gpui::FocusId>>,
    session: RefCell<Rc<()>>,
    configuration: RefCell<TextInputConfiguration>,
    delegate: RefCell<Weak<ProtocolObject<dyn UITextInputDelegate>>>,
    marked_style: RefCell<Option<Retained<NSDictionary<NSAttributedStringKey, AnyObject>>>>,
    keyboard_desired: Cell<bool>,
    keyboard_eligible: Cell<bool>,
    reconciling_responder: Cell<bool>,
    update_pending: Cell<bool>,
    configuration_changed: Cell<bool>,
    selection_changed: Cell<bool>,
    content_changed: Cell<bool>,
    native_edit: Cell<bool>,
    // Diddy patch: from here on.
    kind: Cell<TextFieldKind>,
    secret: Cell<bool>,
    /// UIKit asks for it all the time and keeps none itself.
    tokenizer: OnceCell<Retained<UITextInputStringTokenizer>>,
    edit_menu: OnceCell<Retained<UIEditMenuInteraction>>,
    /// The field the menu is for, which it does not cover.
    menu_target: Cell<CGRect>,
    /// Where the cursor and the finger were when the space bar became a trackpad.
    floating: Cell<Option<(CGPoint, CGPoint)>>,
    /// The field of UIKit that has the keyboard instead of this view.
    stand_in: RefCell<Option<Retained<UITextField>>>,
    /// The one before, which may still have it.
    stood_in: RefCell<Option<Retained<UITextField>>>,
}

define_class!(
    #[unsafe(super = UIView)]
    #[thread_kind = MainThreadOnly]
    #[name = "GPUITextInputView"]
    #[ivars = TextInputIvars]
    pub(super) struct TextInputView;

    unsafe impl NSObjectProtocol for TextInputView {}

    // Diddy patch: what the menu over a text offers and does.
    impl TextInputView {
        #[unsafe(method(canPerformAction:withSender:))]
        fn can_perform_action(&self, action: Sel, sender: Option<&AnyObject>) -> bool {
            let secret = self.ivars().secret.get();
            let selected = || self.selection().is_some_and(|range| !range.is_empty());
            let length = || self.document_range().map_or(0, |range| range.len());
            if action == sel!(cut:) || action == sel!(copy:) {
                !secret && selected()
            } else if action == sel!(paste:) {
                let pasteboard = UIPasteboard::generalPasteboard();
                unsafe { pasteboard.hasStrings() || pasteboard.hasImages() }
            } else if action == sel!(select:) {
                !secret && !selected() && self.word_at_cursor().is_some()
            } else if action == sel!(selectAll:) {
                length() > 0 && self.selection().is_some_and(|range| range.len() < length())
            } else {
                unsafe { msg_send![super(self), canPerformAction: action, withSender: sender] }
            }
        }

        #[unsafe(method(copy:))]
        fn copy_text(&self, _sender: Option<&AnyObject>) {
            if self.ivars().secret.get() { return; }
            let text = self.selection()
                .and_then(|range| self.with_handler(|handler| read_text(handler, range)).flatten());
            if let Some(text) = text {
                unsafe { UIPasteboard::generalPasteboard().setString(Some(&text)) };
            }
        }

        #[unsafe(method(cut:))]
        fn cut_text(&self, sender: Option<&AnyObject>) {
            if let Some(range) = self.selection().filter(|range| !range.is_empty()) {
                self.copy_text(sel!(copy:), sender);
                self.with_handler(|handler| handler.replace_text_in_range(Some(range), ""));
            }
        }

        #[unsafe(method(paste:))]
        fn paste_text(&self, _sender: Option<&AnyObject>) {
            if let Some(item) = super::platform::read_pasteboard() {
                self.with_handler(|handler| handler.paste(item));
            }
        }

        #[unsafe(method(select:))]
        fn select_word(&self, _sender: Option<&AnyObject>) {
            if let Some(word) = self.word_at_cursor() {
                self.with_handler(|handler| handler.set_selected_text_range(word));
                self.reopen_edit_menu();
            }
        }

        #[unsafe(method(selectAll:))]
        fn select_all(&self, _sender: Option<&AnyObject>) {
            if let Some(all) = self.document_range() {
                self.with_handler(|handler| handler.set_selected_text_range(all));
                self.reopen_edit_menu();
            }
        }

        #[unsafe(method(presentEditMenu))]
        fn present_edit_menu_later(&self) { self.present_edit_menu(); }
    }

    unsafe impl UIEditMenuInteractionDelegate for TextInputView {
        #[unsafe(method(editMenuInteraction:targetRectForConfiguration:))]
        fn edit_menu_target(
            &self,
            _interaction: &UIEditMenuInteraction,
            _configuration: &UIEditMenuConfiguration,
        ) -> CGRect {
            self.ivars().menu_target.get()
        }
    }

    impl TextInputView {
        #[unsafe(method(canBecomeFirstResponder))]
        fn can_become_first_responder(&self) -> bool {
            self.ivars().keyboard_desired.get()
                && self.ivars().keyboard_eligible.get()
                && self.ivars().stand_in.borrow().is_none()
        }

        #[unsafe(method(resignFirstResponder))]
        fn resign_first_responder(&self) -> bool {
            let was_first_responder = self.isFirstResponder();
            let resigned: bool = unsafe { msg_send![super(self), resignFirstResponder] };
            if resigned && was_first_responder && !self.ivars().reconciling_responder.get() {
                // UIKit can end native editing or transfer it to another view
                // without changing GPUI focus. A repaint must not reclaim it.
                self.ivars().keyboard_desired.set(false);
                self.ivars().keyboard_eligible.set(false);
            }
            resigned
        }

        #[unsafe(method(reconcileTextInput))]
        fn reconcile_text_input(&self) {
            self.ivars().update_pending.set(false);
            let eligible = self.ivars().keyboard_desired.get()
                && self.with_handler(|handler| {
                    if !handler.query_accepts_focused_text_input() { return false; }
                    let Some(document) = document_range(handler) else { return false; };
                    handler.selected_text_range(false)
                        .is_some_and(|selection| contains_range(&document, &selection.range))
                }).unwrap_or(false);
            self.ivars().keyboard_eligible.set(eligible);
            // Diddy patch: or the field that stands in for this view.
            let stand_in = self.ivars().stand_in.borrow().clone();
            let previous = self.ivars().reconciling_responder.replace(true);
            let was_first_responder = self.isFirstResponder();
            if self.canBecomeFirstResponder() {
                if !self.isFirstResponder() { self.becomeFirstResponder(); }
            } else if self.isFirstResponder() && stand_in.is_none() {
                self.resignFirstResponder();
            }
            if let Some(field) = stand_in {
                if eligible {
                    // The keyboard goes from one to the other without closing.
                    if !field.isFirstResponder() { field.becomeFirstResponder(); }
                } else {
                    if field.isFirstResponder() { field.resignFirstResponder(); }
                    if self.isFirstResponder() { self.resignFirstResponder(); }
                }
            }
            if let Some(left) = self.ivars().stood_in.take()
                && left.isFirstResponder()
                && !self.ivars().stand_in.borrow().as_ref().is_some_and(|now| now.isEqual(Some(&left)))
            {
                left.resignFirstResponder();
            }
            if self.ivars().configuration_changed.replace(false) && self.isFirstResponder() && was_first_responder {
                // Diddy patch: another field has the keyboard now. UIKit asks what is typed into it
                // when it becomes the first responder; `reloadInputViews` alone may keep the
                // corrections and the passwords of the field before. The keyboard does not move.
                self.resignFirstResponder();
                self.becomeFirstResponder();
                self.reloadInputViews();
            }
            self.ivars().reconciling_responder.set(previous);
            let content_changed = self.ivars().content_changed.replace(false);
            let selection_changed = self.ivars().selection_changed.replace(false);
            if content_changed || selection_changed {
                if let Some(delegate) = self.inputDelegate() {
                    let input = Some(ProtocolObject::from_ref(self));
                    // GPUI only reports post-edit invalidation. Defer until its
                    // Window borrow is released before UIKit queries the handler.
                    if content_changed { delegate.textWillChange(input); }
                    delegate.selectionWillChange(input);
                    delegate.selectionDidChange(input);
                    if content_changed { delegate.textDidChange(input); }
                }
            }
        }

    }

    unsafe impl UIKeyInput for TextInputView {
        #[unsafe(method(hasText))]
        fn has_text(&self) -> bool {
            self.document_range().is_some_and(|range| !range.is_empty())
        }
        #[unsafe(method(insertText:))]
        fn insert_text(&self, text: &NSString) {
            let text = text.to_string();
            let units = text.encode_utf16().count();
            self.edit_expecting(Some((None, units)), |handler| handler.replace_text_in_range(None, &text));
        }
        #[unsafe(method(deleteBackward))]
        fn delete_backward(&self) {
            // Diddy patch: the app deletes a mention whole, which UIKit has to hear of.
            let length = self.document_range().map(|range| range.len());
            let deleted = Cell::new(0);
            self.edit(|handler| {
                let Some(selection) = handler.selected_text_range(false) else { return; };
                let mut range = selection.range;
                if range.is_empty() {
                    let start = handler.text_input_editable_range().map_or(0, |range| range.start);
                    if range.start <= start { return; }
                    let Some(text) = read_text(handler, start..range.start) else { return; };
                    let Some(character) = composed_character_range(&text, text.length().saturating_sub(1)) else { return; };
                    range.start = start + character.start;
                }
                if allowed_range(handler, &range) {
                    deleted.set(range.len());
                    handler.replace_text_in_range(Some(range), "");
                }
            });
            let left = self.document_range().map(|range| range.len());
            if left != length.and_then(|length| length.checked_sub(deleted.get())) {
                self.ivars().content_changed.set(true);
                self.ivars().selection_changed.set(true);
                self.refresh_keyboard();
            }
        }
    }

    unsafe impl UITextInputTraits for TextInputView {
        #[unsafe(method(keyboardType))]
        fn keyboard_type(&self) -> UIKeyboardType {
            keyboard_type(self.ivars().kind.get())
        }
        // Diddy patch: with the light or dark look of the app, which can differ from the system's.
        #[unsafe(method(keyboardAppearance))]
        fn keyboard_appearance(&self) -> UIKeyboardAppearance {
            if window::is_dark() { UIKeyboardAppearance::Dark } else { UIKeyboardAppearance::Light }
        }
        // Diddy patch: bullets here also keep the text out of the keyboard's memory.
        #[unsafe(method(isSecureTextEntry))]
        fn is_secure_text_entry(&self) -> bool { self.ivars().secret.get() }
        // Diddy patch: what a password manager offers to fill in. Without an answer iOS guesses, and
        // may take the field for messages for one of a sign-in: then it offers passwords in place
        // of words and corrects nothing. A type it does not know is an answer.
        #[unsafe(method_id(textContentType))]
        fn text_content_type(&self) -> Option<Retained<UITextContentType>> {
            let known = content_type(self.ivars().kind.get()).map(|kind| kind.retain());
            Some(known.unwrap_or_else(|| NSString::from_str("")))
        }
        #[unsafe(method(smartQuotesType))]
        fn smart_quotes_type(&self) -> UITextSmartQuotesType {
            if self.types_prose() { UITextSmartQuotesType::Default } else { UITextSmartQuotesType::No }
        }
        #[unsafe(method(smartDashesType))]
        fn smart_dashes_type(&self) -> UITextSmartDashesType {
            if self.types_prose() { UITextSmartDashesType::Default } else { UITextSmartDashesType::No }
        }
        #[unsafe(method(autocorrectionType))]
        fn autocorrection_type(&self) -> UITextAutocorrectionType {
            if self.ivars().configuration.borrow().autocorrect { UITextAutocorrectionType::Yes } else { UITextAutocorrectionType::No }
        }
        #[unsafe(method(autocapitalizationType))]
        fn autocapitalization_type(&self) -> UITextAutocapitalizationType {
            match self.ivars().configuration.borrow().autocapitalize {
                Autocapitalize::None => UITextAutocapitalizationType::None,
                Autocapitalize::Words => UITextAutocapitalizationType::Words,
                Autocapitalize::Sentences => UITextAutocapitalizationType::Sentences,
                Autocapitalize::Characters => UITextAutocapitalizationType::AllCharacters,
            }
        }
        #[unsafe(method(spellCheckingType))]
        fn spell_checking_type(&self) -> UITextSpellCheckingType {
            if self.ivars().configuration.borrow().suggestions { UITextSpellCheckingType::Yes } else { UITextSpellCheckingType::No }
        }
        #[unsafe(method(inlinePredictionType))]
        fn inline_prediction_type(&self) -> UITextInlinePredictionType {
            // Diddy patch: UIKit puts the grey rest of a word into the text as if it was typed, and
            // the app would send it. The bar over the keyboard has the same words.
            UITextInlinePredictionType::No
        }
        #[unsafe(method(returnKeyType))]
        fn return_key_type(&self) -> UIReturnKeyType {
            match self.ivars().configuration.borrow().input_action {
                TextInputAction::Unspecified | TextInputAction::Enter | TextInputAction::Previous => UIReturnKeyType::Default,
                TextInputAction::Done => UIReturnKeyType::Done,
                TextInputAction::Go => UIReturnKeyType::Go,
                TextInputAction::Next => UIReturnKeyType::Next,
                TextInputAction::Search => UIReturnKeyType::Search,
                TextInputAction::Send => UIReturnKeyType::Send,
            }
        }
    }

    unsafe impl UITextInput for TextInputView {
        #[unsafe(method_id(textInRange:))]
        fn text_in_range(&self, range: &UITextRange) -> Option<Retained<NSString>> {
            (|| {
            let range = self.validated_range(range)?;
            self.with_handler(|handler| read_text(handler, range)).flatten()
            })()
        }
        #[unsafe(method(replaceRange:withText:))]
        fn replace_range(&self, range: &UITextRange, text: &NSString) {
            if let Some(range) = self.validated_range(range) {
                let text = text.to_string();
                let expected = (Some(range.clone()), text.encode_utf16().count());
                self.edit_expecting(Some(expected), |handler| {
                    if allowed_range(handler, &range) {
                        handler.replace_text_in_range(Some(range), &text);
                    }
                });
            }
        }
        #[unsafe(method_id(selectedTextRange))]
        fn selected_text_range(&self) -> Option<Retained<UITextRange>> {
            self.with_handler(|handler| {
                let selection = handler.selected_text_range(false)?;
                allowed_range(handler, &selection.range).then_some(selection)
            }).flatten().map(|selection| self.new_range(selection.range))
        }
        #[unsafe(method(setSelectedTextRange:))]
        fn set_selected_text_range(&self, range: Option<&UITextRange>) {
            if let Some(range) = range.and_then(|range| self.validated_range(range)) {
                self.edit(|handler| {
                    if allowed_range(handler, &range) { handler.set_selected_text_range(range); }
                });
            }
        }
        #[unsafe(method_id(markedTextRange))]
        fn marked_text_range(&self) -> Option<Retained<UITextRange>> {
            self.with_handler(|handler| {
                let range = handler.marked_text_range()?;
                allowed_range(handler, &range).then_some(range)
            }).flatten().map(|range| self.new_range(range))
        }
        #[unsafe(method_id(markedTextStyle))]
        fn marked_text_style(&self) -> Option<Retained<NSDictionary<NSAttributedStringKey, AnyObject>>> {
            self.ivars().marked_style.borrow().clone()
        }
        #[unsafe(method(setMarkedTextStyle:))]
        unsafe fn set_marked_text_style(&self, style: Option<&NSDictionary<NSAttributedStringKey, AnyObject>>) {
            *self.ivars().marked_style.borrow_mut() = style.map(|style| style.copy());
        }
        #[unsafe(method(setMarkedText:selectedRange:))]
        fn set_marked_text(&self, text: Option<&NSString>, selection: NSRange) {
            let text = text.map(|text| text.to_string()).unwrap_or_default();
            let selection = checked_range(selection.location, selection.length, text.encode_utf16().count());
            self.edit(|handler| handler.replace_and_mark_text_in_range(None, &text, selection));
        }
        #[unsafe(method(unmarkText))]
        fn unmark_text(&self) { self.edit(PlatformInputHandler::unmark_text); }
        #[unsafe(method_id(beginningOfDocument))]
        fn beginning_of_document(&self) -> Retained<UITextPosition> {
            self.new_position(self.document_range().map_or(0, |range| range.start))
        }
        #[unsafe(method_id(endOfDocument))]
        fn end_of_document(&self) -> Retained<UITextPosition> {
            self.new_position(self.document_range().map_or(0, |range| range.end))
        }
        #[unsafe(method_id(textRangeFromPosition:toPosition:))]
        fn text_range(&self, start: &UITextPosition, end: &UITextPosition) -> Option<Retained<UITextRange>> {
            (|| {
            let start = self.validated_offset(start)?;
            let end = self.validated_offset(end)?;
            Some(self.new_range(start.min(end)..start.max(end)))
            })()
        }
        #[unsafe(method_id(positionFromPosition:offset:))]
        fn position_offset(&self, position: &UITextPosition, offset: isize) -> Option<Retained<UITextPosition>> {
            (|| {
            let position = self.validated_offset(position)?;
            let range = self.document_range()?;
            let offset = checked_offset(position, offset, range.end)?;
            (offset >= range.start).then(|| self.new_position(offset))
            })()
        }
        #[unsafe(method_id(positionFromPosition:inDirection:offset:))]
        fn position_direction(&self, position: &UITextPosition, direction: UITextLayoutDirection, offset: isize) -> Option<Retained<UITextPosition>> {
            (|| {
            self.validated_offset(position)?;
            if direction == UITextLayoutDirection::Left {
                return self.positionFromPosition_offset(position, offset.checked_neg()?);
            }
            if direction == UITextLayoutDirection::Right {
                return self.positionFromPosition_offset(position, offset);
            }
            let rectangle = self.caretRectForPosition(position);
            let sign = if direction == UITextLayoutDirection::Up { -1.0 } else { 1.0 };
            self.closestPositionToPoint(CGPoint::new(rectangle.origin.x, rectangle.origin.y + rectangle.size.height * (0.5 + sign * offset as f64)))
            })()
        }
        #[unsafe(method(comparePosition:toPosition:))]
        fn compare_position(&self, position: &UITextPosition, other: &UITextPosition) -> NSComparisonResult {
            let (Some(position), Some(other)) = (self.validated_offset(position), self.validated_offset(other)) else {
                return NSComparisonResult::Same;
            };
            match position.cmp(&other) {
                std::cmp::Ordering::Less => NSComparisonResult::Ascending,
                std::cmp::Ordering::Equal => NSComparisonResult::Same,
                std::cmp::Ordering::Greater => NSComparisonResult::Descending,
            }
        }
        #[unsafe(method(offsetFromPosition:toPosition:))]
        fn offset_from_position(&self, start: &UITextPosition, end: &UITextPosition) -> isize {
            let (Some(start), Some(end)) = (
                self.validated_offset(start).and_then(|offset| isize::try_from(offset).ok()),
                self.validated_offset(end).and_then(|offset| isize::try_from(offset).ok()),
            ) else { return 0; };
            end.saturating_sub(start)
        }
        #[unsafe(method_id(inputDelegate))]
        fn input_delegate(&self) -> Option<Retained<ProtocolObject<dyn UITextInputDelegate>>> { self.ivars().delegate.borrow().load() }
        #[unsafe(method(setInputDelegate:))]
        fn set_input_delegate(&self, delegate: Option<&ProtocolObject<dyn UITextInputDelegate>>) {
            *self.ivars().delegate.borrow_mut() = delegate.map(Weak::new).unwrap_or_default();
        }
        #[unsafe(method_id(tokenizer))]
        fn input_tokenizer(&self) -> Retained<ProtocolObject<dyn UITextInputTokenizer>> {
            // Diddy patch: one for the life of the view. The keyboard holds it only weakly, and lost
            // the words of the text with it.
            let tokenizer = self.ivars().tokenizer.get_or_init(|| unsafe {
                UITextInputStringTokenizer::initWithTextInput(UITextInputStringTokenizer::alloc(self.mtm()), self)
            });
            ProtocolObject::from_retained(tokenizer.clone())
        }
        #[unsafe(method_id(positionWithinRange:farthestInDirection:))]
        fn farthest_position(&self, range: &UITextRange, direction: UITextLayoutDirection) -> Option<Retained<UITextPosition>> {
            (|| {
            let range = self.validated_range(range)?;
            let offset = if direction == UITextLayoutDirection::Left || direction == UITextLayoutDirection::Up { range.start } else { range.end };
            Some(self.new_position(offset))
            })()
        }
        #[unsafe(method_id(characterRangeByExtendingPosition:inDirection:))]
        fn extending_range(&self, position: &UITextPosition, direction: UITextLayoutDirection) -> Option<Retained<UITextRange>> {
            (|| {
            let offset = self.validated_offset(position)?;
            let backwards = direction == UITextLayoutDirection::Left || direction == UITextLayoutDirection::Up;
            self.character_range(if backwards { offset.checked_sub(1)? } else { offset })
            })()
        }
        #[unsafe(method(baseWritingDirectionForPosition:inDirection:))]
        fn base_writing_direction(&self, position: &UITextPosition, _direction: UITextStorageDirection) -> NSWritingDirection {
            if self.validated_offset(position).is_none() { return NSWritingDirection::Natural; }
            NSWritingDirection::Natural
        }
        #[unsafe(method(setBaseWritingDirection:forRange:))]
        fn set_base_writing_direction(&self, direction: NSWritingDirection, range: &UITextRange) {
            if self.validated_range(range).is_none() { return; }
            if direction != NSWritingDirection::Natural {
                log::warn!("GPUI input handlers do not support overriding paragraph writing direction");
            }
        }
        #[unsafe(method(firstRectForRange:))]
        fn first_rect(&self, range: &UITextRange) -> CGRect {
            self.validated_range(range).and_then(|range| self.bounds(range)).unwrap_or(CGRect::ZERO)
        }
        #[unsafe(method(caretRectForPosition:))]
        fn caret_rect(&self, position: &UITextPosition) -> CGRect {
            self.validated_offset(position)
                .and_then(|offset| self.bounds(offset..offset))
                .map(nonempty_caret_rect)
                .unwrap_or(CGRect::ZERO)
        }
        #[unsafe(method_id(selectionRectsForRange:))]
        fn selection_rects(&self, range: &UITextRange) -> Retained<NSArray<UITextSelectionRect>> {
            (|| {
            let Some(range) = self.validated_range(range) else { return NSArray::new(); };
            let bounds = self.with_handler(|handler| {
                if !allowed_range(handler, &range) { return Vec::new(); }
                handler.selection_bounds_for_range(range)
            }).unwrap_or_default();
            let count = bounds.len();
            let rectangles = bounds.into_iter().enumerate().map(|(index, bounds)| {
                    let this = SelectionRect::alloc(self.mtm()).set_ivars(SelectionRectIvars {
                        rect: native_rect(bounds),
                        contains_start: index == 0,
                        contains_end: index + 1 == count,
                    });
                    let this: Retained<SelectionRect> = unsafe { msg_send![super(this), init] };
                    this.into_super()
            }).collect::<Vec<_>>();
            NSArray::from_retained_slice(&rectangles)
            })()
        }
        #[unsafe(method_id(closestPositionToPoint:))]
        fn closest_position(&self, point: CGPoint) -> Option<Retained<UITextPosition>> {
            self.with_handler(|handler| {
                // Diddy patch: UIKit also asks for points beside the text.
                let point = on_field(handler, point);
                let offset = handler.character_index_for_point(gpui::point(px(point.x as f32), px(point.y as f32)))?;
                allowed_range(handler, &(offset..offset)).then_some(offset)
            }).flatten()
                .map(|offset| self.new_position(offset))
        }
        #[unsafe(method_id(closestPositionToPoint:withinRange:))]
        fn closest_position_within_range(&self, point: CGPoint, range: &UITextRange) -> Option<Retained<UITextPosition>> {
            (|| {
            let range = self.validated_range(range)?;
            let position = self.closestPositionToPoint(point)?;
            Some(self.new_position(self.validated_offset(&position)?.clamp(range.start, range.end)))
            })()
        }
        // Diddy patch: a finger that rests on the space bar moves the cursor.
        #[unsafe(method(beginFloatingCursorAtPoint:))]
        fn begin_floating_cursor(&self, point: CGPoint) {
            let caret = self.selection()
                .and_then(|range| self.bounds(range.end..range.end))
                .map(|rect| CGPoint::new(rect.origin.x, rect.origin.y + rect.size.height / 2.));
            self.ivars().floating.set(caret.map(|caret| (caret, point)));
        }
        #[unsafe(method(updateFloatingCursorAtPoint:))]
        fn update_floating_cursor(&self, point: CGPoint) {
            let Some((caret, from)) = self.ivars().floating.get() else { return; };
            self.with_handler(|handler| {
                let Some(field) = handler.element_bounds() else { return; };
                let field = native_rect(field);
                let (x, y) = rules::floating_cursor(
                    (caret.x, caret.y),
                    (from.x, from.y),
                    (point.x, point.y),
                    (field.origin.x, field.origin.y, field.size.width, field.size.height),
                );
                let at = gpui::point(px(x as f32), px(y as f32));
                if let Some(offset) = handler.character_index_for_point(at)
                    && allowed_range(handler, &(offset..offset))
                {
                    handler.set_selected_text_range(offset..offset);
                }
            });
        }
        #[unsafe(method(endFloatingCursor))]
        fn end_floating_cursor(&self) { self.ivars().floating.set(None); }
        #[unsafe(method_id(characterRangeAtPoint:))]
        fn character_range_at_point(&self, point: CGPoint) -> Option<Retained<UITextRange>> {
            (|| {
                let position = self.closestPositionToPoint(point)?;
                self.character_range(self.validated_offset(&position)?)
            })()
        }
        #[unsafe(method_id(textInputView))]
        fn text_input_view(&self) -> Retained<UIView> {
            // GPUI's bounds and hit testing use the rendering view's coordinate space,
            // not the hidden responder's one-point frame.
            self.superview().unwrap_or_else(|| self.retain().into_super())
        }
    }

);

impl TextInputView {
    pub(super) fn new(frame: CGRect, main_thread: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(main_thread).set_ivars(TextInputIvars {
            window: WindowReference::default(),
            input_field: Cell::new(None),
            session: RefCell::new(Rc::new(())),
            configuration: RefCell::new(TextInputConfiguration::default()),
            delegate: RefCell::new(Weak::default()),
            marked_style: RefCell::new(None),
            keyboard_desired: Cell::new(false),
            keyboard_eligible: Cell::new(false),
            reconciling_responder: Cell::new(false),
            update_pending: Cell::new(false),
            configuration_changed: Cell::new(false),
            selection_changed: Cell::new(false),
            content_changed: Cell::new(false),
            native_edit: Cell::new(false),
            kind: Cell::default(),
            secret: Cell::new(false),
            tokenizer: OnceCell::new(),
            edit_menu: OnceCell::new(),
            menu_target: Cell::new(CGRect::ZERO),
            floating: Cell::new(None),
            stand_in: RefCell::new(None),
            stood_in: RefCell::new(None),
        });
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    pub(super) fn set_window(&self, window: std::rc::Weak<IosWindowState>) {
        *self.ivars().window.0.borrow_mut() = window;
    }

    fn validated_offset(&self, position: &UITextPosition) -> Option<usize> {
        let position = position.downcast_ref::<TextPosition>()?;
        Rc::ptr_eq(&position.ivars().session, &self.ivars().session.borrow())
            .then_some(position.ivars().offset)
    }

    fn validated_range(&self, range: &UITextRange) -> Option<Range<usize>> {
        let range = range.downcast_ref::<TextRange>()?;
        Rc::ptr_eq(&range.ivars().session, &self.ivars().session.borrow())
            .then(|| range.ivars().range.clone())
    }

    fn new_position(&self, offset: usize) -> Retained<UITextPosition> {
        TextPosition::new(offset, self.ivars().session.borrow().clone(), self.mtm())
    }

    fn new_range(&self, range: Range<usize>) -> Retained<UITextRange> {
        TextRange::new(range, self.ivars().session.borrow().clone(), self.mtm())
    }

    fn invalidate_session(&self) {
        // Retaining the token in native objects prevents identity reuse, even
        // after returning to a field or destroying and recreating a responder.
        *self.ivars().session.borrow_mut() = Rc::new(());
    }

    fn with_handler<R>(&self, callback: impl FnOnce(&mut PlatformInputHandler) -> R) -> Option<R> {
        self.ivars()
            .window
            .with_window(|window| window.with_input_handler(callback))
            .flatten()
    }

    // Diddy patch: this and the functions down to `edit`.
    fn types_prose(&self) -> bool {
        self.ivars().configuration.borrow().autocorrect
    }

    fn selection(&self) -> Option<Range<usize>> {
        self.with_handler(|handler| handler.selected_text_range(false))
            .flatten()
            .map(|selection| selection.range)
    }

    fn word_at_cursor(&self) -> Option<Range<usize>> {
        let cursor = self.selection()?.end;
        let (document, text) = self.document_text()?;
        let word = rules::word_around(&text.to_string(), cursor.checked_sub(document.start)?)?;
        Some(document.start + word.start..document.start + word.end)
    }

    pub(super) fn set_field(&self, kind: TextFieldKind, secret: bool) {
        let changed = self.ivars().kind.replace(kind) != kind;
        if self.ivars().secret.replace(secret) != secret || changed {
            self.ivars().configuration_changed.set(true);
            self.refresh_keyboard();
        }
    }

    fn edit_menu(&self) -> &UIEditMenuInteraction {
        self.ivars().edit_menu.get_or_init(|| {
            let menu = UIEditMenuInteraction::initWithDelegate(
                UIEditMenuInteraction::alloc(self.mtm()),
                Some(ProtocolObject::from_ref(self)),
            );
            self.addInteraction(ProtocolObject::from_ref(&*menu));
            menu
        })
    }

    pub(super) fn show_edit_menu(
        &self,
        at: gpui::Point<gpui::Pixels>,
        field: gpui::Bounds<gpui::Pixels>,
    ) {
        // Both fields lie in the corner of the window, so its coordinates are theirs.
        let line = gpui::Bounds::new(
            gpui::point(at.x, field.top()),
            gpui::size(px(1.), field.size.height),
        );
        self.ivars().menu_target.set(native_rect(line));
        // Not from within the app's own event: UIKit asks at once what can be done with the text,
        // and the window that knows is still busy with the finger.
        self.present_edit_menu_after(0.);
    }

    fn present_edit_menu(&self) {
        let target = self.ivars().menu_target.get();
        let configuration = unsafe {
            UIEditMenuConfiguration::configurationWithIdentifier_sourcePoint(
                None,
                target.origin,
                self.mtm(),
            )
        };
        self.edit_menu().presentEditMenuWithConfiguration(&configuration);
    }

    /// After selecting something the menu offers what one can do with it.
    fn reopen_edit_menu(&self) {
        self.present_edit_menu_after(0.25);
    }

    fn present_edit_menu_after(&self, seconds: f64) {
        unsafe {
            self.performSelector_withObject_afterDelay(sel!(presentEditMenu), None, seconds);
        }
    }

    /// Diddy patch: UIKit knows what it asked for. It is told when the app did something else, or
    /// something more, such as making an emoji of a shortcode.
    fn edit(&self, callback: impl FnOnce(&mut PlatformInputHandler)) {
        self.edit_expecting(None, callback)
    }

    fn edit_expecting(
        &self,
        expected: Option<(Option<Range<usize>>, usize)>,
        callback: impl FnOnce(&mut PlatformInputHandler),
    ) {
        let before = expected.and_then(|(replaced, inserted)| {
            let replaced = replaced
                .or_else(|| self.with_handler(PlatformInputHandler::marked_text_range).flatten())
                .or_else(|| self.selection())?;
            Some((self.document_range()?.len(), replaced, inserted))
        });
        self.edit_natively(callback);
        if let Some((length, replaced, inserted)) = before
            && let (Some(document), Some(cursor)) = (self.document_range(), self.selection())
            && rules::changed_otherwise(length, replaced, inserted, document.len(), cursor)
        {
            self.ivars().content_changed.set(true);
            self.ivars().selection_changed.set(true);
            self.refresh_keyboard();
        }
    }

    fn edit_natively(&self, callback: impl FnOnce(&mut PlatformInputHandler)) {
        let previous = self.ivars().native_edit.replace(true);
        self.with_handler(|handler| {
            let selected = handler.selected_text_range(false);
            let marked = handler.marked_text_range();
            let selection_allowed =
                selected.is_some_and(|selection| allowed_range(handler, &selection.range));
            let marked_allowed = marked.is_none_or(|range| allowed_range(handler, &range));
            if handler.query_accepts_focused_text_input() && selection_allowed && marked_allowed {
                callback(handler);
            }
        });
        self.ivars().native_edit.set(previous);
    }

    fn document_range(&self) -> Option<Range<usize>> {
        self.with_handler(document_range).flatten()
    }

    fn bounds(&self, range: Range<usize>) -> Option<CGRect> {
        self.with_handler(|handler| {
            if !allowed_range(handler, &range) {
                return None;
            }
            handler.bounds_for_range(range)
        })
        .flatten()
        .map(native_rect)
    }

    fn character_range(&self, offset: usize) -> Option<Retained<UITextRange>> {
        let (document_range, text) = self.document_text()?;
        let character = composed_character_range(&text, offset.checked_sub(document_range.start)?)?;
        Some(self.new_range(
            (document_range.start + character.start)..(document_range.start + character.end),
        ))
    }

    fn document_text(&self) -> Option<(Range<usize>, Retained<NSString>)> {
        self.with_handler(|handler| {
            let range = document_range(handler)?;
            let text = read_text(handler, range.clone())?;
            Some((range, text))
        })
        .flatten()
    }

    pub(super) fn set_keyboard_visible(&self, visible: bool) {
        self.ivars().keyboard_desired.set(visible);
        self.refresh_keyboard();
    }

    pub(super) fn set_input_field(&self, field: Option<gpui::FocusId>) {
        // Taking the handler during draw must not clear this identity: the
        // replacement adapter can still represent the same focused document.
        if self.ivars().input_field.replace(field) != field {
            self.invalidate_session();
            if field.is_some() {
                self.ivars().content_changed.set(true);
                self.ivars().selection_changed.set(true);
                self.set_keyboard_visible(true);
            }
        }
    }

    pub(super) fn refresh_keyboard(&self) {
        if self.ivars().update_pending.replace(true) {
            return;
        }
        // Draw temporarily takes the handler and owns the GPUI Window borrow.
        // A single deferred reconciliation observes its final state, never a
        // stale queued request to become first responder after focus was lost.
        unsafe {
            self.performSelector_withObject_afterDelay(sel!(reconcileTextInput), None, 0.0);
        }
    }

    pub(super) fn set_configuration(&self, configuration: &TextInputConfiguration) {
        if *self.ivars().configuration.borrow() == *configuration {
            return;
        }
        *self.ivars().configuration.borrow_mut() = configuration.clone();
        self.ivars().configuration_changed.set(true);
        self.refresh_keyboard();
    }

    pub(super) fn state_changed(&self, change: TextInputStateChange) {
        match change {
            TextInputStateChange::FocusGained => {
                self.ivars().content_changed.set(true);
                self.ivars().selection_changed.set(true);
                self.set_keyboard_visible(true);
            }
            TextInputStateChange::FocusLost => {
                self.invalidate_session();
                self.ivars().input_field.set(None);
                self.set_keyboard_visible(false);
            }
            TextInputStateChange::SelectionChanged | TextInputStateChange::ContentChanged => {
                if self.ivars().native_edit.get() {
                    return;
                }
                self.ivars().selection_changed.set(true);
                if matches!(change, TextInputStateChange::ContentChanged) {
                    self.ivars().content_changed.set(true);
                }
                self.refresh_keyboard();
            }
        }
    }
}

/// Diddy patch.
pub fn keyboard_type(kind: TextFieldKind) -> UIKeyboardType {
    match kind {
        TextFieldKind::Email => UIKeyboardType::EmailAddress,
        TextFieldKind::Url => UIKeyboardType::URL,
        TextFieldKind::OneTimeCode => UIKeyboardType::ASCIICapable,
        _ => UIKeyboardType::Default,
    }
}

/// Diddy patch.
pub fn content_type(kind: TextFieldKind) -> Option<&'static UITextContentType> {
    // SAFETY: constants of UIKit.
    unsafe {
        Some(match kind {
            TextFieldKind::Username => UITextContentTypeUsername,
            TextFieldKind::Password => UITextContentTypePassword,
            TextFieldKind::NewPassword => UITextContentTypeNewPassword,
            TextFieldKind::Email => UITextContentTypeEmailAddress,
            TextFieldKind::Url => UITextContentTypeURL,
            TextFieldKind::OneTimeCode => UITextContentTypeOneTimeCode,
            TextFieldKind::Text | TextFieldKind::Search | TextFieldKind::Exact => return None,
        })
    }
}

/// Diddy patch: `point`, or the one next to it on the field.
fn on_field(handler: &mut PlatformInputHandler, point: CGPoint) -> CGPoint {
    let Some(field) = handler.element_bounds().map(native_rect) else {
        return point;
    };
    let field = (field.origin.x, field.origin.y, field.size.width, field.size.height);
    let (x, y) = rules::floating_cursor((point.x, point.y), (0., 0.), (0., 0.), field);
    CGPoint::new(x, y)
}

fn native_rect(bounds: gpui::Bounds<gpui::Pixels>) -> CGRect {
    CGRect::new(
        CGPoint::new(f64::from(bounds.origin.x), f64::from(bounds.origin.y)),
        CGSize::new(f64::from(bounds.size.width), f64::from(bounds.size.height)),
    )
}

fn nonempty_caret_rect(mut rect: CGRect) -> CGRect {
    // GPUI can report a zero-width insertion location; UIKit needs a visible caret.
    rect.size.width = rect.size.width.max(1.);
    rect
}

fn contains_range(outer: &Range<usize>, inner: &Range<usize>) -> bool {
    outer.start <= inner.start && inner.start <= inner.end && inner.end <= outer.end
}

fn document_range(handler: &mut PlatformInputHandler) -> Option<Range<usize>> {
    handler
        .text_input_editable_range()
        .or_else(|| handler.text_length_utf16().map(|length| 0..length))
        .filter(|range| range.start <= range.end)
}

fn allowed_range(handler: &mut PlatformInputHandler, range: &Range<usize>) -> bool {
    document_range(handler).is_some_and(|editable| contains_range(&editable, range))
}

fn read_text(
    handler: &mut PlatformInputHandler,
    range: Range<usize>,
) -> Option<Retained<NSString>> {
    if !allowed_range(handler, &range) {
        return None;
    }
    let mut adjusted = None;
    let text = handler.text_for_range(range.clone(), &mut adjusted)?;
    // UIKit cannot represent an adjusted range alongside the returned string.
    // Do not shift the origin or expose text across an editable-region boundary.
    if adjusted.is_some_and(|adjusted| adjusted != range)
        || text.encode_utf16().count() != range.len()
    {
        return None;
    }
    Some(NSString::from_str(&text))
}

fn checked_range(location: usize, length: usize, document_length: usize) -> Option<Range<usize>> {
    let end = location.checked_add(length)?;
    (end <= document_length).then_some(location..end)
}

fn composed_character_range(text: &NSString, offset: usize) -> Option<Range<usize>> {
    // NSString uses UTF-16 and keeps surrogate pairs, combining marks, and
    // emoji sequences together. Check first: its API raises on an invalid index.
    if offset >= text.length() {
        return None;
    }
    let range = text.rangeOfComposedCharacterSequenceAtIndex(offset);
    checked_range(range.location, range.length, text.length())
}

fn checked_offset(position: usize, offset: isize, document_length: usize) -> Option<usize> {
    let position = position.checked_add_signed(offset)?;
    (position <= document_length).then_some(position)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    #[test]
    fn insertion_geometry_has_a_visible_caret_width() {
        let rect = nonempty_caret_rect(CGRect::new(CGPoint::new(12., 20.), CGSize::new(0., 30.)));
        assert_eq!(rect.origin, CGPoint::new(12., 20.));
        assert_eq!(rect.size, CGSize::new(1., 30.));
    }

    define_class!(
        #[unsafe(super = UIView)]
        #[thread_kind = MainThreadOnly]
        #[name = "GPUICompetingResponderTestView"]
        struct CompetingResponder;

        unsafe impl NSObjectProtocol for CompetingResponder {}

        impl CompetingResponder {
            #[unsafe(method(canBecomeFirstResponder))]
            fn can_become_first_responder(&self) -> bool { true }
        }
    );

    define_class!(
        #[unsafe(super = objc2_foundation::NSObject)]
        #[thread_kind = MainThreadOnly]
        #[name = "GPUITextInputTestDelegate"]
        #[ivars = RefCell<Vec<&'static str>>]
        struct InputDelegate;

        unsafe impl NSObjectProtocol for InputDelegate {}
        unsafe impl UITextInputDelegate for InputDelegate {
            #[unsafe(method(selectionWillChange:))]
            fn selection_will_change(&self, _input: Option<&ProtocolObject<dyn UITextInput>>) {
                self.ivars().borrow_mut().push("selection-will");
            }
            #[unsafe(method(selectionDidChange:))]
            fn selection_did_change(&self, _input: Option<&ProtocolObject<dyn UITextInput>>) {
                self.ivars().borrow_mut().push("selection-did");
            }
            #[unsafe(method(textWillChange:))]
            fn text_will_change(&self, _input: Option<&ProtocolObject<dyn UITextInput>>) {
                self.ivars().borrow_mut().push("text-will");
            }
            #[unsafe(method(textDidChange:))]
            fn text_did_change(&self, _input: Option<&ProtocolObject<dyn UITextInput>>) {
                self.ivars().borrow_mut().push("text-did");
            }
            #[unsafe(method(conversationContext:didChange:))]
            fn conversation_context_did_change(
                &self,
                _context: Option<&UIConversationContext>,
                _input: Option<&ProtocolObject<dyn UITextInput>>,
            ) {
                self.ivars().borrow_mut().push("conversation-did");
            }
        }
    );

    #[allow(
        dead_code,
        reason = "called by the main-thread integration-test harness"
    )]
    pub(crate) fn native_protocol_smoke_test(main_thread: MainThreadMarker) {
        stale_native_objects_test(main_thread);
        let view = TextInputView::new(CGRect::ZERO, main_thread);
        let position = view.new_position(3);
        assert_eq!(view.validated_offset(&position), Some(3));
        let range = view.new_range(1..3);
        assert_eq!(view.validated_offset(&range.start()), Some(1));
        assert_eq!(view.validated_offset(&range.end()), Some(3));
        assert!(!range.isEmpty());
        assert!(view.new_range(3..3).isEmpty());

        let text = NSString::from_str("a😀e\u{301}👨‍👩‍👧‍👦");
        assert_eq!(composed_character_range(&text, 1), Some(1..3));
        assert_eq!(composed_character_range(&text, 2), Some(1..3));
        assert_eq!(composed_character_range(&text, 4), Some(3..5));
        assert_eq!(composed_character_range(&text, 6), Some(5..16));
        assert_eq!(composed_character_range(&text, 16), None);

        view.set_window(std::rc::Weak::new());
        assert!(!view.canBecomeFirstResponder());
        view.set_keyboard_visible(true);
        view.reconcile_text_input(sel!(reconcileTextInput));
        assert!(!view.canBecomeFirstResponder());
        assert!(!view.hasText());
        assert!(view.selectedTextRange().is_none());
        assert!(view.markedTextRange().is_none());
        assert_eq!(view.validated_offset(&view.beginningOfDocument()), Some(0));
        assert_eq!(view.validated_offset(&view.endOfDocument()), Some(0));
        assert_eq!(
            view.offsetFromPosition_toPosition(&range.start(), &range.end()),
            2
        );
        assert_eq!(
            view.comparePosition_toPosition(&range.start(), &range.end()),
            NSComparisonResult::Ascending
        );
        assert!(
            view.textRangeFromPosition_toPosition(&range.end(), &range.start())
                .is_some()
        );
        view.tokenizer();
        let delegate = InputDelegate::alloc(main_thread).set_ivars(RefCell::default());
        let delegate: Retained<InputDelegate> = unsafe { msg_send![super(delegate), init] };
        view.setInputDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        view.state_changed(TextInputStateChange::ContentChanged);
        view.state_changed(TextInputStateChange::SelectionChanged);
        assert!(delegate.ivars().borrow().is_empty());
        objc2::rc::autoreleasepool(|_| {
            view.reconcile_text_input(sel!(reconcileTextInput));
        });
        assert_eq!(
            *delegate.ivars().borrow(),
            ["text-will", "selection-will", "selection-did", "text-did"]
        );

        // Delegate queries may leave autoreleased references on the native pool.
        objc2::rc::autoreleasepool(|_| {
            let mut fields = slotmap::SlotMap::<gpui::FocusId, ()>::with_key();
            let first_field = fields.insert(());
            let second_field = fields.insert(());
            delegate.ivars().borrow_mut().clear();
            view.set_input_field(Some(first_field));
            view.reconcile_text_input(sel!(reconcileTextInput));
            assert_eq!(
                *delegate.ivars().borrow(),
                ["text-will", "selection-will", "selection-did", "text-did"]
            );

            view.set_keyboard_visible(false);
            view.reconcile_text_input(sel!(reconcileTextInput));
            assert_eq!(view.ivars().input_field.get(), Some(first_field));
            delegate.ivars().borrow_mut().clear();
            view.set_input_field(Some(first_field));
            view.refresh_keyboard();
            view.reconcile_text_input(sel!(reconcileTextInput));
            assert!(!view.ivars().keyboard_desired.get());
            assert!(delegate.ivars().borrow().is_empty());

            view.set_keyboard_visible(true);
            assert_eq!(view.ivars().input_field.get(), Some(first_field));
            assert!(view.ivars().keyboard_desired.get());

            view.set_input_field(Some(second_field));
            assert!(view.ivars().keyboard_desired.get());
            view.reconcile_text_input(sel!(reconcileTextInput));
            assert_eq!(
                *delegate.ivars().borrow(),
                ["text-will", "selection-will", "selection-did", "text-did"]
            );
            view.state_changed(TextInputStateChange::FocusLost);
            assert_eq!(view.ivars().input_field.get(), None);
            assert!(!view.ivars().keyboard_desired.get());
        });

        drop(delegate);
        assert!(view.inputDelegate().is_none());
        view.setMarkedText_selectedRange(Some(&text), NSRange::new(1, 2));
        view.unmarkText();
        view.set_configuration(&TextInputConfiguration {
            autocorrect: true,
            autocapitalize: Autocapitalize::Sentences,
            suggestions: true,
            input_action: TextInputAction::Search,
        });
        assert_eq!(view.autocorrectionType(), UITextAutocorrectionType::Yes);
        assert_eq!(
            view.autocapitalizationType(),
            UITextAutocapitalizationType::Sentences
        );
        assert_eq!(view.spellCheckingType(), UITextSpellCheckingType::Yes);
        assert_eq!(view.returnKeyType(), UIReturnKeyType::Search);
        view.set_keyboard_visible(false);
        view.reconcile_text_input(sel!(reconcileTextInput));
        assert!(!view.canBecomeFirstResponder());

        #[allow(deprecated)] // The standalone protocol harness has no UIApplication scene.
        let window = UIWindow::initWithFrame(
            UIWindow::alloc(main_thread),
            CGRect::new(CGPoint::ZERO, CGSize::new(320., 480.)),
        );
        let controller = UIViewController::new(main_thread);
        controller.setView(Some(&view));
        window.setRootViewController(Some(&controller));
        window.makeKeyAndVisible();
        view.set_keyboard_visible(true);
        // This fixture has no GPUI handler; permit native responder activation
        // directly to isolate UIKit-driven resignation from document queries.
        view.ivars().keyboard_eligible.set(true);
        assert!(view.becomeFirstResponder());
        assert!(view.isFirstResponder());
        assert!(view.resignFirstResponder());
        assert!(!view.isFirstResponder());
        assert!(
            !view.ivars().keyboard_desired.get(),
            "native resignation must cancel the outstanding keyboard request"
        );

        view.refresh_keyboard();
        view.reconcile_text_input(sel!(reconcileTextInput));
        assert!(!view.ivars().keyboard_desired.get());
        assert!(!view.isFirstResponder());

        view.set_keyboard_visible(true);
        view.ivars().keyboard_eligible.set(true);
        assert!(view.becomeFirstResponder());
        let other = CompetingResponder::alloc(main_thread).set_ivars(());
        let other: Retained<CompetingResponder> =
            unsafe { msg_send![super(other), initWithFrame: CGRect::ZERO] };
        view.addSubview(&other);
        assert!(other.becomeFirstResponder());
        assert!(!view.isFirstResponder());
        assert!(!view.ivars().keyboard_desired.get());
        view.refresh_keyboard();
        view.reconcile_text_input(sel!(reconcileTextInput));
        assert!(other.isFirstResponder());

        view.set_keyboard_visible(true);
        view.ivars().keyboard_eligible.set(true);
        assert!(view.becomeFirstResponder());
        // A temporary lack of an eligible handler during reconciliation must
        // not discard a still-pending application request to show the keyboard.
        view.reconcile_text_input(sel!(reconcileTextInput));
        assert!(!view.isFirstResponder());
        assert!(view.ivars().keyboard_desired.get());
        // Resigning an already inactive view must not cancel a queued request.
        view.resignFirstResponder();
        assert!(view.ivars().keyboard_desired.get());
        window.setHidden(true);
    }

    fn stale_native_objects_test(main_thread: MainThreadMarker) {
        let view = TextInputView::new(CGRect::ZERO, main_thread);
        let mut fields = slotmap::SlotMap::<gpui::FocusId, ()>::with_key();
        let first = fields.insert(());
        let second = fields.insert(());
        view.set_input_field(Some(first));
        let old_start = view.beginningOfDocument();
        let old_range = view.new_range(1..3);
        assert_eq!(view.validated_range(&old_range), Some(1..3));
        assert!(contains_range(&(0..4), &(1..3)));

        // Both documents have the same UTF-16 extent: bounds checks alone
        // cannot distinguish the old A range from a valid B range.
        view.set_input_field(Some(second));
        assert_eq!(
            view.validated_range(&old_range),
            None,
            "A range must be rejected immediately on switching to equally-sized B"
        );
        assert!(
            view.textRangeFromPosition_toPosition(&old_start, &view.endOfDocument())
                .is_none(),
            "the native protocol must reject a stale position before reconciliation"
        );
        let fresh_start = view.beginningOfDocument();
        let fresh_range = view.new_range(1..3);
        assert_eq!(view.validated_offset(&fresh_start), Some(0));
        assert_eq!(view.validated_range(&fresh_range), Some(1..3));
        assert_eq!(view.validated_offset(&old_range.start()), None);
        assert_eq!(view.validated_offset(&old_range.end()), None);
        assert_eq!(
            view.comparePosition_toPosition(&old_range.start(), &fresh_start),
            NSComparisonResult::Same
        );
        assert_eq!(
            view.offsetFromPosition_toPosition(&old_range.start(), &fresh_start),
            0
        );
        assert!(
            view.positionWithinRange_farthestInDirection(&old_range, UITextLayoutDirection::Right)
                .is_none()
        );
        assert!(
            view.positionWithinRange_farthestInDirection(
                &fresh_range,
                UITextLayoutDirection::Right
            )
            .is_some()
        );
        assert!(
            view.positionFromPosition_inDirection_offset(
                &old_start,
                UITextLayoutDirection::Down,
                1
            )
            .is_none()
        );
        assert!(
            view.textRangeFromPosition_toPosition(&fresh_start, &view.endOfDocument())
                .is_some()
        );
        view.set_input_field(Some(first));
        assert_eq!(
            view.validated_range(&old_range),
            None,
            "A→B→A must not revive A objects"
        );
        assert_eq!(view.validated_offset(&old_start), None);
        let returned_start = view.beginningOfDocument();
        let returned_range = view.new_range(1..3);
        view.set_input_field(Some(first));
        view.state_changed(TextInputStateChange::ContentChanged);
        assert_eq!(view.validated_offset(&returned_start), Some(0));
        assert_eq!(view.validated_range(&returned_range), Some(1..3));
        view.state_changed(TextInputStateChange::FocusLost);
        assert_eq!(view.validated_offset(&returned_start), None);
        assert_eq!(view.validated_range(&returned_range), None);
        let foreign = TextInputView::new(CGRect::ZERO, main_thread);
        assert_eq!(foreign.validated_offset(&view.beginningOfDocument()), None);
        assert_eq!(foreign.validated_range(&view.new_range(1..3)), None);
        assert!(
            foreign
                .textRangeFromPosition_toPosition(
                    &view.beginningOfDocument(),
                    &foreign.endOfDocument()
                )
                .is_none()
        );
    }

    #[allow(
        dead_code,
        reason = "called by the main-thread integration-test harness"
    )]
    pub(crate) fn stale_objects_do_not_route_to_handler(
        main_thread: MainThreadMarker,
        handler_queries: impl Fn() -> usize,
    ) {
        let view = TextInputView::new(CGRect::ZERO, main_thread);
        let mut fields = slotmap::SlotMap::<gpui::FocusId, ()>::with_key();
        view.set_input_field(Some(fields.insert(())));
        let old_range = view.new_range(1..3);
        let old_position = old_range.start();
        view.set_input_field(Some(fields.insert(())));
        let queries_before = handler_queries();
        let replacement = NSString::from_str("x");
        view.replaceRange_withText(&old_range, &replacement);
        view.setSelectedTextRange(Some(&old_range));
        assert!(view.textInRange(&old_range).is_none());
        assert_eq!(view.firstRectForRange(&old_range), CGRect::ZERO);
        assert_eq!(view.caretRectForPosition(&old_position), CGRect::ZERO);
        assert!(view.selectionRectsForRange(&old_range).is_empty());
        assert!(view.positionFromPosition_offset(&old_position, 1).is_none());
        assert!(
            view.characterRangeByExtendingPosition_inDirection(
                &old_position,
                UITextLayoutDirection::Right
            )
            .is_none()
        );
        assert!(
            view.closestPositionToPoint_withinRange(CGPoint::ZERO, &old_range)
                .is_none()
        );
        assert_eq!(
            handler_queries(),
            queries_before,
            "stale mutations and reads must be rejected before resolving B's handler"
        );

        // The fixture has no GPUI document, but counts attempts to resolve one.
        // Fresh mutations must reach that boundary, so an absent-handler no-op
        // cannot make the stale-object assertion pass vacuously.
        let fresh_range = view.new_range(1..3);
        view.replaceRange_withText(&fresh_range, &replacement);
        assert_eq!(handler_queries(), queries_before + 1);
        view.setSelectedTextRange(Some(&fresh_range));
        assert_eq!(handler_queries(), queries_before + 2);
    }

    #[test]
    fn utf16_ranges_and_offsets() {
        assert!(contains_range(&(4..8), &(4..4)));
        assert!(contains_range(&(4..8), &(8..8)));
        assert!(!contains_range(&(4..8), &(3..5)));
        assert!(!contains_range(&(4..8), &(7..9)));
        let reversed_range = Range { start: 6, end: 5 };
        assert!(!contains_range(&(4..8), &reversed_range));
        let length = "a😀e\u{301}".encode_utf16().count();
        assert_eq!(length, 5);
        assert_eq!(checked_range(1, 2, length), Some(1..3));
        assert_eq!(checked_range(length, 0, length), Some(length..length));
        assert_eq!(checked_range(usize::MAX, 1, length), None);
        assert_eq!(checked_range(4, 2, length), None);
        assert_eq!(checked_offset(3, -2, length), Some(1));
        assert_eq!(checked_offset(0, -1, length), None);
        assert_eq!(checked_offset(length, 1, length), None);
        assert_eq!(checked_offset(0, isize::MIN, length), None);
    }
}
