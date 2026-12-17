//! `github`: the real binary against a stand-in for `gh` (`ATTACHE_GH`), a
//! script that writes down how it was started and answers what the test
//! left for it. What is held here is what a unit test of the parser cannot
//! see: that one run starts gh exactly once, in the folder that was named,
//! with nothing a client typed anywhere but in its own argument — and that
//! a refused argument starts nothing at all.

use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output};

fn b64(text: &str) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in text.as_bytes().chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | (*b as u32) << (16 - 8 * i));
        for i in 0..4 {
            out.push(if i <= chunk.len() { T[(n >> (18 - 6 * i)) as usize & 63] as char } else { '=' });
        }
    }
    out
}

const STUB: &str = r#"#!/bin/sh
printf '%s\n' "$PWD" > "$0.cwd"
for a in "$@"; do printf '%s\n' "$a"; done > "$0.args"
echo run >> "$0.runs"
cat "$0.out"
cat "$0.err" >&2
exit "$(cat "$0.code")"
"#;

const LIST: &str = r#"{"data":{"repository":{"nameWithOwner":"octo/demo","url":"https://github.com/octo/demo",
"openPrs":{"totalCount":1},"openIssues":{"totalCount":0},
"items":{"pageInfo":{"hasNextPage":true,"endCursor":"Y3Vyc29yOjE="},"nodes":[
{"number":12,"title":"Draw the list","state":"OPEN","isDraft":false,"url":"https://github.com/octo/demo/pull/12",
 "createdAt":"2026-11-06T05:22:58Z","updatedAt":"2026-11-06T05:22:58Z","author":{"login":"mona"},
 "headRefName":"list","baseRefName":"main","reviewDecision":"APPROVED","additions":3,"deletions":1,"changedFiles":2,
 "comments":{"totalCount":0},"labels":{"nodes":[]},
 "commits":{"nodes":[{"commit":{"statusCheckRollup":{"state":"SUCCESS"}}}]}}]}}}}"#;

struct Gh {
    dir: tempfile::TempDir,
}

impl Gh {
    /// A stand-in that will print `out` and `err` and exit with `code`.
    fn answering(out: &str, err: &str, code: i32) -> Gh {
        let dir = tempfile::tempdir().unwrap();
        let gh = Gh { dir };
        fs::write(gh.path(), STUB).unwrap();
        fs::set_permissions(gh.path(), fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(gh.beside("out"), out).unwrap();
        fs::write(gh.beside("err"), err).unwrap();
        fs::write(gh.beside("code"), code.to_string()).unwrap();
        fs::create_dir(gh.folder()).unwrap();
        gh
    }

    fn path(&self) -> PathBuf {
        self.dir.path().join("gh")
    }
    fn beside(&self, what: &str) -> PathBuf {
        self.dir.path().join(format!("gh.{what}"))
    }
    /// The folder a client names: one with a space in it, since a folder's
    /// name is the person's own text.
    fn folder(&self) -> PathBuf {
        self.dir.path().join("my repo")
    }

    fn cli(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_attache-host")).args(args).env("ATTACHE_GH", self.path()).output().unwrap()
    }

    fn runs(&self) -> usize {
        fs::read_to_string(self.beside("runs")).map(|t| t.lines().count()).unwrap_or(0)
    }
    fn args(&self) -> Vec<String> {
        fs::read_to_string(self.beside("args")).unwrap().lines().map(str::to_owned).collect()
    }
}

fn answer(out: &Output) -> Vec<Value> {
    String::from_utf8_lossy(&out.stdout).lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

#[test]
fn a_list_is_one_gh_in_the_folder_and_three_kinds_of_line() {
    let gh = Gh::answering(LIST, "", 0);
    let folder = gh.folder();
    let out = gh.cli(&["github", "prs", "--path", &b64(folder.to_str().unwrap())]);
    assert!(out.status.success());
    let lines = answer(&out);
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0]["t"], "repo");
    assert_eq!(lines[0]["name"], "octo/demo");
    assert_eq!(lines[1]["t"], "pr");
    assert_eq!(lines[1]["number"], 12);
    assert_eq!(lines[1]["review"], "approved");
    assert_eq!(lines[1]["checks"], "success");
    assert_eq!(lines[2]["t"], "end");
    assert_eq!(lines[2]["more"], true);
    assert_eq!(lines[2]["cursor"], "Y3Vyc29yOjE=");

    assert_eq!(gh.runs(), 1, "one run is one gh");
    let cwd = fs::read_to_string(gh.beside("cwd")).unwrap();
    assert_eq!(fs::canonicalize(cwd.trim()).unwrap(), fs::canonicalize(&folder).unwrap());
    let args = gh.args();
    assert_eq!(&args[..8], ["api", "graphql", "-F", "owner={owner}", "-F", "name={repo}", "-F", "first=30"]);
    let query = args.last().unwrap();
    assert!(query.starts_with("query=query("));
    assert!(query.contains("items:pullRequests(first:$first,after:$after,states:[OPEN],"));
    assert!(!args.iter().any(|a| a.starts_with("after=")));
}

#[test]
fn the_filter_the_page_size_and_the_cursor_reach_gh_as_arguments() {
    let gh = Gh::answering(LIST, "", 0);
    let path = b64(gh.folder().to_str().unwrap());
    let out = gh.cli(&["github", "prs", "--path", &path, "--state", "merged", "--limit", "5", "--after", "Y3Vyc29yOjE="]);
    assert!(out.status.success());
    let args = gh.args();
    assert!(args.contains(&"first=5".to_owned()));
    // `-f`, never `-F`: gh reads a `-F` value that starts with `@` as a file.
    let at = args.iter().position(|a| a == "after=Y3Vyc29yOjE=").unwrap();
    assert_eq!(args[at - 1], "-f");
    assert!(args.last().unwrap().contains("states:[MERGED]"));

    let issues = gh.cli(&["github", "issues", "--path", &path, "--state", "all"]);
    assert!(issues.status.success());
    assert!(gh.args().last().unwrap().contains("items:issues(first:$first,after:$after,states:[OPEN,CLOSED],"));
}

#[test]
fn what_gh_cannot_do_is_one_error_line() {
    let gh = Gh::answering(
        "",
        "error parsing \"owner\" value: failed to run git: fatal: not a git repository (or any of the parent directories): .git\n",
        1,
    );
    let path = b64(gh.folder().to_str().unwrap());
    let out = gh.cli(&["github", "issues", "--path", &path]);
    assert_eq!(out.status.code(), Some(1));
    let lines = answer(&out);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["t"], "error");
    assert_eq!(lines[0]["why"], "no_repo");
    assert!(lines[0]["detail"].as_str().unwrap().contains("not a git repository"));

    // GitHub's own refusal comes on stdout, as JSON, with gh failing too.
    let gh = Gh::answering(
        r#"{"data":{"repository":{"nameWithOwner":"octo/demo","item":null}},"errors":[{"message":"Could not resolve to a PullRequest with the number of 7."}]}"#,
        "gh: Could not resolve to a PullRequest with the number of 7.\n",
        1,
    );
    let out = gh.cli(&["github", "pr", "7", "--path", &b64(gh.folder().to_str().unwrap())]);
    let lines = answer(&out);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["why"], "not_found");
    assert!(gh.args().contains(&"number=7".to_owned()));
}

#[test]
fn an_argument_that_is_refused_starts_nothing() {
    let gh = Gh::answering(LIST, "", 0);
    let path = b64(gh.folder().to_str().unwrap());
    for bad in [
        vec!["github", "prs", "--path", &path, "--state", "OPEN]){x"],
        vec!["github", "issues", "--path", &path, "--state", "merged"],
        vec!["github", "prs", "--path", &path, "--limit", "0"],
        vec!["github", "prs", "--path", &path, "--limit", "101"],
        vec!["github", "prs", "--path", &path, "--after", "@/etc/passwd"],
        vec!["github", "pr", "0", "--path", &path],
        vec!["github", "pr", "seven", "--path", &path],
        vec!["github", "prs"],
    ] {
        let out = gh.cli(&bad);
        assert_eq!(out.status.code(), Some(2), "{bad:?}");
        assert!(out.stdout.is_empty(), "{bad:?}");
    }
    // A folder that is not there is an answer, not a usage error — and
    // still no gh.
    let gone = gh.cli(&["github", "prs", "--path", &b64("/nonexistent/attache-test")]);
    assert_eq!(answer(&gone)[0]["why"], "no_folder");
    assert_eq!(gh.runs(), 0);
}
