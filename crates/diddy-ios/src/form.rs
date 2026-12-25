//! The fields of a sign-in as fields of iOS.
//!
//! A password manager only knows `UITextField`s: a view of our own that says it takes a password is
//! passed over, and while one fills in, iOS moves the keyboard from the name to the password by
//! itself. So each field of a sign-in has one lying over the place it is drawn at. It has the
//! keyboard and shows nothing; Diddy draws the text as ever, and the two tell each other what
//! changed. This says who is right; [`crate::form_fields`] does it.

use std::ops::Range;

/// A field of the app as it was drawn last. Ranges count UTF-16 units, as iOS does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drawn {
    pub id: u64,
    pub text: String,
    pub selection: Range<usize>,
    pub focused: bool,
}

/// What to do with the fields of iOS.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Order {
    Add(u64),
    Remove(u64),
    Write {
        id: u64,
        text: String,
    },
    Select {
        id: u64,
        selection: Range<usize>,
    },
    /// This field gets the keyboard whenever the app wants one, or none of them does.
    Focus(Option<u64>),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Field {
    id: u64,
    text: String,
    selection: Range<usize>,
}

/// What the fields of iOS hold, as far as we were told.
#[derive(Clone, Debug, Default)]
pub struct Form {
    fields: Vec<Field>,
    focused: Option<u64>,
}

impl Form {
    /// The app was drawn with these fields. It has heard all that was typed until then, so what
    /// differs is its own doing.
    pub fn drawn(&mut self, drawn: &[Drawn]) -> Vec<Order> {
        let mut orders = Vec::new();
        self.fields.retain(|field| {
            let stays = drawn.iter().any(|drawn| drawn.id == field.id);
            if !stays {
                orders.push(Order::Remove(field.id));
            }
            stays
        });
        for new in drawn {
            if !self.fields.iter().any(|field| field.id == new.id) {
                self.fields.push(Field {
                    id: new.id,
                    ..Field::default()
                });
                orders.push(Order::Add(new.id));
            }
            let Some(field) = self.field(new.id) else {
                continue;
            };
            let rewritten = field.text != new.text;
            if rewritten {
                field.text.clone_from(&new.text);
                orders.push(Order::Write {
                    id: new.id,
                    text: new.text.clone(),
                });
            }
            // iOS puts the cursor behind a new text.
            if rewritten || field.selection != new.selection {
                field.selection = new.selection.clone();
                orders.push(Order::Select {
                    id: new.id,
                    selection: new.selection.clone(),
                });
            }
        }
        let focused = drawn
            .iter()
            .find(|field| field.focused)
            .map(|field| field.id);
        if self.focused != focused {
            self.focused = focused;
            orders.push(Order::Focus(focused));
        }
        orders
    }

    /// iOS changed the text or the cursor of a field: somebody typed, or a password manager
    /// filled it in. Whether that is news for the app.
    pub fn typed(&mut self, id: u64, text: &str, selection: Range<usize>) -> bool {
        let Some(field) = self.field(id) else {
            return false;
        };
        if field.text == text && field.selection == selection {
            return false;
        }
        text.clone_into(&mut field.text);
        field.selection = selection;
        true
    }

    /// iOS gave a field the keyboard. Whether the app has to focus it.
    pub fn began(&mut self, id: u64) -> bool {
        if self.field(id).is_none() || self.focused == Some(id) {
            return false;
        }
        self.focused = Some(id);
        true
    }

    fn field(&mut self, id: u64) -> Option<&mut Field> {
        self.fields.iter_mut().find(|field| field.id == id)
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    fn drawn(id: u64, text: &str, focused: bool) -> Drawn {
        let end = text.encode_utf16().count();
        Drawn {
            id,
            text: text.to_owned(),
            selection: end..end,
            focused,
        }
    }

    #[test]
    fn both_fields_of_a_sign_in_are_there_from_the_start() {
        let mut form = Form::default();
        let orders = form.drawn(&[drawn(1, "", true), drawn(2, "", false)]);
        assert_eq!(
            orders,
            [Order::Add(1), Order::Add(2), Order::Focus(Some(1))]
        );
        assert_eq!(form.drawn(&[drawn(1, "", true), drawn(2, "", false)]), []);
        assert_eq!(
            form.drawn(&[]),
            [Order::Remove(1), Order::Remove(2), Order::Focus(None)]
        );
    }

    #[test]
    fn what_was_typed_is_not_written_back() {
        let mut form = Form::default();
        form.drawn(&[drawn(1, "", true)]);
        assert!(form.typed(1, "ä😀", 3..3));
        assert_eq!(form.drawn(&[drawn(1, "ä😀", true)]), []);
        assert!(!form.typed(1, "ä😀", 3..3));
    }

    #[test]
    fn what_the_app_changes_is_written_with_its_cursor() {
        let mut form = Form::default();
        form.drawn(&[drawn(1, "a b", true)]);
        assert_eq!(
            form.drawn(&[drawn(1, "ab", true)]),
            [
                Order::Write {
                    id: 1,
                    text: "ab".into()
                },
                Order::Select {
                    id: 1,
                    selection: 2..2
                }
            ]
        );
    }

    #[test]
    fn a_password_manager_moves_on_to_the_next_field() {
        let mut form = Form::default();
        form.drawn(&[drawn(1, "", true), drawn(2, "", false)]);
        assert!(form.typed(1, "ava", 3..3));
        assert!(form.began(2));
        assert!(!form.began(2));
        assert!(form.typed(2, "secret", 6..6));
        let orders = form.drawn(&[drawn(1, "ava", false), drawn(2, "secret", true)]);
        assert_eq!(orders, []);
        assert!(!form.typed(7, "gone", 4..4) && !form.began(7));
    }
}
