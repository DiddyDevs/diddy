//! The `@`, `#`, `:`, `/` and `!` menu above a composer: the one of the room and
//! the one of a thread, see [`Completes`].

mod mention_load;

use std::cell::OnceCell;
use std::ops::Range;

use diddy_core::bot_commands::{
    BotCommandList, MAX_SUGGESTIONS, match_bot_arguments, match_bot_commands,
};
use diddy_core::slash_commands::{COMMANDS, SHRUG, TABLEFLIP, UNFLIP};
use diddy_core::{
    MemberSummary, Mention, Outgoing, PrivateQuote, ROOM_MENTION, RoomMembers, TextKind,
    mention_spans,
};
use gpui::Focusable as _;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Entity, EntityId, FontWeight, Pixels, ScrollHandle, Window, div, px, relative,
};
use web_time::{Duration, Instant};

use super::Workspace;
use super::custom_emoji::{self, CustomEmoji, Hit};
use crate::components::{Avatar, TextInput, h_flex, kbd, motion, v_flex};
use crate::emoji;
use crate::membership_model::searched_id;
use crate::name_search::folded_word;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};

/// Most entries shown; the list scrolls inside.
const MAX_ITEMS: usize = 30;

/// How many standard emoji are searched for `:`, before the history and the
/// custom ones are sorted in.
const EMOJI_SEARCH: usize = 200;

/// How long the emoji offered for `:` are not read again. A change that is
/// noticed comes at once; this is for one that was missed.
const EMOJI_FRESH: Duration = Duration::from_secs(30);

/// How long the announced bot commands of a room are trusted before the next
/// `!` asks again.
const BOT_COMMANDS_FRESH: Duration = Duration::from_secs(5);

/// How long the members of a room are not loaded again for `@`: in a big room
/// each time may bring all of them from the server.
const MEMBERS_FRESH: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    Mention,
    Room,
    Emoji,
    Command,
    /// `!` and what a bot announced for it.
    BotCommand,
    /// The argument after a bot command.
    BotArgument,
}

impl Trigger {
    fn title(self) -> &'static str {
        match self {
            Self::Mention => diddy_i18n::t!("Mentions"),
            Self::Room => diddy_i18n::t!("Rooms"),
            Self::Emoji => diddy_i18n::t!("Emojis"),
            Self::Command => diddy_i18n::t!("Commands"),
            Self::BotCommand => diddy_i18n::t!("Bot commands"),
            Self::BotArgument => diddy_i18n::t!("Arguments"),
        }
    }
}

/// Characters a bot's command prefix is made of.
const BOT_PREFIX_CHARS: &str = "!%$.,;~?+*-";

/// The argument after a bot command (`!mode o`): the first word starts with
/// one or two prefix characters and is finished, and the text is one line.
/// Whether a bot announced the command is for the candidates to say.
fn bot_argument(before_cursor: &str, word_start: usize) -> Option<Query> {
    if before_cursor.contains('\n') {
        return None;
    }
    let (first, _) = before_cursor.split_once(char::is_whitespace)?;
    let starts_with_prefix = first
        .chars()
        .next()
        .is_some_and(|ch| BOT_PREFIX_CHARS.contains(ch));
    if !starts_with_prefix || first.chars().count() < 2 {
        return None;
    }
    Some(Query {
        trigger: Trigger::BotArgument,
        range: word_start..before_cursor.len(),
        // The whole message so far: the command decides what the word is.
        text: before_cursor.to_owned(),
    })
}

/// What the cursor is in the middle of typing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
    pub trigger: Trigger,
    /// From the trigger character to the cursor.
    pub range: Range<usize>,
    /// What was typed after the trigger.
    pub text: String,
}

/// The unfinished `@name`, `#room`, `:emoji` or `/command` before the cursor.
pub(super) fn detect(before_cursor: &str) -> Option<Query> {
    let start = before_cursor
        .char_indices()
        .rev()
        .find(|(_, ch)| ch.is_whitespace())
        .map_or(0, |(i, ch)| i + ch.len_utf8());
    let word = &before_cursor[start..];
    let Some(rest) = word.get(1..) else {
        return bot_argument(before_cursor, start);
    };
    let (trigger, text) = match word.chars().next()? {
        '@' => (Trigger::Mention, rest.to_owned()),
        '#' => (Trigger::Room, rest.to_owned()),
        ':' => {
            let (_, query) = emoji::shortcode_completion(word)?;
            (Trigger::Emoji, query)
        }
        '/' if start == 0 && !rest.contains('/') => (Trigger::Command, rest.to_owned()),
        '!' if start == 0 => (Trigger::BotCommand, word.to_owned()),
        _ => return bot_argument(before_cursor, start),
    };
    Some(Query {
        trigger,
        range: start..before_cursor.len(),
        text,
    })
}

/// Turns `/shrug hello` and the like into the message to send. `None` if the
/// text is not one of the commands, so it goes out as typed.
pub(super) fn parse_command(text: &str) -> Option<(TextKind, String)> {
    let rest = text.strip_prefix('/')?;
    let (name, args) = match rest.split_once(char::is_whitespace) {
        Some((name, args)) => (name, args.trim()),
        None => (rest, ""),
    };
    let after = |emoticon: &str| {
        if args.is_empty() {
            emoticon.to_owned()
        } else {
            format!("{emoticon} {args}")
        }
    };
    match name {
        "me" if !args.is_empty() => Some((TextKind::Emote, args.to_owned())),
        "notice" if !args.is_empty() => Some((TextKind::Notice, args.to_owned())),
        "shrug" => Some((TextKind::Plain, after(SHRUG))),
        "tableflip" => Some((TextKind::Plain, after(TABLEFLIP))),
        "unflip" => Some((TextKind::Plain, after(UNFLIP))),
        _ => None,
    }
}

/// Keeps the mentions with the text of the composer, which was just changed to
/// `text`. A text that is emptied out takes its mentions along (`aside`) and
/// has them again when it comes back, with undo or from the clipboard. A name
/// that is `typed` anew is only a name: the old message must not make it ping.
pub(super) fn follow_text(
    text: &str,
    typed: bool,
    mentions: &mut Vec<Mention>,
    aside: &mut Vec<Mention>,
) {
    if text.is_empty() {
        aside.retain(|old| mentions.iter().all(|mention| mention.label != old.label));
        aside.append(mentions);
        return;
    }
    let (back, still_aside): (Vec<_>, Vec<_>) = std::mem::take(aside)
        .into_iter()
        .partition(|mention| !mention_spans(text, std::slice::from_ref(mention)).is_empty());
    *aside = still_aside;
    if !typed {
        // One label names one target: the one chosen last.
        let known = mentions.len();
        for mention in back {
            if mentions[..known].iter().all(|m| m.label != mention.label) {
                mentions.push(mention);
            }
        }
    }
}

/// Whether the slash command only shapes the message it begins, rather than
/// acting on a room.
pub fn writes_a_message(name: &str) -> bool {
    parse_command(&format!("/{name} text")).is_some()
}

/// The message to send for what the composer holds: a slash command applied,
/// the mentions kept, Markdown applied unless `markdown` is off.
pub fn outgoing(text: String, mentions: Vec<Mention>, markdown: bool) -> Outgoing {
    let (kind, body) = parse_command(&text).unwrap_or((TextKind::Text, text));
    Outgoing {
        body,
        kind,
        mentions,
        plain: !markdown,
        quote: None,
    }
}

/// Whether what is typed is too long for a message and has to go as a file.
/// `caption`: files wait, which it would be the caption of. Else a command that
/// shapes a message stays as it is typed: as a file it would be lost.
pub fn needs_a_file(
    text: String,
    mentions: Vec<Mention>,
    markdown: bool,
    quote: Option<PrivateQuote>,
    encrypted: bool,
    caption: bool,
) -> bool {
    let message = if caption {
        // As typed, and a file carries no quote.
        Outgoing {
            body: text,
            mentions,
            plain: !markdown,
            ..Outgoing::default()
        }
    } else {
        let message = outgoing(text, mentions, markdown);
        if message.kind != TextKind::Text {
            return false;
        }
        Outgoing { quote, ..message }
    };
    diddy_core::too_long(&message, encrypted, caption)
}

/// Whether `@room` is offered for what was typed after the `@`: part of the
/// word "room", and only to people who may notify the room.
pub(super) fn offers_room_mention(typed: &str, can_notify_room: bool) -> bool {
    can_notify_room && !typed.is_empty() && "room".starts_with(&typed.to_lowercase())
}

/// How an entry is drawn on the left.
#[derive(Clone)]
pub enum Visual {
    Person {
        name: String,
        id: String,
        avatar: Option<String>,
    },
    Room {
        name: String,
        id: String,
        avatar: Option<String>,
    },
    Glyph(String),
    /// A custom emoji, by its `mxc://` URI.
    Image(String),
}

#[derive(Clone)]
pub struct Candidate {
    pub label: String,
    pub detail: Option<String>,
    /// What replaces the typed text.
    pub insert: String,
    pub mention: Option<Mention>,
    pub visual: Visual,
}

pub struct Menu {
    pub query: Query,
    pub items: Vec<Candidate>,
    pub selected: usize,
    /// Replaces the trigger's title (a bot command's usage).
    pub header: Option<String>,
    scroll: ScrollHandle,
}

/// Prefix matches first, then other matches, in the original order within each.
/// `query` is [`folded_word`] already: it is the same for every haystack.
fn rank(haystacks: &[&str], query: &str) -> Option<u8> {
    rank_folded(haystacks.iter().map(|text| folded_word(text)), query)
}

fn rank_folded(texts: impl IntoIterator<Item = impl AsRef<str>>, query: &str) -> Option<u8> {
    // Every string starts with the empty query, so a bare trigger can stop
    // as soon as the menu is full.
    if query.is_empty() {
        return Some(0);
    }
    let mut substring = None;
    for text in texts {
        let text = text.as_ref();
        if text.starts_with(query) {
            return Some(0);
        }
        if substring.is_none() && text.contains(query) {
            substring = Some(1);
        }
    }
    substring
}

/// A room is known by its name and by its address.
fn rank_room(name: &str, address: Option<&str>, query: &str) -> Option<u8> {
    rank(&[name, searched_id(address.unwrap_or(name), query)], query)
}

fn ranked<T>(mut items: Vec<(u8, T)>) -> Vec<T> {
    items.sort_by_key(|(rank, _)| *rank);
    items.into_iter().map(|(_, item)| item).collect()
}

/// Which entry is selected when `menu` is built anew with `items` for `now`. The
/// same one while what was typed stays (names that arrive late): whoever it
/// names, also if others came or went before them. Else the first.
fn kept_selection(menu: &Menu, now: &Query, items: &[Candidate]) -> usize {
    if menu.query.text != now.text {
        return 0;
    }
    let picked = menu
        .items
        .get(menu.selected)
        .and_then(|item| item.mention.as_ref());
    picked
        .and_then(|picked| {
            items.iter().position(|item| {
                item.mention
                    .as_ref()
                    .is_some_and(|mention| mention.target == picked.target)
            })
        })
        .unwrap_or_else(|| menu.selected.min(items.len().saturating_sub(1)))
}

/// What `insert` replaces: `range`, and the space after it if it brings its own.
/// The cursor then stands behind that space, ready for the next word.
fn with_space(range: Range<usize>, text: &str, insert: &str) -> Range<usize> {
    let rest = text.get(range.end..).unwrap_or_default();
    let doubled = insert.ends_with(' ') && rest.starts_with(' ');
    range.start..range.end + usize::from(doubled)
}

/// The `max` best of `matches` by rank, in their order within a rank: the
/// first `max` of what [`ranked`] would give, picked before a candidate is
/// built for any of them. A big room has thousands of members that match a
/// bare `@`, and the menu shows 30.
fn best<T>(matches: impl Iterator<Item = (u8, T)>, max: usize) -> Vec<(u8, T)> {
    if max == 0 {
        return Vec::new();
    }
    // rank() only produces prefixes and substrings. Later prefixes can
    // displace substrings, but never an earlier prefix.
    let mut prefixes = Vec::new();
    let mut substrings = Vec::new();
    for hit in matches {
        if hit.0 == 0 {
            prefixes.push(hit);
            if prefixes.len() == max {
                return prefixes;
            }
        } else if prefixes.len() + substrings.len() < max {
            substrings.push(hit);
        }
    }
    prefixes.extend(substrings.into_iter().take(max - prefixes.len()));
    prefixes
}

/// The entries of the `!` menu and of the argument menu after it.
fn bot_candidates(lists: &[BotCommandList], query: &Query) -> Vec<Candidate> {
    match query.trigger {
        Trigger::BotCommand => match_bot_commands(lists, &query.text, MAX_SUGGESTIONS)
            .into_iter()
            .map(|matched| Candidate {
                label: matched.command.usage.clone(),
                detail: Some(matched.command.description.clone()).filter(|text| !text.is_empty()),
                insert: format!("{}{} ", matched.prefix, matched.command.name),
                mention: None,
                visual: Visual::Glyph(matched.prefix),
            })
            .collect(),
        Trigger::BotArgument => {
            let Some(matched) = match_bot_arguments(lists, &query.text) else {
                return Vec::new();
            };
            let hint = matched.hint();
            if matched.choices.is_empty() {
                // Explains the argument; there is nothing to insert.
                return vec![Candidate {
                    label: hint,
                    detail: None,
                    insert: String::new(),
                    mention: None,
                    visual: Visual::Glyph(matched.prefix),
                }];
            }
            matched
                .choices
                .iter()
                .map(|choice| Candidate {
                    label: choice.clone(),
                    detail: Some(hint.clone()),
                    insert: format!("{choice} "),
                    mention: None,
                    visual: Visual::Glyph(matched.prefix.clone()),
                })
                .collect()
        }
        _ => Vec::new(),
    }
}

/// The usage of the command whose argument is being typed.
fn bot_menu_header(lists: &[BotCommandList], query: &Query) -> Option<String> {
    if query.trigger != Trigger::BotArgument {
        return None;
    }
    match_bot_arguments(lists, &query.text).map(|matched| matched.command.usage)
}

/// Search keys belong to this particular member snapshot. Only fold fields
/// the menu reaches, so a bare @ or a full menu needs no further work.
struct MentionMember {
    member: MemberSummary,
    name: OnceCell<Box<str>>,
    local: OnceCell<Box<str>>,
}

impl MentionMember {
    fn new(member: MemberSummary) -> Self {
        Self {
            member,
            name: OnceCell::new(),
            local: OnceCell::new(),
        }
    }

    fn rank(&self, query: &str) -> Option<u8> {
        let id = &self.member.user_id;
        // An explicit sigil or server changes which bytes searched_id exposes.
        // Cut the original ID before folding, even for compatibility characters.
        if query.starts_with(['@', '#']) || query.contains(':') {
            return rank(&[self.member.name(), searched_id(id, query)], query);
        }
        let name = std::iter::once_with(|| {
            self.name
                .get_or_init(|| folded_word(self.member.name()).into_boxed_str())
        });
        let local = std::iter::once_with(|| {
            self.local
                .get_or_init(|| folded_word(searched_id(id, query)).into_boxed_str())
        });
        rank_folded(name.chain(local), query)
    }
}

/// Who of `list` can be mentioned.
fn mention_members(list: RoomMembers) -> Vec<MentionMember> {
    list.members
        .into_iter()
        .filter(|member| member.membership == diddy_core::Membership::Joined)
        .map(MentionMember::new)
        .collect()
}

/// What the menu of one composer offers and where it stands. Everything here is
/// about one room: another one starts over with the default.
#[derive(Default)]
pub struct Completion {
    pub menu: Option<Menu>,
    /// Members of the room, for `@`, once loaded, and whether the user may
    /// notify all of them.
    load: mention_load::Load<MentionMember>,
    /// Also true when the current query has no matches yet.
    searching_members: bool,
    /// Custom emoji of the room's packs, for `:`.
    emoji: Vec<CustomEmoji>,
    emoji_read: Option<Instant>,
    /// The commands bots announced in the room.
    bots: Vec<BotCommandList>,
    bots_read: Option<Instant>,
}

impl Workspace {
    /// The composer gets another text, to which no name of the old one
    /// belongs.
    pub(super) fn clear_mentions(&mut self) {
        self.mentions.clear();
        self.mentions_aside.clear();
    }
}

/// Whose members a composer offers now.
fn mention_place<T: Completes>(view: &T, cx: &App) -> Option<mention_load::Place> {
    Some(mention_load::Place {
        account: AppState::global(cx).read(cx).core().account_id(),
        room: view.room(cx)?,
    })
}

/// A view with a composer and the menu above it.
pub trait Completes: Sized + 'static {
    fn completion(&self) -> &Completion;
    fn completion_mut(&mut self) -> &mut Completion;
    fn composer(&self) -> &Entity<TextInput>;
    /// The room the composer writes to.
    fn room(&self, cx: &App) -> Option<String>;
    /// The people, rooms and custom emoji picked for the text being written.
    fn mentions(&self) -> &[Mention];
    fn mentions_mut(&mut self) -> &mut Vec<Mention>;
    /// Whether the composer holds the text of a message that was sent.
    fn edits(&self) -> bool;
    /// Whether the composer understands the slash command.
    fn runs_command(&self, name: &str) -> bool;
    /// The view to redraw for the menu.
    fn menu_view(&self, cx: &Context<Self>) -> EntityId {
        cx.entity_id()
    }

    fn redraw_menu(&self, cx: &mut Context<Self>) {
        let view = self.menu_view(cx);
        App::notify(cx, view);
    }

    /// Closes or updates the open menu after the cursor moved or the text was
    /// replaced, neither of which is an edit.
    fn follow_cursor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = &self.completion().menu else {
            return;
        };
        if self.composer_query(cx).as_ref() != Some(&menu.query) {
            self.update_autocomplete(window, cx);
        }
    }

    fn composer_query(&self, cx: &Context<Self>) -> Option<Query> {
        let composer = self.composer().read(cx);
        let value = composer.value();
        value.get(..composer.cursor()).and_then(detect)
    }

    /// Recomputes the menu from the text before the cursor.
    fn update_autocomplete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(query) = self.composer_query(cx) else {
            self.close_autocomplete(cx);
            return;
        };
        self.completion_mut().searching_members = query.trigger == Trigger::Mention;
        if query.trigger == Trigger::Mention {
            self.load_members(window, cx);
        }
        if query.trigger == Trigger::Emoji {
            emoji::look_at_fonts(window);
            self.load_custom_emoji(window, cx);
        }
        if matches!(query.trigger, Trigger::BotCommand | Trigger::BotArgument) {
            self.load_bot_commands(window, cx);
        }
        let items = self.candidates(&query, cx);
        if items.is_empty() {
            self.close_autocomplete(cx);
            self.completion_mut().searching_members = query.trigger == Trigger::Mention;
            return;
        }
        let (selected, scroll) = match &self.completion().menu {
            Some(menu) if menu.query.trigger == query.trigger => {
                (kept_selection(menu, &query, &items), menu.scroll.clone())
            }
            _ => (0, ScrollHandle::new()),
        };
        scroll.scroll_to_item(selected);
        let header = bot_menu_header(&self.completion().bots, &query);
        self.completion_mut().menu = Some(Menu {
            query,
            items,
            selected,
            header,
            scroll,
        });
        self.composer()
            .clone()
            .update(cx, |input, _| input.set_intercept(true));
        self.redraw_menu(cx);
    }

    fn close_autocomplete(&mut self, cx: &mut Context<Self>) {
        self.completion_mut().searching_members = false;
        if self.completion_mut().menu.take().is_some() {
            self.composer()
                .clone()
                .update(cx, |input, _| input.set_intercept(false));
            self.redraw_menu(cx);
        }
    }

    fn candidates(&self, query: &Query, cx: &mut Context<Self>) -> Vec<Candidate> {
        let state = AppState::global(cx).read(cx);
        let mut items = Vec::new();
        match query.trigger {
            Trigger::Mention => {
                let completion = self.completion();
                if offers_room_mention(&query.text, completion.load.can_notify_room()) {
                    items.push((
                        0,
                        Candidate {
                            label: ROOM_MENTION.to_owned(),
                            detail: Some(diddy_i18n::t!("Notify the whole room").to_owned()),
                            insert: format!("{ROOM_MENTION} "),
                            mention: Some(Mention {
                                label: ROOM_MENTION.to_owned(),
                                target: ROOM_MENTION.to_owned(),
                            }),
                            visual: Visual::Glyph("@".to_owned()),
                        },
                    ));
                }
                let typed = folded_word(&query.text);
                let matches = completion
                    .load
                    .members()
                    .iter()
                    .filter_map(|entry| entry.rank(&typed).map(|rank| (rank, &entry.member)));
                for (rank, member) in best(matches, MAX_ITEMS) {
                    let name = member.name().to_owned();
                    let label = format!("@{name}");
                    items.push((
                        rank,
                        Candidate {
                            insert: format!("{label} "),
                            detail: Some(member.user_id.clone()),
                            mention: Some(Mention {
                                label: label.clone(),
                                target: member.user_id.clone(),
                            }),
                            visual: Visual::Person {
                                name: name.clone(),
                                id: member.user_id.clone(),
                                avatar: member.avatar_url.clone(),
                            },
                            label: name,
                        },
                    ));
                }
            }
            Trigger::Room => {
                let typed = folded_word(&query.text);
                let matches = state
                    .rooms
                    .iter()
                    .filter(|room| !room.is_direct && !room.is_replaced)
                    .filter_map(|room| {
                        let rank = rank_room(room.title(), room.alias.as_deref(), &typed)?;
                        Some((rank, room))
                    });
                for (order, room) in best(matches, MAX_ITEMS) {
                    let label = format!("#{}", room.title());
                    // If only the address holds what was typed, it stands
                    // there to say why the room is listed.
                    let detail = match rank(&[room.title()], &typed) {
                        Some(_) => room.topic.clone().filter(|topic| !topic.is_empty()),
                        None => room.alias.clone(),
                    };
                    items.push((
                        order,
                        Candidate {
                            insert: format!("{label} "),
                            detail,
                            mention: Some(Mention {
                                label: label.clone(),
                                target: room.id.clone(),
                            }),
                            visual: Visual::Room {
                                name: room.title().to_owned(),
                                id: room.id.clone(),
                                avatar: room.avatar_url.clone(),
                            },
                            label: room.title().to_owned(),
                        },
                    ));
                }
            }
            Trigger::Emoji => {
                let recents = state.core().data_dir().join("emoji-recents.json");
                let used = emoji::loaded_recents(recents, cx).unwrap_or_default();
                let standard =
                    emoji::search_with_skin_tone(&query.text, EMOJI_SEARCH, emoji::tone(cx));
                let custom = &self.completion().emoji;
                for hit in custom_emoji::merge(&query.text, custom, standard, &used, MAX_ITEMS) {
                    let candidate = match hit {
                        Hit::Custom(emoji) => Candidate {
                            label: emoji.label(),
                            detail: Some(emoji.pack.clone()),
                            insert: format!("{} ", emoji.label()),
                            mention: Some(emoji.mention()),
                            visual: Visual::Image(emoji.mxc_uri.clone()),
                        },
                        Hit::Standard(hit) => Candidate {
                            label: format!(":{}:", hit.shortcode),
                            detail: None,
                            insert: format!("{} ", hit.emoji.as_str()),
                            mention: None,
                            visual: Visual::Glyph(hit.emoji.as_str().to_owned()),
                        },
                    };
                    items.push((0, candidate));
                }
            }
            // An edit does not run commands, so none are offered for it.
            Trigger::Command | Trigger::BotCommand | Trigger::BotArgument if self.edits() => {}
            Trigger::BotCommand | Trigger::BotArgument => {
                return bot_candidates(&self.completion().bots, query);
            }
            Trigger::Command => {
                let typed = folded_word(&query.text);
                for command in &COMMANDS {
                    let Some(rank) = rank(&[command.name], &typed) else {
                        continue;
                    };
                    if !self.runs_command(command.name) {
                        continue;
                    }
                    items.push((
                        rank,
                        Candidate {
                            label: format!("/{}", command.name),
                            detail: Some(diddy_i18n::text(command.description).to_owned()),
                            insert: format!("/{} ", command.name),
                            mention: None,
                            visual: Visual::Glyph("/".to_owned()),
                        },
                    ));
                }
            }
        }
        let mut items = ranked(items);
        items.truncate(MAX_ITEMS);
        items
    }

    /// Sync changed members or permissions of `rooms`, or of any room. The menu
    /// stays as it is until the new ones are here.
    fn invalidate_mentions(
        &mut self,
        rooms: Option<&[String]>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let completion = self.completion_mut();
        if completion.load.invalidate(rooms) && completion.searching_members {
            self.update_autocomplete(window, cx);
        }
    }

    /// Loads the members if none are here or they are out of date. The SDK
    /// only fetches them if its local list is not synchronized; the names it
    /// has are shown meanwhile.
    fn load_members(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(place) = mention_place(self, cx) else {
            return;
        };
        let room_id = place.room.clone();
        let Some(request_id) = self.completion_mut().load.begin(place) else {
            return;
        };
        let core = AppState::global(cx).read(cx).core().clone();
        let permission_id = request_id.clone();
        // Whether `@room` may be offered.
        let permissions = core.room_permissions(room_id.clone());
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(permissions) = permissions.await {
                this.update_in(cx, |this, window, cx| {
                    let here = mention_place(this, cx);
                    let completion = this.completion_mut();
                    if completion.load.permit(
                        &permission_id,
                        here.as_ref(),
                        permissions.can_notify_room,
                    ) && completion.searching_members
                    {
                        this.update_autocomplete(window, cx);
                    }
                })
                .ok();
            }
        })
        .detach();
        if self.completion().load.members().is_empty() {
            let stored = core.room_members_stored(room_id.clone());
            let stored_id = request_id.clone();
            cx.spawn_in(window, async move |this, cx| {
                let Ok(Some(members)) = stored.await else {
                    return;
                };
                let members = mention_members(members);
                this.update_in(cx, |this, window, cx| {
                    let here = mention_place(this, cx);
                    let completion = this.completion_mut();
                    if completion.load.stored(&stored_id, here.as_ref(), members)
                        && completion.searching_members
                    {
                        this.update_autocomplete(window, cx);
                    }
                })
                .ok();
            })
            .detach();
        }
        let request = core.room_members(room_id);
        cx.spawn_in(window, async move |this, cx| {
            let members = request.await.ok().map(mention_members);
            let shown = this.update_in(cx, |this, window, cx| {
                let here = mention_place(this, cx);
                let completion = this.completion_mut();
                let shown = completion.load.answer(&request_id, here.as_ref(), members);
                // Not after a failure: that would start another request at once.
                if shown && completion.searching_members {
                    this.update_autocomplete(window, cx);
                }
                shown
            });
            if !shown.unwrap_or(false) {
                return;
            }
            cx.background_executor().timer(MEMBERS_FRESH).await;
            this.update_in(cx, |this, window, cx| {
                let completion = this.completion_mut();
                if completion.load.rested(&request_id) && completion.searching_members {
                    this.update_autocomplete(window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Loads the packs of the room for `:`, unless that happened a moment ago.
    /// Those that are known are offered meanwhile.
    fn load_custom_emoji(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(room_id) = self.room(cx) else {
            return;
        };
        if let Some(at) = self.completion().emoji_read
            && at.elapsed() < EMOJI_FRESH
        {
            return;
        }
        let read = Some(Instant::now());
        self.completion_mut().emoji_read = read;
        let core = AppState::global(cx).read(cx).core().clone();
        let request = core.sticker_packs(Some(room_id.clone()));
        cx.spawn_in(window, async move |this, cx| {
            let packs = request.await;
            this.update_in(cx, |this, window, cx| {
                // Another room, or read again since.
                if this.room(cx).as_ref() != Some(&room_id) || this.completion().emoji_read != read
                {
                    return;
                }
                match packs.map(|packs| custom_emoji::flatten(&packs)) {
                    Ok(emoji) if emoji == this.completion().emoji => {}
                    Ok(emoji) => {
                        this.completion_mut().emoji = emoji;
                        this.update_autocomplete(window, cx);
                    }
                    // Asked again at the next `:`.
                    Err(_) => this.completion_mut().emoji_read = None,
                }
            })
            .ok();
        })
        .detach();
    }

    /// The packs have changed: loads them now if a `:` is being typed, or at
    /// the next one.
    fn reload_custom_emoji(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.completion_mut().emoji_read = None;
        let query = self.composer_query(cx);
        if query.is_some_and(|query| query.trigger == Trigger::Emoji) {
            self.load_custom_emoji(window, cx);
        }
    }

    /// Asks for the commands the bots of the room announced, unless that
    /// happened a moment ago, and redraws the menu once they are here.
    fn load_bot_commands(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(room_id) = self.room(cx) else {
            return;
        };
        if let Some(at) = self.completion().bots_read
            && at.elapsed() < BOT_COMMANDS_FRESH
        {
            return;
        }
        self.completion_mut().bots_read = Some(Instant::now());
        let core = AppState::global(cx).read(cx).core().clone();
        let request = core.bot_commands(room_id.clone());
        cx.spawn_in(window, async move |this, cx| {
            let Ok(lists) = request.await else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                let here = this.room(cx).as_ref() == Some(&room_id);
                if here && this.completion().bots != lists {
                    this.completion_mut().bots = lists;
                    this.update_autocomplete(window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Moves the selection by `delta` rows, wrapping around.
    fn move_autocomplete(&mut self, delta: isize, cx: &mut Context<Self>) {
        if let Some(menu) = &mut self.completion_mut().menu {
            let len = menu.items.len() as isize;
            menu.selected = (menu.selected as isize + delta).rem_euclid(len) as usize;
            menu.scroll.scroll_to_item(menu.selected);
            self.redraw_menu(cx);
        }
    }

    /// Puts the chosen entry into the composer. Returns whether a menu was open.
    fn accept_autocomplete(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.completion_mut().searching_members = false;
        let Some(menu) = self.completion_mut().menu.take() else {
            return false;
        };
        self.composer()
            .clone()
            .update(cx, |input, _| input.set_intercept(false));
        // A hint has nothing to insert: Enter sends the message as it is.
        if menu
            .items
            .get(menu.selected)
            .is_some_and(|item| item.insert.is_empty())
        {
            self.redraw_menu(cx);
            return false;
        }
        if let Some(item) = menu.items.get(menu.selected) {
            // What is picked here counts for "Recent" as on the board.
            if menu.query.trigger == Trigger::Emoji {
                let used = match (&item.mention, &item.visual) {
                    (Some(mention), _) => Some(mention.target.as_str()),
                    (None, Visual::Glyph(glyph)) => Some(glyph.as_str()),
                    _ => None,
                };
                if let Some(used) = used {
                    let data_dir = AppState::global(cx).read(cx).core().data_dir();
                    emoji::record_recent(data_dir.join("emoji-recents.json"), used, cx);
                }
            }
            if let Some(mention) = &item.mention {
                // One label names one target: the one chosen last.
                let mentions = self.mentions_mut();
                mentions.retain(|known| known.label != mention.label);
                mentions.push(mention.clone());
            }
            let range = menu.query.range.clone();
            let insert = item.insert.clone();
            self.composer().clone().update(cx, |input, cx| {
                // The text may have moved on since the menu was built.
                if range.end <= input.value().len() {
                    let range = with_space(range, input.value(), &insert);
                    input.replace_range(range, &insert, window, cx);
                }
            });
        }
        self.redraw_menu(cx);
        true
    }

    /// Shows the mentions and links in the text as pills.
    fn sync_pills(&mut self, cx: &mut Context<Self>) {
        let spans = if self.mentions().is_empty() {
            Vec::new()
        } else {
            diddy_core::mention_spans(self.composer().read(cx).value(), self.mentions())
        };
        self.composer()
            .clone()
            .update(cx, |input, cx| input.set_pills(spans, cx));
    }

    /// The menu above the composer card, `margin` away from both sides.
    fn render_autocomplete(&self, margin: Pixels, cx: &mut Context<Self>) -> Option<AnyElement> {
        Some(
            div()
                .absolute()
                .bottom(relative(1.))
                .left(margin)
                .right(margin)
                .mb(px(8.))
                .child(self.autocomplete_menu(cx)?)
                .into_any_element(),
        )
    }

    /// The open menu itself, for whoever places it.
    fn autocomplete_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.completion().menu.as_ref()?;
        let view = Some(self.menu_view(cx));
        let theme = cx.theme().clone();
        let rows = menu
            .items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let selected = index == menu.selected;
                let chosen = theme.primary.opacity(0.18);
                let visual = match &item.visual {
                    Visual::Person { name, id, avatar } => Avatar::new(name.clone())
                        .seed(id.clone())
                        .image(avatar.clone())
                        .size(px(24.))
                        .into_any_element(),
                    Visual::Room { name, id, avatar } => Avatar::new(name.clone())
                        .seed(id.clone())
                        .image(avatar.clone())
                        .tinted()
                        .radius(px(6.))
                        .size(px(24.))
                        .into_any_element(),
                    Visual::Image(mxc) => div()
                        .size(px(24.))
                        .flex_none()
                        .children(crate::images::emoticon(mxc, 24, view, cx).map(|image| {
                            crate::theme::img(gpui::ImageSource::from(image)).size(px(24.))
                        }))
                        .into_any_element(),
                    Visual::Glyph(glyph) => div()
                        .w(px(24.))
                        .flex()
                        .justify_center()
                        .text_size(fs(16.))
                        .child(glyph.clone())
                        .into_any_element(),
                };
                h_flex()
                    .id(("autocomplete", index))
                    .min_h(fs(32.))
                    .px(px(8.))
                    .gap(px(10.))
                    .flex_none()
                    .rounded(radius::SMALL)
                    .cursor_pointer()
                    .when(selected, |el| el.bg(chosen))
                    .child(visual)
                    .child(
                        div()
                            .min_w_0()
                            .max_w(px(260.))
                            .truncate()
                            .text_size(fs(font_size::BODY))
                            .font_weight(FontWeight::MEDIUM)
                            .child(item.label.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_right()
                            .text_size(fs(font_size::CAPTION))
                            .text_color(theme.muted_foreground)
                            .children(item.detail.clone()),
                    )
                    // The pointer and the arrows move the same selection.
                    .on_mouse_move(cx.listener(move |this, _, _, cx| {
                        if let Some(menu) = &mut this.completion_mut().menu
                            && menu.selected != index
                        {
                            menu.selected = index;
                            this.redraw_menu(cx);
                        }
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(menu) = &mut this.completion_mut().menu {
                            menu.selected = index;
                        }
                        this.accept_autocomplete(window, cx);
                        this.composer().focus_handle(cx).focus(window, cx);
                    }))
            })
            .collect::<Vec<_>>();
        let hint = |keys: &'static str, what: &'static str| {
            h_flex()
                .flex_none()
                .gap(px(6.))
                .child(kbd(keys, &theme))
                .child(what)
        };
        let title = menu
            .header
            .clone()
            .unwrap_or_else(|| menu.query.trigger.title().to_owned());
        let popover = v_flex()
            // Clicks and scrolling stay off the timeline underneath.
            .occlude()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_autocomplete(cx)))
            .rounded(radius::ROW)
            .overflow_hidden()
            .bg(theme.menu)
            .border_1()
            .border_color(theme.rim)
            .shadow(theme.shadow_2())
            .child(
                div()
                    .flex_none()
                    .px(px(12.))
                    .pt(px(8.))
                    .pb(px(4.))
                    .truncate()
                    .text_size(fs(font_size::CAPTION))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground)
                    .child(title),
            )
            .child(
                v_flex()
                    .id("autocomplete-list")
                    .track_scroll(&menu.scroll)
                    .max_h(fs(232.))
                    .px(px(5.))
                    .pb(px(5.))
                    .gap(px(1.))
                    .overflow_y_scroll()
                    .children(rows),
            )
            .child(
                h_flex()
                    .flex_none()
                    .flex_wrap()
                    .px(px(12.))
                    .py(px(6.))
                    .gap_x(px(16.))
                    .gap_y(px(4.))
                    .border_t_1()
                    .border_color(theme.border)
                    .text_size(fs(font_size::CAPTION2))
                    .text_color(theme.muted_foreground)
                    .when(theme.cell.is_some(), |el| el.hidden())
                    .child(hint("↑ ↓", diddy_i18n::t!("Choose")))
                    .child(hint("Tab", diddy_i18n::t!("Insert")))
                    .child(hint("Esc", diddy_i18n::t!("Close"))),
            );
        Some(
            motion::appear(popover, "autocomplete", motion::QUICK, motion::From::Below)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn menu(text: &str, items: Vec<Candidate>, selected: usize) -> Menu {
        Menu {
            query: detect(text).unwrap(),
            items,
            selected,
            header: None,
            scroll: ScrollHandle::new(),
        }
    }

    fn entry(target: Option<&str>) -> Candidate {
        Candidate {
            label: String::new(),
            detail: None,
            insert: String::new(),
            mention: target.map(|target| Mention {
                label: String::new(),
                target: target.to_owned(),
            }),
            visual: Visual::Glyph(String::new()),
        }
    }

    #[test]
    fn the_selection_stays_only_while_the_same_is_typed() {
        let entries = |len| (0..len).map(|_| entry(None)).collect::<Vec<_>>();
        let kept = |selected, now: &str, len| {
            let was = menu(":smi", entries(5), selected);
            kept_selection(&was, &detect(now).unwrap(), &entries(len))
        };
        assert_eq!(kept(2, ":smi", 5), 2);
        assert_eq!(kept(4, ":smi", 2), 1);
        assert_eq!(kept(2, ":smil", 5), 0);
    }

    #[test]
    fn the_selected_person_stays_selected_when_the_members_change() {
        let people = |ids: &[&str]| ids.iter().map(|id| entry(Some(id))).collect::<Vec<_>>();
        let was = menu("@a", people(&["@al:x", "@bo:x", "@cy:x"]), 1);
        let kept =
            |now: &str, ids: &[&str]| kept_selection(&was, &detect(now).unwrap(), &people(ids));
        assert_eq!(kept("@a", &["@aa:x", "@al:x", "@bo:x", "@cy:x"]), 2);
        assert_eq!(kept("@a", &["@bo:x", "@cy:x"]), 0);
        // Who was selected has left.
        assert_eq!(kept("@a", &["@al:x", "@cy:x"]), 1);
        assert_eq!(kept("@a", &["@al:x"]), 0);
        assert_eq!(kept("@al", &["@al:x", "@bo:x"]), 0);
    }

    #[test]
    fn a_long_message_goes_as_a_file_and_a_command_stays() {
        let needs = |text: &str, caption| {
            needs_a_file(text.to_owned(), Vec::new(), true, None, false, caption)
        };
        let long = "a".repeat(70_000);
        assert!(!needs("hi", false));
        assert!(needs(&long, false));
        assert!(!needs(&format!("/me {long}"), false));
        // Under files it is their caption, and no command.
        assert!(needs(&format!("/me {long}"), true));
        // A path is no command.
        assert!(needs(&format!("/var/log: {long}"), false));
    }

    #[test]
    fn detects_the_four_triggers() {
        let q = detect("hi @al").unwrap();
        assert_eq!(
            (q.trigger, q.range, q.text.as_str()),
            (Trigger::Mention, 3..6, "al")
        );
        let q = detect("#").unwrap();
        assert_eq!(
            (q.trigger, q.range, q.text.as_str()),
            (Trigger::Room, 0..1, "")
        );
        let q = detect("go :roc").unwrap();
        assert_eq!((q.trigger, q.text.as_str()), (Trigger::Emoji, "roc"));
        let q = detect("/sh").unwrap();
        assert_eq!((q.trigger, q.text.as_str()), (Trigger::Command, "sh"));
    }

    #[test]
    fn detects_bot_commands_and_their_arguments() {
        let q = detect("!pl").unwrap();
        assert_eq!(
            (q.trigger, q.range, q.text.as_str()),
            (Trigger::BotCommand, 0..3, "!pl")
        );
        let q = detect("!").unwrap();
        assert_eq!((q.trigger, q.text.as_str()), (Trigger::BotCommand, "!"));
        // After the command, the word being typed is the argument ...
        let q = detect("!mode o").unwrap();
        assert_eq!(
            (q.trigger, q.range, q.text.as_str()),
            (Trigger::BotArgument, 6..7, "!mode o")
        );
        // ... or the next one, after a space.
        let q = detect("!mode on ").unwrap();
        assert_eq!((q.trigger, q.range), (Trigger::BotArgument, 9..9));
        let q = detect("%mode ").unwrap();
        assert_eq!(q.trigger, Trigger::BotArgument);
        // Mentions still work in the arguments, and plain text is left alone.
        assert_eq!(detect("!kick @al").unwrap().trigger, Trigger::Mention);
        assert_eq!(detect("hello world"), None);
        assert_eq!(detect("hello !pl"), None);
        assert_eq!(detect("- item two"), None);
        assert_eq!(detect("!a\nb c"), None);
    }

    #[test]
    fn no_trigger_in_the_middle_of_words() {
        assert_eq!(detect("mail a@b"), None);
        assert_eq!(detect("a:rocket"), None);
        assert_eq!(detect("see /usr/bin"), None);
        assert_eq!(detect("a /b"), None);
        assert_eq!(detect(":r"), None);
        assert_eq!(detect("done @al "), None);
    }

    #[test]
    fn works_on_the_last_line() {
        let q = detect("line one\n@bo").unwrap();
        assert_eq!((q.range, q.text.as_str()), (9..12, "bo"));
    }

    #[test]
    fn commands_turn_into_messages() {
        assert_eq!(
            parse_command("/me waves"),
            Some((TextKind::Emote, "waves".into()))
        );
        assert_eq!(parse_command("/me"), None);
        assert_eq!(
            parse_command("/notice hi"),
            Some((TextKind::Notice, "hi".into()))
        );
        assert_eq!(
            parse_command("/tableflip"),
            Some((TextKind::Plain, TABLEFLIP.into()))
        );
        assert_eq!(
            parse_command("/shrug oh well"),
            Some((TextKind::Plain, "¯\\_(ツ)_/¯ oh well".into()))
        );
        assert_eq!(parse_command("/unknown x"), None);
        assert_eq!(parse_command("plain"), None);
    }

    #[test]
    fn mentions_come_back_with_their_text() {
        let mention = |label: &str, target: &str| Mention {
            label: label.into(),
            target: target.into(),
        };
        let al = mention("@Al", "@al:x");
        let (mut mentions, mut aside) = (vec![al.clone()], Vec::new());
        let mut follow = |text: &str, typed: bool| {
            follow_text(text, typed, &mut mentions, &mut aside);
            (mentions.clone(), aside.clone())
        };
        let (here, gone) = (
            (vec![al.clone()], Vec::new()),
            (Vec::new(), vec![al.clone()]),
        );
        // Deleted and undone, or cut and pasted after a few words.
        assert_eq!(follow("", true), gone);
        assert_eq!(follow("hi @Al", false), here);
        assert_eq!(follow("", true), gone);
        assert_eq!(follow("so: ", true), gone);
        assert_eq!(follow("so: hi @Al", false), here);

        // Deleted, and the next message names somebody by hand.
        assert_eq!(follow("", true), gone);
        assert_eq!(follow("@A", true), gone);
        assert_eq!(follow("@Al", true), (Vec::new(), Vec::new()));
        assert_eq!(follow("@Al!", false), (Vec::new(), Vec::new()));

        // Another one of that name was picked meanwhile.
        let other = mention("@Al", "@al:y");
        let (mut mentions, mut aside) = (vec![other.clone()], vec![al]);
        follow_text("hi @Al", false, &mut mentions, &mut aside);
        assert_eq!((mentions, aside), (vec![other], Vec::new()));
    }

    #[test]
    fn a_thread_takes_the_commands_that_write_a_message() {
        let mut names: Vec<_> = COMMANDS
            .iter()
            .map(|command| command.name)
            .filter(|name| writes_a_message(name))
            .collect();
        names.sort_unstable();
        assert_eq!(names, ["me", "notice", "shrug", "tableflip", "unflip"]);
    }

    #[test]
    fn commands_keep_the_mentions() {
        let mention = Mention {
            label: "@Al".into(),
            target: "@al:x".into(),
        };
        let message = outgoing("/me hugs @Al".into(), vec![mention.clone()], true);
        assert_eq!(
            (message.kind, message.body.as_str()),
            (TextKind::Emote, "hugs @Al")
        );
        assert_eq!(message.mentions, vec![mention]);
        let message = outgoing("/unknown".into(), Vec::new(), true);
        assert_eq!(
            (message.kind, message.body.as_str()),
            (TextKind::Text, "/unknown")
        );
    }

    #[test]
    fn at_room_is_offered_for_a_prefix_of_room_to_those_who_may() {
        assert!(offers_room_mention("ro", true));
        assert!(offers_room_mention("ROOM", true));
        assert!(offers_room_mention("r", true));
        assert!(!offers_room_mention("ro", false));
        assert!(!offers_room_mention("", true));
        assert!(!offers_room_mention("roomy", true));
        assert!(!offers_room_mention("al", true));
    }

    #[test]
    fn rooms_are_found_by_their_address_too() {
        let rank = |query| rank_room("Living room", Some("#lounge:example.org"), query);
        assert_eq!(rank("liv"), Some(0));
        assert_eq!(rank("lou"), Some(0));
        assert_eq!(rank("lounge:ex"), Some(0));
        // The server alone would find every room on it.
        assert_eq!(rank("example"), None);
        assert_eq!(rank_room("Living room", None, "lou"), None);
    }

    #[test]
    fn mention_keys_are_lazy_and_match_the_original_fields() {
        let entry = MentionMember::new(MemberSummary {
            user_id: "@alice:example.org".into(),
            display_name: Some("José María".into()),
            avatar_url: None,
            power_level: 0,
            membership: diddy_core::Membership::Joined,
            since: None,
            bot: false,
            reason: None,
        });
        assert_eq!(entry.rank(""), Some(0));
        assert!(entry.name.get().is_none());
        assert_eq!(entry.rank("josem"), Some(0));
        assert!(entry.local.get().is_none());
        for typed in ["al", "ice", "@ali", "alice:ex", "example", "Ｍaría", "al"] {
            let query = folded_word(typed);
            let id = searched_id(&entry.member.user_id, &query);
            assert_eq!(entry.rank(&query), rank(&[entry.member.name(), id], &query));
        }
        assert_eq!(entry.local.get().unwrap().as_ref(), "alice");
    }

    #[test]
    fn matches_rank_prefixes_first() {
        assert_eq!(rank(&["Alice", "@a:x"], "al"), Some(0));
        assert_eq!(rank(&["Malice"], "al"), Some(1));
        assert_eq!(rank(&["Bob"], "al"), None);
        assert_eq!(rank(&["Bob"], ""), Some(0));
        // A name behind another display name counts like the display name.
        let id = searched_id("@alice:x", "al");
        assert_eq!(rank(&["Wonderland", id], "al"), Some(0));
        // A query has no spaces, a name may.
        assert_eq!(rank(&["José María"], &folded_word("JoseM")), Some(0));
    }

    #[test]
    fn best_stops_at_a_full_menu_of_prefixes() {
        for query in ["", "al"] {
            let mut scanned = 0;
            let matches = (0..1000).filter_map(|ix| {
                scanned += 1;
                rank(&["Malice", "Alice"], query).map(|rank| (rank, ix))
            });
            assert_eq!(best(matches, 2), [(0, 0), (0, 1)]);
            assert_eq!(scanned, 2);
        }
    }

    #[test]
    fn a_pick_leaves_one_space_behind_it() {
        // At the end, in the middle of a sentence and before a line break.
        assert_eq!(with_space(3..6, "hi @al", "@Alice "), 3..6);
        assert_eq!(with_space(3..6, "hi @al there", "@Alice "), 3..7);
        assert_eq!(with_space(3..6, "hi @al\nthere", "@Alice "), 3..6);
        assert_eq!(with_space(0..3, "@al, hi", "@Alice "), 0..3);
        assert_eq!(with_space(0..3, "@al hi", "@Alice"), 0..3);
    }

    #[test]
    fn best_keeps_what_sorting_everything_keeps() {
        let ranks = [1u8, 0, 1, 1, 0, 1, 0, 1, 1, 0];
        let all: Vec<(u8, usize)> = ranks.iter().copied().zip(0..).collect();
        for max in [0, 1, 3, 4, 7, 10, 30] {
            let mut expected = ranked(all.clone());
            expected.truncate(max);
            let picked: Vec<usize> = best(all.iter().copied(), max)
                .into_iter()
                .map(|(_, index)| index)
                .collect();
            assert_eq!(picked, expected, "max {max}");
        }
        // A leading entry of rank 0 (`@room`) with the members' best after
        // it gives the same menu as ranking it among all members.
        let mut with_room = vec![(0u8, usize::MAX)];
        with_room.extend(best(all.iter().copied(), 3));
        let mut everything = vec![(0u8, usize::MAX)];
        everything.extend(all.iter().copied());
        let mut expected = ranked(everything);
        expected.truncate(3);
        let mut menu = ranked(with_room);
        menu.truncate(3);
        assert_eq!(menu, expected);
    }
}
