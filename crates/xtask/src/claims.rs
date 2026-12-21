//! `cargo xtask claim` and `cargo xtask claim-sweep`: who works on an issue
//! (`.github/workflows/claims.yml` calls them).
//!
//! A comment that starts with `/take` assigns its author, unless someone else holds the issue;
//! `/drop` gives it back. An issue is held by its assignees and by the authors of open pull
//! requests that close it. An assignment lapses after [`LAPSE_DAYS`] days in which the assignee
//! neither opened such a pull request nor commented on the issue; the daily sweep then
//! unassigns them.

use std::{
    env,
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::{plan::gh, time};

/// Quiet days after which an assignment without a pull request lapses.
pub const LAPSE_DAYS: i64 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Take,
    Drop,
}

/// The command a comment starts with, if any.
pub fn command(body: &str) -> Option<Command> {
    match body
        .split_whitespace()
        .next()?
        .to_ascii_lowercase()
        .as_str()
    {
        "/take" => Some(Command::Take),
        "/drop" => Some(Command::Drop),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequest {
    pub number: u64,
    pub author: String,
}

/// What a command needs to know about an issue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub open: bool,
    pub assignees: Vec<String>,
    /// The open pull requests that close the issue.
    pub pull_requests: Vec<PullRequest>,
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

impl Issue {
    fn assigned_to(&self, login: &str) -> bool {
        self.assignees.iter().any(|assignee| same(assignee, login))
    }

    fn pull_request_of(&self, login: &str) -> Option<&PullRequest> {
        self.pull_requests.iter().find(|pr| same(&pr.author, login))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Assign,
    Unassign,
    Reply(String),
}

/// The reaction on the command comment: 👍 when it changed the assignment, 👎 when it only
/// got an answer.
pub fn reaction(actions: &[Action]) -> &'static str {
    if actions
        .iter()
        .any(|action| matches!(action, Action::Assign | Action::Unassign))
    {
        "+1"
    } else {
        "-1"
    }
}

/// What to do when `login` comments `command` on `issue`.
pub fn answer(command: Command, issue: &Issue, login: &str) -> Vec<Action> {
    match command {
        Command::Take => take(issue, login),
        Command::Drop => give_back(issue, login),
    }
}

fn take(issue: &Issue, login: &str) -> Vec<Action> {
    if !issue.open {
        return vec![Action::Reply(
            "This issue is closed, so there is nothing to take.".into(),
        )];
    }
    if issue.assigned_to(login) {
        return vec![Action::Reply("This issue is already yours.".into())];
    }
    let others: Vec<String> = issue
        .assignees
        .iter()
        .filter(|assignee| !same(assignee, login))
        .map(|assignee| format!("@{assignee}"))
        .collect();
    if !others.is_empty() {
        return vec![Action::Reply(format!(
            "{} {} this issue. Ask on it, or wait: an assignment without a pull request lapses \
             after {LAPSE_DAYS} days without a comment from its assignee.",
            others.join(" and "),
            if others.len() == 1 { "holds" } else { "hold" },
        ))];
    }
    if let Some(pr) = issue
        .pull_requests
        .iter()
        .find(|pr| !same(&pr.author, login))
    {
        return vec![Action::Reply(format!(
            "@{}'s pull request #{} closes this issue already: test it or comment there \
             instead of starting a second one.",
            pr.author, pr.number
        ))];
    }
    vec![Action::Assign]
}

fn give_back(issue: &Issue, login: &str) -> Vec<Action> {
    if !issue.assigned_to(login) {
        return vec![Action::Reply(
            "This issue is not assigned to you, so there is nothing to drop.".into(),
        )];
    }
    let mut actions = vec![Action::Unassign];
    if let Some(pr) = issue.pull_request_of(login) {
        actions.push(Action::Reply(format!(
            "Close #{} as well: while it is open, it still holds this issue.",
            pr.number
        )));
    }
    actions
}

/// Whether `assignee`'s assignment has lapsed at `now` (Unix seconds): they have no open pull
/// request that closes the issue, and neither the assignment nor their last comment is newer
/// than [`LAPSE_DAYS`] days. Without a known assignment time nothing lapses.
pub fn lapsed(
    issue: &Issue,
    assignee: &str,
    assigned_at: Option<i64>,
    last_comment: Option<i64>,
    now: i64,
) -> bool {
    if issue.pull_request_of(assignee).is_some() {
        return false;
    }
    let Some(assigned_at) = assigned_at else {
        return false;
    };
    let last = last_comment.map_or(assigned_at, |comment| comment.max(assigned_at));
    now - last >= LAPSE_DAYS * 86_400
}

pub fn lapse_note(assignee: &str) -> String {
    format!(
        "@{assignee}, your assignment lapsed: no pull request and no comment from you for \
         {LAPSE_DAYS} days. Comment `/take` to take the issue again."
    )
}

// GitHub glue: everything below only reads and writes through the gh CLI.

const ISSUE_FIELDS: &str = "number state
  assignees(first: 10) { nodes { login } }
  closedByPullRequestsReferences(first: 20, includeClosedPrs: false) {
    nodes { number author { login } }
  }
  timelineItems(last: 100, itemTypes: [ASSIGNED_EVENT, ISSUE_COMMENT]) {
    nodes {
      __typename
      ... on AssignedEvent { createdAt assignee { ... on User { login } } }
      ... on IssueComment { createdAt author { login } }
    }
  }";

#[derive(Deserialize)]
struct Login {
    login: String,
}

#[derive(Deserialize)]
struct Nodes<T> {
    nodes: Vec<T>,
}

#[derive(Deserialize)]
struct ApiPullRequest {
    number: u64,
    author: Option<Login>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TimelineItem {
    #[serde(rename = "__typename")]
    kind: String,
    created_at: Option<String>,
    assignee: Option<Login>,
    author: Option<Login>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiIssue {
    number: u64,
    state: String,
    assignees: Nodes<Login>,
    closed_by_pull_requests_references: Nodes<ApiPullRequest>,
    timeline_items: Nodes<TimelineItem>,
}

impl ApiIssue {
    fn issue(&self) -> Issue {
        Issue {
            open: self.state == "OPEN",
            assignees: self
                .assignees
                .nodes
                .iter()
                .map(|a| a.login.clone())
                .collect(),
            pull_requests: self
                .closed_by_pull_requests_references
                .nodes
                .iter()
                .map(|pr| PullRequest {
                    number: pr.number,
                    author: pr
                        .author
                        .as_ref()
                        .map(|a| a.login.clone())
                        .unwrap_or_default(),
                })
                .collect(),
        }
    }

    /// The latest time of a timeline item of `kind` whose `who` is `login`.
    fn latest(
        &self,
        kind: &str,
        login: &str,
        who: impl Fn(&TimelineItem) -> Option<&Login>,
    ) -> Result<Option<i64>> {
        let mut latest = None;
        for item in &self.timeline_items.nodes {
            if item.kind != kind || !who(item).is_some_and(|w| same(&w.login, login)) {
                continue;
            }
            if let Some(at) = &item.created_at {
                latest = latest.max(Some(time::parse_utc_timestamp(at)?));
            }
        }
        Ok(latest)
    }
}

fn var(name: &str) -> Result<String> {
    env::var(name)
        .ok()
        .filter(|value| !value.is_empty())
        .with_context(|| format!("Missing environment variable {name}"))
}

fn split_repo(repo: &str) -> Result<(&str, &str)> {
    repo.split_once('/')
        .with_context(|| format!("GH_REPO is not owner/name: {repo}"))
}

fn read_issue(repo: &str, number: u64) -> Result<ApiIssue> {
    #[derive(Deserialize)]
    struct Data {
        data: Repository,
    }
    #[derive(Deserialize)]
    struct Repository {
        repository: IssueOnly,
    }
    #[derive(Deserialize)]
    struct IssueOnly {
        issue: ApiIssue,
    }
    let (owner, name) = split_repo(repo)?;
    let query = format!(
        "query($owner: String!, $name: String!, $number: Int!) {{
           repository(owner: $owner, name: $name) {{ issue(number: $number) {{ {ISSUE_FIELDS} }} }}
         }}"
    );
    let json = gh(&[
        "api",
        "graphql",
        "-f",
        &format!("query={query}"),
        "-F",
        &format!("owner={owner}"),
        "-F",
        &format!("name={name}"),
        "-F",
        &format!("number={number}"),
    ])?;
    let data: Data = serde_json::from_str(&json).context("Unexpected answer for the issue")?;
    Ok(data.data.repository.issue)
}

fn open_issues(repo: &str) -> Result<Vec<ApiIssue>> {
    #[derive(Deserialize)]
    struct Data {
        data: Repository,
    }
    #[derive(Deserialize)]
    struct Repository {
        repository: Issues,
    }
    #[derive(Deserialize)]
    struct Issues {
        issues: Page,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Page {
        nodes: Vec<ApiIssue>,
        page_info: PageInfo,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct PageInfo {
        has_next_page: bool,
        end_cursor: Option<String>,
    }
    let (owner, name) = split_repo(repo)?;
    let query = format!(
        "query($owner: String!, $name: String!, $cursor: String) {{
           repository(owner: $owner, name: $name) {{
             issues(states: OPEN, first: 50, after: $cursor) {{
               nodes {{ {ISSUE_FIELDS} }}
               pageInfo {{ hasNextPage endCursor }}
             }}
           }}
         }}"
    );
    let mut issues = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut args = vec![
            "api".to_owned(),
            "graphql".to_owned(),
            "-f".to_owned(),
            format!("query={query}"),
            "-F".to_owned(),
            format!("owner={owner}"),
            "-F".to_owned(),
            format!("name={name}"),
        ];
        if let Some(cursor) = &cursor {
            args.extend(["-f".to_owned(), format!("cursor={cursor}")]);
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let page: Data =
            serde_json::from_str(&gh(&args)?).context("Unexpected answer for the issues")?;
        let page = page.data.repository.issues;
        issues.extend(page.nodes);
        match (page.page_info.has_next_page, page.page_info.end_cursor) {
            (true, Some(next)) => cursor = Some(next),
            _ => return Ok(issues),
        }
    }
}

fn reply(repo: &str, number: u64, body: &str) -> Result<()> {
    gh(&[
        "issue",
        "comment",
        &number.to_string(),
        "--repo",
        repo,
        "--body",
        body,
    ])
    .map(|_| ())
}

fn unassign(repo: &str, number: u64, login: &str) -> Result<()> {
    gh(&[
        "api",
        "-X",
        "DELETE",
        &format!("repos/{repo}/issues/{number}/assignees"),
        "-f",
        &format!("assignees[]={login}"),
    ])
    .map(|_| ())
}

/// Reads `GH_REPO`, `ISSUE_NUMBER`, `COMMENT_ID`, `COMMENT_NODE_ID`, `COMMENT_AUTHOR` and
/// `COMMENT_BODY`, answers the command the comment starts with, reacts to the comment and hides
/// it as resolved.
pub fn run_command() -> Result<()> {
    let repo = var("GH_REPO")?;
    let number: u64 = var("ISSUE_NUMBER")?
        .parse()
        .context("ISSUE_NUMBER is no number")?;
    let login = var("COMMENT_AUTHOR")?;
    let Some(command) = command(&env::var("COMMENT_BODY").unwrap_or_default()) else {
        println!("The comment starts with no command.");
        return Ok(());
    };
    let issue = read_issue(&repo, number)?.issue();
    let actions = answer(command, &issue, &login);
    let mut reaction = reaction(&actions);
    for action in actions {
        match action {
            Action::Assign => {
                let json = gh(&[
                    "api",
                    "-X",
                    "POST",
                    &format!("repos/{repo}/issues/{number}/assignees"),
                    "-f",
                    &format!("assignees[]={login}"),
                    "--jq",
                    "[.assignees[].login]",
                ])?;
                let assignees: Vec<String> = serde_json::from_str(&json)?;
                if !assignees.iter().any(|a| same(a, &login)) {
                    reply(
                        &repo,
                        number,
                        &format!("GitHub did not let me assign @{login}. A maintainer can."),
                    )?;
                    reaction = "confused";
                    continue;
                }
                println!("Assigned {login} to #{number}.");
            }
            Action::Unassign => {
                unassign(&repo, number, &login)?;
                println!("Unassigned {login} from #{number}.");
            }
            Action::Reply(body) => reply(&repo, number, &body)?,
        }
    }
    let comment = var("COMMENT_ID")?;
    gh(&[
        "api",
        "-X",
        "POST",
        &format!("repos/{repo}/issues/comments/{comment}/reactions"),
        "-f",
        &format!("content={reaction}"),
    ])?;
    // Handled commands are hidden as resolved, so they do not clutter the issue.
    gh(&[
        "api",
        "graphql",
        "-f",
        "query=mutation($id: ID!) { minimizeComment(input: {subjectId: $id, classifier: RESOLVED}) \
         { minimizedComment { isMinimized } } }",
        "-f",
        &format!("id={}", var("COMMENT_NODE_ID")?),
    ])
    .map(|_| ())
}

/// Reads `GH_REPO` and `APPLY`: unassigns every lapsed assignment when `APPLY` is `true`,
/// otherwise only lists them.
pub fn run_sweep() -> Result<()> {
    let repo = var("GH_REPO")?;
    let apply = env::var("APPLY").is_ok_and(|value| value == "true");
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
    let mut count = 0;
    for api in open_issues(&repo)? {
        let issue = api.issue();
        for assignee in &issue.assignees {
            let assigned_at =
                api.latest("AssignedEvent", assignee, |item| item.assignee.as_ref())?;
            let last_comment = api.latest("IssueComment", assignee, |item| item.author.as_ref())?;
            if !lapsed(&issue, assignee, assigned_at, last_comment, now) {
                continue;
            }
            count += 1;
            println!("#{}: {assignee}'s assignment lapsed.", api.number);
            if apply {
                unassign(&repo, api.number, assignee)?;
                reply(&repo, api.number, &lapse_note(assignee))?;
            }
        }
    }
    if !apply && count > 0 {
        println!(
            "Nothing changed: the repository variable CLAIMS_LAPSE is not \"true\" (dry run)."
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 86_400;

    fn issue(assignees: &[&str], pull_requests: &[(u64, &str)]) -> Issue {
        Issue {
            open: true,
            assignees: assignees.iter().map(|&a| a.to_owned()).collect(),
            pull_requests: pull_requests
                .iter()
                .map(|&(number, author)| PullRequest {
                    number,
                    author: author.into(),
                })
                .collect(),
        }
    }

    fn replies(actions: &[Action]) -> bool {
        matches!(actions, [Action::Reply(_)])
    }

    #[test]
    fn reads_the_command_at_the_start_of_a_comment() {
        assert_eq!(command("/take"), Some(Command::Take));
        assert_eq!(command("  /TAKE\nI start tonight."), Some(Command::Take));
        assert_eq!(command("/drop no time this week"), Some(Command::Drop));
        assert_eq!(command("I would /take this"), None);
        assert_eq!(command("/taken"), None);
        assert_eq!(command(""), None);
    }

    #[test]
    fn take_assigns_a_free_issue() {
        assert_eq!(
            answer(Command::Take, &issue(&[], &[]), "anton"),
            [Action::Assign]
        );
        // Your own pull request does not stand in your way.
        assert_eq!(
            answer(Command::Take, &issue(&[], &[(7, "Anton")]), "anton"),
            [Action::Assign]
        );
    }

    #[test]
    fn take_leaves_an_issue_that_someone_else_holds() {
        let held = answer(Command::Take, &issue(&["luis"], &[]), "anton");
        assert!(replies(&held));
        let Action::Reply(text) = &held[0] else {
            unreachable!()
        };
        assert!(text.starts_with("@luis holds this issue."));

        let two = answer(Command::Take, &issue(&["luis", "gabriel"], &[]), "anton");
        let Action::Reply(text) = &two[0] else {
            unreachable!()
        };
        assert!(text.starts_with("@luis and @gabriel hold this issue."));

        let by_pull_request = answer(Command::Take, &issue(&[], &[(12, "luis")]), "anton");
        let Action::Reply(text) = &by_pull_request[0] else {
            unreachable!()
        };
        assert!(text.starts_with("@luis's pull request #12 closes this issue already"));
    }

    #[test]
    fn take_answers_on_an_issue_that_is_yours_or_closed() {
        assert!(replies(&answer(
            Command::Take,
            &issue(&["Anton"], &[]),
            "anton"
        )));
        let closed = Issue {
            open: false,
            ..issue(&[], &[])
        };
        assert!(replies(&answer(Command::Take, &closed, "anton")));
    }

    #[test]
    fn drop_unassigns_only_the_assignee() {
        assert_eq!(
            answer(Command::Drop, &issue(&["anton", "luis"], &[]), "anton"),
            [Action::Unassign]
        );
        assert!(replies(&answer(
            Command::Drop,
            &issue(&["luis"], &[]),
            "anton"
        )));
    }

    #[test]
    fn drop_reminds_of_an_open_pull_request() {
        let actions = answer(Command::Drop, &issue(&["anton"], &[(9, "anton")]), "anton");
        assert_eq!(actions[0], Action::Unassign);
        assert!(matches!(&actions[1], Action::Reply(text) if text.starts_with("Close #9")));
    }

    #[test]
    fn reacts_with_a_thumb_up_only_when_the_assignment_changed() {
        assert_eq!(reaction(&[Action::Assign]), "+1");
        assert_eq!(
            reaction(&[Action::Unassign, Action::Reply("Close #9".into())]),
            "+1"
        );
        assert_eq!(reaction(&[Action::Reply("@luis holds this".into())]), "-1");
    }

    #[test]
    fn an_assignment_lapses_after_quiet_days_without_a_pull_request() {
        let free = issue(&["anton"], &[]);
        let now = 100 * DAY;
        assert!(!lapsed(&free, "anton", Some(now - 4 * DAY), None, now));
        assert!(lapsed(&free, "anton", Some(now - 5 * DAY), None, now));
        // A comment from the assignee keeps it.
        assert!(!lapsed(
            &free,
            "anton",
            Some(now - 30 * DAY),
            Some(now - DAY),
            now
        ));
        // An old comment does not reach past a newer assignment.
        assert!(!lapsed(
            &free,
            "anton",
            Some(now - DAY),
            Some(now - 30 * DAY),
            now
        ));
        // Unknown assignment time: nothing lapses.
        assert!(!lapsed(&free, "anton", None, None, now));
    }

    #[test]
    fn the_assignees_own_pull_request_keeps_the_assignment() {
        let now = 100 * DAY;
        let theirs = issue(&["anton"], &[(5, "Anton")]);
        assert!(!lapsed(&theirs, "anton", Some(now - 30 * DAY), None, now));
        let someone_elses = issue(&["anton"], &[(5, "luis")]);
        assert!(lapsed(
            &someone_elses,
            "anton",
            Some(now - 30 * DAY),
            None,
            now
        ));
    }
}
