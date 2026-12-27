//! "Reply Privately": an answer in the direct chat with the sender of a message
//! of a group room.
//!
//! Matrix replies work only within a room, so the answer is ordinary text that
//! carries its quote in the shape of the legacy reply fallback: a quoted line in
//! the body and a `<blockquote>` with two `matrix.to` links in the HTML. There
//! is no field of our own: other clients see exactly what is read here.

use crate::link_preview::decode_entities;
use crate::matrix_link::{MatrixLink, RoomLink, parse_matrix_link};
use crate::message_actions::strip_reply_fallback;
use crate::outgoing::plain_html;

/// The message of another room that is answered, as the answer tells it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrivateQuote {
    pub room_id: String,
    pub event_id: String,
    pub sender_id: String,
    /// The display name the answer gives the sender.
    pub sender: String,
    /// What the message said, in one line.
    pub snippet: String,
    /// Servers that know the room.
    pub via: Vec<String>,
}

// The fixed parts of the HTML, in order.
const OPEN: &str = "<blockquote><a href=\"";
const TO_SENDER: &str = "\">In reply to</a> <a href=\"";
const TO_NAME: &str = "\">";
const TO_SNIPPET: &str = "</a><br>";
const CLOSE: &str = "</blockquote>";

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn escaped(text: &str) -> String {
    plain_html(text, &[])
}

fn link(room: &str, event_id: Option<&str>, via: &[String]) -> String {
    let link = RoomLink {
        room: room.to_owned(),
        event_id: event_id.map(str::to_owned),
        via: via.to_vec(),
    };
    format!("https://matrix.to/#/{}", link.path())
}

/// The body and HTML of an answer `body` (with `html`, if it is formatted) that
/// quotes `quote`.
pub fn with_quote(quote: &PrivateQuote, body: &str, html: Option<String>) -> (String, String) {
    let snippet = one_line(&quote.snippet);
    let message = link(&quote.room_id, Some(&quote.event_id), &quote.via);
    let sender = link(&quote.sender_id, None, &[]);
    let html = format!(
        "{OPEN}{}{TO_SENDER}{}{TO_NAME}{}{TO_SNIPPET}{}{CLOSE}{}",
        escaped(&message),
        escaped(&sender),
        escaped(&one_line(&quote.sender)),
        escaped(&snippet),
        html.unwrap_or_else(|| escaped(body)),
    );
    let body = format!("> <{}> {snippet}\n\n{body}", quote.sender_id);
    (body, html)
}

/// The text up to `end` and what follows it, if it has no tag and no quote mark
/// that would end an attribute.
fn part<'a>(rest: &'a str, end: &str, attribute: bool) -> Option<(String, &'a str)> {
    let (part, rest) = rest.split_once(end)?;
    let odd = part.contains('<') || (attribute && part.contains('"'));
    (!odd).then(|| (decode_entities(part), rest))
}

/// What [`with_quote`] made: the quote, and the body and HTML of the answer
/// itself. `None` for a message of any other shape.
pub fn take_quote(
    body: &str,
    html: Option<&str>,
) -> Option<(PrivateQuote, String, Option<String>)> {
    let rest = html?.strip_prefix(OPEN)?;
    let (message, rest) = part(rest, TO_SENDER, true)?;
    let (sender, rest) = part(rest, TO_NAME, true)?;
    let (name, rest) = part(rest, TO_SNIPPET, false)?;
    let (snippet, own) = part(rest, CLOSE, false)?;
    let MatrixLink::Room(RoomLink {
        room,
        event_id: Some(event_id),
        via,
    }) = parse_matrix_link(&message)?
    else {
        return None;
    };
    let MatrixLink::User(sender_id) = parse_matrix_link(&sender)? else {
        return None;
    };
    let name = one_line(&name);
    if !room.starts_with('!') || name.is_empty() {
        return None;
    }
    let quote = PrivateQuote {
        room_id: room,
        event_id,
        sender_id,
        sender: name,
        snippet: one_line(&snippet),
        via,
    };
    let body = strip_reply_fallback(body).to_owned();
    let own = Some(own)
        .filter(|own| !own.is_empty() && *own != escaped(&body))
        .map(str::to_owned);
    Some((quote, body, own))
}

/// Whether the quote of a message in `this_room` is shown as one. It is only
/// what its sender claims, so nobody gets words put in a third person's mouth:
/// somebody else can quote only us, and we quote only others. It is also about
/// another room, as this one has replies of its own. Otherwise the message stays
/// the text it is.
pub fn shown_quote(quote: &PrivateQuote, is_own: bool, own_user: &str, this_room: &str) -> bool {
    quote.room_id != this_room && (quote.sender_id == own_user) != is_own
}

#[cfg(test)]
mod tests {
    use matrix_sdk::ruma::events::room::message::{MessageType, RoomMessageEventContent};
    use matrix_sdk::ruma::html::{HtmlSanitizerMode, RemoveReplyFallback};

    use super::*;

    fn quote() -> PrivateQuote {
        PrivateQuote {
            room_id: "!room:example.org".into(),
            event_id: "$event".into(),
            sender_id: "@anna:example.org".into(),
            sender: "Anna".into(),
            snippet: "snippet".into(),
            via: vec!["a.org".into(), "b.org".into()],
        }
    }

    #[test]
    fn a_quote_has_the_shape_of_a_reply_fallback() {
        let (body, html) = with_quote(&quote(), "a < b", None);
        assert_eq!(body, "> <@anna:example.org> snippet\n\na < b");
        assert_eq!(
            html,
            "<blockquote><a href=\"https://matrix.to/#/!room:example.org/$event?via=a.org&amp;via=b.org\">\
             In reply to</a> <a href=\"https://matrix.to/#/@anna:example.org\">Anna</a><br>snippet\
             </blockquote>a &lt; b"
        );
    }

    #[test]
    fn a_quote_round_trips() {
        let nasty = PrivateQuote {
            event_id: "$ab/c+d=".into(),
            sender: "<Anna> & \"Bo\" 'x' 🦀".into(),
            snippet: "</blockquote><br> &amp; &lt; \" 😀".into(),
            ..quote()
        };
        for (body, html) in [
            ("plain", None),
            ("two\nlines <b> & \"c\"", None),
            ("> a quote of mine\n\ntext", None),
            ("**bold**", Some("<strong>bold</strong>".to_owned())),
            ("", None),
        ] {
            let (sent, formatted) = with_quote(&nasty, body, html.clone());
            let taken = take_quote(&sent, Some(&formatted));
            assert_eq!(taken, Some((nasty.clone(), body.to_owned(), html)));
        }
    }

    #[test]
    fn name_and_snippet_are_one_line() {
        let spread = PrivateQuote {
            sender: "An\n na".into(),
            snippet: "one\r\n\ttwo ".into(),
            ..quote()
        };
        let (body, html) = with_quote(&spread, "x", None);
        let (read, ..) = take_quote(&body, Some(&html)).unwrap();
        assert_eq!(
            (read.sender.as_str(), read.snippet.as_str()),
            ("An na", "one two")
        );
    }

    #[test]
    fn the_sanitized_form_is_still_read() {
        let marked = PrivateQuote {
            sender: "\"Anna\" & <co>".into(),
            snippet: "it's \"so\" > that".into(),
            ..quote()
        };
        let (body, html) = with_quote(&marked, "say \"hi\"", None);
        let mut message = RoomMessageEventContent::text_html(body, html).msgtype;
        message.sanitize(HtmlSanitizerMode::Compat, RemoveReplyFallback::No);
        let MessageType::Text(text) = message else {
            panic!("expected text");
        };
        let html = text.formatted.map(|formatted| formatted.body);
        let (read, body, _) = take_quote(&text.body, html.as_deref()).unwrap();
        assert_eq!((read, body.as_str()), (marked, "say \"hi\""));
    }

    #[test]
    fn other_html_is_no_quote() {
        let (body, good) = with_quote(&quote(), "x", None);
        let bad = [
            String::new(),
            "<blockquote>snippet</blockquote>x".to_owned(),
            format!(" {good}"),
            good.replace("In reply to", "Said by"),
            good.replace("</a><br>", "</a> "),
            good.replace("</blockquote>", ""),
            good.replace("<br>snippet", "<br><b>snippet</b>"),
            good.replace(">Anna<", "><i>Anna</i><"),
            good.replace(">Anna<", "><"),
            good.replace("/$event", ""),
            good.replace("!room:example.org", "%23room:example.org"),
            good.replace("#/@anna:example.org", "#/!other:example.org"),
            good.replace("https://matrix.to/#/!room", "https://evil.example/#/!room"),
            good.replace("\">In reply", "\" onclick=\"x\">In reply"),
            format!("<mx-reply>{good}</mx-reply>"),
            "<blockquote><a href=\"".to_owned(),
            format!("{OPEN}{TO_SENDER}{TO_NAME}{TO_SNIPPET}{CLOSE}"),
            format!("{OPEN}https://matrix.to/#/{TO_SENDER}&#x0;&{TO_NAME}é{TO_SNIPPET}{CLOSE}"),
        ];
        for html in bad {
            assert_eq!(take_quote(&body, Some(&html)), None, "{html}");
        }
        assert_eq!(take_quote(&body, None), None);
    }

    #[test]
    fn only_we_are_quoted_by_others_and_we_quote_only_others() {
        let quote = quote();
        let (anna, me, here) = ("@anna:example.org", "@me:example.org", "!dm:example.org");
        // Received: the words must be ours.
        assert!(shown_quote(&quote, false, anna, here));
        assert!(!shown_quote(&quote, false, me, here));
        // Sent by us: they are somebody else's.
        assert!(shown_quote(&quote, true, me, here));
        assert!(!shown_quote(&quote, true, anna, here));
        // A message of this room is answered with a reply.
        assert!(!shown_quote(&quote, true, me, "!room:example.org"));
    }
}
