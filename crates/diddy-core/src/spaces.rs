//! Space hierarchy as plain data.
//!
//! The service reads `m.space.child` events from the local store and hands
//! them to [`build_spaces`], which has no matrix-sdk dependency so the tricky
//! parts (ordering, dangling children, cycles) are unit-testable.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::child_order::{ChildOrder, sort_children};
use crate::events::SpaceSummary;

/// A joined space and the children it advertises, as read from its state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawSpace {
    pub id: String,
    pub name: String,
    pub avatar_url: Option<String>,
    pub topic: Option<String>,
    pub children: Vec<RawChild>,
    /// The rooms and spaces it listed once and does not any more.
    pub removed: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawChild {
    pub id: String,
    /// The `order` of the `m.space.child` event.
    pub order: Option<String>,
    /// When the `m.space.child` event was sent, in milliseconds.
    pub sent: u64,
}

/// Puts a room that was replaced where its space lists the new one, until the
/// user has joined that: otherwise the room they know would leave the space the
/// moment somebody upgrades it. `successors` has the new room of each joined
/// room that was replaced. Only a room the space listed itself gets the place,
/// as anybody can say of their room that it was replaced by one of the space.
pub fn keep_places(
    spaces: &mut [RawSpace],
    joined: impl Fn(&str) -> bool,
    successors: &BTreeMap<String, String>,
) {
    for space in spaces {
        for (old, new) in successors {
            if !joined(new)
                && space.removed.contains(old)
                && let Some(child) = space.children.iter_mut().find(|child| child.id == *new)
            {
                child.id.clone_from(old);
            }
        }
    }
}

/// Builds the joined spaces with ordered children and cleaned-up parents.
///
/// `rooms` are the ids of all joined non-space rooms. Children that are neither
/// in `rooms` nor a joined space (not joined, unknown) are dropped, since the
/// UI could not show them anyway.
///
/// Servers do not stop clients from creating cycles (A contains B contains A).
/// Edges that would close a cycle are removed, so the result is always a DAG
/// and every space is reachable from a top-level one.
///
/// The result is sorted by name, then id.
pub fn build_spaces(raw: Vec<RawSpace>, rooms: &HashSet<String>) -> Vec<SpaceSummary> {
    let space_ids: HashSet<&str> = raw.iter().map(|space| space.id.as_str()).collect();

    // Ordered, de-duplicated children per space.
    let mut children: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for space in &raw {
        let mut kept: Vec<&RawChild> = space
            .children
            .iter()
            .filter(|child| {
                child.id != space.id
                    && (rooms.contains(&child.id) || space_ids.contains(child.id.as_str()))
            })
            .collect();
        // The order every client uses ([`sort_children`]): a valid `order`
        // first, the rest by when they were added, ties by room id.
        let mut orders: Vec<ChildOrder> = kept
            .iter()
            .map(|child| ChildOrder {
                id: child.id.clone(),
                order: child.order.clone(),
                sent: child.sent,
            })
            .collect();
        sort_children(&mut orders);
        let rank: HashMap<&str, usize> = orders
            .iter()
            .enumerate()
            .rev()
            .map(|(rank, child)| (child.id.as_str(), rank))
            .collect();
        kept.sort_by_key(|child| rank[child.id.as_str()]);
        let mut seen = HashSet::new();
        children.insert(
            space.id.as_str(),
            kept.into_iter()
                .filter(|child| seen.insert(child.id.as_str()))
                .map(|child| child.id.as_str())
                .collect(),
        );
    }

    let removed = back_edges(&children, &space_ids);

    let mut parents: HashMap<&str, BTreeSet<&str>> = HashMap::new();
    let mut summaries: Vec<SpaceSummary> = Vec::with_capacity(raw.len());
    for space in &raw {
        let kept: Vec<&str> = children[space.id.as_str()]
            .iter()
            .copied()
            .filter(|child| !removed.contains(&(space.id.as_str(), *child)))
            .collect();
        for &child in &kept {
            if space_ids.contains(child) {
                parents.entry(child).or_default().insert(space.id.as_str());
            }
        }
        summaries.push(SpaceSummary {
            id: space.id.clone(),
            name: space.name.clone(),
            avatar_url: space.avatar_url.clone(),
            topic: space.topic.clone(),
            parent_ids: Vec::new(),
            children: kept.into_iter().map(str::to_owned).collect(),
        });
    }
    for summary in &mut summaries {
        if let Some(parents) = parents.get(summary.id.as_str()) {
            summary.parent_ids = parents.iter().map(|id| id.to_string()).collect();
        }
    }

    summaries.sort_by(|a, b| {
        crate::service::cmp_ignore_case(&a.name, &b.name).then_with(|| a.id.cmp(&b.id))
    });
    summaries
}

/// For every non-space child, the ids of the spaces that list it directly.
pub fn parent_spaces_of(spaces: &[SpaceSummary]) -> HashMap<&str, Vec<String>> {
    let space_ids: HashSet<&str> = spaces.iter().map(|space| space.id.as_str()).collect();
    let mut parents: HashMap<&str, Vec<String>> = HashMap::new();
    for space in spaces {
        for child in &space.children {
            if !space_ids.contains(child.as_str()) {
                parents.entry(child).or_default().push(space.id.clone());
            }
        }
    }
    parents
}

/// Edges `(space, child)` found by a depth-first search that point to a space
/// still being visited, i.e. the ones that close a cycle.
///
/// Search starts at spaces without parents; whatever is left over is only
/// reachable through cycles, so it is started in id order. The result depends
/// only on the ids, never on event arrival order.
fn back_edges<'a>(
    children: &BTreeMap<&'a str, Vec<&'a str>>,
    space_ids: &HashSet<&'a str>,
) -> HashSet<(&'a str, &'a str)> {
    let has_parent: HashSet<&str> = children
        .values()
        .flatten()
        .copied()
        .filter(|child| space_ids.contains(child))
        .collect();

    let mut state: HashMap<&str, Visit> = HashMap::new();
    let mut removed = HashSet::new();
    let roots = children.keys().filter(|id| !has_parent.contains(**id));
    let rest = children.keys();
    for &start in roots.chain(rest) {
        if state.contains_key(start) {
            continue;
        }
        // Iterative so a hostile, very deep hierarchy cannot overflow the stack.
        state.insert(start, Visit::Open);
        let mut stack: Vec<(&str, usize)> = vec![(start, 0)];
        while let Some((node, next)) = stack.last_mut() {
            let node = *node;
            let Some(&child) = children.get(node).and_then(|list| list.get(*next)) else {
                state.insert(node, Visit::Done);
                stack.pop();
                continue;
            };
            *next += 1;
            if !space_ids.contains(child) {
                continue;
            }
            match state.get(child) {
                Some(Visit::Open) => {
                    removed.insert((node, child));
                }
                Some(Visit::Done) => {}
                None => {
                    state.insert(child, Visit::Open);
                    stack.push((child, 0));
                }
            }
        }
    }
    removed
}

#[derive(Clone, Copy)]
enum Visit {
    Open,
    Done,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn child(id: &str, order: Option<&str>) -> RawChild {
        RawChild {
            id: id.into(),
            order: order.map(Into::into),
            sent: 0,
        }
    }

    fn added(id: &str, order: Option<&str>, sent: u64) -> RawChild {
        RawChild {
            sent,
            ..child(id, order)
        }
    }

    fn space(id: &str, children: Vec<RawChild>) -> RawSpace {
        RawSpace {
            id: id.into(),
            name: id.trim_start_matches('!').into(),
            avatar_url: None,
            topic: None,
            children,
            removed: Vec::new(),
        }
    }

    fn rooms(ids: &[&str]) -> HashSet<String> {
        ids.iter().map(|id| id.to_string()).collect()
    }

    fn get<'a>(spaces: &'a [SpaceSummary], id: &str) -> &'a SpaceSummary {
        spaces.iter().find(|s| s.id == id).expect("space exists")
    }

    #[test]
    fn children_ordered_by_order_then_id() {
        let spaces = build_spaces(
            vec![space(
                "!s",
                vec![
                    child("!z", None),
                    child("!b", Some("b")),
                    child("!a", None),
                    child("!c", Some("a")),
                ],
            )],
            &rooms(&["!z", "!b", "!a", "!c"]),
        );
        assert_eq!(get(&spaces, "!s").children, ["!c", "!b", "!a", "!z"]);
    }

    #[test]
    fn unordered_children_follow_by_when_they_were_added() {
        let spaces = build_spaces(
            vec![space(
                "!s",
                vec![
                    added("!fahren", None, 50),
                    added("!looks", None, 40),
                    added("!call2", None, 20),
                    added("!chat", None, 30),
                    added("!call1", None, 10),
                    added("!bots", None, 60),
                    added("!pinned", Some("a"), 70),
                    added("!bad", Some("\u{7f}"), 5),
                ],
            )],
            &rooms(&[
                "!fahren", "!looks", "!call2", "!chat", "!call1", "!bots", "!pinned", "!bad",
            ]),
        );
        assert_eq!(
            get(&spaces, "!s").children,
            [
                "!pinned", "!bad", "!call1", "!call2", "!chat", "!looks", "!fahren", "!bots"
            ]
        );
    }

    #[test]
    fn dangling_duplicate_and_self_children_are_dropped() {
        let spaces = build_spaces(
            vec![space(
                "!s",
                vec![
                    child("!known", None),
                    child("!known", Some("x")),
                    child("!unknown", None),
                    child("!s", None),
                ],
            )],
            &rooms(&["!known"]),
        );
        assert_eq!(get(&spaces, "!s").children, ["!known"]);
    }

    #[test]
    fn a_replaced_room_keeps_its_place_until_the_new_one_is_joined() {
        let mut raw = [
            RawSpace {
                removed: vec!["!old".into(), "!gone".into()],
                ..space(
                    "!s",
                    vec![
                        child("!a", Some("a")),
                        child("!new", Some("b")),
                        child("!c", Some("c")),
                    ],
                )
            },
            space("!other", vec![child("!new", None)]),
        ];
        let successors = |old: &str| BTreeMap::from([(old.to_owned(), "!new".to_owned())]);
        let ids = |raw: &[RawSpace]| -> Vec<Vec<String>> {
            raw.iter()
                .map(|space| space.children.iter().map(|c| c.id.clone()).collect())
                .collect()
        };
        let before = ids(&raw);

        // Joined already, or a room the space has never heard of.
        keep_places(&mut raw, |id| id == "!new", &successors("!old"));
        assert_eq!(ids(&raw), before);
        keep_places(&mut raw, |_| false, &successors("!stranger"));
        assert_eq!(ids(&raw), before);

        keep_places(&mut raw, |_| false, &successors("!old"));
        assert_eq!(ids(&raw), [vec!["!a", "!old", "!c"], vec!["!new"]]);
    }

    #[test]
    fn nested_spaces_get_parents() {
        let spaces = build_spaces(
            vec![
                space("!top", vec![child("!sub", None), child("!r1", None)]),
                space("!sub", vec![child("!r2", None)]),
            ],
            &rooms(&["!r1", "!r2"]),
        );
        assert!(get(&spaces, "!top").parent_ids.is_empty());
        assert_eq!(get(&spaces, "!sub").parent_ids, ["!top"]);
        let parents = parent_spaces_of(&spaces);
        assert_eq!(parents["!r1"], ["!top"]);
        assert_eq!(parents["!r2"], ["!sub"]);
        assert!(!parents.contains_key("!sub"));
    }

    #[test]
    fn two_cycle_terminates_and_keeps_one_root() {
        let spaces = build_spaces(
            vec![
                space("!a", vec![child("!b", None), child("!r", None)]),
                space("!b", vec![child("!a", None)]),
            ],
            &rooms(&["!r"]),
        );
        // `!a` is first in id order, so it becomes the root and `b -> a` goes.
        assert!(get(&spaces, "!a").parent_ids.is_empty());
        assert_eq!(get(&spaces, "!b").parent_ids, ["!a"]);
        assert!(get(&spaces, "!b").children.is_empty());
        assert_eq!(get(&spaces, "!a").children, ["!b", "!r"]);
    }

    #[test]
    fn cycle_below_a_root_is_cut_but_the_tail_stays() {
        let spaces = build_spaces(
            vec![
                space("!root", vec![child("!x", None)]),
                space("!x", vec![child("!y", None)]),
                space("!y", vec![child("!x", None), child("!tail", None)]),
            ],
            &rooms(&["!tail"]),
        );
        assert_eq!(get(&spaces, "!root").children, ["!x"]);
        assert_eq!(get(&spaces, "!x").parent_ids, ["!root"]);
        assert_eq!(get(&spaces, "!y").parent_ids, ["!x"]);
        assert_eq!(get(&spaces, "!y").children, ["!tail"]);
    }

    #[test]
    fn self_loop_and_long_cycle_terminate() {
        let n = 5000;
        let raw: Vec<_> = (0..n)
            .map(|i| {
                space(
                    &format!("!{i:05}"),
                    vec![child(&format!("!{:05}", (i + 1) % n), None)],
                )
            })
            .collect();
        let spaces = build_spaces(raw, &HashSet::new());
        assert_eq!(spaces.len(), n);
        let tops = spaces.iter().filter(|s| s.parent_ids.is_empty()).count();
        assert_eq!(tops, 1);
    }

    #[test]
    fn shared_child_has_two_parents() {
        let spaces = build_spaces(
            vec![
                space("!a", vec![child("!shared", None)]),
                space("!b", vec![child("!shared", None)]),
                space("!shared", vec![]),
            ],
            &HashSet::new(),
        );
        assert_eq!(get(&spaces, "!shared").parent_ids, ["!a", "!b"]);
    }

    #[test]
    fn spaces_sorted_by_name_case_insensitively() {
        let mut b = space("!1", vec![]);
        b.name = "beta".into();
        let mut a = space("!2", vec![]);
        a.name = "Alpha".into();
        let spaces = build_spaces(vec![b, a], &HashSet::new());
        let names: Vec<_> = spaces.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["Alpha", "beta"]);
    }
}
