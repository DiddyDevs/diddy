//! The order of what a space lists, and what to write to move one of them.
//!
//! The specification: an `order` is 1 to 50 printable ASCII characters
//! (`0x20` to `0x7E`), compared byte by byte. Children with a valid one come
//! first; the rest follow by the time of their `m.space.child` event, ties by
//! room ID.

use serde_json::{Value, json};

/// The first and last character an order may use.
const LOWEST: u8 = 0x20;
const HIGHEST: u8 = 0x7e;
const DIGITS: u128 = (HIGHEST - LOWEST + 1) as u128;
/// The longest order the specification allows.
const MAX_LEN: usize = 50;
/// The longest order made here: as many digits as the arithmetic holds.
const MAX_NEW_LEN: usize = 19;
/// How many values to leave between two new orders if a longer one can, so
/// later moves fit in between without rewriting others.
const ROOM: u128 = 8;

/// A room or sub-space moved within a space, or into another one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpaceMove {
    pub child_id: String,
    /// The space that lists it now.
    pub from: String,
    /// The space to list it in; the same one to only reorder.
    pub to: String,
    /// The child of `to` it goes after; `None` for the first place.
    pub after: Option<String>,
}

/// What the user may change of what a move touches.
#[derive(Clone, Copy, Debug)]
pub struct MoveRights {
    pub edit_from: bool,
    pub edit_to: bool,
    /// The room lets members of spaces in and would need its list changed.
    pub needs_join_rules: bool,
    pub edit_join_rules: bool,
}

/// Why a move is refused, worded for the user.
pub fn move_refusal(rights: MoveRights) -> Option<&'static str> {
    if !rights.edit_to {
        Some(diddy_i18n::t!("You are not allowed to change this space."))
    } else if !rights.edit_from {
        Some(diddy_i18n::t!(
            "You are not allowed to take this out of its space."
        ))
    } else if rights.needs_join_rules && !rights.edit_join_rules {
        Some(diddy_i18n::t!(
            "Access to this room depends on its space, and you may not change it."
        ))
    } else {
        None
    }
}

/// The join rules of a room that moves from `from` to `to`, if they say who
/// gets in by naming spaces: members of the new space instead of the old.
pub fn moved_join_rules(content: &Value, from: &str, to: &str) -> Option<Value> {
    let rule = content.get("join_rule")?.as_str()?;
    if !matches!(rule, "restricted" | "knock_restricted") {
        return None;
    }
    let mut allow: Vec<Value> = content
        .get("allow")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    allow.retain(|rule| {
        let room = rule.get("room_id").and_then(Value::as_str);
        room != Some(from) && room != Some(to)
    });
    allow.push(json!({ "type": "m.room_membership", "room_id": to }));
    let mut content = content.clone();
    content["allow"] = Value::Array(allow);
    Some(content)
}

/// What decides where a child is listed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChildOrder {
    pub id: String,
    pub order: Option<String>,
    /// When the `m.space.child` event was sent, in milliseconds.
    pub sent: u64,
}

impl ChildOrder {
    /// The order, if the specification lets it count.
    fn valid_order(&self) -> Option<&str> {
        self.order.as_deref().filter(|order| {
            (1..=MAX_LEN).contains(&order.len())
                && order.bytes().all(|b| (LOWEST..=HIGHEST).contains(&b))
        })
    }
}

/// Sorts children the way every client lists them.
pub fn sort_children(children: &mut [ChildOrder]) {
    children.sort_by(|a, b| {
        let key = |child: &ChildOrder| {
            let order = child.valid_order().map(str::to_owned);
            // Without an order the time of the event counts, with one the
            // order alone, then the ID.
            let sent = if order.is_none() { child.sent } else { 0 };
            (order.is_none(), order, sent, child.id.clone())
        };
        key(a).cmp(&key(b))
    });
}

/// The orders to write so that `moved` comes right after `after`, or first
/// without one: `(child ID, new order)`, as few as will do. `moved` need not
/// be listed yet. `None` if `after` is not listed.
pub fn plan_move(
    children: &[ChildOrder],
    moved: &str,
    after: Option<&str>,
) -> Option<Vec<(String, String)>> {
    let mut sorted = children.to_vec();
    sort_children(&mut sorted);
    let was = sorted.iter().position(|child| child.id == moved);
    sorted.retain(|child| child.id != moved);
    let at = match after {
        Some(after) => sorted.iter().position(|child| child.id == after)? + 1,
        None => 0,
    };
    if was == Some(at) {
        return Some(Vec::new());
    }
    sorted.insert(
        at,
        ChildOrder {
            id: moved.to_owned(),
            ..ChildOrder::default()
        },
    );
    // Ordered children come before the rest, so everything up to the moved
    // one needs an order. Further down the ones that have one keep it.
    let ordered = sorted
        .iter()
        .rposition(|child| child.valid_order().is_some())
        .map_or(0, |last| last + 1);
    let count = ordered.max(at + 1);
    let affected = &sorted[..count];
    let orders = new_orders(affected)?;
    Some(
        affected
            .iter()
            .zip(orders)
            .filter(|(child, order)| child.order.as_deref() != Some(order.as_str()))
            .map(|(child, order)| (child.id.clone(), order))
            .collect(),
    )
}

/// An ascending order for each child, keeping those that already ascend.
fn new_orders(children: &[ChildOrder]) -> Option<Vec<String>> {
    let mut kept: Vec<Option<&str>> = Vec::with_capacity(children.len());
    let mut last = "";
    for child in children {
        let order = child.valid_order().filter(|order| *order > last);
        last = order.unwrap_or(last);
        kept.push(order);
    }
    let mut orders: Vec<String> = Vec::with_capacity(children.len());
    let mut index = 0;
    while index < kept.len() {
        if let Some(order) = kept[index] {
            orders.push(order.to_owned());
            index += 1;
            continue;
        }
        let gap = kept[index..].iter().take_while(|o| o.is_none()).count();
        let low = orders.last().map_or("", String::as_str);
        let high = kept.get(index + gap).copied().flatten();
        match between(low, high, gap) {
            Some(new) => orders.extend(new),
            // Neighbours with nothing between them: number all of them anew.
            None => return between("", None, children.len()),
        }
        index += gap;
    }
    Some(orders)
}

/// `count` orders above `low` and below `high`, evenly spread and as short as
/// leaves room. `None` if there is no such thing.
fn between(low: &str, high: Option<&str>, count: usize) -> Option<Vec<String>> {
    // The first `len` characters as a number; a missing one is the lowest.
    let value = |text: &str, len: usize| {
        (0..len).fold(0u128, |value, i| {
            let digit = text.as_bytes().get(i).map_or(0, |b| u128::from(b - LOWEST));
            value * DIGITS + digit
        })
    };
    let text = |mut value: u128, len: usize| {
        let mut bytes = vec![LOWEST; len];
        for byte in bytes.iter_mut().rev() {
            // The remainder is below 95, so it fits.
            *byte = LOWEST + (value % DIGITS) as u8;
            value /= DIGITS;
        }
        // Trailing lowest characters would leave no room below.
        while bytes.last() == Some(&LOWEST) {
            bytes.pop();
        }
        String::from_utf8_lossy(&bytes).into_owned()
    };
    let parts = count as u128 + 1;
    (1..=MAX_NEW_LEN).find_map(|len| {
        let from = value(low, len);
        let to = high.map_or(DIGITS.pow(len as u32), |high| value(high, len));
        let step = to.checked_sub(from)? / parts;
        if step == 0 || (step < ROOM && len < MAX_NEW_LEN) {
            return None;
        }
        let orders: Vec<String> = (1..parts).map(|n| text(from + step * n, len)).collect();
        let ascending = std::iter::once(low)
            .chain(orders.iter().map(String::as_str))
            .chain(high)
            .collect::<Vec<_>>()
            .windows(2)
            .all(|pair| pair[0] < pair[1]);
        ascending.then_some(orders)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn child(id: &str, order: Option<&str>, sent: u64) -> ChildOrder {
        ChildOrder {
            id: id.into(),
            order: order.map(str::to_owned),
            sent,
        }
    }

    fn ids(children: &[ChildOrder]) -> Vec<&str> {
        children.iter().map(|child| child.id.as_str()).collect()
    }

    /// Applies a plan and returns the resulting order and how much it wrote.
    fn moved(children: &[ChildOrder], id: &str, after: Option<&str>) -> (Vec<String>, usize) {
        let writes = plan_move(children, id, after).unwrap();
        let mut result = children.to_vec();
        if !result.iter().any(|child| child.id == id) {
            result.push(child(id, None, 999));
        }
        for (id, order) in &writes {
            let child = result.iter_mut().find(|child| child.id == *id).unwrap();
            assert!(child.order.as_ref() != Some(order));
            child.order = Some(order.clone());
            assert!(child.valid_order().is_some(), "invalid order {order:?}");
        }
        sort_children(&mut result);
        (
            result.into_iter().map(|child| child.id).collect(),
            writes.len(),
        )
    }

    #[test]
    fn ordered_children_come_first_then_by_time_and_id() {
        let mut children = [
            child("late", None, 20),
            child("b", Some("b"), 1),
            child("early", None, 10),
            child("a", Some("a"), 30),
            child("tie-b", None, 15),
            child("tie-a", None, 15),
            // Not printable ASCII, empty and too long do not count.
            child("umlaut", Some("ä"), 40),
            child("empty", Some(""), 41),
            child("long", Some(&"a".repeat(51)), 42),
        ];
        sort_children(&mut children);
        assert_eq!(
            ids(&children),
            [
                "a", "b", "early", "tie-a", "tie-b", "late", "umlaut", "empty", "long"
            ]
        );
    }

    #[test]
    fn moving_between_ordered_children_writes_only_the_moved_one() {
        let children = [
            child("a", Some("d"), 0),
            child("b", Some("m"), 0),
            child("c", Some("t"), 0),
        ];
        assert_eq!(
            moved(&children, "c", Some("a")),
            (vec!["a".into(), "c".into(), "b".into()], 1)
        );
        assert_eq!(
            moved(&children, "c", None),
            (vec!["c".into(), "a".into(), "b".into()], 1)
        );
        assert_eq!(
            moved(&children, "a", Some("c")),
            (vec!["b".into(), "c".into(), "a".into()], 1)
        );
    }

    #[test]
    fn staying_in_place_writes_nothing() {
        let children = [child("a", Some("d"), 0), child("b", Some("m"), 0)];
        assert_eq!(plan_move(&children, "a", None), Some(vec![]));
        assert_eq!(plan_move(&children, "b", Some("a")), Some(vec![]));
        assert_eq!(plan_move(&children, "b", Some("gone")), None);
    }

    #[test]
    fn unordered_children_above_get_an_order_those_below_do_not() {
        let children = [
            child("a", None, 1),
            child("b", None, 2),
            child("c", None, 3),
            child("d", None, 4),
        ];
        // First place: only the moved one needs an order.
        assert_eq!(
            moved(&children, "c", None),
            (vec!["c".into(), "a".into(), "b".into(), "d".into()], 1)
        );
        // After "a": "a" and the moved one.
        assert_eq!(
            moved(&children, "d", Some("a")),
            (vec!["a".into(), "d".into(), "b".into(), "c".into()], 2)
        );
    }

    #[test]
    fn a_child_new_to_the_space_is_placed() {
        let children = [child("a", Some("d"), 0), child("b", None, 1)];
        assert_eq!(
            moved(&children, "new", Some("a")),
            (vec!["a".into(), "new".into(), "b".into()], 1)
        );
        assert_eq!(moved(&[], "new", None), (vec!["new".into()], 1));
    }

    #[test]
    fn neighbours_with_nothing_between_them_are_numbered_anew() {
        // Nothing sorts between "a" and "a ", nor between equal orders.
        for (first, second) in [("a", "a "), ("a", "a")] {
            let children = [
                child("a", Some(first), 0),
                child("b", Some(second), 0),
                child("c", Some("z"), 0),
            ];
            let (result, _) = moved(&children, "c", Some("a"));
            assert_eq!(result, ["a", "c", "b"]);
        }
    }

    #[test]
    fn there_is_room_after_the_last_and_between_close_ones() {
        let children = [child("a", Some("~"), 0), child("b", Some("c"), 0)];
        assert_eq!(moved(&children, "b", Some("a")).0, ["a", "b"]);
        let children = [
            child("a", Some("a"), 0),
            child("b", Some("b"), 0),
            child("c", Some("c"), 0),
        ];
        assert_eq!(
            moved(&children, "c", Some("a")),
            (vec!["a".into(), "c".into(), "b".into()], 1)
        );
    }

    #[test]
    fn moving_again_and_again_keeps_working() {
        let mut children: Vec<ChildOrder> =
            (0..6).map(|n| child(&format!("r{n}"), None, n)).collect();
        for round in 0..200 {
            sort_children(&mut children);
            // Always squeeze the last one in behind the first.
            let first = children[0].id.clone();
            let last = children[5].id.clone();
            let writes = plan_move(&children, &last, Some(&first)).unwrap();
            for (id, order) in writes {
                children.iter_mut().find(|c| c.id == id).unwrap().order = Some(order);
            }
            sort_children(&mut children);
            assert_eq!(children[0].id, first, "round {round}");
            assert_eq!(children[1].id, last, "round {round}");
        }
    }

    #[test]
    fn moving_needs_the_right_to_both_spaces() {
        let all = MoveRights {
            edit_from: true,
            edit_to: true,
            needs_join_rules: true,
            edit_join_rules: true,
        };
        assert_eq!(move_refusal(all), None);
        assert!(
            move_refusal(MoveRights {
                edit_to: false,
                ..all
            })
            .is_some()
        );
        assert!(
            move_refusal(MoveRights {
                edit_from: false,
                ..all
            })
            .is_some()
        );
        assert!(
            move_refusal(MoveRights {
                edit_join_rules: false,
                ..all
            })
            .is_some()
        );
        // Only matters if they have to change.
        assert_eq!(
            move_refusal(MoveRights {
                needs_join_rules: false,
                edit_join_rules: false,
                ..all
            }),
            None
        );
    }

    #[test]
    fn restricted_rooms_follow_their_space() {
        let rules = json!({
            "join_rule": "restricted",
            "allow": [
                { "type": "m.room_membership", "room_id": "!old" },
                { "type": "m.room_membership", "room_id": "!other" },
            ],
        });
        assert_eq!(
            moved_join_rules(&rules, "!old", "!new"),
            Some(json!({
                "join_rule": "restricted",
                "allow": [
                    { "type": "m.room_membership", "room_id": "!other" },
                    { "type": "m.room_membership", "room_id": "!new" },
                ],
            }))
        );
        assert_eq!(
            moved_join_rules(&json!({ "join_rule": "invite" }), "!old", "!new"),
            None
        );
    }

    #[test]
    fn new_orders_are_short() {
        assert_eq!(between("", None, 3).unwrap(), ["7", "N", "e"]);
        assert_eq!(between("a", Some("b"), 1).unwrap().len(), 1);
        assert!(between("a", Some("b"), 1).unwrap()[0].len() == 2);
        assert_eq!(between("b", Some("a"), 1), None);
    }
}
