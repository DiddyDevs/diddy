//! Texts worded in diddy-core follow the interface language (#814). A test
//! binary of its own: the language is the whole process's, and the unit tests
//! next to the code expect English.

use diddy_core::bot_card::TrackState;
use diddy_core::dates;
use diddy_core::encryption::{CancelKind, cancel_message};
use diddy_core::moderation::{ModerationAction, ModerationReport, redaction_summary};
use diddy_core::polls::{self, PollAnswer, PollContent};
use diddy_core::profile::{Badge, global_badge};
use diddy_core::retention::lifetime_label;
use diddy_core::room_permissions::RoomRoles;
use diddy_core::scheduled::{
    Delivery, INTERRUPTED, Route, SendAtCheck, StoredSchedule, count_label, failure_reason,
    format_duration,
};
use diddy_core::senders::{creator_tag, parse_tags, power_tag};
use diddy_core::settings::{NotificationContent, format_date};
use diddy_core::state_text::{StateContent, StateKind, StateSentence, StateSpan};
use diddy_core::{EmojiEntry, PowerTag, PreviewText, StickerPack, Who};
use serde_json::{Value, json};

#[test]
fn state_lines_are_worded_in_the_language_on_screen() {
    // Read before the switch, as loaded packs, members and badges are.
    let stored = Stored::read();
    // Built before the language is picked, as rows already loaded are when
    // the user switches in the settings.
    let joined = StateContent {
        kind: StateKind::CallJoined,
        sentence: StateSentence::JoinedCall {
            name: "{{name}}".into(),
        },
    };
    let invited = StateContent {
        kind: StateKind::Invite,
        sentence: StateSentence::Invited {
            actor: "Ava".into(),
            target: "{{actor}}".into(),
        },
    };
    assert_eq!(invited.to_plain(), "Ava invited {{actor}}");
    // A preview loaded before the switch, as the inbox keeps them.
    let preview = PreviewText::Invited(Who::Named("{{name}}".into()));
    assert_eq!(preview.to_plain(), "Invited {{name}}");

    assert_eq!(diddy_i18n::select("de"), "de");
    assert_eq!(
        joined.spans(),
        [
            StateSpan::Name("{{name}}".into()),
            StateSpan::Text(" ist dem Anruf beigetreten".into()),
        ]
    );
    assert_eq!(
        invited.spans(),
        [
            StateSpan::Name("Ava".into()),
            StateSpan::Text(" hat ".into()),
            StateSpan::Name("{{actor}}".into()),
            StateSpan::Text(" eingeladen".into()),
        ]
    );

    assert_eq!(preview.to_plain(), "Hat {{name}} eingeladen");
    previews();
    polls_stay_english_only_where_sent();
    scheduled_messages();
    other_texts();
    dates();
    verification_emojis();
    built_in_names(&stored);
}

// Called from the one test above: the language is chosen there.

fn previews() {
    for (preview, german) in [
        (PreviewText::Encrypted, "Verschlüsselte Nachricht"),
        (PreviewText::Poll(None), "📊 Umfrage"),
        (PreviewText::Photo(Some("a.png".into())), "Foto: a.png"),
        (PreviewText::Joined, "Ist dem Raum beigetreten"),
        (PreviewText::Kicked(Who::You), "Hat dich entfernt"),
        (PreviewText::Written("Photo".into()), "Photo"),
    ] {
        assert_eq!(preview.to_plain(), german);
    }
}

fn polls_stay_english_only_where_sent() {
    let poll = PollContent {
        question: "Lunch?".into(),
        answers: vec![PollAnswer {
            id: "a".into(),
            text: "Pizza".into(),
            voters: vec!["@a:x".into()],
        }],
        max_selections: 1,
        disclosed: false,
        ended: false,
    };
    let tally = poll.tally(None);
    assert_eq!(
        polls::hint(&poll),
        "Wähle eine Antwort · Ergebnisse erscheinen nach Ende der Umfrage"
    );
    assert_eq!(polls::footer(&tally, false), "1 Stimme abgegeben");
    assert_eq!(
        polls::check_draft("", &[], true, 1),
        Err("Gib eine Frage ein.")
    );
    // Sent to the room, so not in the sender's language.
    assert_eq!(
        polls::end_text(&poll, &tally),
        "The poll has ended. Top answer: Pizza"
    );
}

fn scheduled_messages() {
    // A file written before this change: the reason is stored in English.
    let file = r#"{"version":1,"user_id":"@me:x","messages":[{"id":"a","room_id":"!r:x",
        "send_at_ms":1,"created_at_ms":1,"route":"local","content":{},"draft":{"text":"hi"},
        "delivery":{"state":"failed","reason":"Diddy stopped while sending it. Check the room before you send it again."}}]}"#;
    let records = StoredSchedule::decode(file.as_bytes(), "@me:x").expect("an old file");
    let Delivery::Failed { reason } = &records[0].delivery else {
        panic!("{:?}", records[0].delivery);
    };
    assert_eq!(reason, INTERRUPTED);
    assert_eq!(
        failure_reason(reason),
        "Diddy wurde während des Sendens beendet. Sieh im Raum nach, bevor du sie erneut sendest."
    );
    assert_eq!(failure_reason("{{reason}}"), "{{reason}}");

    assert_eq!(Route::Local.label(), "Nur während Diddy läuft");
    assert_eq!(format_duration(48 * 60 * 60 * 1000), "2 Tage");
    assert_eq!(count_label(1), "1 geplante Nachricht");
    assert_eq!(
        SendAtCheck::TooFar.message(),
        Some("Höchstens ein Jahr im Voraus.")
    );
}

fn other_texts() {
    assert_eq!(
        cancel_message(CancelKind::Other, false, "{{reason}}"),
        "Die Verifizierung ist fehlgeschlagen: {{reason}}."
    );
    let report = ModerationReport {
        done: vec!["{{reason}}".into()],
        failed: vec![("@c:x".into(), "{{user}}".into())],
    };
    assert_eq!(
        report.summary(ModerationAction::Ban),
        "{{reason}} wurde gebannt. @c:x konnte nicht gebannt werden: {{user}}."
    );
    assert_eq!(
        redaction_summary(2, 0, false),
        "2 Nachrichten wurden gelöscht."
    );
    assert_eq!(TrackState::Playing.label(), "Läuft gerade");
    assert_eq!(NotificationContent::Full.label(), "Vollständige Vorschau");
    assert_eq!(lifetime_label(86_400_000), "1 Tag");
    assert_eq!(lifetime_label(30 * 86_400_000), "30 Tage");
}

fn dates() {
    // The short names are texts of their own: "März" cut at three bytes would
    // split the "ä".
    let months: Vec<String> = (1..=12)
        .map(|month| format_date("MMM", 2026, month, 1, 0))
        .collect();
    assert_eq!(
        months,
        [
            "Jan.", "Feb.", "März", "Apr.", "Mai", "Juni", "Juli", "Aug.", "Sept.", "Okt.", "Nov.",
            "Dez."
        ]
    );
    // The pattern is the user's; only the names are translated.
    assert_eq!(
        format_date("dddd, D MMMM YY", 2026, 3, 5, 4),
        "Donnerstag, 5 März 26"
    );
    assert_eq!(format_date("ddd dd d", 2026, 12, 22, 2), "Di. Di 2");
    assert_eq!(format_date("YYYY-MM-DD", 2026, 12, 22, 2), "2026-12-22");

    assert_eq!(dates::long_date(2026, 12, 22), "22. Dezember 2026");
    assert_eq!(dates::month_first_date(2026, 3, 5), "5. März 2026");
    assert_eq!(dates::weekday_date(2, 22, 12, None), "Di., 22. Dez.");
    assert_eq!(
        dates::weekday_date(5, 1, 1, Some(2027)),
        "Fr., 1. Jan. 2027"
    );
}

fn verification_emojis() {
    let emoji = |name: &str| EmojiEntry {
        symbol: String::new(),
        name: name.into(),
    };
    for (english, german) in [
        ("Dog", "Hund"),
        ("Spanner", "Schraubenschlüssel"),
        ("Thumbs Up", "Daumen Hoch"),
        ("Smiley", "Lächeln"),
        ("Pin", "Stecknadel"),
        // Not in the specification.
        ("Dragon", "Dragon"),
    ] {
        assert_eq!(emoji(english).label(), german);
    }
}

/// Data with Diddy's own names in it, and names people gave that read alike.
struct Stored {
    given: PowerTag,
    roles: RoomRoles,
    user_pack: StickerPack,
    room_pack: StickerPack,
    badge: Badge,
    own_badge: Badge,
}

impl Stored {
    fn read() -> Self {
        let tags = json!({"100": {"name": "Admin"}});
        Self {
            given: power_tag(100, &parse_tags(&tags)),
            roles: RoomRoles::new(Value::Null, &Value::Null, Vec::new(), "@me:x"),
            user_pack: StickerPack::default(),
            room_pack: StickerPack {
                room_id: Some("!r:x".into()),
                ..StickerPack::default()
            },
            badge: global_badge("g.apple").expect("built in"),
            own_badge: Badge {
                id: "c.tag.1".into(),
                name: "Apple".into(),
                ..global_badge("g.apple").expect("built in")
            },
        }
    }
}

fn built_in_names(stored: &Stored) {
    let none = Default::default();
    assert_eq!(power_tag(0, &none).label(), "Mitglied");
    assert_eq!(power_tag(75, &none).label(), "Moderator 75");
    assert_eq!(power_tag(25, &none).label(), "Mitglied 25");
    assert_eq!(power_tag(-1, &none).label(), "Stumm");
    assert_eq!(creator_tag().label(), "Gründer");
    // The data stays English; a name the room gave is shown as written.
    assert_eq!(power_tag(0, &none).name, "Member");
    assert_eq!(stored.given.label(), "Admin");
    assert_eq!(stored.roles.threshold_label(50), "Moderator und höher");
    assert_eq!(stored.roles.threshold_label(0), "Mitglied und höher");

    assert_eq!(stored.user_pack.label(), "Persönliches Paket");
    assert_eq!(stored.room_pack.label(), "Unbekannt");

    assert_eq!(stored.badge.label(), "Apfel");
    assert_eq!(stored.own_badge.label(), "Apple");
}
