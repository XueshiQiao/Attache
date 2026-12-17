//! `attache-host github …`: the pull requests and issues of the GitHub
//! repository a folder belongs to, for a client's list beside a window.
//!
//! ```text
//! attache-host github prs    --path <base64> [--state open|closed|merged|all] [--limit N] [--after <cursor>]
//! attache-host github issues --path <base64> [--state open|closed|all] [--limit N] [--after <cursor>]
//! attache-host github pr    <number> --path <base64>
//! attache-host github issue <number> --path <base64>
//! ```
//!
//! It is here, and not in each client, for the reason everything else is:
//! the folder is a folder on this host, the login that may read a private
//! repository is this host's, and the phone, the desktop app and the
//! terminal one then show the same list from the same lines.
//!
//! Every run starts exactly one `gh` (GitHub's own CLI), by its full path,
//! in that folder: `gh api graphql` with `{owner}` and `{repo}`, which gh
//! fills in from the folder's remotes the way it does for all its commands
//! (`gh repo set-default` included), and which uses gh's own login. One
//! request answers a whole page — the repository's name, how many pull
//! requests and issues are open, and the rows — so a client that shows a
//! list starts one process, once, when the person asks. Nothing here runs
//! again on its own: there is no `--watch`, and a client must not put one
//! round it on a timer (AGENTS.md).
//!
//! No `gh`, no login, a folder that is no repository of GitHub's, GitHub out
//! of reach: each is one line, `{"t":"error","why",…}`, and the client says
//! so. Nothing else in a client may depend on this command working.

use crate::input::decode;
use crate::{paths, time};
use serde_json::{json, Value};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// How long one `gh` may take. A list nobody is shown is worse than a line
/// that says GitHub did not answer.
const TIMEOUT: Duration = Duration::from_secs(25);
/// GraphQL's own most for one page.
const LIMIT_MAX: u32 = 100;
const LIMIT_DEFAULT: u32 = 30;

const PR_FIELDS: &str = "number title state isDraft url createdAt updatedAt author{login} \
    headRefName baseRefName reviewDecision additions deletions changedFiles \
    comments{totalCount} labels(first:10){nodes{name color}} \
    commits(last:1){nodes{commit{statusCheckRollup{state}}}}";
const ISSUE_FIELDS: &str = "number title state stateReason url createdAt updatedAt author{login} \
    comments{totalCount} labels(first:10){nodes{name color}} assignees(first:5){nodes{login}}";
const REPO_FIELDS: &str =
    "nameWithOwner url openPrs:pullRequests(states:OPEN){totalCount} openIssues:issues(states:OPEN){totalCount}";

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Pr,
    Issue,
}

impl Kind {
    fn row(self) -> &'static str {
        match self {
            Kind::Pr => "pr",
            Kind::Issue => "issue",
        }
    }
}

/// Why there is no answer, as a client reads it.
#[derive(Debug, PartialEq)]
struct Fail {
    why: &'static str,
    detail: String,
}

impl Fail {
    fn new(why: &'static str, detail: impl Into<String>) -> Fail {
        Fail { why, detail: detail.into() }
    }
    fn line(&self) -> Value {
        json!({ "t": "error", "why": self.why, "detail": self.detail })
    }
}

pub fn run(args: &[String]) -> i32 {
    let usage = || {
        eprintln!("Usage:\n  attache-host github prs --path <base64> [--state open|closed|merged|all] [--limit N] [--after <cursor>]\n  attache-host github issues --path <base64> [--state open|closed|all] [--limit N] [--after <cursor>]\n  attache-host github pr <number> --path <base64>\n  attache-host github issue <number> --path <base64>");
        2
    };
    let Some((verb, rest)) = args.split_first() else {
        return usage();
    };
    let lines = match verb.as_str() {
        "prs" | "issues" => {
            let kind = if verb == "prs" { Kind::Pr } else { Kind::Issue };
            let Some(states) = states(kind, plain_arg(rest, "--state").unwrap_or("open")) else {
                return usage();
            };
            let limit = match plain_arg(rest, "--limit") {
                None => LIMIT_DEFAULT,
                Some(n) => match n.parse::<u32>() {
                    Ok(n) if (1..=LIMIT_MAX).contains(&n) => n,
                    _ => return usage(),
                },
            };
            let after = plain_arg(rest, "--after");
            if after.is_some_and(|c| !is_cursor(c)) {
                return usage();
            }
            let Some(folder) = text_arg(rest, "--path") else {
                return usage();
            };
            let mut gh_args = vec!["-F".to_owned(), format!("first={limit}")];
            if let Some(cursor) = after {
                // `-f`, the raw one: `-F` would read a value that starts
                // with `@` as a file's name.
                gh_args.extend(["-f".to_owned(), format!("after={cursor}")]);
            }
            ask(&folder, &list_query(kind, states), &gh_args).and_then(|answer| list_lines(kind, &answer))
        }
        "pr" | "issue" => {
            let kind = if verb == "pr" { Kind::Pr } else { Kind::Issue };
            let Some(number) = rest.first().and_then(|n| n.parse::<u32>().ok()).filter(|n| *n > 0) else {
                return usage();
            };
            let Some(folder) = text_arg(rest, "--path") else {
                return usage();
            };
            let gh_args = vec!["-F".to_owned(), format!("number={number}")];
            ask(&folder, &one_query(kind), &gh_args).and_then(|answer| one_lines(kind, &answer))
        }
        _ => return usage(),
    };
    match lines {
        Ok(lines) => {
            for line in lines {
                println!("{line}");
            }
            0
        }
        Err(fail) => {
            println!("{}", fail.line());
            1
        }
    }
}

/// The value after `flag`, base64-decoded into text.
fn text_arg(args: &[String], flag: &str) -> Option<String> {
    let at = args.iter().position(|a| a == flag)?;
    String::from_utf8(decode(args.get(at + 1)?)?).ok()
}

fn plain_arg<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    let at = args.iter().position(|a| a == flag)?;
    args.get(at + 1).map(String::as_str)
}

/// GraphQL's names for the states a client asked for. They are written into
/// the query as they are, which is why they come from this table only.
fn states(kind: Kind, asked: &str) -> Option<&'static str> {
    Some(match (kind, asked) {
        (_, "open") => "[OPEN]",
        (_, "closed") => "[CLOSED]",
        (Kind::Pr, "merged") => "[MERGED]",
        (Kind::Pr, "all") => "[OPEN,CLOSED,MERGED]",
        (Kind::Issue, "all") => "[OPEN,CLOSED]",
        _ => return None,
    })
}

/// A page cursor as GitHub hands them out: base64 of its own. It goes to gh
/// as one argument and never near a shell here, but it arrives over one.
fn is_cursor(s: &str) -> bool {
    (1..=512).contains(&s.len())
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'_' | b'-'))
}

fn list_query(kind: Kind, states: &str) -> String {
    let (field, fields) = match kind {
        Kind::Pr => ("pullRequests", PR_FIELDS),
        Kind::Issue => ("issues", ISSUE_FIELDS),
    };
    format!(
        "query($owner:String!,$name:String!,$first:Int!,$after:String){{repository(owner:$owner,name:$name){{\
         {REPO_FIELDS} items:{field}(first:$first,after:$after,states:{states},\
         orderBy:{{field:UPDATED_AT,direction:DESC}}){{pageInfo{{hasNextPage endCursor}} nodes{{{fields}}}}}}}}}"
    )
}

fn one_query(kind: Kind) -> String {
    // `thread`, because `comments{totalCount}` is already among the row's
    // fields and GraphQL refuses one field asked two ways under one name.
    let comment = "author{login} createdAt body url";
    let (field, fields, more) = match kind {
        Kind::Pr => (
            "pullRequest",
            PR_FIELDS,
            format!(
                "mergeable reviews(first:50){{pageInfo{{hasNextPage}} nodes{{{comment} state}}}}"
            ),
        ),
        Kind::Issue => ("issue", ISSUE_FIELDS, String::new()),
    };
    format!(
        "query($owner:String!,$name:String!,$number:Int!){{repository(owner:$owner,name:$name){{\
         {REPO_FIELDS} item:{field}(number:$number){{{fields} body \
         thread:comments(first:100){{pageInfo{{hasNextPage}} nodes{{{comment}}}}} {more}}}}}}}"
    )
}

// MARK: gh

/// Where gh is, as a full path: `ATTACHE_GH` (a test's stand-in), PATH,
/// then the usual places — an SSH command runs with the system's bare PATH,
/// which holds no Homebrew (the same story as `tmux::binary`).
fn gh_binary() -> Option<PathBuf> {
    if let Some(named) = std::env::var_os("ATTACHE_GH").filter(|s| !s.is_empty()) {
        return Some(PathBuf::from(named));
    }
    let on_path = std::env::var_os("PATH").and_then(|p| {
        std::env::split_paths(&p).map(|d| d.join("gh")).find(|g| g.is_file() && g.is_absolute())
    });
    on_path.or_else(|| {
        [
            PathBuf::from("/opt/homebrew/bin/gh"),
            PathBuf::from("/usr/local/bin/gh"),
            PathBuf::from("/home/linuxbrew/.linuxbrew/bin/gh"),
            PathBuf::from("/usr/bin/gh"),
            PathBuf::from("/bin/gh"),
            PathBuf::from("/snap/bin/gh"),
            paths::home().join(".local/bin/gh"),
        ]
        .into_iter()
        .find(|p| p.is_file())
    })
}

/// The folder a client named: absolute, or `~/…` of whoever runs this.
fn folder_of(text: &str) -> Option<PathBuf> {
    let path = match text.strip_prefix("~/") {
        Some(rest) => paths::home().join(rest),
        None if text == "~" => paths::home(),
        None => PathBuf::from(text),
    };
    (path.is_absolute() && path.is_dir()).then_some(path)
}

/// One GraphQL question to GitHub through gh, in `folder`; the answer's
/// `data.repository`.
fn ask(folder: &str, query: &str, more: &[String]) -> Result<Value, Fail> {
    let Some(folder) = folder_of(folder) else {
        return Err(Fail::new("no_folder", "the folder is not there"));
    };
    let Some(gh) = gh_binary() else {
        return Err(Fail::new("no_gh", "gh, GitHub's command line program, is not installed on this host"));
    };
    let mut args: Vec<String> =
        ["api", "graphql", "-F", "owner={owner}", "-F", "name={repo}"].iter().map(|s| s.to_string()).collect();
    args.extend(more.iter().cloned());
    args.extend(["-f".to_owned(), format!("query={query}")]);
    let (ok, stdout, stderr) = run_gh(&gh, &folder, &args)?;
    let answer: Value = serde_json::from_slice(&stdout).unwrap_or(Value::Null);
    let repository = answer.pointer("/data/repository").filter(|r| r.is_object());
    match repository {
        // An answer with rows and an error beside them (a field this login
        // may not read) is still the rows.
        Some(repository) if repository.get("item").map_or(true, |i| !i.is_null()) => Ok(repository.clone()),
        _ => {
            let said = answer
                .pointer("/errors/0/message")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| stderr.trim().to_owned());
            let said = if said.is_empty() && ok { "gh answered with nothing this program reads".to_owned() } else { said };
            Err(classify(&said))
        }
    }
}

/// gh's own words, sorted into what a client can say something useful
/// about. Checked in this order: gh ends its "no GitHub remote" message by
/// suggesting `gh auth login`, which is not what is wrong there.
fn classify(said: &str) -> Fail {
    let low = said.to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| low.contains(n));
    let why = if has(&["not a git repository", "no git remotes", "none of the git remotes", "unable to determine"]) {
        "no_repo"
    } else if has(&["could not resolve to a pullrequest", "could not resolve to an issue"]) {
        "not_found"
    } else if has(&["could not resolve to a repository"]) {
        "no_repo"
    } else if has(&["gh auth login", "http 401", "bad credentials", "authentication"]) {
        "not_logged_in"
    } else if has(&["error connecting", "dial tcp", "no such host", "timeout", "timed out", "tls", "connection re", "network", "eof"]) {
        "network"
    } else {
        "failed"
    };
    let detail: String = said.trim().chars().take(400).collect();
    Fail::new(why, detail)
}

/// Runs gh to its end, or to `TIMEOUT`: whether it succeeded, and what it
/// wrote.
fn run_gh(gh: &Path, folder: &Path, args: &[String]) -> Result<(bool, Vec<u8>, String), Fail> {
    let mut child = Command::new(gh)
        .args(args)
        .current_dir(folder)
        // Nothing gh might ask, colour or advertise belongs in the answer.
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("NO_COLOR", "1")
        .env("GH_PAGER", "cat")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Fail::new("no_gh", format!("gh could not be started: {e}")))?;
    let (mut out, mut err) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut stdout = Vec::new();
        let _ = out.read_to_end(&mut stdout);
        let mut stderr = Vec::new();
        let _ = err.read_to_end(&mut stderr);
        let _ = tx.send((stdout, stderr));
    });
    match rx.recv_timeout(TIMEOUT) {
        Ok((stdout, stderr)) => {
            let ok = child.wait().map(|s| s.success()).unwrap_or(false);
            Ok((ok, stdout, String::from_utf8_lossy(&stderr).into_owned()))
        }
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(Fail::new("timeout", format!("GitHub did not answer in {} seconds", TIMEOUT.as_secs())))
        }
    }
}

// MARK: the answer, as lines

fn text(v: &Value, path: &str) -> Value {
    v.pointer(path).and_then(Value::as_str).map(|s| json!(s)).unwrap_or(Value::Null)
}

/// GitHub's `OPEN`, `CHANGES_REQUESTED`: lower case, as every other word in
/// this program's output is.
fn word(v: &Value, path: &str) -> Value {
    v.pointer(path).and_then(Value::as_str).map(|s| json!(s.to_lowercase())).unwrap_or(Value::Null)
}

fn when(v: &Value, path: &str) -> Value {
    v.pointer(path).and_then(Value::as_str).and_then(time::parse_iso).map(|t| json!(t)).unwrap_or(Value::Null)
}

fn count(v: &Value, path: &str) -> Value {
    v.pointer(path).and_then(Value::as_u64).map(|n| json!(n)).unwrap_or(json!(0))
}

fn nodes<'a>(v: &'a Value, path: &str) -> &'a [Value] {
    v.pointer(path).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}

fn repo_line(repository: &Value) -> Value {
    json!({
        "t": "repo",
        "name": text(repository, "/nameWithOwner"),
        "url": text(repository, "/url"),
        "open_prs": count(repository, "/openPrs/totalCount"),
        "open_issues": count(repository, "/openIssues/totalCount"),
    })
}

fn row(kind: Kind, node: &Value) -> Value {
    let labels: Vec<Value> = nodes(node, "/labels/nodes")
        .iter()
        .map(|l| json!({ "name": text(l, "/name"), "color": text(l, "/color") }))
        .collect();
    let mut row = json!({
        "t": kind.row(),
        "number": count(node, "/number"),
        "title": text(node, "/title"),
        "state": word(node, "/state"),
        "author": text(node, "/author/login"),
        "created_at": when(node, "/createdAt"),
        "updated_at": when(node, "/updatedAt"),
        "url": text(node, "/url"),
        "labels": labels,
        "comments": count(node, "/comments/totalCount"),
    });
    match kind {
        Kind::Pr => {
            row["draft"] = json!(node.pointer("/isDraft").and_then(Value::as_bool).unwrap_or(false));
            row["head"] = text(node, "/headRefName");
            row["base"] = text(node, "/baseRefName");
            row["review"] = word(node, "/reviewDecision");
            row["checks"] = word(node, "/commits/nodes/0/commit/statusCheckRollup/state");
            row["additions"] = count(node, "/additions");
            row["deletions"] = count(node, "/deletions");
            row["changed_files"] = count(node, "/changedFiles");
        }
        Kind::Issue => {
            row["reason"] = word(node, "/stateReason");
            row["assignees"] =
                json!(nodes(node, "/assignees/nodes").iter().map(|a| text(a, "/login")).collect::<Vec<_>>());
        }
    }
    row
}

fn list_lines(kind: Kind, repository: &Value) -> Result<Vec<Value>, Fail> {
    let mut lines = vec![repo_line(repository)];
    lines.extend(nodes(repository, "/items/nodes").iter().filter(|n| n.is_object()).map(|n| row(kind, n)));
    // Always the last line, so an answer without it was cut short.
    lines.push(json!({
        "t": "end",
        "more": repository.pointer("/items/pageInfo/hasNextPage").and_then(Value::as_bool).unwrap_or(false),
        "cursor": text(repository, "/items/pageInfo/endCursor"),
    }));
    Ok(lines)
}

fn one_lines(kind: Kind, repository: &Value) -> Result<Vec<Value>, Fail> {
    let Some(item) = repository.get("item").filter(|i| i.is_object()) else {
        return Err(Fail::new("not_found", "there is no such number in this repository"));
    };
    let mut head = row(kind, item);
    head["body"] = text(item, "/body");
    if kind == Kind::Pr {
        head["mergeable"] = word(item, "/mergeable");
    }
    // What was said, oldest first: comments, and a pull request's reviews
    // that say something (an approval with no words still says "approved";
    // a bare "commented" review is only the wrapper of comments on lines of
    // code, which are not read here).
    let mut said: Vec<(u64, Value)> = Vec::new();
    for c in nodes(item, "/thread/nodes") {
        said.push((when(c, "/createdAt").as_u64().unwrap_or(0), comment_line(c, None)));
    }
    for r in nodes(item, "/reviews/nodes") {
        let state = word(r, "/state");
        let empty = r.pointer("/body").and_then(Value::as_str).unwrap_or("").trim().is_empty();
        if empty && matches!(state.as_str(), Some("commented") | Some("pending") | None) {
            continue;
        }
        said.push((when(r, "/createdAt").as_u64().unwrap_or(0), comment_line(r, Some(state))));
    }
    said.sort_by_key(|(at, _)| *at);
    let more = ["/thread/pageInfo/hasNextPage", "/reviews/pageInfo/hasNextPage"]
        .iter()
        .any(|p| item.pointer(p).and_then(Value::as_bool).unwrap_or(false));
    let mut lines = vec![repo_line(repository), head];
    lines.extend(said.into_iter().map(|(_, line)| line));
    lines.push(json!({ "t": "end", "more": more }));
    Ok(lines)
}

fn comment_line(node: &Value, review: Option<Value>) -> Value {
    let mut line = json!({
        "t": "comment",
        "kind": if review.is_some() { "review" } else { "comment" },
        "author": text(node, "/author/login"),
        "created_at": when(node, "/createdAt"),
        "body": text(node, "/body"),
        "url": text(node, "/url"),
    });
    if let Some(state) = review {
        line["review"] = state;
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repository(items: Value) -> Value {
        json!({
            "nameWithOwner": "octo/demo",
            "url": "https://github.com/octo/demo",
            "openPrs": { "totalCount": 2 },
            "openIssues": { "totalCount": 7 },
            "items": items,
        })
    }

    #[test]
    fn a_page_of_pull_requests_becomes_rows_between_repo_and_end() {
        let answer = repository(json!({
            "pageInfo": { "hasNextPage": true, "endCursor": "Y3Vyc29yOjI=" },
            "nodes": [{
                "number": 12, "title": "Draw the list", "state": "OPEN", "isDraft": true,
                "url": "https://github.com/octo/demo/pull/12",
                "createdAt": "2026-11-06T05:22:58Z", "updatedAt": "2026-11-06T05:22:59Z",
                "author": { "login": "mona" }, "headRefName": "list", "baseRefName": "main",
                "reviewDecision": "CHANGES_REQUESTED", "additions": 10, "deletions": 2, "changedFiles": 3,
                "comments": { "totalCount": 4 },
                "labels": { "nodes": [{ "name": "bug", "color": "d73a4a" }] },
                "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "state": "FAILURE" } } }] },
            }],
        }));
        let lines = list_lines(Kind::Pr, &answer).unwrap();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0], json!({ "t": "repo", "name": "octo/demo", "url": "https://github.com/octo/demo", "open_prs": 2, "open_issues": 7 }));
        let pr = &lines[1];
        assert_eq!(pr["t"], "pr");
        assert_eq!(pr["number"], 12);
        assert_eq!(pr["state"], "open");
        assert_eq!(pr["draft"], true);
        assert_eq!(pr["author"], "mona");
        assert_eq!(pr["created_at"], 1_793_942_578u64);
        assert_eq!(pr["review"], "changes_requested");
        assert_eq!(pr["checks"], "failure");
        assert_eq!(pr["labels"], json!([{ "name": "bug", "color": "d73a4a" }]));
        assert_eq!(pr["comments"], 4);
        assert_eq!(lines[2], json!({ "t": "end", "more": true, "cursor": "Y3Vyc29yOjI=" }));
    }

    #[test]
    fn what_github_left_out_is_null_and_never_a_missing_row() {
        // A deleted account has no author; a pull request with no checks has
        // no rollup; one nobody reviewed has no decision.
        let answer = repository(json!({
            "pageInfo": { "hasNextPage": false, "endCursor": null },
            "nodes": [{ "number": 3, "title": "t", "state": "MERGED", "author": null,
                        "reviewDecision": null, "commits": { "nodes": [{ "commit": { "statusCheckRollup": null } }] } }],
        }));
        let lines = list_lines(Kind::Pr, &answer).unwrap();
        let pr = &lines[1];
        assert_eq!(pr["state"], "merged");
        assert!(pr["author"].is_null() && pr["review"].is_null() && pr["checks"].is_null());
        assert_eq!(pr["labels"], json!([]));
        assert_eq!(lines[2], json!({ "t": "end", "more": false, "cursor": null }));
    }

    #[test]
    fn an_issue_row_carries_why_it_closed_and_who_has_it() {
        let answer = repository(json!({
            "pageInfo": { "hasNextPage": false, "endCursor": null },
            "nodes": [{ "number": 43, "title": "Guard", "state": "CLOSED", "stateReason": "NOT_PLANNED",
                        "assignees": { "nodes": [{ "login": "mona" }, { "login": "hubot" }] },
                        "comments": { "totalCount": 0 } }],
        }));
        let issue = &list_lines(Kind::Issue, &answer).unwrap()[1];
        assert_eq!(issue["t"], "issue");
        assert_eq!(issue["state"], "closed");
        assert_eq!(issue["reason"], "not_planned");
        assert_eq!(issue["assignees"], json!(["mona", "hubot"]));
        assert!(issue.get("draft").is_none());
    }

    #[test]
    fn one_pull_request_is_its_body_then_what_was_said_in_order() {
        let mut answer = repository(Value::Null);
        answer["item"] = json!({
            "number": 12, "title": "Draw the list", "state": "OPEN", "body": "# Why\n\ntext", "mergeable": "CONFLICTING",
            "thread": { "pageInfo": { "hasNextPage": false }, "nodes": [
                { "author": { "login": "mona" }, "createdAt": "2026-11-06T05:22:58Z", "body": "second", "url": "u2" },
            ]},
            "reviews": { "pageInfo": { "hasNextPage": true }, "nodes": [
                { "author": { "login": "hubot" }, "createdAt": "2026-11-06T05:22:50Z", "body": "", "state": "APPROVED", "url": "u1" },
                { "author": { "login": "hubot" }, "createdAt": "2026-11-06T05:22:55Z", "body": "", "state": "COMMENTED", "url": "u3" },
            ]},
        });
        let lines = one_lines(Kind::Pr, &answer).unwrap();
        assert_eq!(lines.len(), 5);
        assert_eq!(lines[1]["body"], "# Why\n\ntext");
        assert_eq!(lines[1]["mergeable"], "conflicting");
        // The approval came first; the wordless "commented" review is left out.
        assert_eq!(lines[2]["kind"], "review");
        assert_eq!(lines[2]["review"], "approved");
        assert_eq!(lines[3]["kind"], "comment");
        assert_eq!(lines[3]["body"], "second");
        assert_eq!(lines[4], json!({ "t": "end", "more": true }));
    }

    #[test]
    fn ghs_words_are_sorted_into_what_a_client_can_say() {
        let why = |said: &str| classify(said).why;
        assert_eq!(why("failed to run git: fatal: not a git repository (or any of the parent directories): .git"), "no_repo");
        // Ends by suggesting a login, and is not about one.
        assert_eq!(
            why("none of the git remotes configured for this repository point to a known GitHub host. To tell gh about a new GitHub host, please use `gh auth login`"),
            "no_repo"
        );
        assert_eq!(why("To get started with GitHub CLI, please run:  gh auth login"), "not_logged_in");
        assert_eq!(why("gh: Bad credentials (HTTP 401)"), "not_logged_in");
        assert_eq!(why("Could not resolve to a PullRequest with the number of 9999."), "not_found");
        assert_eq!(why("Could not resolve to an Issue with the number of 9999."), "not_found");
        assert_eq!(why("Could not resolve to a Repository with the name 'octo/gone'."), "no_repo");
        assert_eq!(why("error connecting to api.github.com"), "network");
        assert_eq!(why("something nobody has seen"), "failed");
    }

    #[test]
    fn only_the_states_in_the_table_reach_the_query() {
        assert_eq!(states(Kind::Pr, "merged"), Some("[MERGED]"));
        assert_eq!(states(Kind::Issue, "merged"), None);
        assert_eq!(states(Kind::Issue, "all"), Some("[OPEN,CLOSED]"));
        assert_eq!(states(Kind::Pr, "OPEN]){x"), None);
        assert!(list_query(Kind::Issue, "[OPEN]").contains("items:issues(first:$first,after:$after,states:[OPEN],"));
    }

    #[test]
    fn a_cursor_is_githubs_base64_and_nothing_else() {
        assert!(is_cursor("Y3Vyc29yOnYyOpK5MjAyNi0xMS0zMFQwMzoyMTowMCswODowMM7Hx_k="));
        assert!(!is_cursor(""));
        assert!(!is_cursor("a b"));
        assert!(!is_cursor("@/etc/passwd"));
        assert!(!is_cursor("x;rm"));
    }
}
