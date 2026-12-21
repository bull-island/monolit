//! GitHub pull requests, through the `gh` command line tool.
//!
//! `gh` works out which GitHub repository a clone belongs to from its remote and
//! uses the caller's own login, so monolit never handles a token.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

const PR_FIELDS: &str = "number,url,state,isDraft,headRefOid,body,reviewDecision,statusCheckRollup";

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequest {
    pub number: u64,
    pub url: String,
    /// OPEN, CLOSED or MERGED.
    state: String,
    pub is_draft: bool,
    /// The commit at the tip of the pull request's branch.
    pub head_ref_oid: String,
    #[serde(default)]
    pub body: String,
    review_decision: Option<String>,
    status_check_rollup: Option<Vec<Check>>,
}

/// One CI result. Check runs report `conclusion`; commit statuses report `state`.
#[derive(Debug, Clone, Deserialize)]
struct Check {
    conclusion: Option<String>,
    state: Option<String>,
}

impl PullRequest {
    pub fn is_open(&self) -> bool {
        self.state == "OPEN"
    }

    pub fn is_merged(&self) -> bool {
        self.state == "MERGED"
    }

    pub fn stage(&self) -> &'static str {
        match self.state.as_str() {
            "MERGED" => "merged",
            "CLOSED" => "closed",
            _ if self.is_draft => "draft",
            _ => "open",
        }
    }

    /// CI in a word: a single failure outweighs anything still running.
    pub fn checks(&self) -> &'static str {
        let results: Vec<&str> = self
            .status_check_rollup
            .iter()
            .flatten()
            .map(|check| {
                let conclusion = check
                    .conclusion
                    .as_deref()
                    .filter(|conclusion| !conclusion.is_empty());
                conclusion.or(check.state.as_deref()).unwrap_or("PENDING")
            })
            .collect();
        let passed = |result: &&str| matches!(*result, "SUCCESS" | "NEUTRAL" | "SKIPPED");
        let running = |result: &&str| matches!(*result, "PENDING" | "EXPECTED");
        if results.is_empty() {
            "no checks"
        } else if results.iter().all(passed) {
            "checks passing"
        } else if results
            .iter()
            .all(|result| passed(result) || running(result))
        {
            "checks running"
        } else {
            "checks failing"
        }
    }

    pub fn review(&self) -> Option<&'static str> {
        match self.review_decision.as_deref() {
            Some("APPROVED") => Some("approved"),
            Some("CHANGES_REQUESTED") => Some("changes requested"),
            Some("REVIEW_REQUIRED") => Some("review required"),
            _ => None,
        }
    }
}

/// The pull request for `branch`: the open one if there is one, otherwise the most recent.
pub fn find_pr(dir: &Path, branch: &str) -> Result<Option<PullRequest>> {
    let listing = [
        "pr", "list", "--head", branch, "--state", "all", "--limit", "20", "--json", PR_FIELDS,
    ];
    let json = gh(dir, &listing, None)?;
    let prs: Vec<PullRequest> =
        serde_json::from_str(&json).context("unexpected output from `gh pr list`")?;
    Ok(prs.into_iter().max_by_key(|pr| (pr.is_open(), pr.number)))
}

/// The branch the open pull request for `branch` is to merge into; `None` when it has none open.
pub fn open_base(dir: &Path, branch: &str) -> Result<Option<String>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Listed {
        state: String,
        base_ref_name: Option<String>,
    }
    let listing = [
        "pr",
        "list",
        "--head",
        branch,
        "--state",
        "open",
        "--limit",
        "5",
        "--json",
        "state,baseRefName",
    ];
    let json = gh_within(dir, &listing, ASKED_BY_SYNC)?;
    let prs: Vec<Listed> =
        serde_json::from_str(&json).context("unexpected output from `gh pr list`")?;
    Ok(prs
        .into_iter()
        .find(|pr| pr.state == "OPEN")
        .and_then(|pr| pr.base_ref_name))
}

pub fn create_pr(
    dir: &Path,
    branch: &str,
    base: &str,
    title: &str,
    body: &str,
    draft: bool,
) -> Result<()> {
    let mut args = vec![
        "pr",
        "create",
        "--head",
        branch,
        "--base",
        base,
        "--title",
        title,
        "--body-file",
        "-",
    ];
    if draft {
        args.push("--draft");
    }
    gh(dir, &args, Some(body)).map(drop)
}

pub fn set_body(dir: &Path, number: u64, body: &str) -> Result<()> {
    gh(
        dir,
        &["pr", "edit", &number.to_string(), "--body-file", "-"],
        Some(body),
    )
    .map(drop)
}

pub fn mark_ready(dir: &Path, number: u64) -> Result<()> {
    gh(dir, &["pr", "ready", &number.to_string()], None).map(drop)
}

/// How long a sync waits for `gh`. It holds the workspace's lock meanwhile, and a `gh` waiting on
/// a login or a network that is not there would otherwise hold every later sync too.
const ASKED_BY_SYNC: Duration = Duration::from_secs(10);

/// `gh`, given up on and stopped once `limit` has passed.
fn gh_within(dir: &Path, args: &[&str], limit: Duration) -> Result<String> {
    let mut child = Command::new("gh")
        .current_dir(dir)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("cannot run `gh`")?;
    let started = Instant::now();
    loop {
        if child.try_wait()?.is_some() {
            break;
        }
        if started.elapsed() > limit {
            let _ = child.kill();
            let _ = child.wait();
            bail!("gh {} took longer than {limit:?}", args[..2].join(" "));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let output = child.wait_with_output()?;
    if !output.status.success() {
        bail!("gh {} failed", args[..2].join(" "));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn gh(dir: &Path, args: &[&str], stdin: Option<&str>) -> Result<String> {
    let mut child = Command::new("gh")
        .current_dir(dir)
        .args(args)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("cannot run `gh`; pull requests need the GitHub CLI (https://cli.github.com)")?;
    if let Some(text) = stdin {
        // Dropping the handle after writing closes the pipe, which ends gh's read.
        let mut pipe = child.stdin.take().context("gh has no stdin")?;
        pipe.write_all(text.as_bytes())?;
    }
    let output = child.wait_with_output()?;
    if !output.status.success() {
        bail!(
            "gh {} failed: {}",
            args[..2].join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pr(json: &str) -> PullRequest {
        serde_json::from_str(json).unwrap()
    }

    const BASE: &str = r#""number": 7, "url": "u", "headRefOid": "abc", "body": """#;

    #[test]
    fn stage_distinguishes_draft_open_merged_and_closed() {
        let stage = |state: &str, draft: bool| {
            pr(&format!(
                r#"{{{BASE}, "state": "{state}", "isDraft": {draft}}}"#
            ))
            .stage()
        };
        assert_eq!(stage("OPEN", true), "draft");
        assert_eq!(stage("OPEN", false), "open");
        assert_eq!(stage("MERGED", false), "merged");
        assert_eq!(stage("CLOSED", true), "closed");
    }

    #[test]
    fn checks_summarise_check_runs_and_commit_statuses() {
        let checks = |rollup: &str| {
            pr(&format!(
                r#"{{{BASE}, "state": "OPEN", "isDraft": false, "statusCheckRollup": {rollup}}}"#
            ))
            .checks()
        };
        assert_eq!(checks("null"), "no checks");
        assert_eq!(checks("[]"), "no checks");
        assert_eq!(
            checks(
                r#"[{"conclusion": "SUCCESS"}, {"state": "SUCCESS"}, {"conclusion": "SKIPPED"}]"#
            ),
            "checks passing"
        );
        assert_eq!(
            checks(r#"[{"conclusion": "SUCCESS"}, {"conclusion": "", "status": "IN_PROGRESS"}]"#),
            "checks running"
        );
        assert_eq!(
            checks(r#"[{"state": "PENDING"}, {"conclusion": "FAILURE"}]"#),
            "checks failing"
        );
        assert_eq!(checks(r#"[{"state": "ERROR"}]"#), "checks failing");
    }

    #[test]
    fn review_decision_may_be_absent() {
        let review = |decision: &str| {
            pr(&format!(
                r#"{{{BASE}, "state": "OPEN", "isDraft": false, "reviewDecision": {decision}}}"#
            ))
            .review()
        };
        assert_eq!(review(r#""APPROVED""#), Some("approved"));
        assert_eq!(review(r#""CHANGES_REQUESTED""#), Some("changes requested"));
        assert_eq!(review(r#""""#), None);
        assert_eq!(review("null"), None);
    }
}
