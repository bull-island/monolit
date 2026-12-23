//! End-to-end tests: the real binary against the fixture repos from `fixtures/make.sh`.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use tempfile::TempDir;

const REPOS: [&str; 4] = ["shared-lib", "backend", "frontend", "py-client"];

/// Ignore the developer's git configuration and use a fixed identity. No test puts a notification
/// or a menu bar item on the developer's screen, or asks the developer's `gh` about a worktree:
/// one that wants to see it posted, started or asked names a program of its own.
fn run(command: &mut Command) -> Output {
    for stand_in in ["MONOLIT_NOTIFIER", "MONOLIT_MENUBAR", "MONOLIT_GH"] {
        if !command.get_envs().any(|(name, _)| name == stand_in) {
            command.env(stand_in, "");
        }
    }
    command
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .output()
        .expect("command starts")
}

fn stdout_of(output: Output, what: &str) -> String {
    assert!(
        output.status.success(),
        "{what} failed:\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = run(Command::new("git").arg("-C").arg(dir).args(args));
    stdout_of(output, &format!("git {args:?}"))
        .trim()
        .to_string()
}

fn monolit_output(dir: &Path, args: &[&str]) -> Output {
    run(Command::new(env!("CARGO_BIN_EXE_monolit"))
        .current_dir(dir)
        .args(args))
}

fn monolit(dir: &Path, args: &[&str]) -> String {
    stdout_of(monolit_output(dir, args), &format!("monolit {args:?}"))
}

fn row<'a>(table: &'a str, repo: &str) -> &'a str {
    table
        .lines()
        .find(|line| line.starts_with(repo))
        .unwrap_or_else(|| panic!("no row for {repo} in:\n{table}"))
}

struct Fixture {
    _tmp: TempDir,
    /// Bare repos standing in for the remotes.
    upstream: PathBuf,
    /// Checkouts used to push further upstream commits.
    work: PathBuf,
    /// The monolit workspace under test.
    ws: PathBuf,
    /// Holds the stand-in `gh` (tests/fake_gh.py).
    bin: PathBuf,
    /// Where the stand-in `gh` keeps its pull requests.
    gh_state: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        // On macOS the temp dir sits behind a symlink; git reports the real path.
        let root = tmp.path().canonicalize().unwrap();
        let make = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/make.sh");
        stdout_of(run(Command::new(make).arg(&root)), "fixtures/make.sh");
        let ws = root.join("ws");
        fs::create_dir(&ws).unwrap();
        let bin = root.join("bin");
        fs::create_dir(&bin).unwrap();
        let fake_gh = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_gh.py");
        fs::copy(fake_gh, bin.join("gh")).unwrap();
        fs::set_permissions(bin.join("gh"), fs::Permissions::from_mode(0o755)).unwrap();
        Self {
            _tmp: tmp,
            upstream: root.join("upstream"),
            work: root.join("work"),
            ws,
            bin,
            gh_state: root.join("gh.json"),
        }
    }

    /// Run monolit in the workspace with the stand-in `gh` first on PATH.
    fn monolit_gh_output(&self, args: &[&str]) -> Output {
        let path = format!("{}:{}", self.bin.display(), std::env::var("PATH").unwrap());
        run(Command::new(env!("CARGO_BIN_EXE_monolit"))
            .current_dir(&self.ws)
            .args(args)
            .env("PATH", path)
            .env("MONOLIT_GH", "gh")
            .env("FAKE_GH_STATE", &self.gh_state))
    }

    /// A linked worktree of `repo`, outside the workspace, on a new branch cut from `from`.
    fn add_worktree(&self, repo: &str, branch: &str, from: &str) -> PathBuf {
        let path = self.work.join("trees").join(branch);
        let at = path.to_str().unwrap();
        git(
            &self.clone_dir(repo),
            &["worktree", "add", "--quiet", "-b", branch, at, from],
        );
        path
    }

    fn monolit_gh(&self, args: &[&str]) -> String {
        stdout_of(self.monolit_gh_output(args), &format!("monolit {args:?}"))
    }

    fn pull_requests(&self) -> Vec<Value> {
        match fs::read_to_string(&self.gh_state) {
            Ok(state) => serde_json::from_str::<Value>(&state).unwrap()["prs"]
                .as_array()
                .unwrap()
                .clone(),
            Err(_) => Vec::new(),
        }
    }

    /// Play GitHub's part: change a pull request, as merging it or failing a check would.
    fn update_pull_request(&self, number: u64, change: impl FnOnce(&mut Value)) {
        let mut state: Value =
            serde_json::from_str(&fs::read_to_string(&self.gh_state).unwrap()).unwrap();
        let prs = state["prs"].as_array_mut().unwrap();
        change(prs.iter_mut().find(|pr| pr["number"] == number).unwrap());
        fs::write(&self.gh_state, state.to_string()).unwrap();
    }

    /// Build the crate in `dir` for real. Cargo gets a home of its own so the
    /// fixture's git dependency does not land in the developer's cache.
    fn cargo_build(&self, dir: &Path) -> bool {
        let output = run(Command::new(env!("CARGO"))
            .args(["build", "--quiet"])
            .current_dir(dir)
            .env("CARGO_HOME", self.bin.join("cargo-home"))
            .env_remove("CARGO_TARGET_DIR"));
        output.status.success()
    }

    /// Declare backend's spec as an artifact that frontend and py-client keep copies of.
    fn declare_artifact(&self, source: &str) {
        let manifest = self.read("monolit.toml");
        let artifact = format!(
            "\n[[artifacts]]\nname = \"openapi\"\nfrom = \"backend\"\n{source}\ncopies = [\"frontend/openapi.json\", \"py-client/openapi.json\"]\n"
        );
        fs::write(self.ws.join("monolit.toml"), manifest + &artifact).unwrap();
    }

    /// The commit a branch points at on the remote, or "" if the remote has no such branch.
    fn upstream_branch(&self, repo: &str, branch: &str) -> String {
        let remote = self.upstream.join(format!("{repo}.git"));
        git(
            &remote,
            &[
                "for-each-ref",
                "--format=%(objectname)",
                &format!("refs/heads/{branch}"),
            ],
        )
    }

    fn add_repo(&self, name: &str, files: &[(&str, &str)]) {
        let work = self.work.join(name);
        for (path, content) in files {
            let file = work.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, content).unwrap();
        }
        git(&work, &["init", "--quiet", "--initial-branch=main"]);
        git(&work, &["add", "--all"]);
        git(&work, &["commit", "--quiet", "--message", "Initial import"]);
        let bare = self.upstream.join(format!("{name}.git"));
        git(
            &self.work,
            &["clone", "--quiet", "--bare", name, bare.to_str().unwrap()],
        );
        git(&work, &["remote", "add", "origin", &self.url(name)]);
        monolit(&self.ws, &["add", &self.url(name)]);
    }

    fn synced() -> Self {
        let fixture = Self::new();
        monolit(&fixture.ws, &["init"]);
        for repo in REPOS {
            monolit(&fixture.ws, &["add", &fixture.url(repo)]);
        }
        monolit(&fixture.ws, &["sync"]);
        fixture
    }

    fn url(&self, repo: &str) -> String {
        format!("file://{}/{repo}.git", self.upstream.display())
    }

    fn clone_dir(&self, repo: &str) -> PathBuf {
        self.ws.join(repo)
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.ws.join(path)).unwrap_or_else(|error| panic!("{path}: {error}"))
    }

    /// Land a change upstream, as a merged pull request would. Returns the new commit.
    fn push_upstream(&self, repo: &str, file: &str, content: &str) -> String {
        let work = self.work.join(repo);
        commit(&work, file, content);
        git(&work, &["push", "--quiet", "origin", "main"]);
        git(&work, &["rev-parse", "HEAD"])
    }

    fn start_feature(&self, repo: &str, file: &str, content: &str) -> PathBuf {
        let dir = self.clone_dir(repo);
        git(&dir, &["checkout", "--quiet", "-b", "feature"]);
        commit(&dir, file, content);
        dir
    }
}

fn commit(dir: &Path, file: &str, content: &str) {
    fs::write(dir.join(file), content).unwrap();
    git(dir, &["add", "--all"]);
    git(
        dir,
        &["commit", "--quiet", "--message", &format!("Change {file}")],
    );
}

#[test]
fn init_adopts_clones_that_are_already_there() {
    let fixture = Fixture::new();
    for repo in ["backend", "frontend"] {
        git(&fixture.ws, &["clone", "--quiet", &fixture.url(repo), repo]);
    }
    fs::create_dir(fixture.ws.join("scratch")).unwrap();

    let output = monolit(&fixture.ws, &["init"]);
    assert!(
        output.contains("adopted existing clone backend/"),
        "{output}"
    );
    assert!(
        output.contains("adopted existing clone frontend/"),
        "{output}"
    );

    let manifest = fixture.read("monolit.toml");
    assert!(
        manifest.contains(&format!(
            "[repos.backend]\nurl = \"{}\"",
            fixture.url("backend")
        )),
        "{manifest}"
    );
    assert!(
        !manifest.contains("scratch"),
        "a plain directory is not a repo:\n{manifest}"
    );

    let output = monolit(&fixture.ws, &["sync"]);
    assert!(row(&output, "backend").ends_with("up to date"), "{output}");
    assert!(
        !monolit_output(&fixture.ws, &["init"]).status.success(),
        "a second init must refuse"
    );
}

#[test]
fn add_rejects_duplicates_and_unsafe_names() {
    let fixture = Fixture::synced();
    let duplicate = monolit_output(&fixture.ws, &["add", &fixture.url("backend")]);
    assert!(String::from_utf8_lossy(&duplicate.stderr).contains("already in monolit.toml"));
    let escaping = monolit_output(
        &fixture.ws,
        &["add", &fixture.url("backend"), "--name", "../outside"],
    );
    assert!(String::from_utf8_lossy(&escaping.stderr).contains("invalid repo name"));
}

#[test]
fn commands_outside_a_workspace_say_how_to_start() {
    let tmp = tempfile::tempdir().unwrap();
    let output = monolit_output(tmp.path(), &["status"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("run `monolit init`"));
}

#[test]
fn sync_clones_every_repo_and_locks_its_upstream_commit() {
    let fixture = Fixture::synced();
    let lock = fixture.read("monolit.lock");
    for repo in REPOS {
        assert!(
            fixture.clone_dir(repo).join(".git").exists(),
            "{repo} was not cloned"
        );
        let head = git(
            &fixture.upstream.join(format!("{repo}.git")),
            &["rev-parse", "main"],
        );
        let entry = format!("[repos.{repo}]\nbranch = \"main\"\ncommit = \"{head}\"");
        assert!(
            lock.contains(&entry),
            "{repo} is not locked at {head}:\n{lock}"
        );
    }

    // The top level is a repository of its own that sees the workspace files but not the clones.
    let untracked = git(
        &fixture.ws,
        &["status", "--porcelain", "--untracked-files=all"],
    );
    assert!(untracked.contains("?? monolit.lock"), "{untracked}");
    assert!(
        untracked.contains("?? .claude/rules/monolit-backend.md"),
        "{untracked}"
    );
    for hidden in ["backend/", "shared-lib/", ".monolit/"] {
        assert!(
            !untracked.contains(&format!("?? {hidden}")),
            "{hidden} should be ignored:\n{untracked}"
        );
    }
}

#[test]
fn sync_of_named_repos_leaves_the_others_untouched() {
    let fixture = Fixture::new();
    monolit(&fixture.ws, &["init"]);
    for repo in ["shared-lib", "backend"] {
        monolit(&fixture.ws, &["add", &fixture.url(repo)]);
    }
    monolit(&fixture.ws, &["sync"]);
    let library = fixture.clone_dir("shared-lib");
    let before = git(&library, &["rev-parse", "HEAD"]);
    fixture.push_upstream("shared-lib", "README.md", "# shared-lib\n\nMoved on.\n");

    assert_eq!(
        monolit(&fixture.ws, &["add", &fixture.url("frontend")]),
        "added frontend; run `monolit sync frontend` to clone it\n"
    );
    let output = monolit(&fixture.ws, &["sync", "frontend"]);
    let frontend = git(
        &fixture.clone_dir("frontend"),
        &["rev-parse", "--short=7", "HEAD"],
    );
    assert_eq!(
        output,
        format!("repo      upstream  result\nfrontend  {frontend}   cloned\nmap: 3 repos\n")
    );
    // The clean sibling that is behind was neither fetched nor moved.
    assert_eq!(git(&library, &["rev-parse", "HEAD"]), before);
    assert_eq!(git(&library, &["rev-parse", "origin/main"]), before);
    let lock = fixture.read("monolit.lock");
    assert!(
        lock.contains(&format!(
            "[repos.shared-lib]\nbranch = \"main\"\ncommit = \"{before}\""
        )),
        "{lock}"
    );
    // The map covers the whole workspace all the same.
    let index = fixture.read("CLAUDE.md");
    for repo in ["backend", "frontend", "shared-lib"] {
        assert!(index.contains(&format!("| `{repo}/` |")), "{index}");
    }

    // Naming a repo that is already cloned fetches and fast-forwards just that one.
    let output = monolit(&fixture.ws, &["sync", "shared-lib"]);
    assert!(
        row(&output, "shared-lib").ends_with("fast-forwarded 1 commit(s)"),
        "{output}"
    );
    assert!(!output.contains("backend"), "{output}");

    let unknown = monolit_output(&fixture.ws, &["sync", "frontend", "nowhere"]);
    assert!(!unknown.status.success());
    assert_eq!(
        stderr_of(&unknown),
        "error: nowhere is not a repo in this workspace; it has: backend, frontend, shared-lib\n"
    );
    assert!(unknown.stdout.is_empty(), "nothing is synced: {unknown:?}");
}

#[test]
fn sync_fast_forwards_a_clean_checkout() {
    let fixture = Fixture::synced();
    let head = fixture.push_upstream("shared-lib", "README.md", "# shared-lib\n\nUpdated.\n");

    let output = monolit(&fixture.ws, &["sync"]);
    assert!(
        row(&output, "shared-lib").ends_with("fast-forwarded 1 commit(s)"),
        "{output}"
    );
    assert!(row(&output, "backend").ends_with("up to date"), "{output}");
    assert_eq!(
        git(&fixture.clone_dir("shared-lib"), &["rev-parse", "HEAD"]),
        head
    );
    assert!(fixture.read("monolit.lock").contains(&head));
}

#[test]
fn sync_reports_a_stale_feature_branch_and_rebases_it_on_request() {
    let fixture = Fixture::synced();
    let backend = fixture.start_feature("backend", "NOTES.md", "work in progress\n");
    let head = fixture.push_upstream("backend", "README.md", "# backend\n\nUpdated upstream.\n");

    let output = monolit(&fixture.ws, &["sync"]);
    assert!(
        row(&output, "backend").contains("on feature: 1 behind origin/main, 1 ahead"),
        "{output}"
    );
    assert_eq!(
        git(&backend, &["rev-parse", "main"]),
        head,
        "local main follows upstream meanwhile"
    );
    assert_eq!(
        git(&backend, &["rev-list", "--count", "feature..origin/main"]),
        "1",
        "feature is untouched"
    );
    let report = monolit(&fixture.ws, &["usage", "--report"]);
    assert!(
        report.contains("\n- Clones behind their upstream: 1.\n"),
        "{report}"
    );

    let output = monolit(&fixture.ws, &["sync", "--rebase"]);
    assert!(
        row(&output, "backend")
            .ends_with("on feature: rebased onto 1 new commit(s) from origin/main"),
        "{output}"
    );
    assert_eq!(
        git(&backend, &["merge-base", "feature", "origin/main"]),
        head
    );
    assert_eq!(
        git(&backend, &["rev-list", "--count", "origin/main..feature"]),
        "1",
        "the local commit survives"
    );
    assert!(backend.join("NOTES.md").exists());
}

#[test]
fn a_conflicting_rebase_is_rolled_back() {
    let fixture = Fixture::synced();
    let backend = fixture.start_feature("backend", "README.md", "# backend\n\nLocal wording.\n");
    let before = git(&backend, &["rev-parse", "HEAD"]);
    fixture.push_upstream("backend", "README.md", "# backend\n\nUpstream wording.\n");

    let output = monolit(&fixture.ws, &["sync", "--rebase"]);
    assert!(
        row(&output, "backend").contains("rebase conflicted and was rolled back"),
        "{output}"
    );
    assert_eq!(git(&backend, &["rev-parse", "HEAD"]), before);
    assert_eq!(
        git(&backend, &["symbolic-ref", "--short", "HEAD"]),
        "feature"
    );
    assert_eq!(
        git(&backend, &["status", "--porcelain"]),
        "",
        "no rebase left in progress"
    );
}

#[test]
fn uncommitted_changes_are_left_alone() {
    let fixture = Fixture::synced();
    let backend = fixture.start_feature("backend", "NOTES.md", "work in progress\n");
    fs::write(backend.join("README.md"), "half-finished edit\n").unwrap();
    fixture.push_upstream("backend", "Cargo.toml", "# changed upstream\n");

    let output = monolit(&fixture.ws, &["sync", "--rebase"]);
    assert!(
        row(&output, "backend").contains("not rebased because of uncommitted changes"),
        "{output}"
    );
    assert_eq!(
        fs::read_to_string(backend.join("README.md")).unwrap(),
        "half-finished edit\n"
    );

    // On the tracked branch, a dirty file that upstream also changed blocks the fast-forward.
    let frontend = fixture.clone_dir("frontend");
    fs::write(frontend.join("README.md"), "local edit\n").unwrap();
    fixture.push_upstream("frontend", "README.md", "# frontend\n\nUpstream edit.\n");
    let output = monolit(&fixture.ws, &["sync"]);
    assert!(
        row(&output, "frontend").contains("local changes block the fast-forward"),
        "{output}"
    );
    assert_eq!(
        fs::read_to_string(frontend.join("README.md")).unwrap(),
        "local edit\n"
    );
}

#[test]
fn one_unreachable_repo_does_not_block_the_rest() {
    let fixture = Fixture::synced();
    let frontend_before = git(&fixture.clone_dir("frontend"), &["rev-parse", "HEAD"]);
    let head = fixture.push_upstream("shared-lib", "README.md", "# shared-lib\n\nUpdated.\n");
    fs::rename(
        fixture.upstream.join("frontend.git"),
        fixture.upstream.join("moved.git"),
    )
    .unwrap();

    let output = monolit_output(&fixture.ws, &["sync"]);
    assert!(
        !output.status.success(),
        "a failed repo must fail the command"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(row(&stdout, "frontend").contains("FAILED"), "{stdout}");
    assert!(
        row(&stdout, "shared-lib").ends_with("fast-forwarded 1 commit(s)"),
        "{stdout}"
    );

    let lock = fixture.read("monolit.lock");
    assert!(
        lock.contains(&head),
        "the healthy repo is still locked at its new commit"
    );
    assert!(
        lock.contains(&frontend_before),
        "the failed repo keeps its last known commit"
    );
    let recorded = usage_lines(&fixture);
    let did = &recorded.last().unwrap()["did"];
    assert_eq!(did["repo failed to sync"], 1, "{did}");
}

#[test]
fn no_repo_reachable_is_one_run_offline_not_a_failure_for_each() {
    let fixture = Fixture::synced();
    fs::rename(&fixture.upstream, fixture.upstream.with_extension("gone")).unwrap();

    let output = monolit_output(&fixture.ws, &["sync"]);
    assert!(!output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    for repo in REPOS {
        assert!(row(&stdout, repo).contains("FAILED"), "{stdout}");
    }
    assert!(
        stdout.contains("\nno repo could be fetched, so this machine looks offline; "),
        "{stdout}"
    );
    let recorded = usage_lines(&fixture);
    let did = &recorded.last().unwrap()["did"];
    assert_eq!(did["offline: no repo could be fetched"], 1, "{did}");
    assert!(did.get("repo failed to sync").is_none(), "{did}");
    let next = monolit(&fixture.ws, &["next"]);
    assert!(
        next.starts_with("no repo could be fetched at the last sync, ")
            && next.ends_with(" ago: this machine looked offline\n")
            && next.lines().count() == 1,
        "{next}"
    );
}

#[test]
fn status_describes_each_checkout_without_fetching() {
    let fixture = Fixture::synced();
    fixture.start_feature("backend", "NOTES.md", "work in progress\n");
    fs::write(
        fixture.clone_dir("frontend").join("README.md"),
        "local edit\n",
    )
    .unwrap();
    fixture.push_upstream(
        "shared-lib",
        "README.md",
        "# shared-lib\n\nNot fetched yet.\n",
    );

    let output = monolit(&fixture.ws, &["status"]);
    assert!(row(&output, "backend").contains("feature"), "{output}");
    assert!(
        row(&output, "backend").ends_with("1 ahead of origin/main"),
        "{output}"
    );
    assert!(
        row(&output, "frontend").ends_with("uncommitted changes, never snapshotted"),
        "{output}"
    );
    assert!(
        row(&output, "shared-lib").ends_with("clean, level with origin/main"),
        "{output}"
    );
}

#[test]
fn status_counts_what_needs_attention_and_verbose_names_it() {
    let fixture = Fixture::synced();
    let (start, hour) = (1_800_000_000, 3_600);

    // backend: a second branch, and a worktree on a third.
    let backend = fixture.clone_dir("backend");
    git(&backend, &["branch", "spike"]);
    let worktree = fixture.work.join("backend-elsewhere");
    git(
        &backend,
        &[
            "worktree",
            "add",
            "--quiet",
            "-b",
            "elsewhere",
            worktree.to_str().unwrap(),
        ],
    );

    // frontend: uncommitted edits, one of them to a file upstream then changes too.
    let frontend = fixture.clone_dir("frontend");
    append(&frontend.join("README.md"), "local edit\n");
    append(&frontend.join("tsconfig.json"), "\n");
    fixture.push_upstream("frontend", "README.md", "# frontend\n\nUpstream edit.\n");
    fixture.push_upstream("frontend", "package.json", "{}\n");

    // shared-lib: a local commit and an upstream commit to the same file.
    let library = fixture.clone_dir("shared-lib");
    commit(&library, "src/model.rs", "// ours\n");
    fixture.push_upstream("shared-lib", "src/model.rs", "// theirs\n");
    fixture.push_upstream("shared-lib", "README.md", "# shared-lib\n\nTheirs.\n");

    monolit_at(&fixture.ws, start, &["sync"]);
    assert_eq!(
        monolit_at(&fixture.ws, start, &["status"]),
        "\
repo        branch  state (as of last sync)
backend     main    1 extra worktree, 2 extra local branches
frontend    main    2 behind origin/main, uncommitted changes, 1 file changed on both sides, never snapshotted
py-client   main    clean, level with origin/main
shared-lib  main    1 ahead of origin/main, 2 behind origin/main, 1 file changed on both sides
`monolit status --verbose` names the files, worktrees and branches counted above
files changed on both sides are where a rebase could conflict; this goes by file names only
`monolit snapshot` saves the uncommitted work now
"
    );

    // A fresh snapshot is not worth a mention; one over an hour old is.
    monolit_at(&fixture.ws, start, &["snapshot"]);
    let status = monolit_at(&fixture.ws, start + hour / 2, &["status"]);
    assert!(
        row(&status, "frontend").ends_with("1 file changed on both sides"),
        "{status}"
    );
    assert!(!status.contains("monolit snapshot"), "{status}");
    assert_eq!(
        monolit_at(&fixture.ws, start + 3 * hour, &["status", "--verbose"]),
        format!(
            "\
repo        branch  state (as of last sync)
backend     main    1 extra worktree, 2 extra local branches
frontend    main    2 behind origin/main, uncommitted changes, 1 file changed on both sides, last snapshot 3 hours ago
py-client   main    clean, level with origin/main
shared-lib  main    1 ahead of origin/main, 2 behind origin/main, 1 file changed on both sides
backend: extra worktrees: {}
backend: extra local branches: elsewhere, spike
frontend: changed on both sides: README.md
shared-lib: changed on both sides: src/model.rs
files changed on both sides are where a rebase could conflict; this goes by file names only
`monolit snapshot` saves the uncommitted work now
",
            worktree.display()
        )
    );
}

#[test]
fn intellij_git_roots_follow_the_clones_once_asked_for() {
    let fixture = Fixture::synced();
    // The owner's file, in the owner's formatting, with a root monolit knows nothing about.
    let own = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<project version=\"4\">\n\t<component name=\"VcsDirectoryMappings\">\n\t\t<mapping directory=\"$PROJECT_DIR$/backend\" vcs=\"Git\" />\n\t\t<mapping directory=\"$PROJECT_DIR$/../worktrees/backend-spike\" vcs=\"Git\" />\n\t</component>\n</project>\n";
    fs::create_dir(fixture.ws.join(".idea")).unwrap();
    fs::write(fixture.ws.join(".idea/vcs.xml"), own).unwrap();

    // Not asked for: status points out the clones the IDE treats as plain folders.
    let status = monolit(&fixture.ws, &["status"]);
    assert!(
        row(&status, "backend").ends_with("clean, level with origin/main"),
        "{status}"
    );
    assert!(
        row(&status, "frontend").ends_with("  not a git root in the IDE"),
        "{status}"
    );
    assert!(
        status.ends_with("with `[ide]` and `intellij = true` in monolit.toml, `monolit sync` keeps the IDE's git roots in step\n"),
        "{status}"
    );
    monolit(&fixture.ws, &["sync"]);
    assert_eq!(fixture.read(".idea/vcs.xml"), own);

    append(
        &fixture.ws.join("monolit.toml"),
        "\n[ide]\nintellij = true\n",
    );
    let output = monolit(&fixture.ws, &["sync", "--no-map"]);
    assert!(
        output.ends_with(
            "ide: added git roots for frontend, py-client, shared-lib in .idea/vcs.xml\n"
        ),
        "{output}"
    );
    let line =
        |repo: &str| format!("\t\t<mapping directory=\"$PROJECT_DIR$/{repo}\" vcs=\"Git\" />\n");
    let added = format!(
        "{}{}{}",
        line("frontend"),
        line("py-client"),
        line("shared-lib")
    );
    let with_all = own.replace("\t</component>", &format!("{added}\t</component>"));
    assert_eq!(fixture.read(".idea/vcs.xml"), with_all);
    assert!(
        fixture
            .read("monolit.lock")
            .contains("[ide]\nintellij_roots = [\"$PROJECT_DIR$/frontend\", \"$PROJECT_DIR$/py-client\", \"$PROJECT_DIR$/shared-lib\"]\n"),
        "{}",
        fixture.read("monolit.lock")
    );
    assert!(!monolit(&fixture.ws, &["status"]).contains("IDE"));

    // Nothing to do, nothing said, nothing rewritten.
    let output = monolit(&fixture.ws, &["sync", "--no-map"]);
    assert!(!output.contains("ide:"), "{output}");
    assert_eq!(fixture.read(".idea/vcs.xml"), with_all);

    // In production mode a worktree of a clone is somewhere to work, so it is a root
    // too. Prototype mode has one branch per repo, and takes it out again.
    let elsewhere = fixture.work.join("frontend-elsewhere");
    git(
        &fixture.clone_dir("frontend"),
        &[
            "worktree",
            "add",
            "--quiet",
            "-b",
            "elsewhere",
            elsewhere.to_str().unwrap(),
        ],
    );
    let output = monolit(&fixture.ws, &["sync", "--no-map"]);
    assert!(
        output.ends_with(&format!(
            "ide: added git roots for {} in .idea/vcs.xml\n",
            elsewhere.display()
        )),
        "{output}"
    );
    let with_worktree = with_all.replace(
        "\t</component>",
        &format!(
            "\t\t<mapping directory=\"{}\" vcs=\"Git\" />\n\t</component>",
            elsewhere.display()
        ),
    );
    assert_eq!(fixture.read(".idea/vcs.xml"), with_worktree);
    monolit(&fixture.ws, &["mode", "prototype"]);
    let output = monolit(&fixture.ws, &["sync", "--no-map"]);
    assert!(
        output.ends_with(&format!(
            "ide: removed its git roots for {} in .idea/vcs.xml\n",
            elsewhere.display()
        )),
        "{output}"
    );
    assert_eq!(fixture.read(".idea/vcs.xml"), with_all);

    // A repo that leaves the workspace loses the root monolit gave it. The roots
    // the owner wrote stay, backend's included, whatever happens to the manifest.
    let manifest = fixture.read("monolit.toml");
    let entry = |repo: &str| format!("\n[repos.{repo}]\nurl = \"{}\"\n", fixture.url(repo));
    let without = manifest
        .replace(&entry("py-client"), "")
        .replace(&entry("backend"), "");
    assert_ne!(without, manifest);
    fs::write(fixture.ws.join("monolit.toml"), without).unwrap();
    let output = monolit(&fixture.ws, &["sync", "--no-map"]);
    assert!(
        output.ends_with("ide: removed its git roots for py-client in .idea/vcs.xml\n"),
        "{output}"
    );
    assert_eq!(
        fixture.read(".idea/vcs.xml"),
        with_all.replace(&line("py-client"), "")
    );
}

#[test]
fn init_points_out_an_intellij_project_without_touching_it() {
    let fixture = Fixture::new();
    fs::create_dir(fixture.ws.join(".idea")).unwrap();
    fs::write(
        fixture.ws.join(".idea/vcs.xml"),
        "<project version=\"4\" />\n",
    )
    .unwrap();
    let output = monolit(&fixture.ws, &["init"]);
    assert!(
        output.contains("found an IntelliJ project here; to keep its git roots in step with the clones, add `[ide]` with `intellij = true` to monolit.toml\n"),
        "{output}"
    );
    assert!(!fixture.read("monolit.toml").contains("[ide]"));
    assert_eq!(fixture.read(".idea/vcs.xml"), "<project version=\"4\" />\n");
}

#[test]
fn a_second_sync_fails_rather_than_overlap_one_in_progress() {
    let fixture = Fixture::synced();
    let lock = fs::File::create(fixture.ws.join(".monolit/sync.lock")).unwrap();
    lock.lock().unwrap();

    let output = monolit_output(&fixture.ws, &["sync"]);
    assert!(!output.status.success());
    assert!(
        stderr_of(&output).contains("another sync is running in this workspace"),
        "{}",
        stderr_of(&output)
    );

    drop(lock);
    monolit(&fixture.ws, &["sync"]);
}

#[test]
fn a_scheduled_run_marks_its_start_and_keeps_the_log_bounded() {
    let fixture = Fixture::synced();
    let log = fixture.ws.join(".monolit/sync.log");
    fs::write(&log, "x".repeat((1 << 20) + 1)).unwrap();

    let output = monolit(&fixture.ws, &["schedule", "run"]);
    assert!(output.starts_with("== sync at 20"), "{output}");
    assert!(row(&output, "backend").ends_with("up to date"), "{output}");
    assert_eq!(fs::metadata(&log).unwrap().len(), 0);
}

/// Run `monolit schedule ...` with a home directory of its own and a stand-in
/// `launchctl` that only records how it was called.
#[cfg(target_os = "macos")]
fn schedule(fixture: &Fixture, home: &Path, args: &[&str]) -> String {
    let launchctl = fixture.bin.join("launchctl");
    let script = format!(
        "#!/bin/sh\necho \"$@\" >> {}/launchctl.log\n",
        home.display()
    );
    fs::write(&launchctl, script).unwrap();
    fs::set_permissions(&launchctl, fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        fixture.bin.display(),
        std::env::var("PATH").unwrap()
    );
    let output = run(Command::new(env!("CARGO_BIN_EXE_monolit"))
        .current_dir(&fixture.ws)
        .arg("schedule")
        .args(args)
        .env("PATH", path)
        .env("HOME", home)
        .env(
            "SSH_AUTH_SOCK",
            "/private/tmp/com.apple.launchd.x/Listeners",
        ));
    stdout_of(output, &format!("monolit schedule {args:?}"))
}

#[cfg(target_os = "macos")]
#[test]
fn schedule_installs_reports_and_removes_a_launchd_agent() {
    let fixture = Fixture::synced();
    let home = fixture.bin.join("home");
    fs::create_dir(&home).unwrap();
    let calls = || fs::read_to_string(home.join("launchctl.log")).unwrap();
    let agents = home.join("Library/LaunchAgents");

    let output = schedule(&fixture, &home, &["status"]);
    assert!(output.starts_with("no scheduled sync"), "{output}");

    let output = schedule(&fixture, &home, &["install", "--every", "15"]);
    assert!(
        output.starts_with("scheduled `monolit sync` every 15 minute(s), starting now"),
        "{output}"
    );
    let plists: Vec<PathBuf> = fs::read_dir(&agents)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    let [plist] = plists.as_slice() else {
        panic!("expected one agent, found {plists:?}");
    };
    let label = plist.file_stem().unwrap().to_str().unwrap();
    assert!(label.starts_with("dev.monolit.sync."), "{label}");
    let text = fs::read_to_string(plist).unwrap();
    for expected in [
        format!("<string>{}</string>", env!("CARGO_BIN_EXE_monolit")),
        "<string>schedule</string>\n        <string>run</string>".to_string(),
        format!(
            "<key>WorkingDirectory</key>\n    <string>{}</string>",
            fixture.ws.display()
        ),
        "<key>StartInterval</key>\n    <integer>900</integer>".to_string(),
        format!(
            "<string>{}/.monolit/sync.log</string>",
            fixture.ws.display()
        ),
        "<key>GIT_TERMINAL_PROMPT</key>\n        <string>0</string>".to_string(),
        "<key>SSH_ASKPASS_REQUIRE</key>\n        <string>force</string>".to_string(),
        "<key>PATH</key>".to_string(),
    ] {
        assert!(text.contains(&expected), "missing {expected:?} in:\n{text}");
    }
    assert!(
        !text.contains("SSH_AUTH_SOCK"),
        "the system agent's socket moves at every login:\n{text}"
    );
    let log = calls();
    let lines: Vec<&str> = log.lines().collect();
    assert!(lines[0].starts_with("bootout gui/"), "{log}");
    assert!(lines[0].ends_with(label), "{log}");
    assert!(lines[1].starts_with("bootstrap gui/"), "{log}");
    assert!(lines[1].ends_with(plist.to_str().unwrap()), "{log}");

    fs::write(
        fixture.ws.join(".monolit/sync.log"),
        "== sync at earlier ==\nold\n== sync at later ==\nnew\n",
    )
    .unwrap();
    let output = schedule(&fixture, &home, &["status"]);
    assert!(
        output.starts_with("scheduled every 15 minute(s)"),
        "{output}"
    );
    assert!(
        output.ends_with("last run:\n== sync at later ==\nnew\n"),
        "{output}"
    );

    let output = schedule(&fixture, &home, &["remove"]);
    assert!(output.starts_with("removed the scheduled sync"), "{output}");
    assert!(!plist.exists());
    assert!(calls().lines().last().unwrap().starts_with("bootout gui/"));
    let output = schedule(&fixture, &home, &["remove"]);
    assert!(output.starts_with("no scheduled sync"), "{output}");
}

/// `sync --commit` commits what a map generates, and people's names do not go into git history.
#[test]
fn nothing_generated_names_the_people_in_a_repos_history() {
    let fixture = Fixture::synced();
    let mut generated = vec![
        fixture.ws.join("CLAUDE.md"),
        fixture.ws.join("monolit.lock"),
    ];
    for rule in fs::read_dir(fixture.ws.join(".claude/rules")).unwrap() {
        generated.push(rule.unwrap().path());
    }
    assert_eq!(
        generated.len(),
        6,
        "the index, the lock and a rule for each repo"
    );
    // The page stays on the machine, and still has no call to name anyone.
    monolit(&fixture.ws, &["page"]);
    generated.push(fixture.ws.join(".monolit/page.html"));
    for path in generated {
        let text = fs::read_to_string(&path).unwrap();
        for identity in ["Fixture Author", "fixture@example.invalid"] {
            assert!(!text.contains(identity), "{}:\n{text}", path.display());
        }
    }
}

#[test]
fn map_writes_the_index_and_a_path_scoped_rule_per_repo() {
    let fixture = Fixture::synced();

    let index = fixture.read("CLAUDE.md");
    for row in [
        "| `backend/` | Rust | HTTP API for stock items; source of the OpenAPI spec that frontend and py-client consume. |\n",
        "| `frontend/` | TypeScript | Web UI for stock items; talks to backend through a client written against the committed OpenAPI spec. |\n",
        "| `py-client/` | Python | Python client for the backend API, written against the committed OpenAPI spec. |\n",
        "| `shared-lib/` | Rust | Shared domain types and validation used by the backend. |\n",
    ] {
        assert!(index.contains(row), "missing index row {row}\nin:\n{index}");
    }
    // How to build and test a repo is said where work on it starts, not on every turn.
    for (repo, build, test) in [
        ("backend", "cargo build", "cargo test"),
        ("frontend", "bun run build", "bun run test"),
        ("py-client", "uv sync", "uv run pytest"),
        ("shared-lib", "cargo build", "cargo test"),
    ] {
        assert!(!index.contains(test), "{index}");
        let rule = fixture.read(&format!(".claude/rules/monolit-{repo}.md"));
        let commands =
            format!("- Build, from `{repo}/`: `{build}`\n- Test, from `{repo}/`: `{test}`\n");
        assert!(rule.contains(&commands), "{rule}");
    }

    let backend = fixture.read(".claude/rules/monolit-backend.md");
    assert!(
        backend
            .starts_with("---\npaths:\n  - \"backend/**\"\n  - \"worktrees/**/backend/**\"\n---\n"),
        "{backend}"
    );
    assert!(
        !backend.contains("routes.rs") && !backend.contains("monolit find"),
        "a rule lists no source files, and names no command that is gone:\n{backend}"
    );
    assert!(
        backend.contains("- Read first: `backend/README.md`"),
        "{backend}"
    );
}

#[test]
fn the_map_recognises_jvm_builds_task_runners_and_infrastructure() {
    let fixture = Fixture::new();
    monolit(&fixture.ws, &["init"]);
    fixture.add_repo(
        "billing",
        &[
            ("README.md", "# billing\n\nInvoices.\n"),
            ("build.gradle.kts", "plugins { java }\n"),
            ("gradlew", "#!/bin/sh\n"),
            ("src/main/java/App.java", "class App {}\n"),
        ],
    );
    fixture.add_repo(
        "ledger",
        &[
            ("README.md", "# ledger\n\nDouble entry.\n"),
            ("pom.xml", "<project />\n"),
            ("src/main/kotlin/App.kt", "class App\n"),
        ],
    );
    fixture.add_repo(
        "reports",
        &[
            ("README.md", "# reports\n\nMonthly reports.\n"),
            ("pyproject.toml", "[project]\nname = \"reports\"\n"),
            (
                "Taskfile.yml",
                "version: '3'\n\ntasks:\n  test:\n    env: {DATABASE_URL: sqlite://}\n    cmds: [uv run pytest tests/unit]\n  lint:\n    cmds: [ruff check]\n",
            ),
        ],
    );
    fixture.add_repo(
        "platform",
        &[
            ("README.md", "# platform\n\nCloud resources.\n"),
            ("main.tf", "\n"),
            ("network/main.tf", "\n"),
            ("network/variables.tf", "\n"),
            ("cluster/main.tf", "\n"),
            ("cluster/outputs.tf", "\n"),
            ("cluster/nodes.tf", "\n"),
            ("dns/main.tf", "\n"),
            ("dns/records.tf", "\n"),
            ("iam/main.tf", "\n"),
            ("iam/roles.tf", "\n"),
            ("scripts/rotate.py", "print('rotate')\n"),
        ],
    );
    fixture.add_repo(
        "deployments",
        &[
            ("README.md", "# deployments\n\nWhat runs where.\n"),
            ("apps/web/Chart.yaml", "name: web\n"),
            ("apps/web/templates/deployment.yaml", "kind: Deployment\n"),
            ("clusters/prod/kustomization.yaml", "resources: []\n"),
        ],
    );
    monolit(&fixture.ws, &["sync"]);

    let index = fixture.read("CLAUDE.md");
    for row in [
        "| `billing/` | Java | Invoices. |\n",
        "| `ledger/` | Kotlin | Double entry. |\n",
        "| `reports/` | Python | Monthly reports. |\n",
        "| `platform/` | Terraform | Cloud resources. |\n",
        "| `deployments/` | Helm + Kubernetes | What runs where. |\n",
    ] {
        assert!(index.contains(row), "missing index row {row}\nin:\n{index}");
    }
    for (repo, commands) in [
        ("billing", Some(("./gradlew build", "./gradlew test"))),
        ("ledger", Some(("mvn package", "mvn test"))),
        ("reports", Some(("uv sync", "task test"))),
        ("platform", None),
        ("deployments", None),
    ] {
        let rule = fixture.read(&format!(".claude/rules/monolit-{repo}.md"));
        match commands {
            Some((build, test)) => assert!(
                rule.contains(&format!(
                    "- Build, from `{repo}/`: `{build}`\n- Test, from `{repo}/`: `{test}`\n"
                )),
                "{rule}"
            ),
            None => assert!(
                !rule.contains("- Build, from") && !rule.contains("- Test, from"),
                "{rule}"
            ),
        }
    }
}

#[test]
fn the_map_follows_upstream_not_the_local_branch() {
    let fixture = Fixture::synced();
    fixture.start_feature(
        "frontend",
        "src/extra.ts",
        "export function extra(): void {}\n",
    );
    let before = fixture.read(".claude/rules/monolit-frontend.md");

    monolit(&fixture.ws, &["map"]);
    assert_eq!(fixture.read(".claude/rules/monolit-frontend.md"), before);
}

#[test]
fn map_keeps_what_the_user_wrote_in_claude_md() {
    let fixture = Fixture::synced();
    let generated = fixture.read("CLAUDE.md");
    let hand_written = format!("# Our workspace\n\nHouse rules.\n\n{generated}\nTrailing notes.\n");
    fs::write(fixture.ws.join("CLAUDE.md"), &hand_written).unwrap();

    monolit(&fixture.ws, &["map"]);
    assert_eq!(
        fixture.read("CLAUDE.md"),
        hand_written,
        "regenerating an unchanged index changes nothing"
    );

    fixture.push_upstream("shared-lib", "Cargo.toml", "[package]\nname = \"shared-lib\"\nversion = \"0.2.0\"\ndescription = \"Renamed purpose.\"\n");
    monolit(&fixture.ws, &["sync"]);
    let updated = fixture.read("CLAUDE.md");
    assert!(
        updated.starts_with("# Our workspace\n\nHouse rules.\n\n<!-- monolit:index:start -->"),
        "{updated}"
    );
    assert!(
        updated.ends_with("<!-- monolit:index:end -->\n\nTrailing notes.\n"),
        "{updated}"
    );
    assert!(
        updated.contains("| `shared-lib/` | Rust | Renamed purpose. |"),
        "{updated}"
    );
    assert_eq!(updated.matches("monolit:index:start").count(), 1);
}

#[test]
fn removing_a_repo_from_the_manifest_removes_its_map_but_not_its_clone() {
    let fixture = Fixture::synced();
    let manifest = fixture.read("monolit.toml");
    let without = manifest.split("\n[repos.py-client]").next().unwrap();
    fs::write(fixture.ws.join("monolit.toml"), without).unwrap();

    monolit(&fixture.ws, &["sync"]);
    assert!(
        !fixture
            .ws
            .join(".claude/rules/monolit-py-client.md")
            .exists()
    );
    assert!(!fixture.read("CLAUDE.md").contains("py-client/"));
    assert!(!fixture.read("monolit.lock").contains("py-client"));
    assert!(
        fixture.clone_dir("py-client").join(".git").exists(),
        "the clone may hold unpushed work"
    );
}

#[test]
fn map_skips_a_repo_the_lock_names_but_this_machine_has_not_cloned() {
    // A workspace cloned on another machine brings the lock with every repo in it, but its
    // owner may sync only some of them.
    let fixture = Fixture::synced();
    fs::remove_dir_all(fixture.clone_dir("py-client")).unwrap();

    monolit(&fixture.ws, &["map"]);
    let index = fixture.read("CLAUDE.md");
    assert!(!index.contains("py-client/"), "{index}");
    assert!(index.contains("| `backend/` |"), "{index}");
}

/// A synced workspace plus `orders`, with ADRs in `docs/adr/`, and `handbook`, with them in `decisions/`.
fn with_decisions() -> Fixture {
    let fixture = Fixture::synced();
    fixture.add_repo(
        "orders",
        &[
            ("README.md", "# orders\n\nOrder service.\n"),
            (
                "docs/adr/2026-11-03-store-orders-in-postgres.md",
                "# Store orders in Postgres\n\n## Status\n\nAccepted (ORD-12)\n\n## Context\n",
            ),
            (
                "docs/adr/0002-queue.md",
                "---\ntitle: Queue order events\n---\n\nStatus: Proposed\n",
            ),
            ("docs/adr/README.md", "# Decisions\n\nIndex.\n"),
        ],
    );
    fixture.add_repo(
        "handbook",
        &[
            ("README.md", "# handbook\n\nCompany practices.\n"),
            (
                "decisions/drop-rfcs.md",
                "---\ntitle: Drop RFCs for ADRs\n---\n\nDate: 2023-03-24\n\n## Status\n\nSuperseded by the next one\n",
            ),
            ("decisions/ADR-TEMPLATE.md", "# Title\n\n## Status\n\nProposed\n"),
        ],
    );
    monolit(&fixture.ws, &["sync"]);
    fixture
}

#[test]
fn decision_records_are_listed_in_the_map_and_by_adrs() {
    let fixture = with_decisions();

    let index = fixture.read("CLAUDE.md");
    assert!(
        index.contains(
            "Architecture decision records (`monolit adrs <repo>` lists them):\n\n\
             - `handbook/`: 1 ADR in `decisions/`, not in `docs/adr/` (newest 2023-03-24)\n\
             - `orders/`: 2 ADRs in `docs/adr/` (newest 2026-11-03)\n\n"
        ),
        "{index}"
    );
    let orders = fixture.read(".claude/rules/monolit-orders.md");
    assert!(
        orders.contains("- Decisions: 2 ADRs in `docs/adr/` (newest 2026-11-03); `monolit adrs orders` lists them.\n"),
        "{orders}"
    );
    let backend = fixture.read(".claude/rules/monolit-backend.md");
    assert!(!backend.contains("- Decisions:"), "{backend}");

    assert_eq!(
        monolit(&fixture.ws, &["adrs"]),
        "handbook/decisions/drop-rfcs.md: decision (2023-03-24, Superseded): Drop RFCs for ADRs\n\
         orders/docs/adr/2026-11-03-store-orders-in-postgres.md: decision (2026-11-03, Accepted): Store orders in Postgres\n\
         orders/docs/adr/0002-queue.md: decision (undated, Proposed): Queue order events\n"
    );
    assert!(
        monolit(&fixture.ws, &["adrs", "backend"]).starts_with("no decision records found in ")
    );
    assert!(
        !monolit_output(&fixture.ws, &["adrs", "nosuchrepo"])
            .status
            .success()
    );

    // An ADR written but not yet pushed is seen.
    fs::write(
        fixture.clone_dir("orders").join("docs/adr/0003-shard.md"),
        "# Shard the orders table\n",
    )
    .unwrap();
    assert!(
        monolit(&fixture.ws, &["adrs", "orders"])
            .ends_with("orders/docs/adr/0003-shard.md: decision (undated, status unknown): Shard the orders table\n")
    );
}

#[test]
fn decision_records_read_by_another_version_are_refused_and_not_answered_from() {
    let fixture = with_decisions();
    // An older monolit read this repo's records, and one has been written since.
    let cache = fixture.ws.join(".monolit/cache/orders.json");
    let mut records: Value = serde_json::from_str(&fs::read_to_string(&cache).unwrap()).unwrap();
    records["version"] = json!(1);
    fs::write(&cache, records.to_string()).unwrap();
    fs::write(
        fixture.clone_dir("orders").join("docs/adr/0003-shard.md"),
        "# Shard the orders table\n",
    )
    .unwrap();

    // The new record alone could be read, and would pass for the whole list.
    let output = monolit_output(&fixture.ws, &["adrs", "orders"]);
    assert!(!output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    assert!(
        stderr_of(&output).contains("orders has not been mapped by this version of monolit; run `monolit map` (or `monolit sync`) first"),
        "{}",
        stderr_of(&output)
    );

    monolit(&fixture.ws, &["map"]);
    assert_eq!(monolit(&fixture.ws, &["adrs", "orders"]).lines().count(), 3);
}

#[test]
fn a_sync_that_skips_the_map_does_not_leave_the_decisions_on_the_old_commit() {
    let fixture = with_decisions();
    fixture.push_upstream(
        "orders",
        "docs/adr/0003-shard.md",
        "# Shard the orders table\n",
    );
    // The lock and the checkout move on; the list is still of the commit before.
    assert!(row(&monolit(&fixture.ws, &["sync", "--no-map"]), "orders").contains("fast-forwarded"));
    assert!(
        monolit(&fixture.ws, &["adrs", "orders"])
            .ends_with("orders/docs/adr/0003-shard.md: decision (undated, status unknown): Shard the orders table\n")
    );
}

const BRIEF: &str = "# Orders v2\n\n## Summary\n\nAdds an orders endpoint and shows it in the UI.\n\n## backend\n\nNew `GET /orders` route.\n\n## Notes\n\nprivate notes\n";

/// A synced workspace with `orders-v2` started in three repos, committed to in two, and described.
fn orders_feature() -> Fixture {
    let fixture = Fixture::synced();
    monolit(
        &fixture.ws,
        &[
            "feature",
            "start",
            "orders-v2",
            "backend",
            "frontend",
            "py-client",
        ],
    );
    commit(&fixture.clone_dir("backend"), "ORDERS.md", "orders api\n");
    commit(&fixture.clone_dir("frontend"), "ORDERS.md", "orders ui\n");
    fs::write(fixture.ws.join("features/orders-v2.md"), BRIEF).unwrap();
    fixture
}

fn current_branch(dir: &Path) -> String {
    git(dir, &["symbolic-ref", "--short", "HEAD"])
}

fn stderr_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn feature_start_branches_the_named_repos_and_writes_a_brief() {
    let fixture = Fixture::synced();
    let output = monolit(
        &fixture.ws,
        &["feature", "start", "orders-v2", "backend", "frontend/"],
    );
    assert!(
        row(&output, "backend").ends_with("created from origin/main"),
        "{output}"
    );
    for repo in ["backend", "frontend"] {
        let dir = fixture.clone_dir(repo);
        assert_eq!(current_branch(&dir), "orders-v2");
        assert_eq!(
            git(&dir, &["rev-parse", "HEAD"]),
            git(&dir, &["rev-parse", "origin/main"])
        );
    }
    assert_eq!(
        current_branch(&fixture.clone_dir("py-client")),
        "main",
        "unnamed repos are left alone"
    );

    let brief = fixture.read("features/orders-v2.md");
    assert!(brief.starts_with("# orders-v2\n"), "{brief}");
    for heading in ["## Summary", "## backend", "## frontend", "## Notes"] {
        assert!(brief.contains(heading), "no {heading} in:\n{brief}");
    }

    // Starting again, to bring in another repo, keeps existing branches and the brief.
    fs::write(fixture.ws.join("features/orders-v2.md"), "my notes\n").unwrap();
    git(
        &fixture.clone_dir("backend"),
        &["switch", "--quiet", "main"],
    );
    let output = monolit(
        &fixture.ws,
        &["feature", "start", "orders-v2", "backend", "py-client"],
    );
    assert!(
        row(&output, "backend").ends_with("switched to the existing branch"),
        "{output}"
    );
    assert!(
        row(&output, "py-client").ends_with("created from origin/main"),
        "{output}"
    );
    assert_eq!(fixture.read("features/orders-v2.md"), "my notes\n");
}

#[test]
fn a_feature_started_in_worktrees_leaves_the_clones_alone_and_finish_removes_them() {
    let fixture = Fixture::synced();
    let lane = |repo: &str| fixture.ws.join("worktrees/orders-v2").join(repo);
    let output = monolit(
        &fixture.ws,
        &[
            "feature",
            "start",
            "orders-v2",
            "backend",
            "frontend",
            "--worktree",
        ],
    );
    assert!(
        row(&output, "backend").ends_with("worktree created from origin/main"),
        "{output}"
    );
    assert!(
        output.contains(
            "work in worktrees/orders-v2/<repo>: the clones stay on the branch they track. \
             Commit there, then `monolit feature pr orders-v2` opens the pull requests\n"
        ),
        "{output}"
    );
    assert_eq!(
        usage_lines(&fixture).last().unwrap()["did"],
        json!({"feature worktree made": 2})
    );
    for repo in ["backend", "frontend"] {
        assert_eq!(current_branch(&fixture.clone_dir(repo)), "main");
        assert_eq!(current_branch(&lane(repo)), "orders-v2");
        assert_eq!(
            git(&lane(repo), &["rev-parse", "HEAD"]),
            git(&fixture.clone_dir(repo), &["rev-parse", "origin/main"])
        );
    }
    // Out of the top-level repo, and still searched.
    assert!(fixture.read(".gitignore").contains("\n/worktrees/\n"));
    assert!(fixture.read(".ignore").contains("\n!/worktrees/\n"));

    // Starting again brings in another repo and keeps what is there.
    let output = monolit(
        &fixture.ws,
        &[
            "feature",
            "start",
            "orders-v2",
            "backend",
            "py-client",
            "--worktree",
        ],
    );
    assert!(
        row(&output, "backend").ends_with("worktree already there"),
        "{output}"
    );
    assert!(
        row(&output, "py-client").ends_with("worktree created from origin/main"),
        "{output}"
    );

    // A branch the clone has checked out cannot be in a worktree too: nothing is started.
    monolit(&fixture.ws, &["feature", "start", "solo", "backend"]);
    let refused = monolit_output(
        &fixture.ws,
        &[
            "feature",
            "start",
            "solo",
            "shared-lib",
            "backend",
            "--worktree",
        ],
    );
    assert!(!refused.status.success());
    assert!(
        stderr_of(&refused).contains(
            "solo is checked out in the clone of backend; switch the clone back to main first, \
             or start without --worktree"
        ),
        "{}",
        stderr_of(&refused)
    );
    assert!(!fixture.ws.join("worktrees/solo").exists());
    git(
        &fixture.clone_dir("backend"),
        &["switch", "--quiet", "main"],
    );
    git(
        &fixture.clone_dir("backend"),
        &["branch", "--quiet", "-D", "solo"],
    );

    // The pull requests are found and pushed from the clones, wherever the branch is checked out.
    commit(&lane("backend"), "ORDERS.md", "orders api\n");
    commit(&lane("frontend"), "ORDERS.md", "orders ui\n");
    fs::write(fixture.ws.join("features/orders-v2.md"), BRIEF).unwrap();
    let output = fixture.monolit_gh(&["feature", "status"]);
    assert!(output.starts_with("orders-v2\n"), "{output}");
    assert!(
        row(&output, "backend").contains("1 commit(s), not pushed"),
        "{output}"
    );
    let output = fixture.monolit_gh(&["feature", "pr", "orders-v2"]);
    assert!(
        row(&output, "backend").contains("https://github.example/acme/backend/pull/1"),
        "{output}"
    );
    fixture.update_pull_request(1, |pr| pr["state"] = json!("MERGED"));
    fixture.update_pull_request(2, |pr| pr["state"] = json!("MERGED"));
    fs::write(lane("frontend").join("NOTES.md"), "not yet tracked\n").unwrap();

    let output = fixture.monolit_gh(&["feature", "finish", "orders-v2"]);
    assert!(
        row(&output, "backend").ends_with("#1 merged; branch and worktree deleted"),
        "{output}"
    );
    assert!(
        row(&output, "frontend")
            .ends_with("#2 merged; branch and worktree kept because of uncommitted changes"),
        "{output}"
    );
    assert!(
        row(&output, "py-client").ends_with("no pull request; branch kept"),
        "{output}"
    );
    assert!(!lane("backend").exists());
    assert_eq!(
        git(
            &fixture.clone_dir("backend"),
            &["branch", "--list", "orders-v2"]
        ),
        ""
    );
    assert_eq!(
        fixture.read("worktrees/orders-v2/frontend/NOTES.md"),
        "not yet tracked\n"
    );
    assert_eq!(
        usage_lines(&fixture).last().unwrap()["did"],
        json!({"feature worktree removed": 1})
    );

    // The feature's folder goes with its last worktree.
    fs::remove_file(lane("frontend").join("NOTES.md")).unwrap();
    let pr = fixture.monolit_gh(&["feature", "pr", "orders-v2"]);
    assert!(row(&pr, "py-client").contains("no commits"), "{pr}");
    git(
        &fixture.clone_dir("py-client"),
        &["worktree", "remove", lane("py-client").to_str().unwrap()],
    );
    fixture.monolit_gh(&["feature", "finish", "orders-v2"]);
    assert!(!fixture.ws.join("worktrees").exists());
    for repo in ["backend", "frontend", "py-client"] {
        let clone = fixture.clone_dir(repo);
        assert_eq!(current_branch(&clone), "main");
        assert_eq!(git(&clone, &["status", "--porcelain"]), "");
    }
}

#[test]
fn feature_start_checks_everything_before_branching_anything() {
    let fixture = Fixture::synced();
    let output = monolit_output(
        &fixture.ws,
        &["feature", "start", "orders-v2", "backend", "nope"],
    );
    assert!(stderr_of(&output).contains("nope is not a repo in this workspace"));
    assert_eq!(
        git(
            &fixture.clone_dir("backend"),
            &["branch", "--list", "orders-v2"]
        ),
        ""
    );

    for name in ["main", "a..b", "with space", "../escape"] {
        let output = monolit_output(&fixture.ws, &["feature", "start", name, "backend"]);
        assert!(!output.status.success(), "{name:?} should be refused");
    }
    assert!(!fixture.ws.join("features").exists());
}

#[test]
fn feature_pr_opens_linked_draft_pull_requests_built_from_the_brief() {
    let fixture = orders_feature();
    let output = fixture.monolit_gh(&["feature", "pr", "orders-v2"]);
    assert!(
        row(&output, "backend").contains("https://github.example/acme/backend/pull/1"),
        "{output}"
    );
    assert!(
        row(&output, "backend").ends_with("opened; draft"),
        "{output}"
    );
    assert!(
        row(&output, "frontend").contains("https://github.example/acme/frontend/pull/2"),
        "{output}"
    );
    assert!(
        row(&output, "py-client").ends_with("no commits on orders-v2 yet"),
        "{output}"
    );

    let prs = fixture.pull_requests();
    assert_eq!(prs.len(), 2);
    assert_eq!(prs[0]["title"], "Orders v2");
    assert_eq!(prs[0]["baseRefName"], "main");
    assert_eq!(prs[0]["isDraft"], true);

    let backend = prs[0]["body"].as_str().unwrap();
    assert!(
        backend.starts_with(
            "Adds an orders endpoint and shows it in the UI.\n\n## In this repository\n\nNew `GET /orders` route.\n\n<!-- monolit:links:start -->"
        ),
        "{backend}"
    );
    assert!(
        backend.contains("a change that spans 2 repositories"),
        "{backend}"
    );
    assert!(
        backend.contains(
            "- https://github.example/acme/backend/pull/1 (this pull request)\n- https://github.example/acme/frontend/pull/2\n"
        ),
        "{backend}"
    );
    assert!(
        !backend.contains("private notes"),
        "Notes stay in the brief:\n{backend}"
    );

    let frontend = prs[1]["body"].as_str().unwrap();
    assert!(
        frontend.starts_with(
            "Adds an orders endpoint and shows it in the UI.\n\n<!-- monolit:links:start -->"
        ),
        "a repo without its own section gets the summary alone:\n{frontend}"
    );
    assert!(
        frontend.contains("- https://github.example/acme/frontend/pull/2 (this pull request)"),
        "{frontend}"
    );

    for repo in ["backend", "frontend"] {
        let local = git(&fixture.clone_dir(repo), &["rev-parse", "orders-v2"]);
        assert_eq!(
            fixture.upstream_branch(repo, "orders-v2"),
            local,
            "{repo} was not pushed"
        );
    }
    assert_eq!(
        fixture.upstream_branch("py-client", "orders-v2"),
        "",
        "a repo with no commits is not pushed"
    );
}

#[test]
fn feature_pr_again_updates_without_duplicating_or_overwriting_descriptions() {
    let fixture = orders_feature();
    fixture.monolit_gh(&["feature", "pr", "orders-v2"]);

    // A reviewer rewords one description on GitHub; meanwhile the work grows into a third repo.
    fixture.update_pull_request(1, |pr| {
        let reworded = pr["body"]
            .as_str()
            .unwrap()
            .replace("Adds an orders endpoint", "Reworded on GitHub:");
        pr["body"] = json!(reworded);
    });
    commit(
        &fixture.clone_dir("py-client"),
        "ORDERS.md",
        "orders client\n",
    );
    commit(
        &fixture.clone_dir("backend"),
        "ORDERS.md",
        "orders api, revised\n",
    );

    let output = fixture.monolit_gh(&["feature", "pr", "orders-v2", "--ready"]);
    assert!(
        row(&output, "backend").ends_with("updated; ready for review"),
        "{output}"
    );
    assert!(
        row(&output, "py-client").ends_with("opened; ready for review"),
        "{output}"
    );

    let prs = fixture.pull_requests();
    assert_eq!(prs.len(), 3, "existing pull requests are reused");
    assert!(prs.iter().all(|pr| pr["isDraft"] == false));
    let backend = prs[0]["body"].as_str().unwrap();
    assert!(
        backend.starts_with("Reworded on GitHub:"),
        "the reviewer's wording survives:\n{backend}"
    );
    assert!(
        backend.contains("a change that spans 3 repositories"),
        "{backend}"
    );
    assert!(
        backend.contains("- https://github.example/acme/py-client/pull/3\n"),
        "{backend}"
    );
    assert_eq!(backend.matches("monolit:links:start").count(), 1);

    let local = git(&fixture.clone_dir("backend"), &["rev-parse", "orders-v2"]);
    assert_eq!(
        fixture.upstream_branch("backend", "orders-v2"),
        local,
        "the new commit was pushed"
    );
}

#[test]
fn feature_pr_needs_a_summary_before_anything_is_pushed() {
    let fixture = Fixture::synced();
    monolit(&fixture.ws, &["feature", "start", "orders-v2", "backend"]);
    commit(&fixture.clone_dir("backend"), "ORDERS.md", "orders api\n");

    let output = fixture.monolit_gh_output(&["feature", "pr", "orders-v2"]);
    assert!(!output.status.success());
    assert!(
        stderr_of(&output).contains("write the Summary section of features/orders-v2.md first"),
        "{}",
        stderr_of(&output)
    );
    assert!(fixture.pull_requests().is_empty());
    assert_eq!(fixture.upstream_branch("backend", "orders-v2"), "");
}

#[test]
fn feature_status_and_finish_follow_each_pull_request() {
    let fixture = orders_feature();
    let output = fixture.monolit_gh(&["feature", "status"]);
    assert!(output.starts_with("orders-v2\n"), "{output}");
    assert!(
        row(&output, "backend").contains("1 commit(s), not pushed"),
        "{output}"
    );
    assert!(row(&output, "backend").ends_with("none"), "{output}");
    assert!(
        row(&output, "py-client").contains("0 commit(s), not pushed"),
        "{output}"
    );

    fixture.monolit_gh(&["feature", "pr", "orders-v2"]);
    // On GitHub: backend's pull request is squash-merged; CI fails on frontend's.
    fixture.update_pull_request(1, |pr| pr["state"] = json!("MERGED"));
    fixture.update_pull_request(2, |pr| {
        pr["statusCheckRollup"] = json!([{"conclusion": "FAILURE"}])
    });
    fixture.push_upstream("backend", "ORDERS.md", "orders api\n");

    let output = fixture.monolit_gh(&["feature", "status", "orders-v2"]);
    assert!(
        row(&output, "backend").contains("1 commit(s), pushed"),
        "{output}"
    );
    assert!(
        row(&output, "backend").ends_with("#1 merged  https://github.example/acme/backend/pull/1"),
        "{output}"
    );
    assert!(
        row(&output, "frontend").ends_with(
            "#2 draft, checks failing, review required  https://github.example/acme/frontend/pull/2"
        ),
        "{output}"
    );

    let output = fixture.monolit_gh(&["feature", "finish", "orders-v2"]);
    assert!(
        row(&output, "backend").ends_with("#1 merged; branch deleted"),
        "{output}"
    );
    assert!(
        row(&output, "frontend").ends_with("#2 is draft; branch kept"),
        "{output}"
    );
    assert!(
        row(&output, "py-client").ends_with("no pull request; branch kept"),
        "{output}"
    );
    assert_eq!(current_branch(&fixture.clone_dir("backend")), "main");
    assert_eq!(
        git(
            &fixture.clone_dir("backend"),
            &["branch", "--list", "orders-v2"]
        ),
        ""
    );
    assert_eq!(current_branch(&fixture.clone_dir("frontend")), "orders-v2");

    let output = monolit(&fixture.ws, &["sync"]);
    assert!(
        row(&output, "backend").ends_with("fast-forwarded 1 commit(s)"),
        "merged work arrives with sync:\n{output}"
    );
}

#[test]
fn finish_keeps_any_branch_holding_work_the_merge_did_not_include() {
    let fixture = orders_feature();
    fixture.monolit_gh(&["feature", "pr", "orders-v2"]);
    fixture.update_pull_request(1, |pr| pr["state"] = json!("MERGED"));
    fixture.update_pull_request(2, |pr| pr["state"] = json!("MERGED"));
    commit(
        &fixture.clone_dir("backend"),
        "LATE.md",
        "committed after the merge\n",
    );
    fs::write(
        fixture.clone_dir("frontend").join("ORDERS.md"),
        "uncommitted edit\n",
    )
    .unwrap();

    let output = fixture.monolit_gh(&["feature", "finish", "orders-v2"]);
    assert!(
        row(&output, "backend")
            .ends_with("#1 merged, but the branch has commits it did not include; branch kept"),
        "{output}"
    );
    assert!(
        row(&output, "frontend").ends_with("#2 merged; branch kept because of uncommitted changes"),
        "{output}"
    );
    assert_eq!(current_branch(&fixture.clone_dir("backend")), "orders-v2");
    assert_eq!(current_branch(&fixture.clone_dir("frontend")), "orders-v2");

    // Asking for pull requests again does not reopen merged work, but late commits get a new one.
    let output = fixture.monolit_gh(&["feature", "pr", "orders-v2"]);
    assert!(
        row(&output, "frontend").contains("#2 already merged"),
        "{output}"
    );
    assert!(
        row(&output, "backend").contains("https://github.example/acme/backend/pull/3"),
        "{output}"
    );
}

#[test]
fn a_rebased_feature_needs_force_to_update_its_pull_request() {
    let fixture = orders_feature();
    fixture.monolit_gh(&["feature", "pr", "orders-v2"]);
    fixture.push_upstream("backend", "README.md", "# backend\n\nMoved on.\n");
    monolit(&fixture.ws, &["sync", "--rebase"]);
    let rebased = git(&fixture.clone_dir("backend"), &["rev-parse", "orders-v2"]);

    let output = fixture.monolit_gh_output(&["feature", "pr", "orders-v2"]);
    assert!(
        !output.status.success(),
        "a plain push of a rebased branch is rejected"
    );
    assert!(
        stderr_of(&output).contains("if the branch was rebased, rerun with --force"),
        "{}",
        stderr_of(&output)
    );
    assert_ne!(fixture.upstream_branch("backend", "orders-v2"), rebased);

    fixture.monolit_gh(&["feature", "pr", "orders-v2", "--force"]);
    assert_eq!(fixture.upstream_branch("backend", "orders-v2"), rebased);
    assert_eq!(
        fixture.pull_requests().len(),
        2,
        "the same pull requests carry on"
    );
    let output = fixture.monolit_gh(&["feature", "status", "orders-v2"]);
    let backend = row(&output, "backend");
    assert!(
        backend.contains("1 commit(s), pushed") && backend.contains("#1 draft"),
        "{output}"
    );
}

fn set_test_commands(fixture: &Fixture, commands: &[(&str, &str)]) {
    let mut manifest = fixture.read("monolit.toml");
    for (repo, command) in commands {
        let table = format!("[repos.{repo}]\n");
        assert!(manifest.contains(&table), "{manifest}");
        manifest = manifest.replace(&table, &format!("{table}test = \"{command}\"\n"));
    }
    fs::write(fixture.ws.join("monolit.toml"), manifest).unwrap();
}

#[test]
fn test_runs_what_changed_and_what_depends_on_it_producers_first() {
    let fixture = Fixture::synced();
    fixture.declare_artifact("command = \"cat README.md\"");
    set_test_commands(
        &fixture,
        &[
            ("shared-lib", "echo lib-ok"),
            ("backend", "echo backend-ok"),
            ("frontend", "exit 3"),
            ("py-client", "echo client-ok"),
        ],
    );
    let output = monolit(&fixture.ws, &["test"]);
    assert_eq!(
        output,
        "no repo has local commits or edits; nothing to test\n"
    );

    commit(&fixture.clone_dir("shared-lib"), "NOTES.md", "a change\n");
    let plan = monolit(&fixture.ws, &["test", "--dry-run"]);
    assert_eq!(
        plan,
        "\
repo        why                    runs             expected
shared-lib  1 local commit(s)      echo lib-ok      -
backend     depends on shared-lib  echo backend-ok  -
frontend    depends on backend     exit 3           -
py-client   depends on backend     echo client-ok   -
frontend: tests its copy of openapi; `monolit artifact update` refreshes it from backend
py-client: tests its copy of openapi; `monolit artifact update` refreshes it from backend
local linking would be turned on for the run
"
    );

    let output = monolit_output(&fixture.ws, &["test"]);
    assert!(!output.status.success(), "a failing repo fails the command");
    let stdout = String::from_utf8_lossy(&output.stdout);
    // The same plan, without the column only a dry run has.
    assert!(
        stdout.starts_with(
            "\
repo        why                    runs
shared-lib  1 local commit(s)      echo lib-ok
backend     depends on shared-lib  echo backend-ok
frontend    depends on backend     exit 3
py-client   depends on backend     echo client-ok
frontend: tests its copy of openapi; `monolit artifact update` refreshes it from backend
py-client: tests its copy of openapi; `monolit artifact update` refreshes it from backend
"
        ),
        "{stdout}"
    );
    for expected in [
        "\n== shared-lib: echo lib-ok ==\nlib-ok\n",
        "\n== backend: echo backend-ok ==\nbackend-ok\n",
        "\n== frontend: exit 3 ==\n",
    ] {
        assert!(
            stdout.contains(expected),
            "missing {expected:?} in:\n{stdout}"
        );
    }
    assert!(
        stdout.ends_with(
            "\
repo        result
shared-lib  passed
backend     passed
frontend    FAILED (exit 3)
py-client   passed
"
        ),
        "{stdout}"
    );
    assert!(
        stdout.contains("shared-lib/") && stdout.contains("local linking is off"),
        "backend is linked to the local shared-lib for the run, then unlinked:\n{stdout}"
    );
    assert!(!fixture.ws.join(".cargo/config.toml").exists());
}

#[test]
fn test_skips_a_repo_that_already_passed_in_its_current_state() {
    let fixture = Fixture::synced();
    set_test_commands(
        &fixture,
        &[
            ("shared-lib", "echo lib-ok"),
            ("backend", "echo backend-ok"),
        ],
    );
    commit(&fixture.clone_dir("shared-lib"), "NOTES.md", "a change\n");
    let both_passed = "repo        result\nshared-lib  passed\nbackend     passed\n";
    let output = monolit(&fixture.ws, &["test"]);
    assert!(output.ends_with(both_passed), "{output}");

    // Nothing changed since: nothing runs, and nothing is linked.
    let output = monolit(&fixture.ws, &["test"]);
    assert_eq!(
        output,
        "\
repo        why                    runs
shared-lib  1 local commit(s)      nothing: passed already in this state
backend     depends on shared-lib  nothing: passed already in this state

repo        result
shared-lib  passed already in this state
backend     passed already in this state
"
    );

    // An edit to the consumer reruns it alone; its producer's result still stands.
    fs::write(fixture.clone_dir("backend").join("new.rs"), "// new\n").unwrap();
    let output = monolit(&fixture.ws, &["test"]);
    assert!(!output.contains("== shared-lib"), "{output}");
    assert!(
        output.contains("== backend: echo backend-ok =="),
        "{output}"
    );

    // An edit to the producer reruns everything downstream of it too.
    fs::write(fixture.clone_dir("shared-lib").join("NOTES.md"), "more\n").unwrap();
    let plan = monolit(&fixture.ws, &["test", "--dry-run"]);
    // Both ran before, so the dry run can say how long each is expected to take.
    assert!(
        row(&plan, "shared-lib").ends_with("echo lib-ok      <1s"),
        "{plan}"
    );
    assert!(
        row(&plan, "backend").ends_with("echo backend-ok  <1s"),
        "{plan}"
    );
    let output = monolit(&fixture.ws, &["test"]);
    assert!(output.ends_with(both_passed), "{output}");

    // A failure is not remembered, a changed command is a changed input, and --force reruns.
    let manifest = fixture.read("monolit.toml");
    fs::write(
        fixture.ws.join("monolit.toml"),
        manifest.replace("echo backend-ok", "exit 1"),
    )
    .unwrap();
    for _ in 0..2 {
        let output = monolit_output(&fixture.ws, &["test"]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(!output.status.success(), "{stdout}");
        assert!(stdout.contains("== backend: exit 1 =="), "{stdout}");
        assert!(!stdout.contains("== shared-lib"), "{stdout}");
    }
    let output = monolit_output(&fixture.ws, &["test", "--force"]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("== shared-lib: echo lib-ok =="), "{stdout}");
}

#[test]
fn test_lets_a_python_consumer_import_its_local_producer() {
    let fixture = Fixture::synced();
    // Give py-client a Python consumer: frontend grows a package that requires it.
    fixture.push_upstream(
        "frontend",
        "pyproject.toml",
        "[project]\nname = \"frontend-tools\"\nversion = \"0.1.0\"\ndependencies = [\"py-client>=0.1\"]\n",
    );
    monolit(&fixture.ws, &["sync"]);
    set_test_commands(
        &fixture,
        &[
            ("py-client", "true"),
            (
                "frontend",
                "python3 -c 'import py_client; print(py_client.LOCAL)'",
            ),
        ],
    );
    append(
        &fixture
            .clone_dir("py-client")
            .join("src/py_client/__init__.py"),
        "LOCAL = 'from the sibling clone'\n",
    );

    let output = monolit(&fixture.ws, &["test"]);
    assert!(
        row(&output, "frontend").contains("depends on py-client"),
        "{output}"
    );
    assert!(
        output.contains("frontend: imports the local py-client for this run, through PYTHONPATH\n"),
        "{output}"
    );
    assert!(output.contains("\nfrom the sibling clone\n"), "{output}");
    assert!(
        output.ends_with("repo       result\npy-client  passed\nfrontend   passed\n"),
        "{output}"
    );
    assert_eq!(
        git(&fixture.clone_dir("frontend"), &["status", "--porcelain"]),
        "",
        "nothing is installed or written in the consumer"
    );
}

#[test]
fn test_leaves_out_repos_the_change_cannot_reach() {
    let fixture = Fixture::synced();
    fixture.declare_artifact("command = \"cat README.md\"");
    set_test_commands(&fixture, &[("frontend", "echo frontend-ok")]);
    fs::write(fixture.clone_dir("frontend").join("new.ts"), "export {};\n").unwrap();

    let output = monolit(&fixture.ws, &["test"]);
    assert!(
        output.starts_with(
            "\
repo      why                  runs
frontend  uncommitted changes  echo frontend-ok
"
        ),
        "{output}"
    );
    assert!(
        output.ends_with("repo      result\nfrontend  passed\n"),
        "{output}"
    );

    // Naming a repo asks what a change there would mean, before making it.
    let plan = monolit(&fixture.ws, &["test", "--dry-run", "backend"]);
    assert!(row(&plan, "backend").contains("named"), "{plan}");
    assert!(
        row(&plan, "py-client").contains("depends on backend"),
        "{plan}"
    );
    assert!(!plan.contains("shared-lib"), "{plan}");

    let output = monolit_output(&fixture.ws, &["test", "nowhere"]);
    assert!(stderr_of(&output).contains("nowhere is not a repo in this workspace"));
}

#[test]
fn the_generated_block_is_the_table_the_connections_and_four_lines() {
    let fixture = Fixture::synced();
    let block = fixture.read("CLAUDE.md");
    let bullets: Vec<&str> = block
        .lines()
        .filter(|line| line.starts_with("- "))
        .collect();
    assert_eq!(
        bullets[1..],
        [
            "- Before creating a branch or worktree: this workspace is in production mode: branches and worktrees are fine; a change that spans repos is a feature (`monolit feature start <name> <repo>...`).",
            "- Before ending a turn that changed code: run `monolit check`, then `monolit test`; they run only what the change reaches and skip what already passed. They cover each clone and each worktree that differs from its upstream.",
            "- Before starting an agent that will edit a repo: run `monolit hold <repo>`, so its checks wait; when that agent has finished: `monolit release <repo>`, then `monolit check <repo>`, without waiting for agents in other repos.",
            "- After cloning or adding a repo, and whenever unsure what needs doing: run `monolit next`; `monolit --help` lists the rest.",
        ],
        "{block}"
    );
    assert!(
        bullets[0].starts_with("- `backend/` uses `shared-lib/`"),
        "{block}"
    );
    assert!(
        block.len() < 1_700,
        "the block is {} bytes:\n{block}",
        block.len()
    );
    // What it no longer says on every turn is one command away.
    let help = monolit(&fixture.ws, &["--help"]);
    for moved in ["monolit adrs [repo]", "monolit deps --suggest"] {
        assert!(!block.contains(moved), "{block}");
        assert!(help.contains(moved), "{help}");
    }
}

#[test]
fn a_slice_gets_a_folder_an_entry_and_one_line_in_the_block() {
    let fixture = Fixture::synced();
    let before = fixture.read("CLAUDE.md");

    let output = monolit(
        &fixture.ws,
        &[
            "slice",
            "new",
            "checkout",
            "backend",
            "frontend",
            "--branch",
            "checkout/dev",
        ],
    );
    assert_eq!(
        output,
        "added slice checkout; wrote README.md and CLAUDE.md in slices/checkout/\n\
         checkout is the active slice: the map points agents at slices/checkout/CLAUDE.md\n\
         map: 4 repos\n"
    );
    assert_eq!(
        fixture.read("slices/checkout/README.md"),
        "# checkout\n\nWhat this slice is, what to read first, where the work stands and how to \
         run it.\n\nRepos: backend and frontend.\n"
    );
    assert!(
        fixture
            .read("slices/checkout/CLAUDE.md")
            .starts_with("# checkout\n\n")
    );
    let manifest = fixture.read("monolit.toml");
    assert!(
        manifest.ends_with(
            "\n[slices.checkout]\nrepos = [\"backend\", \"frontend\"]\nbranch = \"checkout/dev\"\n\
             \n[workspace]\nslice = \"checkout\"\n"
        ),
        "{manifest}"
    );

    // One line more in what every turn reads, placed before the four, and nothing else changed.
    let block = fixture.read("CLAUDE.md");
    let line = "- Before any work on the active slice, `checkout` (backend and frontend, on \
                `checkout/dev`): read `slices/checkout/CLAUDE.md`.\n";
    assert_eq!(block.replace(line, ""), before, "{block}");
    assert!(
        block.contains(&format!("{line}- Before creating a branch or worktree: ")),
        "{block}"
    );
    assert!(block.len() < 1_850, "the block is {} bytes", block.len());

    // A second slice does not take over, and a folder that is already there is its owner's.
    fs::create_dir_all(fixture.ws.join("slices/search")).unwrap();
    fs::write(fixture.ws.join("slices/search/README.md"), "mine\n").unwrap();
    let output = monolit(&fixture.ws, &["slice", "new", "search", "shared-lib"]);
    assert_eq!(
        output,
        "added slice search; wrote CLAUDE.md in slices/search/\n\
         the active slice stays checkout; `slice = \"search\"` under `[workspace]` in \
         monolit.toml switches, then `monolit map`\n\
         map: 4 repos\n"
    );
    assert_eq!(fixture.read("slices/search/README.md"), "mine\n");
    assert_eq!(fixture.read("CLAUDE.md"), block);

    // Switching is one line in the manifest.
    let manifest = fixture.read("monolit.toml");
    fs::write(
        fixture.ws.join("monolit.toml"),
        manifest.replace("slice = \"checkout\"", "slice = \"search\""),
    )
    .unwrap();
    monolit(&fixture.ws, &["map"]);
    assert!(fixture.read("CLAUDE.md").contains(
        "- Before any work on the active slice, `search` (shared-lib): read \
             `slices/search/CLAUDE.md`.\n"
    ),);

    for (args, reason) in [
        (
            vec!["slice", "new", "search", "backend"],
            "search is already a slice in monolit.toml",
        ),
        (
            vec!["slice", "new", "billing", "backend", "--branch", "a`b"],
            "\"a`b\" is not a branch name monolit can record",
        ),
        (
            vec!["slice", "new", "billing", "nowhere"],
            "nowhere is not a repo in this workspace",
        ),
        (
            vec!["slice", "new", "../out", "backend"],
            "invalid slice name \"../out\"",
        ),
    ] {
        let refused = monolit_output(&fixture.ws, &args);
        assert!(!refused.status.success(), "{args:?}");
        assert!(
            stderr_of(&refused).contains(reason),
            "{}",
            stderr_of(&refused)
        );
    }
    assert!(!fixture.ws.join("slices/billing").exists());

    // A manifest that names a slice it does not have, or a slice in a repo it does not have, is
    // refused as it is read.
    let manifest = fixture.read("monolit.toml");
    fs::write(
        fixture.ws.join("monolit.toml"),
        manifest.replace("slice = \"search\"", "slice = \"gone\""),
    )
    .unwrap();
    let refused = monolit_output(&fixture.ws, &["status"]);
    assert!(
        stderr_of(&refused).contains("names no `[slices.gone]`"),
        "{}",
        stderr_of(&refused)
    );
    fs::write(
        fixture.ws.join("monolit.toml"),
        manifest.replace("repos = [\"shared-lib\"]", "repos = [\"left\"]"),
    )
    .unwrap();
    let refused = monolit_output(&fixture.ws, &["status"]);
    assert!(
        stderr_of(&refused).contains("slice search: left is not a repo in this workspace"),
        "{}",
        stderr_of(&refused)
    );
}

#[test]
fn the_page_shows_each_clone_under_its_slice_with_what_needs_fixing() {
    let (fixture, backend) = working_on_dev();
    monolit(&fixture.ws, &["sync"]);
    let output = monolit(&fixture.ws, &["page"]);
    assert!(
        output.starts_with("page: .monolit/page.html: all clear\n"),
        "{output}"
    );
    let page = fixture.read(".monolit/page.html");
    assert!(page.starts_with("<!doctype html>\n"), "{page}");
    assert!(
        page.contains("<header class=\"banner green\"><div><h1>All clear</h1>"),
        "{page}"
    );
    assert!(page.contains("<h2>Clones</h2>"), "{page}");
    for repo in REPOS {
        assert!(
            page.contains(&format!("<th scope=\"row\">{repo}</th>")),
            "{page}"
        );
    }
    assert!(
        page.contains("<p class=\"state\">clean, level with origin/dev</p>"),
        "{page}"
    );

    // A refused merge in a slice's repo, and a branch whose name would be markup.
    commit(&backend, "NEWS.md", "ours\n");
    fixture.push_upstream("backend", "NEWS.md", "theirs\n");
    git(
        &fixture.clone_dir("py-client"),
        &["checkout", "--quiet", "-b", "topic/a<b>&c"],
    );
    monolit(
        &fixture.ws,
        &["slice", "new", "checkout", "backend", "frontend"],
    );
    let start = 1_800_000_000;
    monolit_at(&fixture.ws, start, &["sync", "backend"]);
    let output = monolit_at(&fixture.ws, start + 3_600, &["page"]);
    assert!(
        output.starts_with("page: .monolit/page.html: 1 to fix now\n"),
        "{output}"
    );
    let page = fixture.read(".monolit/page.html");
    assert!(
        page.contains("<title>ws: 1 to fix now</title>")
            && page.contains("<header class=\"banner red\"><div><h1>1 to fix now</h1>"),
        "{page}"
    );
    assert!(
        page.contains(
            "<tr class=\"red\"><td class=\"dot\"><span class=\"mark\"></span>\
             <span class=\"label\">to fix now</span></td><th scope=\"row\">backend</th>\
             <td class=\"branch\"><code>dev</code></td>"
        ),
        "{page}"
    );
    assert!(
        page.contains(
            "<li class=\"red\"><strong>Merge refused.</strong> 1 behind origin/main, its merge \
             refused since 2027-01-15 08:00 (conflict in NEWS.md): <code>git merge \
             origin/main</code> in backend/ and settle it by hand, once</li>"
        ),
        "{page}"
    );
    assert!(
        page.contains(
            "<p class=\"quiet\">Last sync, <time datetime=\"2027-01-15T08:00:00Z\">2027-01-15 \
             08:00 UTC</time>: up to date, 1 ahead of origin/dev; 1 new on origin/main, not \
             merged: conflict in NEWS.md; "
        ),
        "{page}"
    );
    assert!(
        page.contains("<code>topic/a&lt;b&gt;&amp;c</code>") && !page.contains("a<b>&c"),
        "{page}"
    );
    // The active slice's clones come first, then the rest.
    let slice = page
        .find("<h2>checkout <span class=\"tag\">active slice</span></h2>")
        .expect("the slice has a heading");
    let rest = page.find("<h2>In no slice</h2>").expect("so do the others");
    let row = |repo: &str| {
        page.find(&format!("<th scope=\"row\">{repo}</th>"))
            .unwrap()
    };
    assert!(slice < row("backend") && row("backend") < row("frontend"));
    assert!(
        row("frontend") < rest && rest < row("py-client") && row("py-client") < row("shared-lib")
    );

    // It stays out of git, like everything under .monolit/.
    assert!(
        !git(
            &fixture.ws,
            &["status", "--porcelain", "--untracked-files=all"]
        )
        .contains("page.html")
    );
}

#[test]
fn work_left_as_its_snapshot_holds_it_stays_saved_however_old_the_snapshot() {
    let fixture = Fixture::synced();
    let start = 1_800_000_000;
    append(&fixture.clone_dir("backend").join("README.md"), "wip\n");
    monolit_at(&fixture.ws, start, &["snapshot"]);

    // A day on with no snapshot run, the work is not known to be saved.
    let next = monolit_at(&fixture.ws, start + 86_400, &["next"]);
    assert!(
        next.contains("backend: uncommitted work with no snapshot"),
        "{next}"
    );
    // A run that finds it unchanged says it is, and then it is.
    let again = monolit_at(&fixture.ws, start + 86_400, &["snapshot"]);
    assert!(again.contains("unchanged"), "{again}");
    assert_eq!(monolit_at(&fixture.ws, start + 86_400 + 60, &["next"]), "");
    assert_eq!(snapshot_ids(&fixture, "backend").len(), 1);
}

#[test]
fn the_timer_rewrites_the_page_and_a_failed_sync_turns_it_red() {
    let fixture = Fixture::synced();
    let start = 1_800_000_000;
    let ran = monolit_at(&fixture.ws, start, &["schedule", "run"]);
    assert!(
        ran.ends_with("page: .monolit/page.html: all clear\n"),
        "{ran}"
    );
    let recorded = usage_lines(&fixture);
    let did = &recorded.last().unwrap()["did"];
    assert_eq!(did["page written: all clear"], 1, "{did}");
    assert!(
        fixture
            .read(".monolit/page.html")
            .contains("<h1>All clear</h1>")
    );

    fs::rename(
        fixture.upstream.join("frontend.git"),
        fixture.upstream.join("moved.git"),
    )
    .unwrap();
    let failed = monolit_as(&fixture.ws, start + 3_600, &[], &["schedule", "run"]);
    let ran = String::from_utf8_lossy(&failed.stdout);
    assert!(
        ran.ends_with("page: .monolit/page.html: 1 to fix now\n"),
        "{ran}"
    );
    let recorded = usage_lines(&fixture);
    let did = &recorded.last().unwrap()["did"];
    assert_eq!(did["page written: something to fix"], 1, "{did}");
    let page = fixture.read(".monolit/page.html");
    assert!(
        page.contains(
            "<li class=\"red\"><strong>Sync failed.</strong> the last sync failed: <code>monolit \
             sync frontend</code> tries again and says why</li>"
        ),
        "{page}"
    );
    assert!(page.contains("FAILED: git fetch"), "{page}");
    // `next` says so too, as a session starts.
    let next = monolit(&fixture.ws, &["next"]);
    assert_eq!(
        next,
        "frontend: the last sync failed: `monolit sync frontend` tries again and says why\n"
    );

    // A sync that goes through takes it back.
    fs::rename(
        fixture.upstream.join("moved.git"),
        fixture.upstream.join("frontend.git"),
    )
    .unwrap();
    let ran = monolit_at(&fixture.ws, start + 7_200, &["schedule", "run"]);
    assert!(
        ran.ends_with("page: .monolit/page.html: all clear\n"),
        "{ran}"
    );
    assert_eq!(monolit(&fixture.ws, &["next"]), "");
}

#[test]
fn a_sync_by_hand_rewrites_the_page_where_there_is_one() {
    let fixture = Fixture::synced();
    let start = 1_800_000_000;
    // No page has been asked for, so a sync makes none.
    let ran = monolit_at(&fixture.ws, start, &["sync"]);
    assert!(!ran.contains("page:"), "{ran}");
    assert!(!fixture.ws.join(".monolit/page.html").exists());

    let upstream = fixture.upstream.join("frontend.git");
    let moved = fixture.upstream.join("moved.git");
    fs::rename(&upstream, &moved).unwrap();
    monolit_as(&fixture.ws, start + 60, &[], &["schedule", "run"]);
    let state = || -> Value { serde_json::from_str(&fixture.read(".monolit/page.json")).unwrap() };
    assert_eq!(state()["red"], 1);
    let seen = fixture.read(".monolit/page-findings");
    fs::rename(&moved, &upstream).unwrap();

    // Settling the one repo clears the page, with no timed run between.
    let ran = monolit_at(&fixture.ws, start + 120, &["sync", "frontend"]);
    assert!(
        ran.ends_with("page: .monolit/page.html: all clear\n"),
        "{ran}"
    );
    assert_eq!(
        (&state()["red"], &state()["written"]),
        (&json!(0), &json!(start + 120))
    );
    assert!(
        fixture
            .read(".monolit/page.html")
            .contains("<h1>All clear</h1>")
    );
    let recorded = usage_lines(&fixture);
    let did = &recorded.last().unwrap()["did"];
    assert_eq!(did["page rewritten after a sync by hand"], 1, "{did}");
    // What has been told is the timer's to keep.
    assert_eq!(fixture.read(".monolit/page-findings"), seen);

    // A sync that fails turns it red as readily.
    fs::rename(&upstream, &moved).unwrap();
    let failed = monolit_as(&fixture.ws, start + 180, &[], &["sync", "frontend"]);
    assert!(!failed.status.success());
    assert_eq!(state()["red"], 1);
}

#[test]
fn the_timer_notifies_once_of_what_is_new_on_the_page_and_not_of_what_passes() {
    let (fixture, backend) = working_on_dev();
    monolit(&fixture.ws, &["sync"]);
    // Stands in for the system's notifier: a line for each notification it is handed.
    let notifier = fixture.bin.join("notifier");
    fs::write(
        &notifier,
        "#!/bin/sh\nprintf '%s | %s | %s\\n' \"$1\" \"$2\" \"$3\" >> \"$(dirname \"$0\")/posted\"\n",
    )
    .unwrap();
    fs::set_permissions(&notifier, fs::Permissions::from_mode(0o755)).unwrap();
    let posted = || fs::read_to_string(fixture.bin.join("posted")).unwrap_or_default();
    let start = 1_800_000_000;
    let timer = |hours: u64| {
        let output = run(Command::new(env!("CARGO_BIN_EXE_monolit"))
            .current_dir(&fixture.ws)
            .args(["schedule", "run"])
            .env("MONOLIT_NOW", (start + hours * 3_600).to_string())
            .env("MONOLIT_NOTIFIER", &notifier));
        String::from_utf8(output.stdout).unwrap()
    };

    // All clear is nothing to tell, and neither are checks an agent is holding off a repo.
    timer(0);
    monolit(&fixture.ws, &["hold", "frontend"]);
    let held = timer(1);
    assert!(
        held.ends_with("page: .monolit/page.html: 1 worth a look\n"),
        "{held}"
    );
    assert_eq!(posted(), "");
    monolit(&fixture.ws, &["release", "frontend"]);

    // A merge newly refused is told, once.
    commit(&backend, "NEWS.md", "ours\n");
    fixture.push_upstream("backend", "NEWS.md", "theirs\n");
    timer(2);
    assert_eq!(
        posted(),
        format!(
            "monolit: ws | backend: 1 behind origin/main, its merge refused since 2027-01-15 \
             10:00 (conflict in NEWS.md): git merge origin/main in backend/ and settle it by \
             hand, once. monolit page --open shows it. | {}\n",
            fixture.ws.join(".monolit/page.html").display()
        )
    );
    let recorded = usage_lines(&fixture);
    let did = &recorded.last().unwrap()["did"];
    assert_eq!(did["notified of something new on the page"], 1, "{did}");
    timer(3);
    timer(4);
    assert_eq!(
        posted().lines().count(),
        1,
        "a finding that stands is told once"
    );

    // Settled, then refused again: that is new again. With it, a second thing new at once.
    git(&backend, &["merge", "--quiet", "-X", "ours", "origin/main"]);
    timer(5);
    fixture.push_upstream("backend", "NEWS.md", "theirs again\n");
    commit(&backend, "NEWS.md", "ours again\n");
    fs::rename(
        fixture.upstream.join("frontend.git"),
        fixture.upstream.join("moved.git"),
    )
    .unwrap();
    timer(6);
    let all = posted();
    assert_eq!(all.lines().count(), 2, "{all}");
    assert!(
        all.lines().nth(1).unwrap().contains(
            "monolit: ws | frontend: the last sync failed: monolit sync frontend tries again \
             and says why. And 1 more. monolit page --open shows it. | "
        ),
        "{all}"
    );

    // A workspace can ask not to be told.
    let manifest = fixture.read("monolit.toml");
    fs::write(
        fixture.ws.join("monolit.toml"),
        manifest + "\n[page]\nnotify = false\n",
    )
    .unwrap();
    fs::rename(
        fixture.upstream.join("shared-lib.git"),
        fixture.upstream.join("moved-too.git"),
    )
    .unwrap();
    let quiet = timer(7);
    assert!(
        quiet.contains("page: .monolit/page.html: 2 to fix now\n"),
        "{quiet}"
    );
    assert_eq!(posted().lines().count(), 2);
}

#[test]
fn page_open_hands_the_file_to_the_systems_opener() {
    let fixture = Fixture::synced();
    // Stands in for `open` and `xdg-open`: it notes what it was asked to open.
    for opener in ["open", "xdg-open"] {
        let script = fixture.bin.join(opener);
        fs::write(&script, "#!/bin/sh\necho \"$1\" > \"$OPENED\"\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let opened = fixture.bin.join("opened");
    let path = format!(
        "{}:{}",
        fixture.bin.display(),
        std::env::var("PATH").unwrap()
    );
    let output = run(Command::new(env!("CARGO_BIN_EXE_monolit"))
        .current_dir(&fixture.ws)
        .args(["page", "--open"])
        .env("PATH", path)
        .env("OPENED", &opened));
    assert_eq!(
        stdout_of(output, "monolit page --open"),
        "page: .monolit/page.html: all clear\n"
    );
    assert_eq!(
        fs::read_to_string(&opened).unwrap().trim(),
        fixture.ws.join(".monolit/page.html").to_str().unwrap()
    );
    let recorded = usage_lines(&fixture);
    assert!(recorded.last().unwrap().get("did").is_none());

    // The menu bar item says where the asking came from, so a week's report can count it.
    let path = format!(
        "{}:{}",
        fixture.bin.display(),
        std::env::var("PATH").unwrap()
    );
    let output = run(Command::new(env!("CARGO_BIN_EXE_monolit"))
        .current_dir(&fixture.ws)
        .args(["page", "--open", "--from-menu-bar"])
        .env("PATH", path)
        .env("OPENED", &opened));
    stdout_of(output, "monolit page --open --from-menu-bar");
    let recorded = usage_lines(&fixture);
    let did = &recorded.last().unwrap()["did"];
    assert_eq!(did["opened from the menu bar"], 1, "{did}");
}

#[test]
fn the_page_leaves_what_it_says_beside_it_for_the_menu_bar_item() {
    let (fixture, backend) = working_on_dev();
    monolit(&fixture.ws, &["sync"]);
    let start = 1_800_000_000;
    monolit_at(&fixture.ws, start, &["page"]);
    assert_eq!(
        fixture.read(".monolit/page.json"),
        "{\n  \"findings\": [],\n  \"folder\": \"ws\",\n  \"orange\": 0,\n  \"red\": 0,\n  \
         \"summary\": \"all clear\",\n  \"written\": 1800000000\n}\n"
    );

    // What must be fixed comes before what is worth a look, whichever was found first.
    monolit(&fixture.ws, &["hold", "frontend"]);
    commit(&backend, "NEWS.md", "ours\n");
    fixture.push_upstream("backend", "NEWS.md", "theirs\n");
    run(Command::new(env!("CARGO_BIN_EXE_monolit"))
        .current_dir(&fixture.ws)
        .args(["schedule", "run"])
        .env("MONOLIT_NOW", (start + 7_200).to_string()));
    let state: Value = serde_json::from_str(&fixture.read(".monolit/page.json")).unwrap();
    assert_eq!(state["summary"], "1 to fix now, 1 worth a look");
    assert_eq!(state["written"], start + 7_200);
    assert_eq!((&state["red"], &state["orange"]), (&json!(1), &json!(1)));
    let findings = state["findings"].as_array().unwrap();
    let levels: Vec<&str> = findings
        .iter()
        .map(|finding| finding["level"].as_str().unwrap())
        .collect();
    assert_eq!(levels, ["red", "orange"]);
    let first = findings[0]["text"].as_str().unwrap();
    assert!(
        first.starts_with("backend: 1 behind origin/main, its merge refused since"),
        "{first}"
    );
    assert!(!fixture.ws.join(".monolit/page.json.draft").exists());
}

#[test]
fn sync_measures_each_worktree_against_the_branch_it_is_built_on_and_moves_none() {
    let fixture = Fixture::synced();
    let one = fixture.add_worktree("backend", "pr-1", "origin/main");
    commit(&one, "NEWS.md", "ours\n");
    let two = fixture.add_worktree("backend", "pr-2", "pr-1");
    commit(&two, "MORE.md", "more\n");
    let open = |number: u64, head: &str, base: &str| {
        json!({
            "repo": "backend", "number": number, "state": "OPEN",
            "headRefName": head, "baseRefName": base, "headRefOid": "",
        })
    };
    let prs = json!({ "prs": [open(1, "pr-1", "main"), open(2, "pr-2", "pr-1")] });
    fs::write(&fixture.gh_state, prs.to_string()).unwrap();
    let tips = || {
        (
            git(&one, &["rev-parse", "HEAD"]),
            git(&two, &["rev-parse", "HEAD"]),
        )
    };
    let before = tips();
    let found =
        || -> Value { serde_json::from_str(&fixture.read(".monolit/worktrees.json")).unwrap() };

    // The default branch moves under the stack, in a file its bottom branch changed. That is
    // the bottom branch's to settle, and says nothing of the one built on it.
    fixture.push_upstream("backend", "NEWS.md", "theirs\n");
    fixture.monolit_gh(&["sync"]);
    assert_eq!(
        monolit(&fixture.ws, &["next"]),
        "backend: the worktree on pr-1 would conflict with origin/main in NEWS.md: settle it in \
         the worktree; monolit does not move one\n"
    );
    let record = found();
    let backend = &record["backend"];
    assert_eq!(
        (
            &backend[0]["branch"],
            &backend[0]["base"],
            &backend[0]["base_from"]
        ),
        (
            &json!("pr-1"),
            &json!("origin/main"),
            &json!("pull request")
        )
    );
    assert_eq!(
        (
            &backend[1]["branch"],
            &backend[1]["base"],
            &backend[1]["behind"]
        ),
        (&json!("pr-2"), &json!("pr-1"), &json!(0))
    );
    let recorded = usage_lines(&fixture);
    let synced = recorded.iter().rev().find(|run| run["command"] == "sync");
    let did = &synced.unwrap()["did"];
    assert_eq!(
        did["worktree's base read from its pull request"], 2,
        "{did}"
    );
    assert_eq!(did["worktree would conflict with its base"], 1, "{did}");
    assert_eq!(tips(), before, "no worktree is moved");
    assert_eq!(git(&one, &["status", "--porcelain"]), "");

    monolit(&fixture.ws, &["page"]);
    let page = fixture.read(".monolit/page.html");
    assert!(
        page.contains(
            "<li class=\"orange\" style=\"margin-left: 0rem\"><code>pr-1</code> 1 behind \
             <code>origin/main</code>, would conflict, no branch on origin</li>\
             <li style=\"margin-left: 1.25rem\"><code>pr-2</code> level with <code>pr-1</code>, \
             no branch on origin</li>"
        ),
        "{page}"
    );

    // The branch below gains a commit: the one above is to be replayed onto it.
    commit(&one, "FIX.md", "fix\n");
    fixture.monolit_gh(&["sync"]);
    let next = monolit(&fixture.ws, &["next"]);
    assert!(
        next.contains(
            "backend: the worktree on pr-2 is 1 commit behind pr-1, the branch it is built on: \
             replay it onto that branch\n"
        ),
        "{next}"
    );

    // With no pull request to read it from, the base is guessed from the history, and said to be.
    monolit(&fixture.ws, &["sync"]);
    let record = found();
    let backend = &record["backend"];
    assert_eq!(
        (&backend[0]["base"], &backend[0]["base_from"]),
        (&json!("origin/main"), &json!("default"))
    );
    assert_eq!(
        (&backend[1]["base"], &backend[1]["base_from"]),
        (&json!("pr-1"), &json!("guessed"))
    );
    let next = monolit(&fixture.ws, &["next"]);
    assert!(
        next.contains(
            "pr-2 is 1 commit behind pr-1, the branch it is built on (its base is a guess: it \
             has no open pull request): replay it onto that branch\n"
        ),
        "{next}"
    );

    // A sync of another repo keeps what was found here.
    monolit(&fixture.ws, &["sync", "frontend"]);
    assert_eq!(found()["backend"].as_array().unwrap().len(), 2);

    // A worktree removed since the sync is not reported, with no sync in between.
    git(
        &fixture.ws.join("backend"),
        &["worktree", "remove", one.to_str().unwrap()],
    );
    let next = monolit(&fixture.ws, &["next"]);
    assert!(!next.contains("the worktree on pr-1"), "{next}");
    monolit(&fixture.ws, &["page"]);
    let page = fixture.read(".monolit/page.html");
    assert!(!page.contains("<code>pr-1</code> 1 behind"), "{page}");
    assert!(page.contains("<code>pr-2</code>"), "{page}");
}

#[test]
fn menubar_run_becomes_the_item_and_hands_it_the_state_and_this_monolit() {
    let fixture = Fixture::synced();
    // Stands in for `osascript`: it keeps the script it was handed, and lists the rest.
    let item = fixture.bin.join("item");
    fs::write(
        &item,
        "#!/bin/sh\nhere=$(dirname \"$0\")\nprintf '%s' \"$1\" > \"$here/script\"\nshift\n\
         printf '%s\\n' \"$@\" > \"$here/handed\"\n",
    )
    .unwrap();
    fs::set_permissions(&item, fs::Permissions::from_mode(0o755)).unwrap();
    let output = run(Command::new(env!("CARGO_BIN_EXE_monolit"))
        .current_dir(&fixture.ws)
        .args(["menubar", "run"])
        .env("MONOLIT_MENUBAR", &item));
    stdout_of(output, "monolit menubar run");
    let handed = fixture.bin.join("handed");
    assert_eq!(
        fs::read_to_string(&handed).unwrap(),
        format!(
            "{}\n{}\nws\n",
            fixture.ws.join(".monolit/page.json").display(),
            env!("CARGO_BIN_EXE_monolit")
        )
    );
    let script = fs::read_to_string(fixture.bin.join("script")).unwrap();
    assert!(script.starts_with("// The menu bar item"), "{script}");

    // With nothing named to run, as in every other test, it starts nothing.
    fs::remove_file(&handed).unwrap();
    stdout_of(
        monolit_output(&fixture.ws, &["menubar", "run"]),
        "monolit menubar run",
    );
    assert!(!handed.exists());
}

#[test]
fn a_sync_from_the_menu_bar_writes_the_page_and_moves_nothing_under_an_agent() {
    let fixture = Fixture::synced();
    let start = 1_800_000_000;
    monolit_at(&fixture.ws, start, &["page"]);
    fixture.push_upstream("backend", "NEWS.md", "theirs\n");
    let tip = || git(&fixture.ws.join("backend"), &["rev-parse", "HEAD"]);
    let before = tip();

    // An agent used a tool a minute ago: everything is fetched and the checkout stays.
    fs::write(fixture.ws.join(".monolit/activity"), start.to_string()).unwrap();
    let output = monolit_at(&fixture.ws, start + 60, &["sync", "--from-menu-bar"]);
    assert!(
        output.starts_with("checkouts not moved: an agent used a tool "),
        "{output}"
    );
    assert!(output.contains("\npage: .monolit/page.html: "), "{output}");
    assert_eq!(tip(), before);
    let recorded = usage_lines(&fixture);
    let did = &recorded.last().unwrap()["did"];
    assert_eq!(did["synced from the menu bar"], 1, "{did}");

    // With nobody at work it moves, as the timer's would.
    monolit_at(&fixture.ws, start + 7_200, &["sync", "--from-menu-bar"]);
    assert_ne!(tip(), before);
}

#[test]
fn a_manifest_monolit_cannot_edit_is_left_as_it_was_and_no_slice_is_half_made() {
    let fixture = Fixture::synced();
    // A header with a comment is found; the section is not written twice.
    let manifest = fixture.read("monolit.toml");
    fs::write(
        fixture.ws.join("monolit.toml"),
        manifest + "\n[workspace] # how we work\nmode = \"production\"\n",
    )
    .unwrap();
    monolit(&fixture.ws, &["slice", "new", "checkout", "backend"]);
    let manifest = fixture.read("monolit.toml");
    assert!(
        manifest
            .contains("[workspace] # how we work\nslice = \"checkout\"\nmode = \"production\"\n"),
        "{manifest}"
    );
    assert_eq!(manifest.matches("[workspace]").count(), 1, "{manifest}");

    // A layout the edit does not expect: the key is in quotes, so setting it would set it twice.
    let fixture = Fixture::synced();
    let manifest = fixture.read("monolit.toml")
        + "\n[slices.old]\nrepos = [\"frontend\"]\n\n[workspace]\n\"mode\" = \"production\"\n";
    fs::write(fixture.ws.join("monolit.toml"), &manifest).unwrap();
    let refused = monolit_output(&fixture.ws, &["mode", "prototype"]);
    assert!(!refused.status.success());
    assert!(
        stderr_of(&refused).contains(
            "monolit.toml is laid out in a way monolit cannot edit, so it is left as it was; \
             make the change by hand"
        ),
        "{}",
        stderr_of(&refused)
    );
    assert_eq!(fixture.read("monolit.toml"), manifest);
    monolit(&fixture.ws, &["status"]);
}

#[test]
fn a_sync_of_one_repo_leaves_what_is_known_of_the_others() {
    let fixture = Fixture::synced();
    fs::rename(&fixture.upstream, fixture.upstream.with_extension("gone")).unwrap();
    monolit_output(&fixture.ws, &["sync"]);
    fs::rename(fixture.upstream.with_extension("gone"), &fixture.upstream).unwrap();

    // One repo is reachable again and synced by hand: the rest are still as the offline sync
    // left them, and that is still one line, not a failure for each.
    monolit(&fixture.ws, &["sync", "backend"]);
    let next = monolit(&fixture.ws, &["next"]);
    assert!(
        next.starts_with("no repo could be fetched at the last sync, ")
            && next.lines().count() == 1,
        "{next}"
    );
    monolit(&fixture.ws, &["sync"]);
    assert_eq!(monolit(&fixture.ws, &["next"]), "");
}

#[test]
fn next_says_what_to_do_most_urgent_first_and_nothing_when_all_is_well() {
    let fixture = Fixture::synced();
    let now = 1_800_000_000;
    assert_eq!(monolit_at(&fixture.ws, now, &["next"]), "");

    // A session opens on it: nothing at all while there is nothing to do.
    monolit(&fixture.ws, &["hook", "install"]);
    let settings = hook_settings(&fixture);
    let handlers = settings["hooks"]["SessionStart"][0]["hooks"]
        .as_array()
        .unwrap();
    let session = handlers[1]["command"].as_str().unwrap();
    assert!(
        session.ends_with(" hook session 2>> .monolit/sync.log"),
        "{session}"
    );
    assert!(
        handlers[1].get("async").is_none(),
        "its output is for the session to read"
    );
    let opened = run_hook(&fixture.ws, session);
    assert!(opened.status.success());
    assert!(
        opened.stdout.is_empty() && opened.stderr.is_empty(),
        "{opened:?}"
    );

    // A guarded word, unsaved work, no unit, stale copies, a likely conflict, a stray
    // branch and a repo that was never cloned.
    monolit(&fixture.ws, &["mode", "prototype"]);
    fixture.declare_artifact("path = \"README.md\"");
    append(
        &fixture.clone_dir("backend").join("README.md"),
        "\nRun monolit sync first.\n",
    );
    append(
        &fixture.clone_dir("frontend").join("README.md"),
        "local edit\n",
    );
    fixture.push_upstream("frontend", "README.md", "# frontend\n\nUpstream edit.\n");
    git(&fixture.clone_dir("shared-lib"), &["branch", "spike"]);
    monolit(
        &fixture.ws,
        &["add", &fixture.url("backend"), "--name", "later"],
    );
    monolit_at(&fixture.ws, now, &["sync", "frontend"]);

    let unsaved = "backend and frontend: uncommitted work with no snapshot in the last hour: `monolit snapshot`\n";
    let expected = format!(
        "\
1 guarded word in what backend would gain: `monolit guard` lists them, to take out before committing
{unsaved}\
no unit open, and 2 repos hold uncommitted work; `monolit unit start <name>` opens one
frontend/openapi.json and py-client/openapi.json out of date with the file they are copied from: `monolit artifact update`
frontend: 1 behind origin/main with 1 file changed on both sides: `monolit status --verbose` lists them, to look at before rebasing
shared-lib: 1 extra local branch in prototype mode: `monolit status --verbose` names them
later not cloned: `monolit sync later`
"
    );
    assert_eq!(monolit_at(&fixture.ws, now, &["next"]), expected);

    // The session hook saves the work first, so it has one thing fewer to say.
    let opened = run_hook(&fixture.ws, session);
    assert_eq!(
        String::from_utf8_lossy(&opened.stdout),
        expected.replace(unsaved, "")
    );
    assert_eq!(snapshot_ids(&fixture, "backend").len(), 1);

    // Each line goes when its cause does.
    monolit(&fixture.ws, &["artifact", "update"]);
    let output = monolit(&fixture.ws, &["next"]);
    assert!(!output.contains("artifact"), "{output}");
    // The copies took backend's guarded word with them, and that is said too.
    assert!(
        output.starts_with("3 guarded words in what backend, frontend and py-client would gain: "),
        "{output}"
    );
}

/// Run a hook command as Claude Code does before a tool call: the call, as JSON, on stdin.
fn run_hook_with(ws: &Path, command: &str, input: &Value) -> Output {
    use std::io::Write;
    let elsewhere = tempfile::tempdir().unwrap();
    let mut child = hook_shell(ws, command, elsewhere.path())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.to_string().as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn prototype_mode_refuses_new_branches_and_worktrees_and_says_so_in_one_line() {
    let fixture = Fixture::synced();
    monolit(&fixture.ws, &["hook", "install"]);
    assert_eq!(
        monolit(&fixture.ws, &["mode"]),
        "production: branches and worktrees are fine; a change that spans repos is a feature (`monolit feature start <name> <repo>...`)\n`monolit mode prototype` switches\n"
    );
    let in_production = fixture.read("CLAUDE.md");
    assert!(hook_settings(&fixture)["hooks"].get("PreToolUse").is_none());

    let output = monolit(&fixture.ws, &["mode", "prototype"]);
    assert_eq!(
        output,
        "\
prototype: one branch per repo and nothing committed: do not create branches or worktrees; mark off each piece of work with `monolit unit start <name>` and `monolit unit done`
map: 4 repos
the hook that refuses new branches and worktrees is installed in .claude/settings.json
"
    );
    assert!(
        fixture
            .read("monolit.toml")
            .ends_with("\n[workspace]\nmode = \"prototype\"\n")
    );

    // Exactly one line of the generated block names the mode, and only that line changed.
    let in_prototype = fixture.read("CLAUDE.md");
    let changed: Vec<(&str, &str)> = in_production
        .lines()
        .zip(in_prototype.lines())
        .filter(|(before, after)| before != after)
        .collect();
    assert_eq!(in_production.lines().count(), in_prototype.lines().count());
    assert_eq!(
        changed,
        [(
            "- Before creating a branch or worktree: this workspace is in production mode: branches and worktrees are fine; a change that spans repos is a feature (`monolit feature start <name> <repo>...`).",
            "- Before creating a branch or worktree: this workspace is in prototype mode: one branch per repo and nothing committed: do not create branches or worktrees; mark off each piece of work with `monolit unit start <name>` and `monolit unit done`."
        )]
    );

    let settings = hook_settings(&fixture);
    let pre = settings["hooks"]["PreToolUse"].as_array().unwrap();
    assert_eq!(pre.len(), 1, "{settings}");
    assert_eq!(pre[0]["matcher"], "Bash");
    let command = pre[0]["hooks"][0]["command"].as_str().unwrap();
    assert!(command.ends_with(" hook branch-guard"), "{command}");
    let (backend, top) = (fixture.clone_dir("backend"), fixture.ws.clone());
    let call = |cwd: &Path, shell: &str| {
        let input = json!({
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": { "command": shell },
            "cwd": cwd,
        });
        run_hook_with(&fixture.ws, command, &input)
    };

    // Each way of making a branch or a worktree in a managed repo is refused, in one line.
    for (cwd, shell, what, repo) in [
        (
            &backend,
            "git worktree add ../backend-spike",
            "worktree",
            "backend",
        ),
        (&backend, "git switch -c spike", "branch", "backend"),
        (&backend, "git checkout -b spike", "branch", "backend"),
        (&backend, "git branch spike", "branch", "backend"),
        (
            &top,
            "git -C backend checkout -b spike",
            "branch",
            "backend",
        ),
        (
            &top,
            "cd frontend && git fetch && git switch --create spike",
            "branch",
            "frontend",
        ),
    ] {
        let refused = call(cwd, shell);
        assert_eq!(refused.status.code(), Some(2), "{shell}");
        assert_eq!(
            stderr_of(&refused),
            format!(
                "prototype mode: no new {what} in {repo}; keep to its one branch, and mark off this piece of work with `monolit unit start <name>` instead\n"
            ),
            "{shell}"
        );
    }
    // Everything else goes through, the top-level repository's own branches included.
    for (cwd, shell) in [
        (&backend, "git switch main"),
        (&backend, "git branch"),
        (&backend, "git branch -d spike"),
        (&backend, "git status && cargo test"),
        (&top, "git checkout -b workspace-notes"),
        (&top, "ls backend"),
    ] {
        let allowed = call(cwd, shell);
        assert_eq!(allowed.status.code(), Some(0), "{shell}: {allowed:?}");
        assert!(allowed.stderr.is_empty(), "{shell}");
    }
    assert_eq!(current_branch(&backend), "main");
    assert_eq!(git(&backend, &["branch", "--list", "spike"]), "");

    // A feature is a new branch in each repo, so it waits for production mode.
    let refused = monolit_output(&fixture.ws, &["feature", "start", "orders", "backend"]);
    assert!(!refused.status.success());
    assert!(
        stderr_of(&refused)
            .starts_with("error: this workspace is in prototype mode: one branch per repo"),
        "{}",
        stderr_of(&refused)
    );

    // The owner's own terminal is not stopped; what it leaves behind is called a problem here.
    git(&backend, &["branch", "spike"]);
    let status = monolit(&fixture.ws, &["status"]);
    assert!(
        row(&status, "backend").ends_with("1 extra local branch"),
        "{status}"
    );
    assert!(
        status.contains("\nprototype mode keeps one branch per repo: extra worktrees and branches are where work gets duplicated; remove them once nothing in them is needed\n"),
        "{status}"
    );

    // An open unit belongs to prototype mode, and has to be closed before leaving it.
    monolit(&fixture.ws, &["unit", "start", "first"]);
    let refused = monolit_output(&fixture.ws, &["mode", "production"]);
    assert_eq!(
        stderr_of(&refused),
        "error: unit first is open; close it with `monolit unit done` before leaving prototype mode\n"
    );
    monolit(&fixture.ws, &["unit", "done"]);
    let output = monolit(&fixture.ws, &["mode", "production"]);
    assert!(
        output.ends_with("the hook that refuses new branches and worktrees is removed from .claude/settings.json\n"),
        "{output}"
    );
    assert_eq!(fixture.read("CLAUDE.md"), in_production);
    assert!(hook_settings(&fixture)["hooks"].get("PreToolUse").is_none());
    assert!(
        hook_settings(&fixture)["hooks"]["SessionStart"].is_array(),
        "the other hooks stay"
    );
    // In production the same status line is only a count.
    let status = monolit(&fixture.ws, &["status"]);
    assert!(
        row(&status, "backend").ends_with("1 extra local branch"),
        "{status}"
    );
    assert!(!status.contains("prototype"), "{status}");
    assert_eq!(
        monolit(&fixture.ws, &["mode", "production"]),
        "already in production mode\n"
    );
    let unknown = monolit_output(&fixture.ws, &["mode", "staging"]);
    assert_eq!(
        stderr_of(&unknown),
        "error: there is no mode \"staging\"; the modes are `prototype` and `production`\n"
    );
}

fn set_repo_line(fixture: &Fixture, repo: &str, line: &str) {
    let manifest = fixture.read("monolit.toml");
    let table = format!("[repos.{repo}]\n");
    assert!(manifest.contains(&table), "{manifest}");
    fs::write(
        fixture.ws.join("monolit.toml"),
        manifest.replace(&table, &format!("{table}{line}\n")),
    )
    .unwrap();
}

fn timing_lines(fixture: &Fixture) -> Vec<Value> {
    fs::read_to_string(fixture.ws.join(".monolit/timings.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn write_timing_lines(fixture: &Fixture, lines: &[Value]) {
    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
    fs::write(fixture.ws.join(".monolit/timings.jsonl"), text).unwrap();
}

#[test]
fn check_runs_each_changed_repos_own_command_and_times_it() {
    let fixture = Fixture::synced();
    set_repo_line(&fixture, "backend", "check = 'test ! -f broken.marker'");
    set_repo_line(
        &fixture,
        "frontend",
        r#"check = 'printf "%s\n" {files} > ../seen'"#,
    );
    assert_eq!(
        monolit(&fixture.ws, &["check"]),
        "no repo has local commits or edits; nothing to check\n"
    );

    let (backend, frontend) = (fixture.clone_dir("backend"), fixture.clone_dir("frontend"));
    append(&backend.join("README.md"), "edit\n");
    append(&frontend.join("README.md"), "edit\n");
    fs::write(frontend.join("my notes.txt"), "a name with a space\n").unwrap();
    append(&fixture.clone_dir("py-client").join("README.md"), "edit\n");
    assert_eq!(
        monolit(&fixture.ws, &["check", "--dry-run"]),
        r#"repo       why                  runs                             expected
backend    uncommitted changes  test ! -f broken.marker          -
frontend   uncommitted changes  printf "%s\n" {files} > ../seen  -
py-client  uncommitted changes  no check configured              -
py-client: no check configured; `monolit check --explain py-client` shows what the repo declares for itself
"#
    );
    assert!(timing_lines(&fixture).is_empty());

    // A repo with no check is said to have none; it is not guessed at and does not fail the run.
    let output = monolit(&fixture.ws, &["check"]);
    assert!(
        output.ends_with(
            "\nrepo       result\nbackend    passed\nfrontend   passed\npy-client  no check configured\n"
        ),
        "{output}"
    );
    // The changed files reach the command one argument each, whatever is in their names.
    assert_eq!(fixture.read("seen"), "README.md\nmy notes.txt\n");
    assert_eq!(timing_lines(&fixture).len(), 2);

    // Unchanged repos that passed are not checked again, and a skipped run is not a timed run.
    let output = monolit(&fixture.ws, &["check"]);
    assert_eq!(
        output
            .matches("nothing: passed already in this state")
            .count(),
        2,
        "{output}"
    );
    assert_eq!(timing_lines(&fixture).len(), 2);

    // A failing check fails the command.
    fs::write(backend.join("broken.marker"), "").unwrap();
    let output = monolit_output(&fixture.ws, &["check", "backend"]);
    assert!(!output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.ends_with("\nrepo     result\nbackend  FAILED (exit 1)\n"),
        "{stdout}"
    );

    // Two runs of backend's check so far. Give them known lengths and times.
    let (start, hour) = (1_800_000_000u64, 3_600);
    let mut lines = timing_lines(&fixture);
    let mut lengths = [30.0, 50.0].into_iter();
    for line in lines.iter_mut().filter(|line| line["repo"] == "backend") {
        assert_eq!(line["kind"], "check");
        line["seconds"] = json!(lengths.next().unwrap());
        line["start"] = json!(start);
    }
    assert_eq!(lengths.next(), None, "{lines:?}");
    write_timing_lines(&fixture, &lines);
    assert_eq!(lines[2]["passed"], false);

    let table = monolit_at(&fixture.ws, start + 2 * hour, &["timings"]);
    assert!(
        table.starts_with(
            "\
repo        kind   runs  average  median  slowest  last  last run
backend     check  2     40s      40s     50s      50s   2 hours ago
backend     test   0     -        -       -        -     never
frontend    check  1     "
        ),
        "{table}"
    );
    let rows: Value = serde_json::from_str(&monolit(&fixture.ws, &["timings", "--json"])).unwrap();
    assert_eq!(rows[0]["repo"], "backend");
    assert_eq!(rows[0]["kind"], "check");
    assert_eq!(rows[0]["runs"], 2);
    assert_eq!(rows[0]["average"], 40.0);
    assert_eq!(rows[0]["last_run"], start);

    // A dry run says how long each check is expected to take.
    let plan = monolit(&fixture.ws, &["check", "--dry-run", "backend"]);
    assert!(
        row(&plan, "backend").ends_with("test ! -f broken.marker  40s"),
        "{plan}"
    );

    // A changed command starts a history of its own.
    let manifest = fixture.read("monolit.toml");
    fs::write(
        fixture.ws.join("monolit.toml"),
        manifest.replace("test ! -f broken.marker", "test ! -e broken.marker"),
    )
    .unwrap();
    let table = monolit(&fixture.ws, &["timings"]);
    assert!(
        table.contains("\nbackend     check  0     -        -       -        -     never\n"),
        "{table}"
    );
}

/// A worktree of `repo` on a new branch `topic`, outside the clone so the clone stays clean.
fn add_worktree(fixture: &Fixture, repo: &str) -> PathBuf {
    let dir = fixture.ws.join(format!("{repo}-topic"));
    git(
        &fixture.clone_dir(repo),
        &[
            "worktree",
            "add",
            "--quiet",
            "-b",
            "topic",
            dir.to_str().unwrap(),
        ],
    );
    dir
}

#[test]
fn check_covers_a_worktree_that_differs_from_its_upstream() {
    let fixture = Fixture::synced();
    set_repo_line(
        &fixture,
        "backend",
        r#"check = "test ! -f broken.marker && ls {files} > \"$MONOLIT_WORKSPACE/seen\"""#,
    );
    let topic = add_worktree(&fixture, "backend");
    // A worktree level with its upstream is the remote's to check.
    assert_eq!(
        monolit(&fixture.ws, &["check"]),
        "no repo has local commits or edits; nothing to check\n"
    );

    append(&topic.join("README.md"), "edit\n");
    let plan = monolit(&fixture.ws, &["check", "--dry-run"]);
    assert!(
        row(&plan, "backend@topic").contains("uncommitted changes"),
        "{plan}"
    );
    // The command runs in the worktree, on the worktree's changed files; the clean clone is left out.
    let output = monolit(&fixture.ws, &["check"]);
    assert!(
        output.ends_with("\nrepo           result\nbackend@topic  passed\n"),
        "{output}"
    );
    assert_eq!(fixture.read("seen"), "README.md\n");
    assert_eq!(timing_lines(&fixture)[0]["repo"], "backend");

    // Naming the repo checks its clone as well.
    let output = monolit(&fixture.ws, &["check", "backend"]);
    assert!(row(&output, "backend ").contains("named"), "{output}");
    assert!(
        output.ends_with("backend@topic  passed already in this state\n"),
        "{output}"
    );

    // The after-turn check blocks once for a new failure in a worktree, and logs it under its name.
    monolit(&fixture.ws, &["hook", "install", "--check"]);
    let command = stop_hook(&fixture, " hook verify 1>&2");
    assert_eq!(run_hook(&fixture.ws, &command).status.code(), Some(0));
    commit(&topic, "broken.marker", "");
    let blocked = run_hook(&fixture.ws, &command);
    assert_eq!(blocked.status.code(), Some(2));
    let reason = stderr_of(&blocked);
    assert!(
        reason.contains("backend@topic  FAILED (exit 1)"),
        "{reason}"
    );
    assert!(
        fixture
            .ws
            .join(".monolit/check-logs/backend@topic.log")
            .is_file()
    );
    assert_eq!(run_hook(&fixture.ws, &command).status.code(), Some(0));
}

#[test]
fn test_covers_a_worktree_without_running_what_depends_on_its_repo() {
    let fixture = Fixture::synced();
    set_test_commands(
        &fixture,
        &[
            ("shared-lib", "test ! -f broken.marker"),
            ("backend", "false"),
        ],
    );
    let topic = add_worktree(&fixture, "shared-lib");
    assert_eq!(
        monolit(&fixture.ws, &["test"]),
        "no repo has local commits or edits; nothing to test\n"
    );

    commit(&topic, "NOTES.md", "work in the worktree\n");
    let output = monolit(&fixture.ws, &["test"]);
    assert!(
        row(&output, "shared-lib@topic").contains("1 local commit(s)"),
        "{output}"
    );
    assert!(
        output.ends_with("\nrepo              result\nshared-lib@topic  passed\n"),
        "{output}"
    );

    fs::write(topic.join("broken.marker"), "").unwrap();
    let output = monolit_output(&fixture.ws, &["test"]);
    assert!(!output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.ends_with("shared-lib@topic  FAILED (exit 1)\n"),
        "{stdout}"
    );
}

#[test]
fn check_explain_sets_the_check_beside_what_the_repo_declares() {
    let fixture = Fixture::synced();
    let backend = fixture.clone_dir("backend");
    let now = 1_800_000_000;
    let workflow = backend.join(".github/workflows/ci.yml");
    fs::create_dir_all(workflow.parent().unwrap()).unwrap();
    fs::write(
        &workflow,
        "jobs:\n  lint:\n    steps:\n      - run: cargo fmt --check\n      - name: Clippy\n        run: |\n          cargo clippy -- -D warnings\n",
    )
    .unwrap();
    fs::write(
        backend.join("Taskfile.yml"),
        "version: '3'\ntasks:\n  lint:\n    cmds: [cargo clippy]\n  test:\n    cmds: [cargo test]\n",
    )
    .unwrap();
    let declares = "  the repo declares:
    .github/workflows/ci.yml  run: cargo fmt --check
    .github/workflows/ci.yml  run: cargo clippy -- -D warnings
    Taskfile.yml              task lint
    Taskfile.yml              task test
";

    assert_eq!(
        monolit_at(&fixture.ws, now, &["check", "--explain", "backend", "py-client"]),
        format!(
            "\
backend
  check: none configured; suggested: `task lint` (the `lint` task in Taskfile.yml); `monolit check --accept backend` writes it to monolit.toml
{declares}
py-client
  check: none configured, and nothing in the repo suggests one; set `check` for it in monolit.toml
  the repo declares nothing monolit reads: no CI workflow, pre-commit hooks, Taskfile or package scripts
"
        )
    );
    let unconfigured = monolit_output(&fixture.ws, &["check", "--confirm", "backend"]);
    assert_eq!(
        stderr_of(&unconfigured),
        "error: backend has no check to confirm; `monolit check --explain backend` shows what to base one on\n"
    );

    // A suggestion is only ever taken up on request, and the manifest says where it went.
    assert_eq!(
        monolit_at(&fixture.ws, now, &["check", "--accept", "backend"]),
        "backend: check = `task lint` (the `lint` task in Taskfile.yml) written to monolit.toml; `monolit check backend` runs it, `monolit check --explain backend` compares it with the repo's CI\n"
    );
    assert!(
        fixture
            .read("monolit.toml")
            .contains("[repos.backend]\ncheck = \"task lint\"\nurl = "),
        "{}",
        fixture.read("monolit.toml")
    );
    assert_eq!(
        monolit_at(&fixture.ws, now, &["check", "--explain", "backend"]),
        format!(
            "\
backend
  check: `task lint`, accepted from a suggestion on 2027-01-15
  confirmed: no; once the check covers what the repo declares, `monolit check --confirm backend`
{declares}"
        )
    );

    assert_eq!(
        monolit_at(&fixture.ws, now, &["check", "--confirm", "backend"]),
        "backend: `task lint` confirmed against what the repo declares today; `monolit status` will say when its CI workflows, pre-commit hooks, Taskfile or package scripts change\n"
    );
    let explained = monolit_at(&fixture.ws, now, &["check", "--explain", "backend"]);
    assert!(
        explained.contains("\n  confirmed: on 2027-01-15\n"),
        "{explained}"
    );
    assert!(!monolit(&fixture.ws, &["status"]).contains("confirmed"));

    // The ground moves: CI gains a step the confirmed check knows nothing of.
    append(&workflow, "      - run: cargo deny check\n");
    let status = monolit(&fixture.ws, &["status"]);
    assert!(
        status.ends_with("check for backend was confirmed against an older CI setup; run `monolit check --explain backend`\n"),
        "{status}"
    );
    let explained = monolit_at(&fixture.ws, now, &["check", "--explain", "backend"]);
    assert!(
        explained.contains("\n  confirmed: on 2027-01-15, but what the repo declares has changed since; compare again, then `monolit check --confirm backend`\n"),
        "{explained}"
    );
    assert!(
        explained.contains("  run: cargo deny check\n"),
        "{explained}"
    );
    monolit(&fixture.ws, &["check", "--confirm", "backend"]);
    assert!(!monolit(&fixture.ws, &["status"]).contains("confirmed"));
}

/// Run a hook command the way Claude Code does: through a shell, from anywhere.
fn run_hook(ws: &Path, command: &str) -> Output {
    let elsewhere = tempfile::tempdir().unwrap();
    run(&mut hook_shell(ws, command, elsewhere.path()))
}

/// A shell as Claude Code gives a hook: the workspace in `CLAUDE_PROJECT_DIR`,
/// monolit on `PATH`, and the current directory `cwd`.
fn hook_shell(ws: &Path, command: &str, cwd: &Path) -> Command {
    let bin = Path::new(env!("CARGO_BIN_EXE_monolit")).parent().unwrap();
    let inherited = std::env::var_os("PATH").unwrap_or_default();
    let path = std::env::join_paths(
        std::iter::once(bin.to_path_buf()).chain(std::env::split_paths(&inherited)),
    )
    .unwrap();
    let mut shell = Command::new("sh");
    shell
        .args(["-c", command])
        .current_dir(cwd)
        .env("CLAUDE_PROJECT_DIR", ws)
        .env("PATH", path);
    shell
}

fn stop_hook(fixture: &Fixture, ending: &str) -> String {
    hook_settings(fixture)["hooks"]["Stop"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|group| group["hooks"][0]["command"].as_str())
        .find(|command| command.ends_with(ending))
        .unwrap_or_else(|| panic!("no Stop hook ending {ending:?}"))
        .to_string()
}

#[test]
fn the_after_turn_check_blocks_once_for_each_new_failure() {
    let fixture = Fixture::synced();
    set_repo_line(&fixture, "backend", "check = 'test ! -f broken.marker'");
    monolit(&fixture.ws, &["hook", "install", "--check"]);
    let command = stop_hook(&fixture, " hook verify 1>&2");
    assert_eq!(run_hook(&fixture.ws, &command).status.code(), Some(0));

    let backend = fixture.clone_dir("backend");
    fs::write(backend.join("broken.marker"), "").unwrap();
    let blocked = run_hook(&fixture.ws, &command);
    assert_eq!(blocked.status.code(), Some(2));
    let reason = stderr_of(&blocked);
    assert!(
        reason.contains("== backend: test ! -f broken.marker failed; "),
        "{reason}"
    );
    assert!(reason.contains("backend  FAILED (exit 1)"), "{reason}");
    assert!(
        reason.ends_with("monolit ran the checks of the repos this change touches and some failed. Fix them, or tell the user why they cannot be fixed now.\n"),
        "{reason}"
    );
    // The same failure does not hold a second turn; a fix lets the next one end.
    assert_eq!(run_hook(&fixture.ws, &command).status.code(), Some(0));
    fs::remove_file(backend.join("broken.marker")).unwrap();
    fs::write(backend.join("fixed.txt"), "").unwrap();
    assert_eq!(run_hook(&fixture.ws, &command).status.code(), Some(0));
    assert_eq!(timing_lines(&fixture).len(), 2);
}

#[test]
fn a_held_repo_is_not_checked_until_it_is_released_while_others_still_are() {
    let fixture = Fixture::synced();
    set_repo_line(&fixture, "backend", "check = 'test ! -f broken.marker'");
    set_repo_line(&fixture, "frontend", "check = 'test ! -f broken.marker'");
    monolit(&fixture.ws, &["hook", "install", "--check"]);
    let command = stop_hook(&fixture, " hook verify 1>&2");
    fs::write(fixture.clone_dir("backend").join("broken.marker"), "").unwrap();

    let held = monolit(&fixture.ws, &["hold", "backend"]);
    assert_eq!(
        held,
        "holding backend: its check waits for `monolit release backend`\n"
    );
    assert_eq!(run_hook(&fixture.ws, &command).status.code(), Some(0));
    let unnamed = monolit(&fixture.ws, &["check"]);
    assert_eq!(
        unnamed,
        "backend: held, so not checked; `monolit release backend` when its work is done\n"
    );
    assert!(
        monolit(&fixture.ws, &["status"]).contains("checks of backend held since "),
        "status does not show the hold"
    );

    // Another repo is still checked while backend is held.
    fs::write(fixture.clone_dir("frontend").join("broken.marker"), "").unwrap();
    let blocked = run_hook(&fixture.ws, &command);
    assert_eq!(blocked.status.code(), Some(2));
    let reason = stderr_of(&blocked);
    assert!(reason.contains("frontend  FAILED (exit 1)"), "{reason}");
    assert!(!reason.contains("backend"), "{reason}");

    // Naming a held repo checks it anyway; releasing it puts it back under the hook.
    assert!(
        !monolit_output(&fixture.ws, &["check", "backend"])
            .status
            .success()
    );
    fs::write(fixture.clone_dir("backend").join("more.txt"), "").unwrap();
    assert_eq!(run_hook(&fixture.ws, &command).status.code(), Some(0));
    monolit(&fixture.ws, &["release", "backend"]);
    let blocked = run_hook(&fixture.ws, &command);
    assert_eq!(blocked.status.code(), Some(2));
    assert!(
        stderr_of(&blocked).contains("backend   FAILED (exit 1)"),
        "{}",
        stderr_of(&blocked)
    );
    assert_eq!(
        monolit(&fixture.ws, &["release", "backend"]),
        "backend was not held\n"
    );
}

#[test]
fn a_slow_check_runs_in_the_background_and_reports_at_the_end_of_a_later_turn() {
    let fixture = Fixture::synced();
    // A check that waits to be let go, and counts how often it ran.
    set_repo_line(
        &fixture,
        "backend",
        "check = 'while [ ! -f ../go ]; do sleep 0.05; done; echo ran >> ../runs; test ! -f broken.marker'",
    );
    append(
        &fixture.ws.join("monolit.toml"),
        "\n[checks]\nslow_after_seconds = 1\n",
    );
    monolit(&fixture.ws, &["hook", "install", "--check"]);
    let command = stop_hook(&fixture, " hook verify 1>&2");
    let backend = fixture.clone_dir("backend");
    let go = fixture.ws.join("go");
    let runs = || {
        fs::read_to_string(fixture.ws.join("runs"))
            .unwrap_or_default()
            .lines()
            .count()
    };

    // With no history the check counts as fast, and holds the turn until it is done.
    fs::write(&go, "").unwrap();
    fs::write(backend.join("one.txt"), "").unwrap();
    assert_eq!(run_hook(&fixture.ws, &command).status.code(), Some(0));
    assert_eq!(runs(), 1);
    // Three timed runs that took minutes make it slow.
    let mut line = timing_lines(&fixture).remove(0);
    line["seconds"] = json!(300.0);
    write_timing_lines(&fixture, &[line.clone(), line.clone(), line]);
    fs::remove_file(&go).unwrap();

    // A change that breaks it: the hook returns at once and the check carries on alone.
    fs::write(backend.join("broken.marker"), "").unwrap();
    assert_eq!(run_hook(&fixture.ws, &command).status.code(), Some(0));
    let state = fixture.ws.join(".monolit/checks/backend.json");
    let waiting = std::time::Instant::now();
    while !state.exists() {
        assert!(
            waiting.elapsed().as_secs() < 30,
            "the background check never started"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(runs(), 1, "it is still waiting to be let go");
    let status = monolit(&fixture.ws, &["status"]);
    assert!(
        status.contains("\ncheck of backend running since "),
        "{status}"
    );

    // Two more changes, each at the end of a turn, while it runs.
    for file in ["two.txt", "three.txt"] {
        fs::write(backend.join(file), "").unwrap();
        assert_eq!(run_hook(&fixture.ws, &command).status.code(), Some(0));
    }
    fs::write(&go, "").unwrap();
    let lock = fs::File::open(fixture.ws.join(".monolit/checks/backend.lock")).unwrap();
    while lock.try_lock().is_err() {
        assert!(
            waiting.elapsed().as_secs() < 30,
            "the background check never finished"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    drop(lock);
    assert_eq!(runs(), 3, "one follow-up run covers both changes");

    // Its result ends the next turn once, and only once.
    let blocked = run_hook(&fixture.ws, &command);
    assert_eq!(blocked.status.code(), Some(2));
    let reason = stderr_of(&blocked);
    assert!(
        reason.contains("== backend: while [ ! -f ../go ]"),
        "{reason}"
    );
    assert!(
        reason.ends_with("Fix them, or tell the user why they cannot be fixed now.\n"),
        "{reason}"
    );
    assert_eq!(run_hook(&fixture.ws, &command).status.code(), Some(0));
    assert_eq!(runs(), 3);
}

fn append(path: &Path, text: &str) {
    let existing = fs::read_to_string(path).unwrap();
    fs::write(path, existing + text).unwrap();
}

#[test]
fn deps_shows_the_git_pin_and_how_far_it_has_fallen_behind() {
    let fixture = Fixture::synced();
    let pinned = git(
        &fixture.clone_dir("shared-lib"),
        &["rev-parse", "--short=7", "HEAD"],
    );

    let output = monolit(&fixture.ws, &["deps"]);
    let backend = row(&output, "backend");
    assert!(backend.contains("shared-lib"), "{output}");
    assert!(
        backend.ends_with(&format!("Cargo git pin {pinned}, level with origin/main")),
        "{output}"
    );

    fixture.push_upstream("shared-lib", "README.md", "# shared-lib\n\nMoved on.\n");
    monolit(&fixture.ws, &["sync"]);
    let output = monolit(&fixture.ws, &["deps"]);
    assert!(
        row(&output, "backend").ends_with(&format!(
            "Cargo git pin {pinned}, 1 commit(s) behind origin/main"
        )),
        "{output}"
    );
}

#[test]
fn a_dependency_only_development_needs_is_marked_wherever_it_is_named() {
    let fixture = Fixture::synced();
    // A repo of end-to-end tests: it drives the frontend, and ships nothing that needs it.
    fixture.add_repo(
        "e2e",
        &[(
            "package.json",
            r#"{"name": "e2e", "devDependencies": {"frontend": "^0.1.0"}}"#,
        )],
    );
    monolit(&fixture.ws, &["sync"]);

    let output = monolit(&fixture.ws, &["deps"]);
    assert!(
        row(&output, "e2e").ends_with("npm version ^0.1.0, dev only"),
        "{output}"
    );
    assert!(!row(&output, "backend").contains("dev only"), "{output}");

    let index = fixture.read("CLAUDE.md");
    assert!(
        index.contains("- `e2e/` uses `frontend/` (dev only)\n"),
        "{index}"
    );
    let e2e = fixture.read(".claude/rules/monolit-e2e.md");
    assert!(
        e2e.contains(
            "- Depends on `frontend/` for `frontend`, by released version. A development dependency: tests and tooling use it, the shipped code does not.\n"
        ),
        "{e2e}"
    );
    let frontend = fixture.read(".claude/rules/monolit-frontend.md");
    assert!(
        frontend.contains("- Used by `e2e/` (`frontend`, dev only). Changing"),
        "{frontend}"
    );

    // Its tests are what the dependency is for, so a change in the frontend still reaches them.
    let plan = monolit(&fixture.ws, &["test", "--dry-run", "frontend"]);
    assert!(row(&plan, "e2e").contains("depends on frontend"), "{plan}");
}

#[test]
fn the_map_says_how_the_repos_connect() {
    let fixture = Fixture::synced();
    fixture.declare_artifact("command = \"cat README.md\"");
    monolit(&fixture.ws, &["map"]);
    let pinned = git(
        &fixture.clone_dir("shared-lib"),
        &["rev-parse", "--short=7", "HEAD"],
    );

    let index = fixture.read("CLAUDE.md");
    assert!(
        index.contains(&format!(
            "- `backend/` uses `shared-lib/` (git pin `{pinned}`)\n"
        )),
        "{index}"
    );
    assert!(
        index.contains(
            "- `backend/` generates the `openapi` artifact (`cat README.md`); copies are kept in `frontend/openapi.json`, `py-client/openapi.json`\n"
        ),
        "{index}"
    );

    let backend = fixture.read(".claude/rules/monolit-backend.md");
    let depends = format!(
        "## Connections to other repos\n\n- Depends on `shared-lib/` for `shared-lib` (git pin `{pinned}` in `backend/Cargo.toml`). A change there reaches this repo only when the pin is moved.\n"
    );
    assert!(backend.contains(&depends), "{backend}");
    assert!(
        backend.contains("- Generates the `openapi` artifact (`cat README.md`)"),
        "{backend}"
    );

    let library = fixture.read(".claude/rules/monolit-shared-lib.md");
    assert!(
        library.contains("- Used by `backend/` (`shared-lib`)."),
        "{library}"
    );

    let frontend = fixture.read(".claude/rules/monolit-frontend.md");
    assert!(
        frontend.contains(
            "- `frontend/openapi.json` is a copy of the `openapi` artifact generated by `backend/`. Do not edit it by hand"
        ),
        "{frontend}"
    );
    let py_client = fixture.read(".claude/rules/monolit-py-client.md");
    assert!(
        py_client.contains("`py-client/openapi.json` is a copy"),
        "{py_client}"
    );
}

#[test]
fn link_makes_a_rust_consumer_build_against_the_sibling_clone() {
    let fixture = Fixture::synced();
    let (library, backend) = (
        fixture.clone_dir("shared-lib"),
        fixture.clone_dir("backend"),
    );
    // One uncommitted change across two repos: the library gains a function and the backend calls it.
    append(
        &library.join("src/model.rs"),
        "\npub fn shout(name: &str) -> String {\n    name.to_uppercase()\n}\n",
    );
    append(
        &backend.join("src/routes.rs"),
        "\npub fn loud_health() -> String {\n    shared_lib::model::shout(health())\n}\n",
    );
    assert!(
        !fixture.cargo_build(&backend),
        "unlinked, the backend sees only the pinned library"
    );

    let output = monolit(&fixture.ws, &["link"]);
    assert!(row(&output, "backend").ends_with("shared-lib/"), "{output}");
    assert!(
        fixture.cargo_build(&backend),
        "linked, it builds against the clone next door"
    );
    assert_eq!(
        git(&backend, &["status", "--porcelain"]),
        "M src/routes.rs",
        "linking changes nothing tracked in the consumer"
    );
    assert!(monolit(&fixture.ws, &["status"]).contains("local linking is on"));
    let top_level = git(
        &fixture.ws,
        &["status", "--porcelain", "--untracked-files=all"],
    );
    assert!(
        !top_level.contains(".cargo"),
        "the patch file is local state, not a workspace file:\n{top_level}"
    );

    monolit(&fixture.ws, &["unlink"]);
    assert!(!fixture.ws.join(".cargo").exists());
    assert!(
        !fixture.cargo_build(&backend),
        "unlinked again, the pin is back in force"
    );
}

#[test]
fn link_leaves_a_cargo_config_it_did_not_write_alone() {
    let fixture = Fixture::synced();
    fs::create_dir(fixture.ws.join(".cargo")).unwrap();
    fs::write(fixture.ws.join(".cargo/config.toml"), "[build]\njobs = 2\n").unwrap();

    let output = monolit_output(&fixture.ws, &["link"]);
    assert!(
        stderr_of(&output).contains("was not written by monolit"),
        "{}",
        stderr_of(&output)
    );
    assert!(monolit(&fixture.ws, &["unlink"]).contains("local linking is not on"));
    assert_eq!(fixture.read(".cargo/config.toml"), "[build]\njobs = 2\n");
}

#[test]
fn artifact_check_and_update_keep_copies_in_step_with_the_producer() {
    let fixture = Fixture::synced();
    // A stand-in generator: the "spec" is backend's README in capitals.
    fixture.declare_artifact("command = \"tr a-z A-Z < README.md\"");
    let generated = fixture.read("backend/README.md").to_uppercase();

    let output = monolit_output(&fixture.ws, &["artifact", "check"]);
    assert!(!output.status.success(), "stale copies fail the check");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        row(&stdout, "openapi").contains("frontend/openapi.json"),
        "{stdout}"
    );
    assert_eq!(stdout.matches("out of date").count(), 2, "{stdout}");

    let output = monolit(&fixture.ws, &["artifact", "update"]);
    assert_eq!(output.matches("updated").count(), 2, "{output}");
    assert_eq!(fixture.read("frontend/openapi.json"), generated);
    assert_eq!(fixture.read("py-client/openapi.json"), generated);
    let output = monolit(&fixture.ws, &["artifact", "check"]);
    assert_eq!(output.matches("in step").count(), 2, "{output}");

    // The producer's working tree is the source, so an uncommitted change already counts.
    fs::write(fixture.clone_dir("backend").join("README.md"), "new api\n").unwrap();
    assert!(
        !monolit_output(&fixture.ws, &["artifact", "check"])
            .status
            .success()
    );
    monolit(&fixture.ws, &["artifact", "update"]);
    assert_eq!(fixture.read("frontend/openapi.json"), "NEW API\n");
    assert_eq!(
        git(&fixture.clone_dir("frontend"), &["status", "--porcelain"]),
        "M openapi.json",
        "the regenerated copy is an ordinary pending change in the consumer"
    );
}

#[test]
fn an_artifact_can_be_a_file_and_bad_declarations_are_refused() {
    let fixture = Fixture::synced();
    let original = fixture.read("monolit.toml");
    fixture.declare_artifact("path = \"README.md\"");
    fs::remove_file(fixture.ws.join("frontend/openapi.json")).unwrap();

    let output = monolit_output(&fixture.ws, &["artifact", "check"]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("missing") && stdout.contains("out of date"),
        "{stdout}"
    );
    monolit(&fixture.ws, &["artifact", "update"]);
    assert_eq!(
        fixture.read("frontend/openapi.json"),
        fixture.read("backend/README.md")
    );

    let declare = |artifact: &str| {
        fs::write(
            fixture.ws.join("monolit.toml"),
            format!("{original}\n[[artifacts]]\nname = \"spec\"\n{artifact}\n"),
        )
        .unwrap();
        stderr_of(&monolit_output(&fixture.ws, &["artifact", "check"]))
    };
    let escaping =
        declare("from = \"backend\"\npath = \"README.md\"\ncopies = [\"../outside.json\"]");
    assert!(
        escaping.contains("must be a path inside one of the repos"),
        "{escaping}"
    );
    let unknown =
        declare("from = \"nowhere\"\npath = \"README.md\"\ncopies = [\"frontend/spec.json\"]");
    assert!(
        unknown.contains("which is not a repo in this workspace"),
        "{unknown}"
    );
    let both = declare(
        "from = \"backend\"\npath = \"README.md\"\ncommand = \"true\"\ncopies = [\"frontend/spec.json\"]",
    );
    assert!(both.contains("give either `command` or `path`"), "{both}");
}

#[test]
fn an_artifact_that_cannot_be_produced_does_not_hide_the_others() {
    let fixture = Fixture::synced();
    // Declared before its source file exists, then one whose generator fails, then a good one.
    append(
        &fixture.ws.join("monolit.toml"),
        "\n[[artifacts]]\nname = \"schema\"\nfrom = \"backend\"\npath = \"schema.json\"\ncopies = [\"frontend/schema.json\", \"py-client/schema.json\"]\n\
         \n[[artifacts]]\nname = \"broken\"\nfrom = \"backend\"\ncommand = \"echo no generator >&2; exit 3\"\ncopies = [\"frontend/broken.json\"]\n",
    );
    fixture.declare_artifact("path = \"README.md\"");

    let output = monolit_output(&fixture.ws, &["artifact", "check"]);
    assert!(!output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "\
artifact  copy                    state
schema    frontend/schema.json    cannot produce: cannot read backend/schema.json: No such file or directory (os error 2)
schema    py-client/schema.json   cannot produce: cannot read backend/schema.json: No such file or directory (os error 2)
broken    frontend/broken.json    cannot produce: `echo no generator >&2; exit 3` failed in backend/: no generator
openapi   frontend/openapi.json   out of date
openapi   py-client/openapi.json  out of date
run `monolit artifact update` to regenerate the copies
2 artifact(s) could not be produced, so their copies were not compared; fix the source in monolit.toml or in the producer, then run this again
"
    );

    // Update writes what it can, and still fails.
    let output = monolit_output(&fixture.ws, &["artifact", "update"]);
    assert!(!output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        row(&stdout, "schema").contains("cannot produce: cannot read backend/schema.json"),
        "{stdout}"
    );
    assert_eq!(stdout.matches("updated").count(), 2, "{stdout}");
    assert!(
        stdout.ends_with("so their copies were left as they were; fix the source in monolit.toml or in the producer, then run this again\n"),
        "{stdout}"
    );
    assert_eq!(
        fixture.read("frontend/openapi.json"),
        fixture.read("backend/README.md")
    );
    assert!(!fixture.ws.join("frontend/schema.json").exists());

    // Once the source exists, everything is in step and both commands pass.
    fs::write(fixture.clone_dir("backend").join("schema.json"), "{}\n").unwrap();
    let manifest = fixture.read("monolit.toml");
    fs::write(
        fixture.ws.join("monolit.toml"),
        manifest.replace("echo no generator >&2; exit 3", "echo generated"),
    )
    .unwrap();
    monolit(&fixture.ws, &["artifact", "update"]);
    let output = monolit(&fixture.ws, &["artifact", "check"]);
    assert_eq!(output.matches("in step").count(), 5, "{output}");
}

#[test]
fn an_after_command_runs_when_its_copy_is_rewritten_or_on_force() {
    let fixture = Fixture::synced();
    // A stand-in code generator: the consumer's "client" is its copy in capitals.
    fixture.declare_artifact(
        "path = \"README.md\"\nafter = { \"frontend/openapi.json\" = \"tr a-z A-Z < openapi.json > client.txt\" }",
    );
    let generated = fixture.ws.join("frontend/client.txt");
    let spec = fixture.read("backend/README.md");

    let output = monolit(&fixture.ws, &["artifact", "update"]);
    assert_eq!(
        output,
        "\
artifact  copy                    state
openapi   frontend/openapi.json   updated; ran `tr a-z A-Z < openapi.json > client.txt`
openapi   py-client/openapi.json  updated
"
    );
    assert_eq!(fs::read_to_string(&generated).unwrap(), spec.to_uppercase());

    // A copy that is in step is not regenerated from, unless asked.
    fs::remove_file(&generated).unwrap();
    let output = monolit(&fixture.ws, &["artifact", "update"]);
    assert_eq!(output.matches("in step").count(), 3, "{output}");
    assert!(!generated.exists());
    assert_eq!(
        monolit(&fixture.ws, &["artifact", "check"]),
        "\
artifact  copy                    state
openapi   frontend/openapi.json   in step
openapi   py-client/openapi.json  in step
copies with an `after` command are in step; if generated code looks stale, run `monolit artifact update --force`
"
    );
    assert!(!generated.exists(), "check never runs the command");
    let output = monolit(&fixture.ws, &["artifact", "update", "--force"]);
    assert!(
        row(&output, "openapi").ends_with("in step; ran `tr a-z A-Z < openapi.json > client.txt`"),
        "{output}"
    );
    assert_eq!(fs::read_to_string(&generated).unwrap(), spec.to_uppercase());

    // A failing command is reported in its row and fails the command; the other copy is still written.
    let manifest = fixture.read("monolit.toml");
    fs::write(
        fixture.ws.join("monolit.toml"),
        manifest.replace(
            "tr a-z A-Z < openapi.json > client.txt",
            "echo no generator >&2; exit 4",
        ),
    )
    .unwrap();
    fs::write(fixture.clone_dir("backend").join("README.md"), "new api\n").unwrap();
    let output = monolit_output(&fixture.ws, &["artifact", "update"]);
    assert!(!output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "\
artifact  copy                    state
openapi   frontend/openapi.json   updated; `echo no generator >&2; exit 4` FAILED (exit 4)
openapi   py-client/openapi.json  updated

== frontend: `echo no generator >&2; exit 4` failed after frontend/openapi.json was written ==
no generator

fix what failed, then run `monolit artifact update --force`
"
    );
    assert_eq!(fixture.read("py-client/openapi.json"), "new api\n");

    let misplaced = fixture.read("monolit.toml").replace(
        "after = { \"frontend/openapi.json\"",
        "after = { \"frontend/other.json\"",
    );
    fs::write(fixture.ws.join("monolit.toml"), misplaced).unwrap();
    let refused = stderr_of(&monolit_output(&fixture.ws, &["artifact", "check"]));
    assert!(
        refused.contains(
            "artifact openapi: `after` names \"frontend/other.json\", which is not one of its copies"
        ),
        "{refused}"
    );
}

#[test]
fn feature_pr_lists_dependent_pull_requests_in_merge_order() {
    let fixture = Fixture::synced();
    monolit(
        &fixture.ws,
        &["feature", "start", "louder", "backend", "shared-lib"],
    );
    commit(
        &fixture.clone_dir("backend"),
        "NOTES.md",
        "calls the new library function\n",
    );
    commit(
        &fixture.clone_dir("shared-lib"),
        "NOTES.md",
        "adds a function\n",
    );
    fs::write(
        fixture.ws.join("features/louder.md"),
        "# Louder health\n\n## Summary\n\nShout the health status.\n",
    )
    .unwrap();

    fixture.monolit_gh(&["feature", "pr", "louder"]);
    // backend's pull request was opened first, but shared-lib's has to merge first.
    let prs = fixture.pull_requests();
    assert_eq!(prs[0]["repo"], "backend");
    let body = prs[0]["body"].as_str().unwrap();
    assert!(
        body.contains(
            "spans 2 repositories. Merge in this order:\n\n1. https://github.example/acme/shared-lib/pull/2\n2. https://github.example/acme/backend/pull/1 (this pull request)\n"
        ),
        "{body}"
    );
}

#[test]
fn clones_stay_out_of_git_but_visible_to_search_tools() {
    let fixture = Fixture::synced();
    // Search tools built on ripgrep skip what git ignores unless `.ignore` says otherwise;
    // without these lines a search from the top of the workspace finds nothing in any repo.
    let (gitignore, ignore) = (fixture.read(".gitignore"), fixture.read(".ignore"));
    for repo in REPOS {
        assert!(
            gitignore.lines().any(|line| line == format!("/{repo}/")),
            "{gitignore}"
        );
        assert!(
            ignore.lines().any(|line| line == format!("!/{repo}/")),
            "{ignore}"
        );
    }
    assert!(
        !ignore.contains(".monolit"),
        "the cache is not something to search:\n{ignore}"
    );

    // A workspace made before this existed, or edited by hand, is repaired by the next sync.
    fs::remove_file(fixture.ws.join(".ignore")).unwrap();
    monolit(&fixture.ws, &["sync"]);
    let sorted = |text: &str| {
        let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
        lines.sort();
        lines
    };
    assert_eq!(sorted(&fixture.read(".ignore")), sorted(&ignore));
    assert_eq!(
        fixture.read(".gitignore"),
        gitignore,
        "repairing adds nothing twice"
    );
}

#[test]
fn sync_commit_commits_only_the_generated_files() {
    let fixture = Fixture::synced();
    fs::write(fixture.ws.join("notes.txt"), "mine\n").unwrap();
    git(&fixture.ws, &["add", "notes.txt"]);
    fs::write(fixture.ws.join("scratch.txt"), "also mine\n").unwrap();

    let output = monolit(&fixture.ws, &["sync", "--commit"]);
    let last = output.lines().last().unwrap();
    assert!(
        last.starts_with("commit: ")
            && last.ends_with(" Update monolit.lock and the workspace map (8 file(s))"),
        "{output}"
    );

    let files = git(&fixture.ws, &["show", "--name-only", "--format=", "HEAD"]);
    assert_eq!(
        files.lines().collect::<Vec<_>>(),
        [
            ".claude/rules/monolit-backend.md",
            ".claude/rules/monolit-frontend.md",
            ".claude/rules/monolit-py-client.md",
            ".claude/rules/monolit-shared-lib.md",
            ".gitignore",
            ".ignore",
            "CLAUDE.md",
            "monolit.lock",
        ]
    );
    // What was staged or left untracked before stays exactly so.
    assert_eq!(
        git(&fixture.ws, &["status", "--porcelain"]),
        "A  notes.txt\n?? monolit.toml\n?? scratch.txt"
    );

    // Nothing changed, so there is nothing to commit.
    let again = monolit(&fixture.ws, &["sync", "--commit"]);
    assert_eq!(
        again.lines().last().unwrap(),
        "commit: the generated files are unchanged; nothing to commit"
    );
    assert_eq!(git(&fixture.ws, &["rev-list", "--count", "HEAD"]), "1");

    // A plain sync never commits.
    fixture.push_upstream("backend", "NOTES.md", "new\n");
    monolit(&fixture.ws, &["sync"]);
    assert_eq!(git(&fixture.ws, &["rev-list", "--count", "HEAD"]), "1");
    assert!(git(&fixture.ws, &["status", "--porcelain"]).contains(" M monolit.lock"));
    monolit(&fixture.ws, &["sync", "--commit"]);
    assert_eq!(git(&fixture.ws, &["rev-list", "--count", "HEAD"]), "2");
    assert_eq!(
        git(&fixture.ws, &["show", "--name-only", "--format=", "HEAD"]),
        ".claude/rules/monolit-backend.md\nmonolit.lock"
    );
}

#[test]
fn sync_commit_needs_a_git_repository_at_the_workspace_root() {
    let fixture = Fixture::synced();
    fs::remove_dir_all(fixture.ws.join(".git")).unwrap();
    let output = monolit_output(&fixture.ws, &["sync", "--commit"]);
    assert!(!output.status.success());
    assert!(
        stderr_of(&output).contains("is not a git repository, so there is nowhere to commit"),
        "{}",
        stderr_of(&output)
    );
    // It fails before fetching anything.
    assert!(output.stdout.is_empty());
}

fn hook_settings(fixture: &Fixture) -> Value {
    serde_json::from_str(&fixture.read(".claude/settings.json")).unwrap()
}

fn is_monolit_hook(handler: &Value) -> bool {
    handler["command"]
        .as_str()
        .is_some_and(|command| command.contains("schedule run"))
}

#[test]
fn hook_install_adds_an_async_session_start_sync_and_remove_takes_it_out() {
    let fixture = Fixture::synced();
    let output = monolit(&fixture.ws, &["hook", "install"]);
    assert!(
        output.starts_with("installed a session-start sync in "),
        "{output}"
    );

    let settings = hook_settings(&fixture);
    let groups = settings["hooks"]["SessionStart"].as_array().unwrap();
    assert_eq!(groups.len(), 1, "{settings}");
    assert_eq!(groups[0]["matcher"], "startup|resume");
    let handlers = groups[0]["hooks"].as_array().unwrap();
    assert_eq!(handlers.len(), 2);
    assert_eq!(handlers[0]["type"], "command");
    assert_eq!(handlers[0]["async"], true);
    let command = handlers[0]["command"].as_str().unwrap();
    assert!(
        command.starts_with(r#"cd "$CLAUDE_PROJECT_DIR" && mkdir -p .monolit && GIT_ASKPASS="#),
        "{command}"
    );
    assert!(command.contains("GIT_TERMINAL_PROMPT=0"), "{command}");
    assert!(
        command.ends_with(" schedule run >> .monolit/sync.log 2>&1"),
        "{command}"
    );

    // The command works from anywhere and writes to the log, not to stdout.
    let elsewhere = tempfile::tempdir().unwrap();
    let ran = run(&mut hook_shell(&fixture.ws, command, elsewhere.path()));
    assert!(ran.status.success());
    assert!(ran.stdout.is_empty() && ran.stderr.is_empty());
    assert!(fixture.read(".monolit/sync.log").contains("== sync at "));

    // Installing again replaces the entry rather than adding a second.
    monolit(&fixture.ws, &["hook", "install"]);
    assert_eq!(hook_settings(&fixture), settings);

    let removed = monolit(&fixture.ws, &["hook", "remove"]);
    assert!(
        removed.starts_with("removed monolit's hooks from "),
        "{removed}"
    );
    assert_eq!(hook_settings(&fixture), json!({}));
    assert_eq!(
        monolit(&fixture.ws, &["hook", "remove"]),
        "no monolit hooks in this workspace\n"
    );
}

#[test]
fn hook_install_and_remove_leave_everything_else_in_settings_alone() {
    let fixture = Fixture::synced();
    let original = json!({
        "permissions": { "allow": ["Bash(cargo test:*)"] },
        "hooks": {
            "PreToolUse": [{ "matcher": "Bash", "hooks": [{ "type": "command", "command": "check.sh" }] }],
            "SessionStart": [
                { "matcher": "startup", "hooks": [{ "type": "command", "command": "echo hello" }] },
                { "hooks": [] }
            ]
        },
        "somethingNew": { "nested": [1, 2, 3] }
    });
    fs::create_dir_all(fixture.ws.join(".claude")).unwrap();
    fs::write(
        fixture.ws.join(".claude/settings.json"),
        original.to_string(),
    )
    .unwrap();

    monolit(&fixture.ws, &["hook", "install"]);
    let settings = hook_settings(&fixture);
    assert_eq!(settings["permissions"], original["permissions"]);
    assert_eq!(settings["somethingNew"], original["somethingNew"]);
    assert_eq!(
        settings["hooks"]["PreToolUse"],
        original["hooks"]["PreToolUse"]
    );
    let groups = settings["hooks"]["SessionStart"].as_array().unwrap();
    assert_eq!(groups.len(), 3, "{settings}");
    assert_eq!(json!(groups[..2]), original["hooks"]["SessionStart"]);
    assert!(is_monolit_hook(&groups[2]["hooks"][0]));

    monolit(&fixture.ws, &["hook", "remove"]);
    assert_eq!(hook_settings(&fixture), original);
}

#[test]
fn hook_install_refuses_settings_it_cannot_read_without_changing_them() {
    let fixture = Fixture::synced();
    fs::create_dir_all(fixture.ws.join(".claude")).unwrap();
    fs::write(fixture.ws.join(".claude/settings.json"), "{ not json").unwrap();
    let output = monolit_output(&fixture.ws, &["hook", "install"]);
    assert!(!output.status.success());
    assert!(
        stderr_of(&output).contains("is not valid JSON; fix it first"),
        "{}",
        stderr_of(&output)
    );
    assert_eq!(fixture.read(".claude/settings.json"), "{ not json");
}

#[test]
fn a_quiet_test_run_prints_only_the_end_of_what_failed() {
    let fixture = Fixture::synced();
    set_test_commands(
        &fixture,
        &[
            ("shared-lib", "echo plenty of passing output"),
            (
                "backend",
                "seq 1 100; echo the assertion that failed; exit 1",
            ),
        ],
    );
    commit(&fixture.clone_dir("shared-lib"), "NOTES.md", "a change\n");

    let output = monolit_output(&fixture.ws, &["test", "--quiet"]);
    assert!(!output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let log = fixture.ws.join(".monolit/test-logs/backend.log");
    assert!(!stdout.contains("plenty of passing output"), "{stdout}");
    assert!(
        stdout.contains(&format!(
            "== backend: seq 1 100; echo the assertion that failed; exit 1 failed; last 40 of 101 line(s), all in {} ==\n62\n",
            log.display()
        )),
        "{stdout}"
    );
    assert!(!stdout.contains("\n61\n"), "{stdout}");
    assert!(
        stdout.ends_with(
            "the assertion that failed\n\nrepo        result\nshared-lib  passed\nbackend     FAILED (exit 1)\n"
        ),
        "{stdout}"
    );
    assert!(fs::read_to_string(log).unwrap().starts_with("1\n2\n"));
    assert_eq!(
        fixture.read(".monolit/test-logs/shared-lib.log"),
        "plenty of passing output\n"
    );
}

#[test]
fn the_after_turn_hook_blocks_once_for_each_new_failure() {
    let fixture = Fixture::synced();
    monolit(&fixture.ws, &["hook", "install", "--test"]);
    let settings = hook_settings(&fixture);
    assert_eq!(
        settings["hooks"]["SessionStart"].as_array().unwrap().len(),
        1
    );
    let stop = settings["hooks"]["Stop"].as_array().unwrap();
    assert_eq!(stop.len(), 1, "{settings}");
    let command = stop[0]["hooks"][0]["command"].as_str().unwrap();
    assert!(command.ends_with(" hook check 1>&2"), "{command}");
    let check = || {
        let elsewhere = tempfile::tempdir().unwrap();
        run(&mut hook_shell(&fixture.ws, command, elsewhere.path()))
    };

    // Nothing changed: Claude may stop.
    assert_eq!(check().status.code(), Some(0));

    // A failure blocks the stop, and the reason goes to stderr for Claude to read.
    set_test_commands(&fixture, &[("backend", "echo broken; exit 1")]);
    fs::write(fixture.clone_dir("backend").join("new.rs"), "// new\n").unwrap();
    let blocked = check();
    assert_eq!(blocked.status.code(), Some(2));
    assert!(blocked.stdout.is_empty());
    let reason = stderr_of(&blocked);
    assert!(reason.contains("\nbroken\n"), "{reason}");
    assert!(reason.contains("backend  FAILED (exit 1)"), "{reason}");
    assert!(
        reason.ends_with("Fix them, or tell the user why they cannot be fixed now.\n"),
        "{reason}"
    );

    // The same failure with nothing changed is neither rerun nor reported again.
    fs::remove_file(fixture.ws.join(".monolit/test-logs/backend.log")).unwrap();
    assert_eq!(check().status.code(), Some(0));
    assert!(!fixture.ws.join(".monolit/test-logs/backend.log").exists());

    // Another edit that still fails blocks again; a fix lets Claude stop.
    fs::write(fixture.clone_dir("backend").join("new.rs"), "// newer\n").unwrap();
    assert_eq!(check().status.code(), Some(2));
    let manifest = fixture.read("monolit.toml");
    fs::write(
        fixture.ws.join("monolit.toml"),
        manifest.replace("echo broken; exit 1", "true"),
    )
    .unwrap();
    assert_eq!(check().status.code(), Some(0));

    // Installing without --test takes the after-turn hook out again.
    monolit(&fixture.ws, &["hook", "install"]);
    assert!(hook_settings(&fixture)["hooks"].get("Stop").is_none());
    monolit(&fixture.ws, &["hook", "remove"]);
    assert_eq!(hook_settings(&fixture), json!({}));
}

#[test]
fn guard_reports_guarded_words_only_in_lines_a_repo_would_gain() {
    let fixture = Fixture::synced();
    // The word is already upstream in shared-lib: not this checkout's doing.
    fixture.push_upstream("shared-lib", "NOTES.md", "one\nsynced by monolit\nthree\n");
    monolit(&fixture.ws, &["sync"]);
    assert_eq!(
        monolit(&fixture.ws, &["guard"]),
        "no guarded word in the lines any repo would gain\n"
    );

    // An edit next to the upstream line, an uncommitted edit, a local commit and a new file.
    let library = fixture.clone_dir("shared-lib");
    fs::write(
        library.join("NOTES.md"),
        "one\nsynced by monolit\nthree\nfour\n",
    )
    .unwrap();
    append(
        &fixture.clone_dir("backend").join("README.md"),
        "\nRun `Monolit artifact update` after changing the spec.\n",
    );
    let readme_lines = fixture.read("backend/README.md").lines().count();
    commit(
        &fixture.clone_dir("py-client"),
        "src/py_client/models.py",
        "# regenerate with monolit\n",
    );
    fs::write(
        fixture.clone_dir("frontend").join("notes.txt"),
        "first\nsee the MONOLIT docs\n",
    )
    .unwrap();

    let output = monolit_output(&fixture.ws, &["guard"]);
    assert!(!output.status.success(), "a hit fails the command");
    let table = format!(
        "\
repo       file:line                  word
backend    README.md:{readme_lines:<16} monolit
frontend   notes.txt:2                monolit
py-client  src/py_client/models.py:1  monolit
"
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        format!(
            "{table}3 guarded words in lines these repos would gain; take them out before anything is committed\n"
        )
    );

    let status = monolit(&fixture.ws, &["status"]);
    assert!(
        row(&status, "backend")
            .ends_with("uncommitted changes, never snapshotted, 1 guarded word in the diff"),
        "{status}"
    );
    assert!(
        row(&status, "frontend").ends_with("  never snapshotted, 1 guarded word in the diff"),
        "{status}"
    );
    assert!(
        row(&status, "shared-lib").ends_with("  uncommitted changes, never snapshotted"),
        "{status}"
    );
    assert!(
        status.ends_with("`monolit guard` lists the guarded words, by file and line\n"),
        "{status}"
    );

    // The owner chooses the words; an empty list turns the guard off.
    append(
        &fixture.ws.join("monolit.toml"),
        "\n[guard]\nwords = [\"Half-Finished\"]\n",
    );
    append(&library.join("NOTES.md"), "a half-finished thought\n");
    let output = monolit_output(&fixture.ws, &["guard"]);
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "\
repo        file:line   word
shared-lib  NOTES.md:5  half-finished
1 guarded word in lines these repos would gain; take them out before anything is committed
"
    );
    let manifest = fixture.read("monolit.toml");
    fs::write(
        fixture.ws.join("monolit.toml"),
        manifest.replace("[\"Half-Finished\"]", "[]"),
    )
    .unwrap();
    monolit(&fixture.ws, &["guard"]);
}

#[test]
fn guard_reads_the_lines_a_worktree_would_gain() {
    let fixture = Fixture::synced();
    let topic = add_worktree(&fixture, "backend");
    assert_eq!(
        monolit(&fixture.ws, &["guard"]),
        "no guarded word in the lines any repo would gain\n"
    );

    commit(&topic, "NOTES.md", "first\nrun monolit check\n");
    let output = monolit_output(&fixture.ws, &["guard"]);
    assert!(!output.status.success(), "a hit fails the command");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "\
repo           file:line   word
backend@topic  NOTES.md:2  monolit
1 guarded word in lines these repos would gain; take them out before anything is committed
"
    );
}

#[test]
fn the_after_turn_guard_fails_the_turn_until_the_word_is_gone() {
    let fixture = Fixture::synced();
    monolit(&fixture.ws, &["hook", "install", "--guard", "--test"]);
    let settings = hook_settings(&fixture);
    let stop = settings["hooks"]["Stop"].as_array().unwrap();
    assert_eq!(stop.len(), 2, "{settings}");
    let command = stop[0]["hooks"][0]["command"].as_str().unwrap();
    assert!(command.ends_with(" hook guard 1>&2"), "{command}");
    assert!(
        stop[1]["hooks"][0]["command"]
            .as_str()
            .unwrap()
            .ends_with(" hook check 1>&2")
    );
    let guard = || {
        let elsewhere = tempfile::tempdir().unwrap();
        run(&mut hook_shell(&fixture.ws, command, elsewhere.path()))
    };
    assert_eq!(guard().status.code(), Some(0));

    let notes = fixture.clone_dir("backend").join("NOTES.md");
    fs::write(&notes, "kept in step by monolit\n").unwrap();
    let blocked = guard();
    assert_eq!(blocked.status.code(), Some(2));
    assert!(blocked.stdout.is_empty());
    assert_eq!(
        stderr_of(&blocked),
        "\
repo     file:line   word
backend  NOTES.md:1  monolit

These lines would put a guarded word into a repo that colleagues share, who do not use this workspace's tooling. Take the word out of each line; the turn cannot finish while one is there. Only the user can allow a word, under `[guard] words` in monolit.toml.
"
    );
    // It fails the turn for as long as the word is there, and lets it finish once it is gone.
    assert_eq!(guard().status.code(), Some(2));
    fs::write(&notes, "kept in step\n").unwrap();
    assert_eq!(guard().status.code(), Some(0));
    // The user allows a word by taking it off the list.
    fs::write(&notes, "kept in step by monolit\n").unwrap();
    append(&fixture.ws.join("monolit.toml"), "\n[guard]\nwords = []\n");
    assert_eq!(guard().status.code(), Some(0));

    monolit(&fixture.ws, &["hook", "remove"]);
    assert_eq!(hook_settings(&fixture), json!({}));
}

/// Run monolit as if the time were `now`, in seconds since 1970.
fn monolit_at(dir: &Path, now: u64, args: &[&str]) -> String {
    let output = run(Command::new(env!("CARGO_BIN_EXE_monolit"))
        .current_dir(dir)
        .args(args)
        .env("MONOLIT_NOW", now.to_string()));
    stdout_of(output, &format!("monolit {args:?}"))
}

/// Every file under `dir` with its bytes, leaving out `.git` and build output.
fn tree_of(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, files: &mut BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path
                .strip_prefix(root)
                .unwrap()
                .to_str()
                .unwrap()
                .to_string();
            if name == ".git" || name == "target" {
                continue;
            }
            if path.is_dir() {
                walk(root, &path, files);
            } else {
                files.insert(name, fs::read(&path).unwrap());
            }
        }
    }
    let mut files = BTreeMap::new();
    walk(dir, dir, &mut files);
    files
}

/// A snapshot is a folder; the file beside them says when the latest was last found current.
fn snapshot_ids(fixture: &Fixture, repo: &str) -> Vec<String> {
    let mut ids: Vec<String> = fs::read_dir(fixture.ws.join(".monolit/snapshots").join(repo))
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().into_string().unwrap())
        .collect();
    ids.sort();
    ids
}

#[test]
fn snapshot_and_restore_bring_uncommitted_work_back_byte_for_byte() {
    let fixture = Fixture::synced();
    assert_eq!(
        monolit(&fixture.ws, &["snapshot"]),
        "no repo has uncommitted or untracked work; nothing to snapshot\n"
    );
    assert_eq!(
        monolit(&fixture.ws, &["snapshot", "list"]),
        "no snapshots yet; `monolit snapshot` takes one of every repo with uncommitted work\n"
    );

    // An edit, a tracked file turned binary, a staged new file, a deletion, untracked
    // files with awkward names, and build output that git ignores.
    let backend = fixture.clone_dir("backend");
    let head = git(&backend, &["rev-parse", "HEAD"]);
    append(&backend.join("README.md"), "\nwork in progress\n");
    fs::write(
        backend.join("src/server.rs"),
        [0u8, 159, 146, 150, 0, 255, 13, 10],
    )
    .unwrap();
    fs::write(backend.join("staged.rs"), "// staged, never committed\n").unwrap();
    git(&backend, &["add", "staged.rs"]);
    fs::remove_file(backend.join("src/main.rs")).unwrap();
    fs::create_dir(backend.join("notes")).unwrap();
    fs::write(backend.join("notes/to do.txt"), "untracked\n").unwrap();
    fs::write(backend.join("-odd @name.bin"), [0u8, 1, 2, 255]).unwrap();
    fs::create_dir(backend.join("target")).unwrap();
    fs::write(backend.join("target/built"), "ignored\n").unwrap();
    let before = tree_of(&backend);
    let index_before = fs::read(backend.join(".git/index")).unwrap();

    let output = monolit(&fixture.ws, &["snapshot"]);
    let ids = snapshot_ids(&fixture, "backend");
    let [id] = ids.as_slice() else {
        panic!("expected one snapshot, found {ids:?}");
    };
    assert_eq!(
        output,
        format!(
            "\
repo     snapshot          saved
backend  {id}  4 changed, 2 untracked
kept in .monolit/snapshots/; `monolit snapshot restore <repo> latest` brings one back, `monolit snapshot list` shows them all
"
        )
    );
    let dir = fixture.ws.join(".monolit/snapshots/backend").join(id);
    let base = fs::read_to_string(dir.join("base")).unwrap();
    assert!(
        base.starts_with(&format!("commit {head}\nbranch main\ndigest ")),
        "{base}"
    );
    assert_eq!(
        fs::read(backend.join(".git/index")).unwrap(),
        index_before,
        "nothing in the clone is written to"
    );
    assert_eq!(git(&backend, &["stash", "list"]), "");

    // An unchanged tree writes no second snapshot.
    let output = monolit(&fixture.ws, &["snapshot"]);
    assert!(
        row(&output, "backend").ends_with(&format!("{id}  unchanged since then")),
        "{output}"
    );
    assert_eq!(snapshot_ids(&fixture, "backend"), ids);

    let listed = monolit(&fixture.ws, &["snapshot", "list", "backend"]);
    assert!(
        row(&listed, "backend").starts_with(&format!("backend  {id}  ")),
        "{listed}"
    );
    assert!(
        row(&listed, "backend").contains(&format!(" ago  {} on main  ", &head[..7])),
        "{listed}"
    );
    assert!(
        listed.starts_with("repo     snapshot          taken  "),
        "{listed}"
    );
    let shown = monolit_output(&fixture.ws, &["snapshot", "show", "backend", "latest"]);
    assert_eq!(shown.stdout, fs::read(dir.join("tracked.patch")).unwrap());
    assert!(
        String::from_utf8_lossy(&shown.stdout).contains("diff --git a/README.md b/README.md"),
        "{shown:?}"
    );

    // Restoring refuses while the tree holds work, changes nothing, and says how to do it by hand.
    let refused = monolit_output(&fixture.ws, &["snapshot", "restore", "backend", "latest"]);
    assert!(!refused.status.success());
    assert_eq!(
        String::from_utf8_lossy(&refused.stdout),
        format!(
            "\
not restored: backend has uncommitted or untracked work of its own (6 path(s)), which restoring could overwrite
monolit restores only into a clean tree at the snapshot's own commit, and never
resets, checks out or stashes to get one. To do it by hand:
  git -C '{backend}' status                # what is in the way
  git -C '{backend}' apply --whitespace=nowarn '{snapshot}/tracked.patch'
  tar -xf '{snapshot}/untracked.tar' -C '{backend}'
",
            backend = backend.display(),
            snapshot = dir.display()
        )
    );
    assert_eq!(tree_of(&backend), before);

    // Wreck the working tree, then bring it back.
    git(&backend, &["reset", "--quiet", "--hard"]);
    git(&backend, &["clean", "--quiet", "-fdx"]);
    assert_ne!(tree_of(&backend), before);
    assert_eq!(
        monolit(&fixture.ws, &["snapshot", "restore", "backend", id]),
        format!("restored backend to its snapshot {id}: 4 changed, 2 untracked\n")
    );
    assert_eq!(tree_of(&backend), before);
    assert_eq!(
        git(&backend, &["diff", "--cached", "--name-only"]),
        "",
        "nothing is staged"
    );

    // At another commit it refuses too, and names the commit the snapshot belongs to.
    git(&backend, &["reset", "--quiet", "--hard"]);
    git(&backend, &["clean", "--quiet", "-fdx"]);
    commit(&backend, "NOTES.md", "moved on\n");
    let refused = monolit_output(&fixture.ws, &["snapshot", "restore", "backend", "latest"]);
    assert!(!refused.status.success());
    let stdout = String::from_utf8_lossy(&refused.stdout);
    let now_at = git(&backend, &["rev-parse", "--short=7", "HEAD"]);
    assert!(
        stdout.starts_with(&format!(
            "not restored: backend is at {now_at}, and the snapshot was taken at {} on main\n",
            &head[..7]
        )),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!("switch --detach {}", &head[..7])),
        "{stdout}"
    );

    let missing = monolit_output(&fixture.ws, &["snapshot", "show", "frontend", "latest"]);
    assert_eq!(
        stderr_of(&missing),
        "error: frontend has no snapshot latest; `monolit snapshot list frontend` shows what it has\n"
    );
}

#[test]
fn snapshots_age_out_but_never_the_latest_and_never_reach_git() {
    let fixture = Fixture::synced();
    let notes = fixture.clone_dir("frontend").join("notes.txt");
    // 2027-01-15 08:00 UTC, then every six hours.
    let (start, hour) = (1_800_000_000, 3_600);
    for step in 0..10 {
        fs::write(&notes, format!("draft {step}\n")).unwrap();
        monolit_at(&fixture.ws, start + step * 6 * hour, &["snapshot"]);
    }
    // Everything from the last 24 hours, and before that the last of each day.
    assert_eq!(
        snapshot_ids(&fixture, "frontend"),
        [
            "20270115T200000Z",
            "20270116T140000Z",
            "20270116T200000Z",
            "20270117T020000Z",
            "20270117T080000Z",
            "20270117T140000Z",
        ]
    );

    // The timer snapshots before it syncs, and says so in one line.
    let month_later = start + 30 * 24 * hour;
    let output = monolit_at(&fixture.ws, month_later, &["schedule", "run"]);
    assert!(
        output.contains("\nsnapshot: 0 repo(s) saved, 1 unchanged since the last one\nrepo "),
        "{output}"
    );
    // Work that has not changed for a month is still held: the latest snapshot never ages out.
    assert_eq!(snapshot_ids(&fixture, "frontend"), ["20270117T140000Z"]);
    fs::write(&notes, "a new draft\n").unwrap();
    let output = monolit_at(&fixture.ws, month_later + hour, &["schedule", "run"]);
    assert!(
        output.contains("\nsnapshot: 1 repo(s) saved, 0 unchanged since the last one\n"),
        "{output}"
    );
    // Once there is a newer one, the month-old snapshot goes.
    assert_eq!(snapshot_ids(&fixture, "frontend"), ["20270214T090000Z"]);
    fs::write(&notes, "a newer draft\n").unwrap();
    monolit_at(&fixture.ws, month_later + 2 * hour, &["snapshot"]);
    assert_eq!(
        snapshot_ids(&fixture, "frontend"),
        ["20270214T090000Z", "20270214T100000Z"]
    );

    // The owner sets how long they are kept.
    append(
        &fixture.ws.join("monolit.toml"),
        "\n[snapshots]\nkeep_all_hours = 0\nkeep_days = 0\n",
    );
    monolit_at(&fixture.ws, month_later + 3 * hour, &["snapshot"]);
    assert_eq!(snapshot_ids(&fixture, "frontend"), ["20270214T100000Z"]);

    // Even with the top-level ignore rule gone, git at the top level cannot see a snapshot.
    let gitignore = fixture.read(".gitignore").replace("/.monolit/\n", "");
    fs::write(fixture.ws.join(".gitignore"), gitignore).unwrap();
    let untracked = git(
        &fixture.ws,
        &["status", "--porcelain", "--untracked-files=all"],
    );
    assert!(untracked.contains("?? .monolit/"), "{untracked}");
    assert!(!untracked.contains("snapshots"), "{untracked}");
}

#[test]
fn units_record_the_files_each_piece_of_work_touched() {
    let fixture = Fixture::synced();
    monolit(&fixture.ws, &["mode", "prototype"]);
    let (backend, frontend) = (fixture.clone_dir("backend"), fixture.clone_dir("frontend"));
    let (start, minute) = (1_800_000_000, 60);
    let at = |minutes: u64, args: &[&str]| monolit_at(&fixture.ws, start + minutes * minute, args);
    let failing = |args: &[&str]| {
        let output = run(Command::new(env!("CARGO_BIN_EXE_monolit"))
            .current_dir(&fixture.ws)
            .args(args)
            .env("MONOLIT_NOW", (start + 5 * minute).to_string()));
        assert!(!output.status.success());
        stderr_of(&output)
    };

    assert_eq!(
        failing(&["unit", "done"]),
        "error: no unit is open; `monolit unit start <name>` opens one\n"
    );
    assert_eq!(
        at(0, &["unit", "list"]),
        "no units yet; `monolit unit start <name>` opens one\n"
    );

    // Work that was there before any unit belongs to none of them.
    append(&backend.join("README.md"), "\nbefore any unit\n");
    assert_eq!(
        at(0, &["unit", "start", "api-fields"]),
        "opened unit api-fields; work as usual, then `monolit unit done` records which files it touched\n"
    );
    append(&backend.join("src/routes.rs"), "// a new field\n");
    fs::write(backend.join("notes.txt"), "untracked\n").unwrap();
    append(&frontend.join("openapi.json"), "\n");
    assert_eq!(
        failing(&["unit", "start", "another"]),
        "error: unit api-fields is open, started 5 minutes ago; `monolit unit done` closes it\n"
    );
    assert_eq!(
        at(5, &["status"]).lines().last().unwrap(),
        "unit api-fields is open, started 5 minutes ago; `monolit unit done` closes it"
    );
    assert_eq!(
        at(10, &["unit", "done"]),
        "\
closed unit api-fields: 3 files in 2 repos
repo      files  patch
backend   2      .monolit/units/api-fields/backend.patch
frontend  1      .monolit/units/api-fields/frontend.patch
`monolit unit list` shows every unit and the files more than one touched; `monolit unit log` prints them as a Markdown table
"
    );
    let patch = fixture.read(".monolit/units/api-fields/backend.patch");
    assert!(
        patch.contains("diff --git a/src/routes.rs b/src/routes.rs"),
        "{patch}"
    );
    assert!(patch.contains("\n+// a new field\n"), "{patch}");
    assert!(
        patch.contains("diff --git a/notes.txt b/notes.txt"),
        "{patch}"
    );
    assert!(
        !patch.contains("before any unit"),
        "the patch is the unit's own change, not everything uncommitted:\n{patch}"
    );

    // A second unit over a file the first one touched records only its own change to it.
    at(20, &["unit", "start", "rename"]);
    append(&backend.join("src/routes.rs"), "// renamed\n");
    append(&backend.join("README.md"), "after the first unit\n");
    at(30, &["unit", "done"]);
    let patch = fixture.read(".monolit/units/rename/backend.patch");
    assert!(patch.contains("\n+// renamed\n"), "{patch}");
    assert!(patch.contains("\n+after the first unit\n"), "{patch}");
    assert!(!patch.contains("+// a new field"), "{patch}");
    assert!(!patch.contains("+before any unit"), "{patch}");
    assert!(
        !fixture
            .ws
            .join(".monolit/units/rename/frontend.patch")
            .exists()
    );

    // A unit in which nothing changed is recorded as empty.
    at(40, &["unit", "start", "nothing"]);
    assert_eq!(
        at(50, &["unit", "done"]),
        "closed unit nothing: nothing changed in any repo\n"
    );
    assert_eq!(
        failing(&["unit", "start", "rename"]),
        "error: a unit named rename is already recorded; choose another name\n"
    );

    assert_eq!(
        at(60, &["unit", "list"]),
        "\
api-fields  2 repos, 3 files
  backend/notes.txt
  backend/src/routes.rs  *
  frontend/openapi.json
rename  1 repo, 2 files
  backend/README.md
  backend/src/routes.rs  *
nothing  nothing changed
* backend/src/routes.rs was touched by api-fields, rename
each unit's own change to a shared file is in .monolit/units/<unit>/<repo>.patch
"
    );
    assert_eq!(
        at(60, &["unit", "log"]),
        "\
| # | Unit | Closed (UTC) | Repo | Files | Also touched by |
|---|---|---|---|---|---|
| 1 | api-fields | 2027-01-15 08:10 | backend | `notes.txt`, `src/routes.rs` | `src/routes.rs`: rename |
| 1 | api-fields | 2027-01-15 08:10 | frontend | `openapi.json` |  |
| 2 | rename | 2027-01-15 08:30 | backend | `README.md`, `src/routes.rs` | `src/routes.rs`: api-fields |
| 3 | nothing | 2027-01-15 08:50 | - | none | |
"
    );

    // Status says nothing about units until work goes on outside one.
    let status = at(60, &["status"]);
    assert!(!status.contains("unit"), "{status}");
    append(&frontend.join("README.md"), "stray edit\n");
    assert_eq!(
        at(60, &["status"]).lines().last().unwrap(),
        "no unit open, and 1 repo has changed since nothing closed; `monolit unit start <name>` opens one"
    );

    // None of it is inside a repo, or visible to git at the top level.
    assert_eq!(git(&backend, &["stash", "list"]), "");
    let untracked = git(
        &fixture.ws,
        &["status", "--porcelain", "--untracked-files=all"],
    );
    assert!(!untracked.contains("unit"), "{untracked}");
}

#[test]
fn deps_suggest_points_out_stale_pins_and_mixed_versions() {
    let fixture = Fixture::synced();
    assert_eq!(
        monolit(&fixture.ws, &["deps", "--suggest"]),
        "nothing to suggest: the dependencies between repos are consistent\n"
    );

    let pinned = git(
        &fixture.clone_dir("shared-lib"),
        &["rev-parse", "--short=7", "HEAD"],
    );
    fixture.push_upstream("shared-lib", "README.md", "# shared-lib\n\nUpdated.\n");
    fixture.push_upstream(
        "frontend",
        "pyproject.toml",
        "[project]\nname = \"frontend-tools\"\nversion = \"0.1.0\"\ndependencies = [\"pytest>=7\"]\n",
    );
    monolit(&fixture.ws, &["sync"]);

    assert_eq!(
        monolit(&fixture.ws, &["deps", "--suggest"]),
        format!(
            "\
Git pins:
- backend pins shared-lib at {pinned}, 1 commit(s) behind shared-lib's origin/main (backend/Cargo.toml). Move the pin; `monolit test backend` then checks it.

Outside packages at different major versions:
- pytest (Python): version `>=7` in frontend; version `>=8` in py-client
"
        )
    );
}

#[test]
fn a_lock_on_another_branch_than_the_manifest_names_is_reported_until_synced() {
    let fixture = Fixture::synced();
    let backend = fixture.clone_dir("backend");
    git(&backend, &["push", "--quiet", "origin", "main:dev"]);
    git(&backend, &["fetch", "--quiet", "origin"]);
    git(&backend, &["checkout", "--quiet", "--track", "origin/dev"]);
    let manifest = fixture.read("monolit.toml");
    let section = format!("[repos.backend]\nurl = \"{}\"\n", fixture.url("backend"));
    assert!(manifest.contains(&section), "{manifest}");
    fs::write(
        fixture.ws.join("monolit.toml"),
        manifest.replace(&section, &format!("{section}branch = \"dev\"\n")),
    )
    .unwrap();

    // The default branch the clone came with holds no work, so it is not an extra.
    let status = monolit(&fixture.ws, &["status"]);
    assert!(
        row(&status, "backend").ends_with("monolit.lock records main"),
        "{status}"
    );
    assert!(
        status.contains("\nmonolit.lock and the map describe another branch than monolit.toml names: `monolit sync backend --commit` records the right one\n"),
        "{status}"
    );
    assert!(
        monolit(&fixture.ws, &["next"]).contains(
            "backend: monolit.lock and the map describe another branch than monolit.toml names: `monolit sync backend --commit`\n"
        )
    );

    monolit(&fixture.ws, &["sync", "backend"]);
    let status = monolit(&fixture.ws, &["status"]);
    assert!(
        row(&status, "backend").ends_with("clean, level with origin/dev"),
        "{status}"
    );

    // Once it holds a commit of its own, it is work on a second branch again.
    git(&backend, &["checkout", "--quiet", "main"]);
    commit(&backend, "README.md", "# backend\n\nOn main.\n");
    git(&backend, &["checkout", "--quiet", "dev"]);
    let status = monolit(&fixture.ws, &["status"]);
    assert!(
        row(&status, "backend").ends_with("1 extra local branch"),
        "{status}"
    );
}

/// A workspace whose backend works on `dev`, pushed from `main`, with main merged into it.
fn working_on_dev() -> (Fixture, PathBuf) {
    let fixture = Fixture::synced();
    let backend = fixture.clone_dir("backend");
    git(&backend, &["push", "--quiet", "origin", "main:dev"]);
    git(&backend, &["fetch", "--quiet", "origin"]);
    git(&backend, &["checkout", "--quiet", "--track", "origin/dev"]);
    let manifest = fixture.read("monolit.toml");
    let section = format!("[repos.backend]\nurl = \"{}\"\n", fixture.url("backend"));
    let manifest = manifest.replace(&section, &format!("{section}branch = \"dev\"\n"));
    fs::write(
        fixture.ws.join("monolit.toml"),
        manifest + "\n[sync]\nmerge_default = true\n",
    )
    .unwrap();
    (fixture, backend)
}

#[test]
fn sync_merges_the_default_branch_into_the_working_branch_where_that_is_safe() {
    let (fixture, backend) = working_on_dev();
    commit(&backend, "WORK.md", "work on dev\n");
    let upstream_main = fixture.push_upstream("backend", "NEWS.md", "news\n");

    let output = monolit(&fixture.ws, &["sync", "backend"]);
    assert!(
        row(&output, "backend").ends_with(
            "up to date, 1 ahead of origin/dev; merged 1 commit(s) from origin/main, not pushed"
        ),
        "{output}"
    );
    assert_eq!(git(&backend, &["rev-parse", "main"]), upstream_main);
    assert_eq!(
        git(&backend, &["log", "-1", "--format=%s"]),
        "Merge origin/main into dev"
    );
    assert_eq!(
        git(&backend, &["rev-parse", "origin/dev"]),
        fixture.upstream_branch("backend", "dev"),
        "nothing is pushed"
    );

    // Uncommitted changes keep the merge off.
    fixture.push_upstream("backend", "NEWS.md", "more news\n");
    append(&backend.join("README.md"), "local edit\n");
    let output = monolit(&fixture.ws, &["sync", "backend"]);
    assert!(
        row(&output, "backend")
            .ends_with("1 new on origin/main, not merged because of uncommitted changes"),
        "{output}"
    );
    git(&backend, &["checkout", "--quiet", "--", "README.md"]);

    // A merge that would conflict is not begun, leaving the branch as it was.
    commit(&backend, "NEWS.md", "ours\n");
    let before = git(&backend, &["rev-parse", "HEAD"]);
    let output = monolit_at(&fixture.ws, 1_800_000_000, &["sync", "backend"]);
    assert!(
        row(&output, "backend").contains("1 new on origin/main, not merged: conflict in NEWS.md; "),
        "{output}"
    );
    assert_eq!(git(&backend, &["rev-parse", "HEAD"]), before);
    assert_eq!(git(&backend, &["status", "--porcelain"]), "");
    // The log names the files, and `next` says which they are without it, since when, and what
    // settles it.
    assert!(
        fixture
            .read(".monolit/logs/merge-check/backend.log")
            .contains("NEWS.md")
    );
    let next = monolit(&fixture.ws, &["next"]);
    assert!(
        next.contains(
            "backend: 1 behind origin/main, its merge refused since 2027-01-15 08:00 \
             (conflict in NEWS.md): `git merge origin/main` in backend/ and settle it by hand, \
             once\n"
        ),
        "{next}"
    );
}

#[test]
fn a_merge_that_would_conflict_never_touches_the_clone() {
    let (fixture, backend) = working_on_dev();
    commit(&backend, "NEWS.md", "ours\n");
    fixture.push_upstream("backend", "NEWS.md", "theirs\n");
    let index = fs::read(backend.join(".git/index")).unwrap();

    let output = monolit(&fixture.ws, &["sync", "backend"]);
    assert!(
        row(&output, "backend").contains("not merged: conflict in NEWS.md; "),
        "{output}"
    );
    // Git writes ORIG_HEAD as a merge begins, and a merge rewrites the index.
    assert!(!backend.join(".git/ORIG_HEAD").exists());
    assert_eq!(fs::read(backend.join(".git/index")).unwrap(), index);
    assert_eq!(
        fs::read_to_string(backend.join("NEWS.md")).unwrap(),
        "ours\n"
    );
    let log = fixture.read(".monolit/logs/merge-check/backend.log");
    assert!(
        log.starts_with("$ git merge-tree --write-tree --name-only HEAD origin/main\n"),
        "{log}"
    );
    assert!(log.contains("CONFLICT"), "{log}");

    // Settled by hand, the refusal goes.
    git(&backend, &["merge", "--quiet", "-X", "ours", "origin/main"]);
    monolit(&fixture.ws, &["sync", "backend"]);
    assert!(
        !fixture
            .ws
            .join(".monolit/logs/merge-check/backend.refused")
            .exists()
    );
}

#[test]
fn an_automatic_sync_does_not_try_again_a_merge_it_refused_until_something_moves() {
    let (fixture, backend) = working_on_dev();
    // The check counts its runs, then fails.
    set_repo_line(&fixture, "backend", "check = \"echo ran >> ../ran; false\"");
    let ran = || fixture.read("ran").lines().count();
    let start = 1_800_000_000;
    let timer = |hours: u64| monolit_at(&fixture.ws, start + hours * 3_600, &["schedule", "run"]);
    let before = git(&backend, &["rev-parse", "HEAD"]);
    fixture.push_upstream("backend", "NEWS.md", "news\n");

    let first = timer(0);
    assert!(
        row(&first, "backend")
            .contains("merged, but the check failed, so the merge was rolled back; "),
        "{first}"
    );
    assert_eq!(ran(), 1);

    let second = timer(1);
    assert!(
        row(&second, "backend").ends_with(
            "1 new on origin/main, not merged: the check failed after the merge at an earlier \
             sync, and neither branch has moved since; `monolit sync backend` tries it again"
        ),
        "{second}"
    );
    assert_eq!(ran(), 1, "the same merge is not made twice");
    assert_eq!(git(&backend, &["rev-parse", "HEAD"]), before);
    let recorded = usage_lines(&fixture);
    let did = &recorded.last().unwrap()["did"];
    assert_eq!(
        did["default branch not merged: refused before, and nothing has moved"], 1,
        "{did}"
    );
    // Still refused, and since the first time.
    let next = monolit(&fixture.ws, &["next"]);
    assert!(
        next.contains(
            "its merge refused since 2027-01-15 08:00 (the check failed after the merge): "
        ),
        "{next}"
    );

    let report = monolit_at(&fixture.ws, start + 3 * 86_400, &["usage", "--report"]);
    assert!(
        report.contains(
            "\n- Merges of the default branch refused: 1; the oldest has stood for 3 days.\n"
        ),
        "{report}"
    );

    // A sync someone runs tries it whatever was refused before.
    monolit(&fixture.ws, &["sync", "backend"]);
    assert_eq!(ran(), 2);

    // The default branch moving is a new merge to try, and so is the working branch moving.
    fixture.push_upstream("backend", "NEWS.md", "more news\n");
    timer(2);
    assert_eq!(ran(), 3);
    timer(3);
    assert_eq!(ran(), 3);
    commit(&backend, "WORK.md", "work on dev\n");
    timer(4);
    assert_eq!(ran(), 4);

    // So is another check: the refusal was that command's.
    let manifest = fixture.read("monolit.toml");
    fs::write(
        fixture.ws.join("monolit.toml"),
        manifest.replace("echo ran >> ../ran; false", "true"),
    )
    .unwrap();
    let passed = timer(5);
    assert!(
        row(&passed, "backend")
            .ends_with("merged 2 commit(s) from origin/main, check passed, not pushed"),
        "{passed}"
    );
    assert!(!monolit(&fixture.ws, &["next"]).contains("backend:"));
}

#[test]
fn a_merge_git_will_not_begin_is_tried_again_at_every_sync() {
    let (fixture, backend) = working_on_dev();
    // An untracked file where the merge would put one: nothing a commit on either side changes.
    fs::write(backend.join("naïve news.md"), "mine\n").unwrap();
    fixture.push_upstream("backend", "naïve news.md", "theirs\n");
    let start = 1_800_000_000;
    let timer = |hours: u64| monolit_at(&fixture.ws, start + hours * 3_600, &["schedule", "run"]);

    for hours in [0, 1] {
        let refused = timer(hours);
        assert!(
            row(&refused, "backend")
                .contains("1 new on origin/main, not merged: git refused the merge; "),
            "{refused}"
        );
    }
    assert_eq!(
        fs::read_to_string(backend.join("naïve news.md")).unwrap(),
        "mine\n"
    );
    fs::remove_file(backend.join("naïve news.md")).unwrap();
    let merged = timer(2);
    assert!(row(&merged, "backend").ends_with("not pushed"), "{merged}");

    // A conflict names its files as they are, whatever their letters.
    commit(&backend, "naïve news.md", "ours\n");
    fixture.push_upstream("backend", "naïve news.md", "theirs again\n");
    let conflict = timer(3);
    assert!(
        row(&conflict, "backend").contains("not merged: conflict in naïve news.md; "),
        "{conflict}"
    );
}

#[test]
fn a_conflict_is_looked_for_again_only_when_a_branch_has_moved() {
    let (fixture, backend) = working_on_dev();
    commit(&backend, "NEWS.md", "ours\n");
    fixture.push_upstream("backend", "NEWS.md", "theirs\n");
    let start = 1_800_000_000;
    let timer = |hours: u64| monolit_at(&fixture.ws, start + hours * 3_600, &["schedule", "run"]);

    assert!(row(&timer(0), "backend").contains("not merged: conflict in NEWS.md; "),);
    let again = timer(1);
    assert!(
        row(&again, "backend").ends_with(
            "not merged: conflict in NEWS.md at an earlier sync, and neither branch has moved \
             since; `monolit sync backend` tries it again"
        ),
        "{again}"
    );
    fixture.push_upstream("backend", "OTHER.md", "other\n");
    let moved = timer(2);
    assert!(
        row(&moved, "backend").contains("2 new on origin/main, not merged: conflict in NEWS.md; "),
        "{moved}"
    );
    // One refusal after another is one stretch without the default branch.
    let next = monolit(&fixture.ws, &["next"]);
    assert!(
        next.contains("its merge refused since 2027-01-15 08:00 "),
        "{next}"
    );
}

#[test]
fn an_automatic_sync_moves_no_checkout_until_the_agents_are_quiet() {
    let (fixture, backend) = working_on_dev();
    let start = 1_800_000_000;
    monolit(&fixture.ws, &["hook", "install"]);
    let settings = hook_settings(&fixture);
    assert!(
        settings["hooks"]["PreToolUse"]
            .as_array()
            .unwrap()
            .iter()
            .any(|group| group["matcher"] == "*"
                && group["hooks"][0]["command"]
                    .as_str()
                    .unwrap()
                    .ends_with("monolit hook activity")),
        "{settings}"
    );
    monolit_at(&fixture.ws, start, &["hook", "activity"]);
    let before = git(&backend, &["rev-parse", "HEAD"]);
    fixture.push_upstream("backend", "NEWS.md", "news\n");

    let busy = monolit_at(&fixture.ws, start + 60, &["schedule", "run"]);
    assert!(
        busy.contains("checkouts not moved: an agent used a tool 1 minute ago, under the 15 minute(s) `[sync] quiet_minutes` asks for\n"),
        "{busy}"
    );
    assert_eq!(
        usage_lines(&fixture).last().unwrap()["did"]["held: an agent at work"],
        1,
        "the record says what held it"
    );
    assert!(
        row(&busy, "backend").ends_with("fetched; checkout not moved"),
        "{busy}"
    );
    assert_eq!(git(&backend, &["rev-parse", "HEAD"]), before);

    let quiet = monolit_at(&fixture.ws, start + 16 * 60, &["schedule", "run"]);
    assert!(!quiet.contains("checkouts not moved"), "{quiet}");
    assert!(
        row(&quiet, "backend").ends_with("merged 1 commit(s) from origin/main, not pushed"),
        "{quiet}"
    );
}

#[test]
fn an_automatic_sync_moves_no_checkout_while_a_named_port_is_listening() {
    let (fixture, backend) = working_on_dev();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let manifest = fixture.read("monolit.toml");
    fs::write(
        fixture.ws.join("monolit.toml"),
        manifest.replace(
            "[sync]\n",
            &format!("[sync]\nhold_while_listening = [{port}]\n"),
        ),
    )
    .unwrap();
    let before = git(&backend, &["rev-parse", "HEAD"]);
    fixture.push_upstream("backend", "NEWS.md", "news\n");

    let held = monolit(&fixture.ws, &["schedule", "run"]);
    assert!(
        held.contains(&format!(
            "checkouts not moved: something is listening on port {port}, in `[sync] hold_while_listening`\n"
        )),
        "{held}"
    );
    let recorded = usage_lines(&fixture);
    let did = &recorded.last().unwrap()["did"];
    assert_eq!(did["held: a port listening"], 1, "{did}");
    assert_eq!(did["fetched, checkout not moved"], 4, "{did}");
    assert_eq!(git(&backend, &["rev-parse", "HEAD"]), before);

    drop(listener);
    let moved = monolit(&fixture.ws, &["schedule", "run"]);
    assert!(row(&moved, "backend").ends_with("not pushed"), "{moved}");
}

#[test]
fn a_port_of_a_repos_own_holds_that_repo_and_lets_the_others_move() {
    let (fixture, backend) = working_on_dev();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let manifest = fixture.read("monolit.toml");
    let section = format!("[repos.backend]\nurl = \"{}\"\n", fixture.url("backend"));
    fs::write(
        fixture.ws.join("monolit.toml"),
        manifest.replace(
            &section,
            &format!("{section}hold_while_listening = [{port}]\n"),
        ),
    )
    .unwrap();
    let before = git(&backend, &["rev-parse", "HEAD"]);
    fixture.push_upstream("backend", "NEWS.md", "news\n");
    fixture.push_upstream("shared-lib", "NEWS.md", "news\n");
    let start = 1_800_000_000;
    let held_row = format!(
        "fetched; checkout not moved: port {port} is listening, in its `hold_while_listening`"
    );

    let held = monolit_at(&fixture.ws, start, &["schedule", "run"]);
    assert!(!held.contains("checkouts not moved:"), "{held}");
    assert!(row(&held, "backend").ends_with(&held_row), "{held}");
    assert!(
        row(&held, "shared-lib").ends_with("fast-forwarded 1 commit(s)"),
        "the repos without a server move: {held}"
    );
    assert_eq!(git(&backend, &["rev-parse", "HEAD"]), before);
    let recorded = usage_lines(&fixture);
    let did = &recorded.last().unwrap()["did"];
    assert_eq!(did["held: its own port listening"], 1, "{did}");
    assert_eq!(did["fast-forwarded"], 1, "{did}");

    // A sync someone runs does not wait, and neither does one the hold has outlasted.
    let later = monolit_at(&fixture.ws, start + 3_600, &["schedule", "run"]);
    assert!(row(&later, "backend").ends_with(&held_row), "{later}");
    let overdue = monolit_at(&fixture.ws, start + 25 * 3_600, &["schedule", "run"]);
    assert!(
        row(&overdue, "backend").ends_with("not pushed"),
        "{overdue}"
    );
    let recorded = usage_lines(&fixture);
    let did = &recorded.last().unwrap()["did"];
    assert_eq!(
        did["held by its own port too long, so let through"], 1,
        "{did}"
    );

    fixture.push_upstream("backend", "MORE.md", "more\n");
    let again = monolit_at(&fixture.ws, start + 26 * 3_600, &["schedule", "run"]);
    assert!(row(&again, "backend").ends_with(&held_row), "{again}");
    let by_hand = monolit(&fixture.ws, &["sync", "backend"]);
    assert!(
        row(&by_hand, "backend").ends_with("not pushed"),
        "{by_hand}"
    );

    drop(listener);
    fixture.push_upstream("backend", "LAST.md", "last\n");
    let free = monolit_at(&fixture.ws, start + 27 * 3_600, &["schedule", "run"]);
    assert!(row(&free, "backend").ends_with("not pushed"), "{free}");
    assert!(!fixture.ws.join(".monolit/held-repos/backend").exists());
}

#[test]
fn a_merge_of_the_default_branch_that_fails_the_repos_check_is_rolled_back() {
    let (fixture, backend) = working_on_dev();
    commit(&backend, "WORK.md", "work on dev\n");
    let before = git(&backend, &["rev-parse", "HEAD"]);
    // The check fails on any file that says "broken", and is handed only what the merge changed.
    let manifest = fixture.read("monolit.toml");
    let section = format!("[repos.backend]\nurl = \"{}\"\n", fixture.url("backend"));
    fs::write(
        fixture.ws.join("monolit.toml"),
        manifest.replace(
            &section,
            &format!("{section}check = \"! grep -l broken {{files}}\"\n"),
        ),
    )
    .unwrap();

    fixture.push_upstream("backend", "NEWS.md", "broken\n");
    let output = monolit(&fixture.ws, &["sync", "backend"]);
    assert!(
        row(&output, "backend").contains(
            "1 new on origin/main; merged, but the check failed, so the merge was rolled back; "
        ),
        "{output}"
    );
    assert_eq!(git(&backend, &["rev-parse", "HEAD"]), before);
    assert_eq!(git(&backend, &["status", "--porcelain"]), "");
    assert!(
        fixture
            .read(".monolit/logs/merge-check/backend.log")
            .contains("NEWS.md")
    );

    fixture.push_upstream("backend", "NEWS.md", "fixed\n");
    let output = monolit(&fixture.ws, &["sync", "backend"]);
    assert!(
        row(&output, "backend")
            .ends_with("merged 2 commit(s) from origin/main, check passed, not pushed"),
        "{output}"
    );
}

#[test]
fn a_merge_that_changes_a_lockfile_installs_before_its_check_and_a_refusal_is_reported() {
    let (fixture, _) = working_on_dev();
    // The check passes only once the dependencies installed match the lockfile.
    set_repo_line(
        &fixture,
        "backend",
        "check = \"cmp -s uv.lock ../installed\"",
    );
    fixture.push_upstream("backend", "uv.lock", "v2\n");

    let output = monolit(&fixture.ws, &["sync", "backend"]);
    assert!(
        row(&output, "backend").contains(
            "1 new on origin/main; merged, but the check failed, so the merge was rolled back; \
             it changed uv.lock, and the repo has no `install` to run before its check; "
        ),
        "{output}"
    );
    let status = monolit(&fixture.ws, &["status"]);
    assert!(
        row(&status, "backend")
            .contains("1 behind origin/main, last merge refused: the check failed after the merge"),
        "{status}"
    );
    let next = monolit(&fixture.ws, &["next"]);
    assert!(
        next.contains(
            "(the check failed after the merge): it changed uv.lock, and the repo has no \
             `install` to run before its check; .monolit/logs/merge-check/backend.log has the \
             output, and `monolit sync backend` tries it again\n"
        ),
        "{next}"
    );

    set_repo_line(&fixture, "backend", "install = \"cp uv.lock ../installed\"");
    let output = monolit(&fixture.ws, &["sync", "backend"]);
    assert!(
        row(&output, "backend").ends_with(
            "merged 1 commit(s) from origin/main, dependencies installed, check passed, not pushed"
        ),
        "{output}"
    );
    assert_eq!(fixture.read("installed"), "v2\n");
    assert!(
        !monolit(&fixture.ws, &["next"]).contains("backend:"),
        "a merge that went through clears the refusal"
    );

    // A check that fails after the install takes the dependencies back with the code.
    let manifest = fixture.read("monolit.toml");
    fs::write(
        fixture.ws.join("monolit.toml"),
        manifest.replace(
            "check = \"cmp -s uv.lock ../installed\"",
            "check = \"false\"",
        ),
    )
    .unwrap();
    fixture.push_upstream("backend", "uv.lock", "v3\n");
    let output = monolit(&fixture.ws, &["sync", "backend"]);
    assert!(
        row(&output, "backend")
            .contains("merged, but the check failed, so the merge was rolled back; "),
        "{output}"
    );
    assert_eq!(fixture.read("installed"), "v2\n");
}

#[test]
fn a_hold_that_never_lets_up_lets_one_automatic_sync_through_a_day() {
    let (fixture, backend) = working_on_dev();
    let start = 1_800_000_000;
    let before = git(&backend, &["rev-parse", "HEAD"]);
    fixture.push_upstream("backend", "NEWS.md", "news\n");
    let busy_at = |now: u64| {
        monolit_at(&fixture.ws, now - 60, &["hook", "activity"]);
        monolit_at(&fixture.ws, now, &["schedule", "run"])
    };

    let first = busy_at(start);
    assert!(
        first.contains("checkouts not moved: an agent used a tool 1 minute ago"),
        "{first}"
    );
    assert!(!first.contains("held since"), "{first}");
    let later = busy_at(start + 2 * 3_600);
    assert!(later.contains("; held since 2027-01-15 08:00\n"), "{later}");
    assert_eq!(git(&backend, &["rev-parse", "HEAD"]), before);

    let overdue = busy_at(start + 25 * 3_600);
    assert!(
        overdue.contains(
            "checkouts moved although an agent used a tool 1 minute ago, under the 15 minute(s) \
             `[sync] quiet_minutes` asks for: held since 2027-01-15 08:00, longer than \
             `[sync] max_hold_hours` allows\n"
        ),
        "{overdue}"
    );
    let recorded = usage_lines(&fixture);
    let did = &recorded.last().unwrap()["did"];
    assert_eq!(did["held too long, so let through"], 1, "{did}");
    assert_eq!(did["default branch merged"], 1, "{did}");
    assert!(
        row(&overdue, "backend").ends_with("not pushed"),
        "{overdue}"
    );

    // The clock starts again, so the next busy run waits.
    let again = busy_at(start + 26 * 3_600);
    assert!(again.contains("checkouts not moved"), "{again}");
}

#[test]
fn taking_back_a_merge_never_costs_work_done_while_its_check_ran() {
    let (fixture, backend) = working_on_dev();
    // The check stands in for whoever is at work in the repo while a real one
    // runs: it does what `during.sh` says, then fails.
    set_repo_line(&fixture, "backend", "check = \"sh ../during.sh; false\"");
    let during = |script: &str| fs::write(fixture.ws.join("during.sh"), script).unwrap();
    commit(&backend, "WORK.md", "work on dev\n");
    let before = git(&backend, &["rev-parse", "HEAD"]);
    fixture.push_upstream("backend", "NEWS.md", "news\n");

    // An edit to a file the merge did not bring: the merge goes, the edit stays.
    during("echo edited >> README.md\n");
    let output = monolit(&fixture.ws, &["sync", "backend"]);
    assert!(
        row(&output, "backend").contains(
            "1 new on origin/main; merged, but the check failed, so the merge was rolled back; "
        ),
        "{output}"
    );
    assert_eq!(git(&backend, &["rev-parse", "HEAD"]), before);
    assert_eq!(git(&backend, &["status", "--porcelain"]), "M README.md");
    assert!(
        fs::read_to_string(backend.join("README.md"))
            .unwrap()
            .ends_with("edited\n")
    );
    git(&backend, &["checkout", "--quiet", "--", "README.md"]);

    // An edit to a file the merge changed: it cannot be put back without
    // losing the edit, so the merge stays and the row says how to undo it.
    during("echo edited >> NEWS.md\n");
    let output = monolit(&fixture.ws, &["sync", "backend"]);
    assert!(
        row(&output, "backend").contains(&format!(
            "1 new on origin/main; merged, but the check failed, and the merge was kept: \
             a file it changed has been edited since (NEWS.md); \
             `git reset --keep {}` in the repo undoes it; ",
            &before[..7]
        )),
        "{output}"
    );
    assert_eq!(
        git(&backend, &["log", "-1", "--format=%s"]),
        "Merge origin/main into dev"
    );
    assert_eq!(
        fs::read_to_string(backend.join("NEWS.md")).unwrap(),
        "news\nedited\n"
    );
    git(&backend, &["checkout", "--quiet", "--", "NEWS.md"]);
    git(&backend, &["reset", "--quiet", "--keep", &before]);

    // A commit made meanwhile: the branch is no longer where the merge left it.
    during("git commit --quiet --allow-empty --message 'Work during the check'\n");
    let output = monolit(&fixture.ws, &["sync", "backend"]);
    assert!(
        row(&output, "backend").contains(
            "merged, but the check failed, and the merge was kept: dev has moved on since; "
        ),
        "{output}"
    );
    assert_eq!(
        git(&backend, &["log", "-1", "--format=%s"]),
        "Work during the check"
    );
}

#[test]
fn an_automatic_sync_asks_again_after_the_fetch_whether_the_agents_are_quiet() {
    let (fixture, backend) = working_on_dev();
    let start = 1_800_000_000;
    // An agent starts work while the fetch is under way: here the fetch itself
    // leaves the mark that a tool call would.
    let serve = fixture.bin.join("upload-pack");
    fs::write(
        &serve,
        format!(
            "#!/bin/sh\nmkdir -p '{ws}/.monolit'\nprintf %s {start} > '{ws}/.monolit/activity'\nexec git upload-pack \"$@\"\n",
            ws = fixture.ws.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&serve, fs::Permissions::from_mode(0o755)).unwrap();
    git(
        &backend,
        &[
            "config",
            "remote.origin.uploadpack",
            serve.to_str().unwrap(),
        ],
    );
    let before = git(&backend, &["rev-parse", "HEAD"]);
    fixture.push_upstream("backend", "NEWS.md", "news\n");

    let output = monolit_at(&fixture.ws, start + 5, &["schedule", "run"]);
    assert!(
        !output.contains("checkouts not moved:"),
        "it was quiet when the run began: {output}"
    );
    assert!(
        row(&output, "backend").ends_with("fetched; checkout not moved"),
        "{output}"
    );
    assert_eq!(git(&backend, &["rev-parse", "HEAD"]), before);

    // A sync a person runs does not wait.
    let output = monolit_at(&fixture.ws, start + 5, &["sync", "backend"]);
    assert!(
        row(&output, "backend").ends_with("merged 1 commit(s) from origin/main, not pushed"),
        "{output}"
    );
}

/// Run monolit as one caller or another. Claude Code's marks are taken out of
/// the environment these tests run in, which may be an agent's shell, and
/// `marks` are put in their place.
fn monolit_as(dir: &Path, now: u64, marks: &[&str], args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_monolit"));
    command
        .current_dir(dir)
        .args(args)
        .env("MONOLIT_NOW", now.to_string())
        .env_remove("CLAUDECODE")
        .env_remove("CLAUDE_PROJECT_DIR");
    for mark in marks {
        command.env(mark, "1");
    }
    run(&mut command)
}

const USAGE: &str = ".monolit/usage.jsonl";

fn usage_lines(fixture: &Fixture) -> Vec<Value> {
    fs::read_to_string(fixture.ws.join(USAGE))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn the_usage_report_is_counts_and_letters_and_the_timer_writes_one_a_week() {
    let fixture = Fixture::synced();
    fs::remove_file(fixture.ws.join(USAGE)).unwrap();
    let now = 1_800_000_000;
    let (day, agent) = (86_400, ["CLAUDECODE"]);
    let said = |output: Output| String::from_utf8_lossy(&output.stdout).into_owned();

    fixture.push_upstream("shared-lib", "NOTES.md", "notes\n");
    monolit_as(&fixture.ws, now, &agent, &["sync"]);
    append(
        &fixture.clone_dir("backend").join("src/routes.rs"),
        "\n// half done\n",
    );
    monolit_as(&fixture.ws, now + 60, &agent, &["snapshot"]);
    let timed = |repo: &str, kind: &str, seconds: f64, passed: bool| {
        json!({"repo": repo, "kind": kind, "command": "0", "start": now, "seconds": seconds, "passed": passed})
            .to_string()
            + "\n"
    };
    let timings = [
        timed("frontend", "check", 2.0, true),
        timed("backend", "check", 8.0, false),
        timed("backend", "check", 10.0, true),
        timed("backend", "test", 40.0, true),
    ]
    .concat();
    fs::write(fixture.ws.join(".monolit/timings.jsonl"), &timings).unwrap();

    // The timer's first run writes the first report.
    let first = said(monolit_as(
        &fixture.ws,
        now + 120,
        &[],
        &["schedule", "run"],
    ));
    assert!(
        first.contains("\nreport: the week's usage is in .monolit/reports/2027-01-15.md\n"),
        "{first}"
    );
    let written = fixture.read(".monolit/reports/2027-01-15.md");
    let report = said(monolit_as(
        &fixture.ws,
        now + 180,
        &agent,
        &["usage", "--report"],
    ));
    assert_eq!(
        report,
        "\
# monolit in use: the 7 days to 2027-01-15

Counts only. No repo's name, branch, path or typed word is in this report; repos are letters, the same from one report to the next.

## Runs

3 runs: 2 by agent, 0 by terminal, 0 by hook, 1 by timer, 0 by other.

| command | agent | terminal | hook | timer | other | failed | of them errors |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `schedule run` | - | - | - | 1 | - | 0 | 0 |
| `snapshot` | 1 | - | - | - | - | 0 | 0 |
| `sync` | 1 | - | - | - | - | 0 | 0 |

Never run: help, init, add, status, next, page, menubar install, menubar remove, menubar status, guard, snapshot list, snapshot show, snapshot restore, mode, unit start, unit done, unit list, unit log, schedule install, schedule remove, schedule status, hook install, hook remove, map, adrs, feature start, feature pr, feature status, feature finish, slice new, deps, link, unlink, test, check, hold, release, timings, artifact check, artifact update, usage.

## What the runs did

| command | what | times |
| --- | --- | --- |
| `schedule run` | nothing to snapshot | 3 |
| `schedule run` | page written: all clear | 1 |
| `schedule run` | snapshot unchanged | 1 |
| `schedule run` | up to date | 4 |
| `snapshot` | nothing to snapshot | 3 |
| `snapshot` | snapshot saved | 1 |
| `sync` | fast-forwarded | 1 |
| `sync` | up to date | 3 |

## Checks and tests that ran, by repo

| repo | kind | runs | failed | median |
| --- | --- | --- | --- | --- |
| A | check | 2 | 1 | 9s |
| A | test | 1 | 0 | 40s |
| B | check | 1 | 0 | 2s |

## The workspace now

- Repos: 4, of them cloned: 4.
- Clones behind their upstream: 0.
- Merges of the default branch refused: 0.
- Clones with uncommitted changes: 1.
- Linked worktrees: 0, in 0 repos; made by `feature start`: 0; with uncommitted changes: 0.
- Snapshots kept: 1.
- The generated block: 1681 bytes.
"
    );
    // The run that writes a report is recorded when it ends, so it is in the next one.
    assert!(
        written
            .contains("\n2 runs: 2 by agent, 0 by terminal, 0 by hook, 0 by timer, 0 by other.\n"),
        "{written}"
    );
    assert!(
        written.contains("| A | check | 2 | 1 | 9s |\n"),
        "{written}"
    );
    for name in ["backend", "frontend", "py-client", "shared-lib", "routes"] {
        assert!(!report.contains(name), "{name} is in the report");
    }

    // One a week: not the day after, and again when the last is a week old.
    let next_day = said(monolit_as(
        &fixture.ws,
        now + day,
        &[],
        &["schedule", "run"],
    ));
    assert!(!next_day.contains("report:"), "{next_day}");
    let next_week = said(monolit_as(
        &fixture.ws,
        now + 7 * day,
        &[],
        &["schedule", "run"],
    ));
    // The work snapshotted a week ago is unchanged, so it is still saved, and nothing needs a look.
    assert!(
        next_week.ends_with(
            "report: the week's usage is in .monolit/reports/2027-01-22.md\n\
             page: .monolit/page.html: all clear\n"
        ),
        "{next_week}"
    );

    // A repo keeps its letter when a busier one turns up later.
    let later = timed("shared-lib", "check", 1.0, true).repeat(5);
    append(&fixture.ws.join(".monolit/timings.jsonl"), &later);
    let report = said(monolit_as(
        &fixture.ws,
        now + 240,
        &agent,
        &["usage", "--report", "--days", "30"],
    ));
    assert!(report.contains("| A | check | 2 | 1 | 9s |\n"), "{report}");
    assert!(report.contains("| C | check | 5 | 0 | 1s |\n"), "{report}");
    assert_eq!(
        git(&fixture.ws, &["status", "--porcelain", "--", ".monolit"]),
        "",
        "the reports and the key to the letters stay out of git"
    );
}

#[test]
fn a_reader_that_stops_reading_is_no_failure() {
    let fixture = Fixture::synced();
    let before = usage_lines(&fixture).len();
    // `monolit adrs | head -1`, once `head` has gone.
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let output = run(Command::new(env!("CARGO_BIN_EXE_monolit"))
        .current_dir(&fixture.ws)
        .args(["adrs"])
        .stdout(writer));
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
    assert!(output.status.success());
    let runs = usage_lines(&fixture);
    assert_eq!(runs.len(), before + 1, "a run cut short is still a run");
    assert_eq!(runs[before]["command"], "adrs");
    assert_eq!(runs[before]["ok"], true);
}

#[test]
fn every_run_in_a_workspace_is_recorded_by_command_and_caller_and_never_by_value() {
    let fixture = Fixture::synced();
    assert_eq!(
        usage_lines(&fixture).len(),
        6,
        "init, four times add, and sync"
    );
    fs::remove_file(fixture.ws.join(USAGE)).unwrap();
    let now = 1_800_000_000;
    let agent = ["CLAUDECODE"];
    let hook = ["CLAUDE_PROJECT_DIR"];
    let inside = fixture.clone_dir("backend").join("src");

    assert!(
        monolit_as(&fixture.ws, now, &agent, &["sync", "backend", "--no-map"])
            .status
            .success()
    );
    // From anywhere inside the workspace, and with nothing to say who it is.
    assert!(
        monolit_as(&inside, now + 1, &[], &["adrs"])
            .status
            .success()
    );
    // A command that fails is recorded as failing.
    assert!(
        !monolit_as(&fixture.ws, now + 2, &agent, &["mode", "sideways"])
            .status
            .success()
    );
    // What the hooks and the timer run is theirs, whoever's shell it is.
    monolit_as(&fixture.ws, now + 3, &hook, &["hook", "session"]);
    monolit_as(&fixture.ws, now + 4, &hook, &["schedule", "run"]);
    monolit_as(&fixture.ws, now + 5, &[], &["schedule", "run"]);
    // Asking for help is a use of the command asked about.
    assert!(
        monolit_as(&fixture.ws, now + 6, &agent, &["--help"])
            .status
            .success()
    );
    monolit_as(&fixture.ws, now + 7, &agent, &["help", "feature", "pr"]);
    assert_eq!(
        monolit_as(&fixture.ws, now + 8, &agent, &["unit"])
            .status
            .code(),
        Some(2),
        "a group of commands run bare prints its help and fails"
    );
    // Not recorded: what runs before every tool call, and what is no command.
    monolit_as(&fixture.ws, now + 9, &hook, &["hook", "activity"]);
    monolit_as(&fixture.ws, now + 9, &hook, &["hook", "branch-guard"]);
    monolit_as(&fixture.ws, now + 9, &agent, &["serach", "serve"]);
    monolit_as(&fixture.ws, now + 9, &agent, &["--version"]);

    let run = |at: u64, command: &str, with: &[&str], caller: &str, ok: bool| json!({"at": now + at, "command": command, "with": with, "caller": caller, "ok": ok});
    assert_eq!(
        usage_lines(&fixture),
        [
            // What a run did is kept as words fixed in the source, with a count each.
            json!({"at": now, "command": "sync", "with": ["<repos>", "--no-map"], "caller": "agent", "ok": true, "did": {"up to date": 1}}),
            run(1, "adrs", &[], "other", true),
            // It could not do its work, and said why: an error, not a plain no.
            json!({"at": now + 2, "command": "mode", "with": ["<mode>"], "caller": "agent", "ok": false, "error": true}),
            json!({"at": now + 3, "command": "hook session", "with": [], "caller": "hook", "ok": true, "did": {"nothing to snapshot": 4}}),
            json!({"at": now + 4, "command": "schedule run", "with": [], "caller": "hook", "ok": true, "did": {"nothing to snapshot": 4, "page written: all clear": 1, "up to date": 4}}),
            json!({"at": now + 5, "command": "schedule run", "with": [], "caller": "timer", "ok": true, "did": {"nothing to snapshot": 4, "page written: all clear": 1, "up to date": 4}}),
            run(6, "help", &[], "agent", true),
            run(7, "feature pr", &["--help"], "agent", true),
            run(8, "unit", &["--help"], "agent", false),
        ]
    );
    let record = fixture.read(USAGE);
    for value in ["backend", "serve", "sideways"] {
        assert!(!record.contains(value), "{value} was kept: {record}");
    }

    // Outside a workspace there is nowhere to record, and nothing is made.
    let outside = fixture.ws.parent().unwrap();
    assert!(
        monolit_as(outside, now, &agent, &["--help"])
            .status
            .success()
    );
    assert!(!outside.join(".monolit").exists());
    assert_eq!(
        git(&fixture.clone_dir("backend"), &["status", "--porcelain"]),
        "",
        "nothing is written into a clone"
    );
}

#[test]
fn usage_counts_the_runs_by_caller_and_names_the_commands_never_run() {
    let fixture = Fixture::synced();
    let now = 1_800_000_000;
    let day = 86_400;
    let usage = |arguments: &[&str]| {
        stdout_of(
            monolit_as(&fixture.ws, now, &[], arguments),
            &format!("monolit {arguments:?}"),
        )
    };
    fs::remove_file(fixture.ws.join(USAGE)).unwrap();
    assert_eq!(
        usage(&["usage"]),
        "nothing recorded yet; every run of monolit in this workspace is added to .monolit/usage.jsonl\n"
    );

    let run = |ago: u64, command: &str, with: &[&str], caller: &str, ok: bool| {
        json!({"at": now - ago, "command": command, "with": with, "caller": caller, "ok": ok})
            .to_string()
            + "\n"
    };
    let record: String = [
        run(9 * day, "adrs", &[], "terminal", true),
        run(3 * day, "sync", &["<repos>"], "agent", true),
        run(2 * day, "sync", &["--rebase", "<repos>"], "terminal", true),
        // A failure that was an error is counted as one; the held turn below is a plain no.
        json!({"at": now - 7_200, "command": "sync", "with": [], "caller": "terminal", "ok": false, "error": true})
            .to_string()
            + "\n",
        run(3_600, "schedule run", &[], "timer", true),
        run(600, "hook verify", &[], "hook", false),
        run(300, "hook verify", &[], "hook", true),
        run(120, "status", &[], "agent", true),
        run(60, "feature pr", &["--help"], "other", true),
        // A line that is not a run, as a half-written one would be, is passed over.
        "{\"at\": 17".to_string() + "\n",
    ]
    .concat();
    fs::write(fixture.ws.join(USAGE), &record).unwrap();

    let output = usage(&["usage"]);
    let (table, never) = output.split_once("\n\n").unwrap();
    assert_eq!(
        table,
        "\
9 runs, the first 9 days ago
command       agent  terminal  hook  timer  other  failed       last           with
sync          1      2         -     -      -      1 (1 error)  2 hours ago    --rebase 1, <repos> 2
hook verify   -      -         2     -      -      1            5 minutes ago
adrs          -      1         -     -      -      -            9 days ago
feature pr    -      -         -     -      1      -            1 minute ago   --help 1
schedule run  -      -         -     1      -      -            1 hour ago
status        1      -         -     -      -      -            2 minutes ago"
    );
    let never: Vec<&str> = never
        .trim_end()
        .strip_prefix("never run in that time: ")
        .unwrap_or_else(|| panic!("{output}"))
        .split(", ")
        .collect();
    // Listed: the top-level help, and every command a person or an agent could have run.
    for command in ["help", "map", "snapshot", "snapshot list", "feature start"] {
        assert!(never.contains(&command), "{command} is missing: {never:?}");
    }
    // Left out: what was run, what does nothing by itself, and what only a hook runs.
    for command in [
        "sync",
        "adrs",
        "feature pr",
        "feature",
        "hook session",
        "schedule run",
    ] {
        assert!(!never.contains(&command), "{command} is listed: {never:?}");
    }

    // Looking at the record is a run like any other.
    let record_now = fixture.read(USAGE);
    assert!(
        record_now
            .ends_with("\"command\":\"usage\",\"with\":[],\"caller\":\"other\",\"ok\":true}\n"),
        "{record_now}"
    );

    // `--days` counts only the latest runs, and a command not run in them was never run.
    fs::write(fixture.ws.join(USAGE), &record).unwrap();
    let output = usage(&["usage", "--days", "1"]);
    assert!(
        output.starts_with("6 runs, the first 2 hours ago\n"),
        "{output}"
    );
    assert!(
        row(&output, "sync").ends_with("1 (1 error)  2 hours ago"),
        "{output}"
    );
    assert!(
        output.contains(", adrs, "),
        "adrs was last run nine days ago: {output}"
    );

    fs::write(
        fixture.ws.join(USAGE),
        run(3 * day, "sync", &[], "agent", true),
    )
    .unwrap();
    assert_eq!(
        usage(&["usage", "--days", "2"]),
        "nothing recorded in the last 2 days\n"
    );
}
