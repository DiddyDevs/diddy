//! The `UITextField`s over the fields of a sign-in; [`crate::form`] says why and decides.
#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;

use diddy_ui::native::{self, FieldKind, FormField};
use gpui::{AsyncApp, TextInputAction};
use gpui_platform_ios::ios;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::NSString;
use objc2_ui_kit::{
    UIColor, UIControlEvents, UIEvent, UIKeyboardAppearance, UIReturnKeyType,
    UITextAutocapitalizationType, UITextAutocorrectionType, UITextBorderStyle, UITextField,
    UITextFieldDelegate, UITextInput, UITextInputTraits, UITextSpellCheckingType,
};

use crate::form::{Drawn, Form, Order};
use crate::system;

#[derive(Default)]
struct Fields {
    form: Form,
    views: HashMap<u64, Retained<Field>>,
    delegate: Option<Retained<Delegate>>,
}

thread_local! {
    static FIELDS: RefCell<Fields> = RefCell::default();
    static APP: RefCell<Option<AsyncApp>> = const { RefCell::new(None) };
    /// The app changes the fields itself: what iOS tells of it is no news.
    static WRITING: Cell<bool> = const { Cell::new(false) };
}

struct FieldState {
    id: u64,
    /// What it was set up for.
    kind: Cell<Option<FieldKind>>,
}

define_class!(
    #[unsafe(super = UITextField)]
    #[thread_kind = MainThreadOnly]
    #[name = "DiddyFormField"]
    #[ivars = FieldState]
    struct Field;

    impl Field {
        /// Fingers reach what Diddy draws underneath.
        #[unsafe(method(pointInside:withEvent:))]
        fn point_inside(&self, _point: CGPoint, _event: Option<&UIEvent>) -> bool {
            false
        }

        #[unsafe(method(changed))]
        fn changed(&self) {
            typed(self);
        }
    }
);

define_class!(
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "DiddyFormDelegate"]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl UITextFieldDelegate for Delegate {
        #[unsafe(method(textFieldDidBeginEditing:))]
        fn began(&self, field: &UITextField) {
            let Some(field) = own(field) else { return };
            let id = field.ivars().id;
            if WRITING.get() {
                return;
            }
            if FIELDS.with_borrow_mut(|fields| fields.form.began(id)) {
                ios::keyboard_field_began(&field.clone().into_super());
                tell(move |cx| native::focus_field(id, cx));
            }
        }

        #[unsafe(method(textFieldDidEndEditing:))]
        fn ended(&self, field: &UITextField) {
            if !WRITING.get() {
                ios::keyboard_field_ended(field);
            }
        }

        #[unsafe(method(textFieldDidChangeSelection:))]
        fn selected(&self, field: &UITextField) {
            if let Some(field) = own(field) {
                typed(&field);
            }
        }

        #[unsafe(method(textFieldShouldReturn:))]
        fn returned(&self, field: &UITextField) -> bool {
            if let Some(field) = own(field) {
                let id = field.ivars().id;
                tell(move |cx| native::enter_field(id, cx));
            }
            false
        }
    }
);

fn own(field: &UITextField) -> Option<Retained<Field>> {
    objc2::Message::retain(field).downcast::<Field>().ok()
}

fn tell(change: impl FnOnce(&mut gpui::App)) {
    // iOS calls from its run loop, where the app is not busy.
    let app = APP.with_borrow(Clone::clone);
    if let Some(app) = app {
        app.update(change);
    }
}

fn typed(field: &Field) {
    if WRITING.get() {
        return;
    }
    let id = field.ivars().id;
    let text = field
        .text()
        .map(|text| text.to_string())
        .unwrap_or_default();
    let selection = selection(field).unwrap_or_else(|| {
        let end = text.encode_utf16().count();
        end..end
    });
    if FIELDS.with_borrow_mut(|fields| fields.form.typed(id, &text, selection.clone())) {
        tell(move |cx| native::type_into_field(id, &text, selection, cx));
    }
}

fn selection(field: &Field) -> Option<Range<usize>> {
    let selected = field.selectedTextRange()?;
    let offset =
        |position: &_| field.offsetFromPosition_toPosition(&field.beginningOfDocument(), position);
    let (start, end) = (offset(&*selected.start()), offset(&*selected.end()));
    Some(usize::try_from(start).ok()?..usize::try_from(end).ok()?)
}

/// Starts to follow the fields of the app.
pub fn init(cx: &gpui::App) {
    APP.set(Some(cx.to_async()));
}

/// The app was drawn with these fields of a sign-in, none for any other screen.
pub fn drawn(fields: &[FormField]) {
    let drawn: Vec<Drawn> = fields
        .iter()
        .map(|field| Drawn {
            id: field.id,
            text: field.text.to_string(),
            selection: field.selection.clone(),
            focused: field.focused,
        })
        .collect();
    let orders = FIELDS.with_borrow_mut(|fields| fields.form.drawn(&drawn));
    WRITING.set(true);
    for order in orders {
        carry_out(order, fields);
    }
    for field in fields {
        if let Some(view) = view(field.id) {
            place(&view, field);
        }
    }
    WRITING.set(false);
}

fn view(id: u64) -> Option<Retained<Field>> {
    FIELDS.with_borrow(|fields| fields.views.get(&id).cloned())
}

fn carry_out(order: Order, fields: &[FormField]) {
    match order {
        Order::Add(id) => {
            if let Some(field) = fields.iter().find(|field| field.id == id) {
                add(field);
            }
        }
        Order::Remove(id) => {
            let view = FIELDS.with_borrow_mut(|fields| fields.views.remove(&id));
            if let Some(view) = view {
                view.removeFromSuperview();
            }
        }
        Order::Write { id, text } => {
            if let Some(view) = view(id) {
                view.setText(Some(&NSString::from_str(&text)));
            }
        }
        Order::Select { id, selection } => {
            if let Some(view) = view(id) {
                select(&view, selection);
            }
        }
        Order::Focus(id) => {
            ios::set_keyboard_field(id.and_then(view).map(Retained::into_super));
        }
    }
}

fn select(view: &Field, selection: Range<usize>) {
    let start = view.beginningOfDocument();
    let at =
        |offset: usize| view.positionFromPosition_offset(&start, isize::try_from(offset).ok()?);
    if let (Some(from), Some(to)) = (at(selection.start), at(selection.end)) {
        let range = view.textRangeFromPosition_toPosition(&from, &to);
        view.setSelectedTextRange(range.as_deref());
    }
}

fn add(field: &FormField) {
    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    let Some(parent) = system::key_window(main)
        .and_then(|window| window.rootViewController())
        .and_then(|controller| controller.view())
    else {
        return;
    };
    let view = Field::alloc(main).set_ivars(FieldState {
        id: field.id,
        kind: Cell::new(None),
    });
    let view: Retained<Field> = unsafe { msg_send![super(view), initWithFrame: frame(field)] };
    let clear = UIColor::clearColor();
    view.setBorderStyle(UITextBorderStyle::None);
    view.setBackgroundColor(Some(&clear));
    view.setTextColor(Some(&clear));
    // SAFETY: a colour of UIKit.
    unsafe { view.setTintColor(Some(&clear)) };
    let label = NSString::from_str(&field.label);
    // SAFETY: every view has this property.
    let () = unsafe { msg_send![&*view, setAccessibilityLabel: &*label] };
    let delegate = FIELDS.with_borrow_mut(|fields| {
        fields
            .delegate
            .get_or_insert_with(|| {
                let delegate = Delegate::alloc(main).set_ivars(());
                unsafe { msg_send![super(delegate), init] }
            })
            .clone()
    });
    // SAFETY: the delegate lives as long as the app, and the view is its own target.
    unsafe {
        view.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        let target: &AnyObject = &view;
        view.addTarget_action_forControlEvents(
            Some(target),
            sel!(changed),
            UIControlEvents::EditingChanged,
        );
    }
    parent.addSubview(&view);
    FIELDS.with_borrow_mut(|fields| fields.views.insert(field.id, view));
}

fn frame(field: &FormField) -> CGRect {
    let bounds = field.bounds;
    CGRect::new(
        CGPoint::new(bounds.origin.x.into(), bounds.origin.y.into()),
        CGSize::new(bounds.size.width.into(), bounds.size.height.into()),
    )
}

/// Where it is and what it takes, only where that differs: some of it makes iOS build the
/// keyboard anew.
fn place(view: &Field, field: &FormField) {
    let frame = frame(field);
    if view.frame() != frame {
        view.setFrame(frame);
    }
    if view.isSecureTextEntry() != field.secret {
        view.setSecureTextEntry(field.secret);
    }
    let kind = system::field(field.kind);
    if view.ivars().kind.replace(Some(field.kind)) != Some(field.kind) {
        view.setTextContentType(ios::content_type(kind));
        view.setAutocorrectionType(UITextAutocorrectionType::No);
        view.setSpellCheckingType(UITextSpellCheckingType::No);
        view.setAutocapitalizationType(UITextAutocapitalizationType::None);
        view.setKeyboardType(ios::keyboard_type(kind));
    }
    let look = if ios::is_dark() {
        UIKeyboardAppearance::Dark
    } else {
        UIKeyboardAppearance::Light
    };
    if view.keyboardAppearance() != look {
        view.setKeyboardAppearance(look);
    }
    let action = match field.action {
        TextInputAction::Next => UIReturnKeyType::Next,
        TextInputAction::Go => UIReturnKeyType::Go,
        _ => UIReturnKeyType::Done,
    };
    if view.returnKeyType() != action {
        view.setReturnKeyType(action);
    }
}
