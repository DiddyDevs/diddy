use std::collections::{HashMap, HashSet};

use anyhow::{Context as _, Result};
use diddy_i18n::{t, tn};
use matrix_sdk::ruma::events::AnyMessageLikeEventContent;
use matrix_sdk::ruma::events::poll::end::PollEndEventContent;
use matrix_sdk::ruma::events::poll::response::PollResponseEventContent;
use matrix_sdk::ruma::events::poll::start::PollKind;
use matrix_sdk::ruma::events::poll::unstable_end::UnstablePollEndEventContent;
use matrix_sdk::ruma::events::poll::unstable_response::UnstablePollResponseEventContent;
use matrix_sdk::ruma::events::poll::unstable_start::{
    NewUnstablePollStartEventContent, UnstablePollAnswer, UnstablePollAnswers,
    UnstablePollStartContentBlock, UnstablePollStartEventContent,
};
use matrix_sdk::ruma::{EventId, OwnedEventId, RoomId, TransactionId, UInt};
use matrix_sdk_ui::timeline::PollResult;

use crate::service::{Core, CoreFuture};

pub const MIN_ANSWERS: usize = 2;
pub const MAX_ANSWERS: usize = 20;
pub const MAX_TEXT: usize = 340;

/// One answer of a poll and who currently votes for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PollAnswer {
    pub id: String,
    pub text: String,
    /// User ids, in no particular order.
    pub voters: Vec<String>,
}

/// A poll in the timeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PollContent {
    pub question: String,
    pub answers: Vec<PollAnswer>,
    /// At least 1, at most the number of answers.
    pub max_selections: usize,
    /// Results show while the poll is open. Unknown kinds count as
    /// undisclosed, as MSC3381 says.
    pub disclosed: bool,
    pub ended: bool,
}

/// What the card shows for one viewer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PollTally {
    /// Votes per answer, in the order of [`PollContent::answers`].
    pub counts: Vec<usize>,
    /// People who vote for at least one answer.
    pub voters: usize,
    /// The answer ids the viewer votes for.
    pub mine: Vec<String>,
    /// Numbers show once the poll ended, and while open for disclosed polls.
    pub show_results: bool,
    /// Indices of the answers with the most votes; empty without votes.
    pub top: Vec<usize>,
}

// Clamp before narrowing to usize so large Matrix limits cannot wrap on wasm32.
fn selection_limit(requested: u64, answers: usize) -> usize {
    requested.clamp(1, answers.max(1) as u64) as usize
}

impl PollContent {
    pub(crate) fn from_result(result: PollResult) -> Self {
        let mut votes: HashMap<String, Vec<String>> = result
            .votes
            .into_iter()
            .map(|(id, users)| (id, users.into_iter().map(String::from).collect()))
            .collect();
        let answers: Vec<PollAnswer> = result
            .answers
            .into_iter()
            .map(|answer| PollAnswer {
                voters: votes.remove(&answer.id).unwrap_or_default(),
                id: answer.id,
                text: answer.text,
            })
            .collect();
        Self {
            question: result.question,
            max_selections: selection_limit(result.max_selections, answers.len()),
            answers,
            disclosed: result.kind == PollKind::Disclosed,
            ended: result.end_time.is_some(),
        }
    }

    pub fn multiple(&self) -> bool {
        self.max_selections > 1
    }

    pub fn tally(&self, me: Option<&str>) -> PollTally {
        let counts: Vec<usize> = self.answers.iter().map(|a| a.voters.len()).collect();
        let voters: HashSet<&str> = self
            .answers
            .iter()
            .flat_map(|a| a.voters.iter().map(String::as_str))
            .collect();
        let mine = match me {
            Some(me) => self
                .answers
                .iter()
                .filter(|a| a.voters.iter().any(|v| v == me))
                .map(|a| a.id.clone())
                .collect(),
            None => Vec::new(),
        };
        let best = counts.iter().copied().max().unwrap_or(0);
        let top = if best == 0 {
            Vec::new()
        } else {
            (0..counts.len()).filter(|&i| counts[i] == best).collect()
        };
        PollTally {
            counts,
            voters: voters.len(),
            mine,
            show_results: self.ended || self.disclosed,
            top,
        }
    }
}

/// A click on an answer: single choice replaces, multiple choice toggles up
/// to `max_selections`.
pub fn toggle_selection(current: &[String], id: &str, max_selections: usize) -> Vec<String> {
    if max_selections <= 1 {
        return vec![id.to_owned()];
    }
    if current.iter().any(|c| c == id) {
        return current.iter().filter(|c| *c != id).cloned().collect();
    }
    let mut next = current.to_vec();
    if next.len() < max_selections {
        next.push(id.to_owned());
    }
    next
}

/// The share of voters who chose an answer, 0.0 to 1.0.
pub fn share(count: usize, voters: usize) -> f32 {
    if voters == 0 {
        0.0
    } else {
        count as f32 / voters as f32
    }
}

/// "3 · 60%" next to an answer.
pub fn count_label(count: usize, voters: usize) -> String {
    format!(
        "{count} · {}%",
        (share(count, voters) * 100.0).round() as u32
    )
}

/// The line under the question.
pub fn hint(poll: &PollContent) -> String {
    if poll.ended {
        return t!("Poll ended").to_owned();
    }
    let count = poll.max_selections;
    match (poll.multiple(), poll.disclosed) {
        (false, true) => t!("Select one answer").to_owned(),
        (false, false) => t!("Select one answer · results show after the poll ends").to_owned(),
        (true, true) => t!("Select up to {{count}}", count = count),
        (true, false) => t!(
            "Select up to {{count}} · results show after the poll ends",
            count = count
        ),
    }
}

/// The line under the answers: the votes, or that a vote failed.
pub fn footer(tally: &PollTally, failed: bool) -> String {
    if failed {
        return t!("Could not send your vote. Try again.").to_owned();
    }
    if tally.show_results {
        tn!("{{count}} vote", "{{count}} votes", tally.voters)
    } else {
        tn!("{{count}} vote cast", "{{count}} votes cast", tally.voters)
    }
}

/// The text of an end event, which clients without polls show. It is sent to
/// the room, so it stays English whatever the sender's language is.
pub fn end_text(poll: &PollContent, tally: &PollTally) -> String {
    if tally.top.is_empty() {
        return "The poll has ended. No votes were cast.".to_owned();
    }
    let names: Vec<&str> = tally
        .top
        .iter()
        .map(|&i| poll.answers[i].text.as_str())
        .collect();
    let plural = if names.len() > 1 { "s" } else { "" };
    format!(
        "The poll has ended. Top answer{plural}: {}",
        names.join(", ")
    )
}

/// An end event of a poll, as read from the room.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PollEnd {
    pub sender: String,
    pub timestamp_ms: u64,
}

/// A vote (a poll response event), as read from the room.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PollVote {
    pub sender: String,
    pub timestamp_ms: u64,
    pub answers: Vec<String>,
}

/// An event that relates to a poll.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PollRelation {
    End(PollEnd),
    Vote(PollVote),
}

const UNSTABLE_END: &str = "org.matrix.msc3381.poll.end";
const UNSTABLE_RESPONSE: &str = "org.matrix.msc3381.poll.response";
/// The stable event types (Matrix 1.10+).
pub const STABLE_START: &str = "m.poll.start";
const STABLE_END: &str = "m.poll.end";
const STABLE_RESPONSE: &str = "m.poll.response";

/// Reads a poll end or vote from an event's JSON, in its unstable or stable
/// form; anything else is `None`.
pub fn poll_relation(event: &serde_json::Value) -> Option<PollRelation> {
    let sender = event.get("sender")?.as_str()?.to_owned();
    let timestamp_ms = event.get("origin_server_ts")?.as_u64()?;
    let content = event.get("content")?;
    let answers = match event.get("type")?.as_str()? {
        UNSTABLE_END | STABLE_END => {
            return Some(PollRelation::End(PollEnd {
                sender,
                timestamp_ms,
            }));
        }
        UNSTABLE_RESPONSE => content.get(UNSTABLE_RESPONSE)?.get("answers")?,
        STABLE_RESPONSE => content.get("m.selections")?,
        _ => return None,
    };
    let answers = answers
        .as_array()?
        .iter()
        .map(|a| a.as_str().map(str::to_owned))
        .collect::<Option<Vec<_>>>()?;
    Some(PollRelation::Vote(PollVote {
        sender,
        timestamp_ms,
        answers,
    }))
}

/// The poll a stable `m.poll.response` or `m.poll.end` event refers to.
pub fn stable_relation_target(event: &serde_json::Value) -> Option<String> {
    match event.get("type")?.as_str()? {
        STABLE_END | STABLE_RESPONSE => {}
        _ => return None,
    }
    let relates_to = event.get("content")?.get("m.relates_to")?;
    if relates_to.get("rel_type")?.as_str()? != "m.reference" {
        return None;
    }
    Some(relates_to.get("event_id")?.as_str()?.to_owned())
}

/// The poll of a stable `m.poll.start` event's content, without votes;
/// `None` for an edit or content that is not a valid poll.
pub fn stable_start(content: &serde_json::Value) -> Option<PollContent> {
    use matrix_sdk::ruma::events::poll::start::PollStartEventContent;
    use matrix_sdk::ruma::events::room::message::Relation;
    let start: PollStartEventContent = serde_json::from_value(content.clone()).ok()?;
    if matches!(start.relates_to, Some(Relation::Replacement(_))) {
        return None;
    }
    let poll = start.poll;
    let answers: Vec<PollAnswer> = poll
        .answers
        .iter()
        .map(|answer| PollAnswer {
            text: answer.text.find_plain().unwrap_or(&answer.id).to_owned(),
            id: answer.id.clone(),
            voters: Vec::new(),
        })
        .collect();
    Some(PollContent {
        question: poll.question.text.find_plain()?.to_owned(),
        max_selections: selection_limit(u64::from(poll.max_selections), answers.len()),
        answers,
        disclosed: poll.kind == PollKind::Disclosed,
        ended: false,
    })
}

/// Whether `sender` may end a poll that `poll_sender` started: MSC3381 only
/// honours an end from the poll's sender or from someone who may redact
/// other people's events.
pub fn may_end(sender: &str, poll_sender: &str, may_redact_others: bool) -> bool {
    sender == poll_sender || may_redact_others
}

/// When the poll ended: the earliest end event from someone allowed to end
/// it, `None` while it is open. Other end events are ignored.
pub fn effective_end(
    poll_sender: &str,
    ends: &[PollEnd],
    may_redact_others: impl Fn(&str) -> bool,
) -> Option<u64> {
    ends.iter()
        .filter(|end| may_end(&end.sender, poll_sender, may_redact_others(&end.sender)))
        .map(|end| end.timestamp_ms)
        .min()
}

impl PollContent {
    /// The poll counted again from its votes, ending at `end`, after
    /// MSC3381's rules as the SDK applies them: a person's latest vote up to
    /// the end counts; one naming an unknown answer counts for nothing; only
    /// the first `max_selections` answers of a vote count.
    pub fn recount(&self, votes: &[PollVote], end: Option<u64>) -> PollContent {
        let mut latest: HashMap<&str, &PollVote> = HashMap::new();
        for vote in votes {
            if end.is_some_and(|end| vote.timestamp_ms > end) {
                continue;
            }
            match latest.get(vote.sender.as_str()) {
                Some(kept) if kept.timestamp_ms >= vote.timestamp_ms => {}
                _ => {
                    latest.insert(&vote.sender, vote);
                }
            }
        }
        let known: HashSet<&str> = self.answers.iter().map(|a| a.id.as_str()).collect();
        let mut voters: HashMap<&str, Vec<String>> = HashMap::new();
        for (sender, vote) in latest {
            if vote.answers.iter().any(|a| !known.contains(a.as_str())) {
                continue;
            }
            for answer in vote.answers.iter().take(self.max_selections) {
                let list = voters.entry(answer.as_str()).or_default();
                if !list.iter().any(|v| v == sender) {
                    list.push(sender.to_owned());
                }
            }
        }
        PollContent {
            answers: self
                .answers
                .iter()
                .map(|a| PollAnswer {
                    voters: voters.remove(a.id.as_str()).unwrap_or_default(),
                    ..a.clone()
                })
                .collect(),
            ended: end.is_some(),
            ..self.clone()
        }
    }
}

/// A poll ready to send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PollDraft {
    pub question: String,
    pub answers: Vec<String>,
    /// Results show while the poll is open.
    pub disclosed: bool,
    pub max_selections: usize,
}

/// The dialog's input cleaned up for sending, or what is wrong with it. Empty
/// answers are dropped; the number of selections is kept between 1 and the
/// number of answers.
pub fn check_draft(
    question: &str,
    answers: &[String],
    disclosed: bool,
    max_selections: usize,
) -> Result<PollDraft, &'static str> {
    let question = question.trim();
    let answers: Vec<String> = answers
        .iter()
        .map(|a| a.trim())
        .filter(|a| !a.is_empty())
        .map(str::to_owned)
        .collect();
    if question.is_empty() {
        return Err(t!("Enter a question."));
    }
    if question.chars().count() > MAX_TEXT {
        return Err(t!("The question is too long."));
    }
    if answers.len() < MIN_ANSWERS {
        return Err(t!("Add at least two answers."));
    }
    if answers.len() > MAX_ANSWERS {
        return Err(t!("At most 20 answers."));
    }
    if answers.iter().any(|a| a.chars().count() > MAX_TEXT) {
        return Err(t!("An answer is too long."));
    }
    let distinct: HashSet<String> = answers.iter().map(|a| a.to_lowercase()).collect();
    if distinct.len() != answers.len() {
        return Err(t!("Two answers are the same."));
    }
    Ok(PollDraft {
        question: question.to_owned(),
        max_selections: max_selections.clamp(1, answers.len()),
        answers,
        disclosed,
    })
}

/// What clients without polls show: the question and the numbered answers.
/// Sent to the room, so it holds no words of the app.
pub fn fallback_text(draft: &PollDraft) -> String {
    let mut text = draft.question.clone();
    for (i, answer) in draft.answers.iter().enumerate() {
        text.push_str(&format!("\n{}. {answer}", i + 1));
    }
    text
}

fn start_content(draft: &PollDraft) -> Result<NewUnstablePollStartEventContent> {
    let answers: Vec<UnstablePollAnswer> = draft
        .answers
        .iter()
        .map(|text| UnstablePollAnswer::new(TransactionId::new().to_string(), text.clone()))
        .collect();
    let answers = UnstablePollAnswers::try_from(answers)
        .ok()
        .context("bad answers")?;
    let mut block = UnstablePollStartContentBlock::new(draft.question.clone(), answers);
    block.kind = if draft.disclosed {
        PollKind::Disclosed
    } else {
        PollKind::Undisclosed
    };
    block.max_selections = UInt::try_from(draft.max_selections as u64)?;
    Ok(NewUnstablePollStartEventContent::plain_text(
        fallback_text(draft),
        block,
    ))
}

/// The event that starts a poll.
pub(crate) fn start_event(draft: &PollDraft) -> Result<AnyMessageLikeEventContent> {
    let content = UnstablePollStartEventContent::New(start_content(draft)?);
    Ok(AnyMessageLikeEventContent::UnstablePollStart(content))
}

/// The event that votes for `answers`. A stable poll is answered with the stable type.
pub(crate) fn vote_event(
    poll: OwnedEventId,
    answers: Vec<String>,
    stable: bool,
) -> AnyMessageLikeEventContent {
    if stable {
        AnyMessageLikeEventContent::PollResponse(PollResponseEventContent::new(
            answers.into(),
            poll,
        ))
    } else {
        AnyMessageLikeEventContent::UnstablePollResponse(UnstablePollResponseEventContent::new(
            answers, poll,
        ))
    }
}

impl Core {
    /// Sends a new poll to the room.
    pub fn send_poll(&self, room_id: String, draft: PollDraft) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let (timeline, _) = core.timeline_for(&RoomId::parse(&room_id)?).await?;
            timeline
                .send(start_event(&draft)?)
                .await
                .map_err(crate::tasks::error)
                .context(diddy_i18n::t!("Could not send the poll. Please try again."))?;
            Ok(())
        })
    }

    /// Votes for `answers` in a poll; an empty list withdraws the vote. A
    /// poll in a thread is voted on through the open thread's timeline.
    pub fn vote_poll(
        &self,
        room_id: String,
        thread_root: Option<String>,
        poll_event_id: String,
        answers: Vec<String>,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let timeline = core
                .scoped_timeline(&room_id, thread_root.as_deref())
                .await?;
            let event_id = EventId::parse(&poll_event_id)?;
            let stable = timeline
                .item_by_event_id(&event_id)
                .await
                .is_some_and(|item| crate::timeline::stable_poll_start(&item).is_some());
            let content = vote_event(event_id, answers, stable);
            timeline.send(content).await.map_err(crate::tasks::error)?;
            Ok(())
        })
    }

    /// Ends a poll, naming the top answers for clients without polls. A poll
    /// in a thread is ended through the open thread's timeline.
    pub fn end_poll(
        &self,
        room_id: String,
        thread_root: Option<String>,
        poll_event_id: String,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let timeline = core
                .scoped_timeline(&room_id, thread_root.as_deref())
                .await?;
            let event_id = EventId::parse(&poll_event_id)?;
            let item = timeline
                .item_by_event_id(&event_id)
                .await
                .context(diddy_i18n::t!("The poll is no longer loaded."))?;
            if let Some(start) = crate::timeline::stable_poll_start(&item) {
                let votes = crate::timeline::poll_relations(timeline.room(), &event_id)
                    .await
                    .map(|(_, votes)| votes)
                    .unwrap_or_default();
                let poll = start.recount(&votes, None);
                let text = end_text(&poll, &poll.tally(None));
                timeline
                    .send(AnyMessageLikeEventContent::PollEnd(
                        PollEndEventContent::with_plain_text(text, event_id),
                    ))
                    .await
                    .map_err(crate::tasks::error)
                    .context(diddy_i18n::t!("Could not end the poll."))?;
                return Ok(());
            }
            let poll = item
                .content()
                .as_poll()
                .context(diddy_i18n::t!("This message is not a poll."))?;
            let poll = PollContent::from_result(poll.results());
            let text = end_text(&poll, &poll.tally(None));
            timeline
                .send(AnyMessageLikeEventContent::UnstablePollEnd(
                    UnstablePollEndEventContent::new(text, event_id),
                ))
                .await
                .map_err(crate::tasks::error)
                .context(diddy_i18n::t!("Could not end the poll."))?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn poll(votes: &[&[&str]]) -> PollContent {
        PollContent {
            question: "Lunch?".into(),
            answers: votes
                .iter()
                .enumerate()
                .map(|(i, voters)| PollAnswer {
                    id: format!("a{i}"),
                    text: format!("Answer {i}"),
                    voters: voters.iter().map(|v| (*v).to_owned()).collect(),
                })
                .collect(),
            max_selections: 1,
            disclosed: true,
            ended: false,
        }
    }

    #[test]
    fn tallies_count_people_once_and_find_the_top_answers() {
        let mut multi = poll(&[&["@a:x", "@b:x"], &["@a:x", "@c:x"], &[]]);
        multi.max_selections = 2;
        let tally = multi.tally(Some("@a:x"));
        assert_eq!(tally.counts, vec![2, 2, 0]);
        assert_eq!(tally.voters, 3);
        assert_eq!(tally.mine, vec!["a0".to_owned(), "a1".to_owned()]);
        assert_eq!(tally.top, vec![0, 1]);
        assert!(multi.tally(None).mine.is_empty());
        assert!(poll(&[&[], &[]]).tally(None).top.is_empty());
    }

    #[test]
    fn undisclosed_polls_show_results_only_once_ended() {
        let mut hidden = poll(&[&["@a:x"], &[]]);
        hidden.disclosed = false;
        assert!(!hidden.tally(None).show_results);
        assert_eq!(
            hint(&hidden),
            "Select one answer · results show after the poll ends"
        );
        assert_eq!(footer(&hidden.tally(None), false), "1 vote cast");
        hidden.ended = true;
        assert!(hidden.tally(None).show_results);
        assert_eq!(hint(&hidden), "Poll ended");
        assert_eq!(footer(&hidden.tally(None), false), "1 vote");
        assert_eq!(
            footer(&hidden.tally(None), true),
            "Could not send your vote. Try again."
        );
    }

    #[test]
    fn hints_name_the_number_of_choices() {
        let mut three = poll(&[&[], &[], &[]]);
        assert_eq!(hint(&three), "Select one answer");
        three.max_selections = 3;
        assert_eq!(hint(&three), "Select up to 3");
    }

    #[test]
    fn clicks_replace_or_toggle_within_the_limit() {
        let ids = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(toggle_selection(&ids(&["a"]), "b", 1), ids(&["b"]));
        assert_eq!(toggle_selection(&ids(&["a"]), "b", 2), ids(&["a", "b"]));
        assert_eq!(toggle_selection(&ids(&["a", "b"]), "a", 2), ids(&["b"]));
        assert_eq!(
            toggle_selection(&ids(&["a", "b"]), "c", 2),
            ids(&["a", "b"])
        );
    }

    #[test]
    fn counts_show_rounded_shares() {
        assert_eq!(count_label(1, 3), "1 · 33%");
        assert_eq!(count_label(0, 0), "0 · 0%");
        assert_eq!(share(2, 4), 0.5);
    }

    #[test]
    fn end_texts_name_the_top_answers() {
        let tied = poll(&[&["@a:x"], &["@b:x"], &[]]);
        assert_eq!(
            end_text(&tied, &tied.tally(None)),
            "The poll has ended. Top answers: Answer 0, Answer 1"
        );
        let empty = poll(&[&[], &[]]);
        assert_eq!(
            end_text(&empty, &empty.tally(None)),
            "The poll has ended. No votes were cast."
        );
    }

    #[test]
    fn drafts_are_cleaned_and_checked() {
        let answers = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let draft = check_draft(" Lunch? ", &answers(&["Pizza ", "", " Pasta"]), false, 5).unwrap();
        assert_eq!(draft.question, "Lunch?");
        assert_eq!(draft.answers, answers(&["Pizza", "Pasta"]));
        assert_eq!(draft.max_selections, 2);
        assert_eq!(
            check_draft("", &answers(&["a", "b"]), true, 1),
            Err("Enter a question.")
        );
        assert_eq!(
            check_draft("Q", &answers(&["a", " "]), true, 1),
            Err("Add at least two answers.")
        );
        assert_eq!(
            check_draft("Q", &answers(&["Yes", "yes"]), true, 1),
            Err("Two answers are the same.")
        );
        assert_eq!(
            check_draft(&"x".repeat(341), &answers(&["a", "b"]), true, 1),
            Err("The question is too long.")
        );
        let many: Vec<String> = (0..21).map(|i| i.to_string()).collect();
        assert_eq!(check_draft("Q", &many, true, 1), Err("At most 20 answers."));
    }

    fn end(sender: &str, timestamp_ms: u64) -> PollEnd {
        PollEnd {
            sender: sender.into(),
            timestamp_ms,
        }
    }

    fn vote(sender: &str, timestamp_ms: u64, answers: &[&str]) -> PollVote {
        PollVote {
            sender: sender.into(),
            timestamp_ms,
            answers: answers.iter().map(|a| (*a).to_owned()).collect(),
        }
    }

    #[test]
    fn only_the_sender_or_a_moderator_ends_a_poll() {
        assert!(may_end("@ann:x", "@ann:x", false));
        assert!(may_end("@mod:x", "@ann:x", true));
        assert!(!may_end("@bob:x", "@ann:x", false));

        let moderators = |user: &str| user == "@mod:x";
        let ends = [end("@bob:x", 10), end("@mod:x", 30), end("@ann:x", 20)];
        assert_eq!(effective_end("@ann:x", &ends, moderators), Some(20));
        assert_eq!(effective_end("@ann:x", &ends[..1], moderators), None);
        assert_eq!(effective_end("@ann:x", &[], moderators), None);
    }

    #[test]
    fn recounts_take_each_persons_latest_vote_up_to_the_end() {
        let open = poll(&[&["@stale:x"], &[]]);
        let votes = [
            vote("@a:x", 1, &["a0"]),
            vote("@a:x", 5, &["a1"]),
            vote("@b:x", 2, &["a0"]),
            vote("@b:x", 9, &["a1"]),
            vote("@c:x", 3, &["a0", "nope"]),
            vote("@d:x", 4, &[]),
        ];
        let ended = open.recount(&votes, Some(6));
        assert!(ended.ended);
        assert_eq!(ended.answers[0].voters, vec!["@b:x".to_owned()]);
        assert_eq!(ended.answers[1].voters, vec!["@a:x".to_owned()]);
        let still_open = open.recount(&votes, None);
        assert!(!still_open.ended);
        assert!(still_open.answers[0].voters.is_empty());
        let mut later = still_open.answers[1].voters.clone();
        later.sort();
        assert_eq!(later, vec!["@a:x".to_owned(), "@b:x".to_owned()]);
    }

    #[test]
    fn selection_limits_are_bounded_by_the_answer_count() {
        assert_eq!(selection_limit(0, 3), 1);
        assert_eq!(selection_limit(1, 3), 1);
        assert_eq!(selection_limit(2, 3), 2);
        assert_eq!(selection_limit(4, 3), 3);
        assert_eq!(selection_limit(1_u64 << 32, 3), 3);
        assert_eq!(selection_limit(u64::from(UInt::MAX), 3), 3);
        assert_eq!(selection_limit(2, 0), 1);
    }

    #[test]
    fn recounts_keep_only_the_allowed_number_of_answers() {
        let mut multi = poll(&[&[], &[], &[]]);
        multi.max_selections = 2;
        let counted = multi.recount(&[vote("@a:x", 1, &["a2", "a0", "a1"])], None);
        let counts: Vec<usize> = counted.answers.iter().map(|a| a.voters.len()).collect();
        assert_eq!(counts, vec![1, 0, 1]);
    }

    #[test]
    fn ends_and_votes_are_read_from_event_json() {
        let end_event = serde_json::json!({
            "type": "org.matrix.msc3381.poll.end",
            "sender": "@ann:x",
            "origin_server_ts": 42,
            "content": {"m.relates_to": {"rel_type": "m.reference", "event_id": "$p"}},
        });
        assert_eq!(
            poll_relation(&end_event),
            Some(PollRelation::End(end("@ann:x", 42)))
        );
        let vote_event = serde_json::json!({
            "type": "org.matrix.msc3381.poll.response",
            "sender": "@bob:x",
            "origin_server_ts": 43,
            "content": {"org.matrix.msc3381.poll.response": {"answers": ["a1"]}},
        });
        assert_eq!(
            poll_relation(&vote_event),
            Some(PollRelation::Vote(vote("@bob:x", 43, &["a1"])))
        );
        let reaction = serde_json::json!({
            "type": "m.reaction",
            "sender": "@bob:x",
            "origin_server_ts": 44,
        });
        assert_eq!(poll_relation(&reaction), None);
    }

    #[test]
    fn stable_ends_and_votes_are_read_and_point_at_their_poll() {
        let vote_event = serde_json::json!({
            "type": "m.poll.response",
            "sender": "@bob:x",
            "origin_server_ts": 43,
            "content": {
                "m.selections": ["a0", "a1"],
                "m.relates_to": {"rel_type": "m.reference", "event_id": "$p"},
            },
        });
        assert_eq!(
            poll_relation(&vote_event),
            Some(PollRelation::Vote(vote("@bob:x", 43, &["a0", "a1"])))
        );
        assert_eq!(stable_relation_target(&vote_event).as_deref(), Some("$p"));
        let end_event = serde_json::json!({
            "type": "m.poll.end",
            "sender": "@ann:x",
            "origin_server_ts": 44,
            "content": {
                "m.text": [{"body": "The poll has ended."}],
                "m.relates_to": {"rel_type": "m.reference", "event_id": "$p"},
            },
        });
        assert_eq!(
            poll_relation(&end_event),
            Some(PollRelation::End(end("@ann:x", 44)))
        );
        assert_eq!(stable_relation_target(&end_event).as_deref(), Some("$p"));
        // Only the stable types point at a poll this way, and only by reference.
        let unstable = serde_json::json!({
            "type": "org.matrix.msc3381.poll.end",
            "content": {"m.relates_to": {"rel_type": "m.reference", "event_id": "$p"}},
        });
        assert_eq!(stable_relation_target(&unstable), None);
        let mut threaded = vote_event.clone();
        threaded["content"]["m.relates_to"]["rel_type"] = "m.thread".into();
        assert_eq!(stable_relation_target(&threaded), None);
    }

    #[test]
    fn stable_starts_read_the_question_answers_and_kind() {
        let content = serde_json::json!({
            "m.text": [{"body": "Lunch?\n1. Pizza\n2. Pasta"}],
            "m.poll": {
                "kind": "m.disclosed",
                "max_selections": 5,
                "question": {"m.text": [{"body": "Lunch?"}]},
                "answers": [
                    {"m.id": "p", "m.text": [{"mimetype": "text/html", "body": "<b>Pizza</b>"}, {"body": "Pizza"}]},
                    {"m.id": "q", "m.text": [{"body": "Pasta"}]},
                ],
            },
        });
        let poll = stable_start(&content).unwrap();
        assert_eq!(poll.question, "Lunch?");
        let answers: Vec<(&str, &str)> = poll
            .answers
            .iter()
            .map(|a| (a.id.as_str(), a.text.as_str()))
            .collect();
        assert_eq!(answers, vec![("p", "Pizza"), ("q", "Pasta")]);
        // More selections than answers are clamped.
        assert_eq!(poll.max_selections, 2);
        assert!(poll.disclosed);
        assert!(!poll.ended);
        assert!(poll.answers.iter().all(|a| a.voters.is_empty()));

        // Without a kind the poll is undisclosed; one selection by default.
        let mut plain = content.clone();
        plain["m.poll"].as_object_mut().unwrap().remove("kind");
        plain["m.poll"]
            .as_object_mut()
            .unwrap()
            .remove("max_selections");
        let plain = stable_start(&plain).unwrap();
        assert!(!plain.disclosed);
        assert_eq!(plain.max_selections, 1);

        // An edit is no new poll, and broken content is none.
        let mut edit = content.clone();
        edit["m.relates_to"] = serde_json::json!({"rel_type": "m.replace", "event_id": "$p"});
        edit["m.new_content"] = content.clone();
        assert_eq!(stable_start(&edit), None);
        assert_eq!(stable_start(&serde_json::json!({"m.text": []})), None);
    }

    #[test]
    fn stable_polls_count_their_votes_like_unstable_ones() {
        let mut content = serde_json::json!({
            "m.text": [{"body": "Lunch?"}],
            "m.poll": {
                "question": {"m.text": [{"body": "Lunch?"}]},
                "answers": [
                    {"m.id": "p", "m.text": [{"body": "Pizza"}]},
                    {"m.id": "q", "m.text": [{"body": "Pasta"}]},
                ],
            },
        });
        let poll = stable_start(&content).unwrap();
        let votes = [
            vote("@a:x", 1, &["p"]),
            vote("@a:x", 2, &["q"]),
            vote("@b:x", 3, &["q"]),
            vote("@c:x", 9, &["p"]),
        ];
        let counted = poll.recount(&votes, Some(5));
        assert!(counted.ended);
        assert_eq!(counted.tally(None).counts, vec![0, 2]);

        content["m.poll"]["max_selections"] = (1_u64 << 32).into();
        let multi = stable_start(&content).unwrap();
        let counted = multi.recount(&[vote("@a:x", 1, &["p", "q"])], None);
        assert_eq!(counted.tally(None).counts, vec![1, 1]);
    }

    #[test]
    fn sent_polls_carry_the_previous_clients_content() {
        let draft = check_draft("Lunch?", &["Pizza".into(), "Pasta".into()], true, 1).unwrap();
        let content = serde_json::to_value(start_content(&draft).unwrap()).unwrap();
        let block = &content["org.matrix.msc3381.poll.start"];
        assert_eq!(block["question"]["org.matrix.msc1767.text"], "Lunch?");
        assert_eq!(block["kind"], "org.matrix.msc3381.poll.disclosed");
        assert_eq!(block["max_selections"], 1);
        assert_eq!(block["answers"][1]["org.matrix.msc1767.text"], "Pasta");
        assert_eq!(
            content["org.matrix.msc1767.text"],
            "Lunch?\n1. Pizza\n2. Pasta"
        );
    }
}
