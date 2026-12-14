//! Features: one change that spans several repos.
//!
//! A feature is a branch of the same name in each repo it touches, so there is no state to keep in
//! step with git. The only file is the brief, `features/<name>.md`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::forge::{self, PullRequest};
use crate::git::{self, git};
use crate::links;
use crate::manifest::{self, Mode, Workspace};
use crate::text::print_table;
use crate::usage;

const LINKS_START: &str = "<!-- monolit:links:start -->";
const LINKS_END: &str = "<!-- monolit:links:end -->";

struct Member {
    name: String,
    dir: PathBuf,
    tracked: String,
}

impl Member {
    fn upstream(&self) -> String {
        format!("origin/{}", self.tracked)
    }

    fn count(&self, range: &str) -> Result<String> {
        git(&self.dir, &["rev-list", "--count", range])
    }

    /// Where the feature's branch is checked out: the clone, or a linked worktree of it.
    fn checkout(&self, feature: &str) -> Option<PathBuf> {
        if git::current_branch(&self.dir).as_deref() == Some(feature) {
            return Some(self.dir.clone());
        }
        git::worktrees(&self.dir)
            .into_iter()
            .find_map(|(path, branch)| (branch == feature).then_some(path))
    }
}

/// `feature start --worktree` puts a feature in `worktrees/<feature>/<repo>`, beside the clones:
/// under the workspace, so its `CLAUDE.md` and each repo's rule file still load there.
pub const WORKTREES: &str = "worktrees";

fn worktree_path(ws: &Workspace, feature: &str, repo: &str) -> PathBuf {
    ws.root.join(WORKTREES).join(feature).join(repo)
}

/// git names a worktree by its real path, which the workspace's root may not be.
fn same_dir(one: &Path, other: &Path) -> bool {
    matches!((fs::canonicalize(one), fs::canonicalize(other)), (Ok(one), Ok(other)) if one == other)
}

fn local_ref(feature: &str) -> String {
    format!("refs/heads/{feature}")
}

fn validate_feature(ws: &Workspace, feature: &str) -> Result<()> {
    let plain = !feature.starts_with(['-', '.', '/'])
        && feature
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'));
    if !plain || !git::git_ok(&ws.root, &["check-ref-format", "--branch", feature]) {
        bail!("{feature:?} cannot be used as a branch name");
    }
    Ok(())
}

fn members(ws: &Workspace, feature: &str) -> Result<Vec<Member>> {
    validate_feature(ws, feature)?;
    let lock = ws.lock()?;
    let mut members = Vec::new();
    for name in ws.manifest.repos.keys() {
        let dir = ws.root.join(name);
        if !git::is_repo(&dir) || !git::has_branch(&dir, feature) {
            continue;
        }
        let tracked = ws.tracked_branch(&lock, name)?;
        if tracked != feature {
            members.push(Member {
                name: name.clone(),
                dir,
                tracked,
            });
        }
    }
    if members.is_empty() {
        bail!(
            "no repo has a branch named {feature}; begin with `monolit feature start {feature} <repo>...`"
        );
    }
    Ok(members)
}

pub fn start(ws: &Workspace, feature: &str, repos: &[String], worktree: bool) -> Result<()> {
    if ws.manifest.workspace.mode == Mode::Prototype {
        bail!(
            "this workspace is in prototype mode: one branch per repo, and units to log the \
             work (`monolit unit start <name>`). A feature is a new branch in each repo, \
             which `monolit mode production` allows again"
        );
    }
    validate_feature(ws, feature)?;
    if worktree && ws.manifest.repos.contains_key(WORKTREES) {
        bail!("a repo here is named {WORKTREES}, which is where a feature's worktrees go");
    }
    let lock = ws.lock()?;

    // Check every repo before touching any, so a typo cannot leave the feature half started.
    let mut targets = Vec::new();
    for repo in repos {
        let name = repo.trim_end_matches('/');
        ws.require(name)?;
        let dir = ws.root.join(name);
        if !git::is_repo(&dir) {
            bail!("{name} is not cloned yet; run `monolit sync`");
        }
        let tracked = ws.tracked_branch(&lock, name)?;
        if tracked == feature {
            bail!("{feature} is the branch {name} tracks; choose another name");
        }
        let target = Member {
            name: name.to_string(),
            dir,
            tracked,
        };
        if worktree {
            let path = worktree_path(ws, feature, name);
            match target.checkout(feature) {
                Some(at) if same_dir(&at, &path) => {}
                Some(at) if at == target.dir => bail!(
                    "{feature} is checked out in the clone of {name}; switch the clone back to \
                     {} first, or start without --worktree",
                    target.tracked
                ),
                Some(at) => bail!(
                    "{feature} is already checked out in a worktree of {name}, at {}",
                    at.display()
                ),
                None if path.exists() => {
                    bail!("{WORKTREES}/{feature}/{name} exists and is not a worktree of {name}")
                }
                None => {}
            }
        }
        targets.push(target);
    }
    if worktree {
        // Out of the top-level repo, and still in reach of the search tools, as the clones are.
        manifest::ignore_clones(&ws.root, &[WORKTREES.to_string()])?;
    }

    let mut rows = Vec::new();
    for target in &targets {
        let result = if worktree {
            start_worktree(ws, target, feature)?
        } else if git::has_branch(&target.dir, feature) {
            git(&target.dir, &["switch", "--quiet", feature])
                .with_context(|| format!("cannot switch {} to {feature}", target.name))?;
            "switched to the existing branch".to_string()
        } else {
            // --no-track: the branch's upstream should become origin/<feature> once pushed.
            let create = [
                "switch",
                "--quiet",
                "--no-track",
                "--create",
                feature,
                &target.upstream(),
            ];
            git(&target.dir, &create)
                .with_context(|| format!("cannot start {feature} in {}", target.name))?;
            usage::did("feature branch made in the clone");
            format!("created from {}", target.upstream())
        };
        rows.push([target.name.clone(), result]);
    }
    print_table(["repo", "result"], &rows);

    let brief = brief_path(ws, feature);
    if !brief.exists() {
        let names: Vec<&str> = targets.iter().map(|target| target.name.as_str()).collect();
        fs::create_dir_all(
            brief
                .parent()
                .context("the brief has no parent directory")?,
        )?;
        fs::write(&brief, brief_template(feature, &names))?;
        println!(
            "wrote features/{feature}.md: describe the change there; pull requests are built from it"
        );
    }
    if worktree {
        println!(
            "work in {WORKTREES}/{feature}/<repo>: the clones stay on the branch they track. \
             Commit there, then `monolit feature pr {feature}` opens the pull requests"
        );
    } else {
        println!(
            "commit in each repo as usual, then `monolit feature pr {feature}` opens the pull requests"
        );
    }
    Ok(())
}

fn start_worktree(ws: &Workspace, target: &Member, feature: &str) -> Result<String> {
    let path = worktree_path(ws, feature, &target.name);
    if path.exists() {
        return Ok("worktree already there".to_string());
    }
    let at = path.to_str().context("the workspace's path is not UTF-8")?;
    let upstream = target.upstream();
    let (add, result) = if git::has_branch(&target.dir, feature) {
        (
            vec!["worktree", "add", "--quiet", at, feature],
            "worktree created for the existing branch".to_string(),
        )
    } else {
        // --no-track: the branch's upstream should become origin/<feature> once pushed.
        (
            vec![
                "worktree",
                "add",
                "--quiet",
                "--no-track",
                "-b",
                feature,
                at,
                &upstream,
            ],
            format!("worktree created from {upstream}"),
        )
    };
    git(&target.dir, &add)
        .with_context(|| format!("cannot start {feature} in a worktree of {}", target.name))?;
    usage::did("feature worktree made");
    Ok(result)
}

fn brief_path(ws: &Workspace, feature: &str) -> PathBuf {
    ws.root.join("features").join(format!("{feature}.md"))
}

/// Guidance sits in HTML comments, which are stripped, so an untouched section counts as empty.
fn brief_template(feature: &str, repos: &[&str]) -> String {
    let mut text = format!(
        "# {feature}\n\n\
         <!-- The heading above becomes the title of every pull request. -->\n\n\
         ## Summary\n\n\
         <!-- What this change does and why. Opens every pull request. -->\n\n"
    );
    for repo in repos {
        text.push_str(&format!(
            "## {repo}\n\n<!-- What changes in {repo}. Added to {repo}'s pull request only. -->\n\n"
        ));
    }
    text.push_str(
        "## Notes\n\n<!-- Decisions, open questions, progress. Stays in this file. -->\n",
    );
    text
}

struct Brief {
    title: Option<String>,
    /// `## Heading` sections by lower-cased heading.
    sections: BTreeMap<String, String>,
}

impl Brief {
    fn parse(text: &str) -> Self {
        let mut title = None;
        let mut sections: BTreeMap<String, String> = BTreeMap::new();
        let mut current: Option<String> = None;
        let mut in_code = false;
        for line in strip_comments(text).lines() {
            if line.trim_start().starts_with("```") {
                in_code = !in_code;
            }
            // A `#` inside a code block is a comment in some language, not a heading.
            let heading = |prefix: &str| {
                line.strip_prefix(prefix)
                    .filter(|_| !in_code)
                    .map(str::trim)
            };
            if let Some(name) = heading("## ") {
                current = Some(name.to_lowercase());
                sections.entry(name.to_lowercase()).or_default();
            } else if let Some(text) = heading("# ") {
                title = title.or(Some(text.to_string()).filter(|text| !text.is_empty()));
                current = None;
            } else if let Some(section) = current.as_ref().and_then(|name| sections.get_mut(name)) {
                section.push_str(line);
                section.push('\n');
            }
        }
        Self { title, sections }
    }

    fn section(&self, name: &str) -> Option<&str> {
        self.sections
            .get(&name.to_lowercase())
            .map(|text| text.trim())
            .filter(|text| !text.is_empty())
    }
}

fn strip_comments(text: &str) -> String {
    let mut kept = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("<!--") {
        kept.push_str(&rest[..start]);
        rest = rest[start..]
            .find("-->")
            .map_or("", |end| &rest[start + end + 3..]);
    }
    kept + rest
}

enum Published {
    Skipped(String),
    Open(PullRequest, &'static str),
}

pub fn pr(
    ws: &Workspace,
    feature: &str,
    title: Option<&str>,
    ready: bool,
    force: bool,
) -> Result<()> {
    let members = members(ws, feature)?;
    let brief_file = brief_path(ws, feature);
    let brief = Brief::parse(&fs::read_to_string(&brief_file).unwrap_or_default());
    let title = title
        .map(str::to_string)
        .or(brief.title.clone())
        .with_context(|| {
            format!("no title: pass --title or put a `# heading` in features/{feature}.md")
        })?;
    let summary = brief.section("summary").with_context(|| {
        format!(
            "write the Summary section of features/{feature}.md first; it opens every pull request"
        )
    })?;

    let mut rows = Vec::new();
    let mut open = Vec::new();
    for member in &members {
        let body = initial_body(summary, brief.section(&member.name));
        match publish(member, feature, &title, &body, ready, force)? {
            Published::Skipped(reason) => rows.push([member.name.clone(), "-".to_string(), reason]),
            Published::Open(pr, action) => open.push((member, pr, action)),
        }
    }

    // Where the repos in this feature depend on one another, list producers first:
    // that is the order the pull requests have to merge in.
    let names: Vec<&str> = open
        .iter()
        .map(|(member, _, _)| member.name.as_str())
        .collect();
    let order = links::merge_order(&names, &links::detect(ws)?, &ws.manifest.artifacts);
    if let Some(order) = &order {
        open.sort_by_key(|(member, _, _)| order.iter().position(|name| *name == member.name));
    }

    let urls: Vec<&str> = open.iter().map(|(_, pr, _)| pr.url.as_str()).collect();
    for (member, pr, action) in &open {
        let block = links_block(feature, &urls, &pr.url, order.is_some());
        let body = with_links(&pr.body, &block);
        if body != pr.body {
            forge::set_body(&member.dir, pr.number, &body)?;
        }
        let readiness = if pr.is_draft {
            "draft"
        } else {
            "ready for review"
        };
        rows.push([
            member.name.clone(),
            pr.url.clone(),
            format!("{action}; {readiness}"),
        ]);
    }
    rows.sort();
    print_table(["repo", "pull request", "result"], &rows);
    Ok(())
}

fn publish(
    member: &Member,
    feature: &str,
    title: &str,
    body: &str,
    ready: bool,
    force: bool,
) -> Result<Published> {
    let branch = local_ref(feature);
    if member.count(&format!("{}..{branch}", member.upstream()))? == "0" {
        return Ok(Published::Skipped(format!("no commits on {feature} yet")));
    }
    let tip = git(&member.dir, &["rev-parse", &branch])?;
    let latest = forge::find_pr(&member.dir, feature)?;
    // After a squash merge the branch still looks ahead; pushing it again would
    // resurrect a branch GitHub has deleted and reopen finished work.
    if let Some(merged) = latest
        .as_ref()
        .filter(|pr| pr.is_merged() && pr.head_ref_oid == tip)
    {
        let advice = format!(
            "#{} already merged; `monolit feature finish {feature}` tidies up",
            merged.number
        );
        return Ok(Published::Skipped(advice));
    }

    push(member, feature, force)?;
    let (mut pr, action) = match latest {
        Some(pr) if pr.is_open() => (pr, "updated"),
        _ => {
            forge::create_pr(&member.dir, feature, &member.tracked, title, body, !ready)?;
            let created = forge::find_pr(&member.dir, feature)?.filter(PullRequest::is_open);
            (
                created.with_context(|| {
                    format!("{}: cannot find the pull request just opened", member.name)
                })?,
                "opened",
            )
        }
    };
    if ready && pr.is_draft {
        forge::mark_ready(&member.dir, pr.number)?;
        pr.is_draft = false;
    }
    Ok(Published::Open(pr, action))
}

fn push(member: &Member, feature: &str, force: bool) -> Result<()> {
    let mut args = vec!["push", "--quiet", "--set-upstream"];
    if force {
        // The lease refuses to overwrite commits someone else pushed in the meantime.
        args.push("--force-with-lease");
    }
    args.extend(["origin", feature]);
    git(&member.dir, &args).map(drop).with_context(|| {
        format!(
            "cannot push {}; if the branch was rebased, rerun with --force",
            member.name
        )
    })
}

fn initial_body(summary: &str, repo_section: Option<&str>) -> String {
    match repo_section {
        Some(section) => format!("{summary}\n\n## In this repository\n\n{section}"),
        None => summary.to_string(),
    }
}

/// `ordered`: `urls` is the order the pull requests must merge in.
fn links_block(feature: &str, urls: &[&str], current: &str, ordered: bool) -> String {
    if urls.len() < 2 {
        return String::new();
    }
    // GitHub renders a bare pull request URL in a list as its title and status.
    let list: Vec<String> = urls
        .iter()
        .enumerate()
        .map(|(index, url)| {
            let marker = if ordered {
                format!("{}.", index + 1)
            } else {
                "-".to_string()
            };
            let this = if *url == current {
                " (this pull request)"
            } else {
                ""
            };
            format!("{marker} {url}{this}")
        })
        .collect();
    let lead = if ordered {
        ". Merge in this order:"
    } else {
        ":"
    };
    format!(
        "{LINKS_START}\n---\nPart of **{feature}**, a change that spans {} repositories{lead}\n\n{}\n{LINKS_END}",
        urls.len(),
        list.join("\n")
    )
}

/// Everything else in the description is the author's and is left exactly as it is.
fn with_links(body: &str, block: &str) -> String {
    let previous = body
        .find(LINKS_START)
        .zip(body.find(LINKS_END))
        .filter(|(start, end)| start < end);
    match previous {
        Some((start, end)) => format!(
            "{}{block}{}",
            &body[..start],
            &body[end + LINKS_END.len()..]
        ),
        None if block.is_empty() => body.to_string(),
        None => format!("{}\n\n{block}", body.trim_end()),
    }
}

pub fn status(ws: &Workspace, feature: Option<&str>) -> Result<()> {
    let features = match feature {
        Some(feature) => vec![feature.to_string()],
        None => checked_out_features(ws)?,
    };
    if features.is_empty() {
        println!("no feature branch is checked out in any repo");
    }
    for (index, feature) in features.iter().enumerate() {
        let mut rows = Vec::new();
        for member in members(ws, feature)? {
            let pr = forge::find_pr(&member.dir, feature)?;
            rows.push([
                member.name.clone(),
                describe_branch(&member, feature)?,
                describe_pr(pr.as_ref()),
            ]);
        }
        if index > 0 {
            println!();
        }
        println!("{feature}");
        print_table(["repo", "branch", "pull request"], &rows);
    }
    Ok(())
}

/// Branches checked out somewhere that are not the branch their repo tracks.
fn checked_out_features(ws: &Workspace) -> Result<Vec<String>> {
    let lock = ws.lock()?;
    let mut features = BTreeSet::new();
    for name in ws.manifest.repos.keys() {
        let dir = ws.root.join(name);
        if !git::is_repo(&dir) {
            continue;
        }
        let tracked = ws.tracked_branch(&lock, name)?;
        let in_worktrees = git::worktrees(&dir).into_iter().map(|(_, branch)| branch);
        features.extend(
            git::current_branch(&dir)
                .into_iter()
                .chain(in_worktrees)
                .filter(|branch| *branch != tracked),
        );
    }
    Ok(features.into_iter().collect())
}

fn describe_branch(member: &Member, feature: &str) -> Result<String> {
    let branch = local_ref(feature);
    let remote = format!("refs/remotes/origin/{feature}");
    let pushed = if !git::git_ok(&member.dir, &["show-ref", "--verify", "--quiet", &remote]) {
        "not pushed".to_string()
    } else {
        match member.count(&format!("{remote}..{branch}"))?.as_str() {
            "0" => "pushed".to_string(),
            unpushed => format!("{unpushed} unpushed"),
        }
    };
    let commits = member.count(&format!("{}..{branch}", member.upstream()))?;
    let behind = member.count(&format!("{branch}..{}", member.upstream()))?;
    let mut parts = vec![format!("{commits} commit(s)"), pushed];
    if behind != "0" {
        parts.push(format!("{behind} behind {}", member.upstream()));
    }
    Ok(parts.join(", "))
}

fn describe_pr(pr: Option<&PullRequest>) -> String {
    let Some(pr) = pr else {
        return "none".to_string();
    };
    let mut parts = vec![format!("#{} {}", pr.number, pr.stage())];
    if pr.is_open() {
        parts.push(pr.checks().to_string());
        parts.extend(pr.review().map(str::to_string));
    }
    format!("{}  {}", parts.join(", "), pr.url)
}

pub fn finish(ws: &Workspace, feature: &str) -> Result<()> {
    let mut rows = Vec::new();
    for member in members(ws, feature)? {
        rows.push([member.name.clone(), finish_member(ws, &member, feature)?]);
    }
    print_table(["repo", "result"], &rows);
    println!("run `monolit sync` to bring the merged work into every repo");
    Ok(())
}

/// Only a branch whose tip is exactly what was merged is deleted, so no
/// commit that missed the pull request can be lost.
fn finish_member(ws: &Workspace, member: &Member, feature: &str) -> Result<String> {
    let Some(pr) = forge::find_pr(&member.dir, feature)? else {
        return Ok("no pull request; branch kept".to_string());
    };
    if !pr.is_merged() {
        return Ok(format!("#{} is {}; branch kept", pr.number, pr.stage()));
    }
    if git(&member.dir, &["rev-parse", &local_ref(feature)])? != pr.head_ref_oid {
        return Ok(format!(
            "#{} merged, but the branch has commits it did not include; branch kept",
            pr.number
        ));
    }
    let mut deleted = "branch deleted";
    match member.checkout(feature) {
        None => {}
        Some(at) if at == member.dir => {
            if git::is_dirty(&member.dir)? {
                return Ok(format!(
                    "#{} merged; branch kept because of uncommitted changes",
                    pr.number
                ));
            }
            git(&member.dir, &["switch", "--quiet", &member.tracked])?;
        }
        Some(at) => {
            let own = worktree_path(ws, feature, &member.name);
            if !same_dir(&at, &own) {
                return Ok(format!(
                    "#{} merged; branch kept: a worktree not made by `feature start` has it \
                     checked out",
                    pr.number
                ));
            }
            // Files git does not track count here: removing the worktree would delete them.
            if !git(&at, &["status", "--porcelain"])?.is_empty() {
                return Ok(format!(
                    "#{} merged; branch and worktree kept because of uncommitted changes",
                    pr.number
                ));
            }
            let at = at.to_str().context("the worktree's path is not UTF-8")?;
            git(&member.dir, &["worktree", "remove", at])?;
            usage::did("feature worktree removed");
            // The feature's folder goes with its last worktree, and `worktrees/` with the last feature.
            let mut emptied = own.parent();
            while let Some(dir) = emptied.filter(|dir| *dir != ws.root) {
                if fs::remove_dir(dir).is_err() {
                    break;
                }
                emptied = dir.parent();
            }
            deleted = "branch and worktree deleted";
        }
    }
    // -D because a squash or rebase merge leaves the branch unmerged in git's eyes.
    git(&member.dir, &["branch", "--quiet", "-D", feature])?;
    Ok(format!("#{} merged; {deleted}", pr.number))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brief_sections_ignore_guidance_comments_and_code_block_hashes() {
        let brief = Brief::parse(
            "# Orders v2\n\n<!-- title hint -->\n\n## Summary\n\n<!-- hint -->\nAdds orders.\n\n```sh\n# not a heading\n## nor this\n```\n\n## backend\n\n<!-- only a hint -->\n\n## Notes\n\nprivate\n",
        );
        assert_eq!(brief.title.as_deref(), Some("Orders v2"));
        assert_eq!(
            brief.section("Summary"),
            Some("Adds orders.\n\n```sh\n# not a heading\n## nor this\n```")
        );
        assert_eq!(
            brief.section("backend"),
            None,
            "a section holding only guidance is empty"
        );
        assert_eq!(brief.section("frontend"), None);
        assert_eq!(brief.section("notes"), Some("private"));
    }

    #[test]
    fn an_untouched_template_has_a_title_but_no_summary() {
        let brief = Brief::parse(&brief_template("orders-v2", &["backend", "frontend"]));
        assert_eq!(brief.title.as_deref(), Some("orders-v2"));
        assert_eq!(brief.section("summary"), None);
        assert_eq!(brief.section("backend"), None);
    }

    #[test]
    fn links_are_added_then_replaced_in_place_without_touching_the_rest() {
        let urls = ["https://example/a/pull/1", "https://example/b/pull/2"];
        let block = links_block("orders-v2", &urls, urls[0], false);
        assert!(block.contains(
            "- https://example/a/pull/1 (this pull request)\n- https://example/b/pull/2\n"
        ));

        let body = with_links("Summary text.\n", &block);
        assert!(body.starts_with("Summary text.\n\n<!-- monolit:links:start -->"));
        assert_eq!(
            with_links(&body, &block),
            body,
            "unchanged links leave the body unchanged"
        );

        let edited =
            body.replace("Summary text.", "Summary, reworded by a reviewer.") + "\n\nA footer.";
        let three = [
            "https://example/a/pull/1",
            "https://example/b/pull/2",
            "https://example/c/pull/3",
        ];
        let updated = with_links(&edited, &links_block("orders-v2", &three, three[0], false));
        assert!(
            updated.starts_with("Summary, reworded by a reviewer.\n\n<!-- monolit:links:start -->")
        );
        assert!(updated.contains("spans 3 repositories"));
        assert!(updated.ends_with("<!-- monolit:links:end -->\n\nA footer."));
        assert_eq!(updated.matches(LINKS_START).count(), 1);
    }

    #[test]
    fn dependent_pull_requests_are_numbered_in_merge_order() {
        let urls = ["https://example/lib/pull/4", "https://example/app/pull/9"];
        let block = links_block("orders-v2", &urls, urls[1], true);
        assert!(
            block.contains("spans 2 repositories. Merge in this order:\n\n"),
            "{block}"
        );
        assert!(
            block.contains(
                "1. https://example/lib/pull/4\n2. https://example/app/pull/9 (this pull request)\n"
            ),
            "{block}"
        );
    }

    #[test]
    fn a_single_pull_request_gets_no_links() {
        let only = "https://example/a/pull/1";
        assert_eq!(links_block("solo", &[only], only, true), "");
        assert_eq!(with_links("Body.", ""), "Body.");
    }
}
