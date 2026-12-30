// Command-line interface: argument definitions and subcommand dispatch, shared by both binary names.

use crate::{
    annotate, browse, candidates, catalog, compiled, export, git, integrate, pending, report,
    revert, spine, squish,
};
use anyhow::{bail, Context, Result};
use clap::{Args, Parser, Subcommand};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Parser)]
#[command(
    name = "toboggan",
    version,
    about = "Apply, build, classify ACK 5.10 backport candidates.",
    long_about = "Apply, build, classify ACK 5.10 backport candidates.\n\nWith no subcommand the \
                  interactive browser opens (the browse options below apply); the subcommands run \
                  unattended.",
    args_conflicts_with_subcommands = true
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,

    #[command(flatten)]
    browse: BrowseArgs,
}

#[derive(Subcommand)]
enum Command {
    /// Open the interactive browser (the default when no subcommand is given).
    Browse(BrowseArgs),
    /// Apply, build, and classify candidates onto a base.
    Run(RunArgs),
    /// Print a summary table over a results file.
    Report(ReportArgs),
    /// List the commits around the base, upstream above and history below, joined with a sweep's
    /// results; the text form of the browser's list.
    List(ListArgs),
    /// Report what else a revert would implicate: reverse Fixes links, moot CVE fixes, path overlap, and
    /// whether the combined revert applies cleanly.
    RevertImpact(RevertImpactArgs),
    /// Emit the set of kernel-tree files that went into a build, from its Kbuild `.cmd` files, for use as
    /// the sweep's `--compiled-set` relevance filter.
    CompiledSet(CompiledSetArgs),
    /// Stack a chosen candidate set onto a base in upstream order and build it once, to check the whole
    /// selection applies and builds together; on a conflict or break, suggest commits that touch the
    /// affected files.
    Integrate(IntegrateArgs),
    /// Write a patch series that carries chosen commits onto the base: reverts of commits in the base
    /// and picks of upstream commits, each as its own patch. Nothing is built.
    Export(ExportArgs),
    /// CVE triage of the tree: every CVE an in-tree commit introduces, worst first (to revert, open with
    /// a fix upstream, patched), and the fixes on offer upstream.
    Cves(CvesArgs),
    /// Plan the move to a point release of the upstream: where the tree's code really stands, which
    /// upstream commits below that point it lacks, and what a merge of the release would conflict in.
    /// Nothing is changed.
    PointRelease(PointReleaseArgs),
    /// Fit the SUSFS kernel patch to the tree (docs/verbs.md, SUSFS): which hunks do not apply,
    /// where their lines belong and why, and the small patches that put them there after the published
    /// one. The tree is not changed.
    Susfs(SusfsArgs),
    /// List the upstream commits that the toboggan/* side branches carry and the checked-out branch
    /// does not hold yet, as a candidate list: `run --candidates <file> --redo` sweeps them again,
    /// `export --list <file>` rebuilds the stack (reverts included).
    Pending(PendingArgs),
    /// The state of the work: what the checked-out branch carries since --base, the toboggan/*
    /// branches waiting to be merged (unmerged commits, whether they are built, their last
    /// outcome), the attic, the newest reports and free disk. The browser shows the same with V.
    Overview(OverviewArgs),
    /// Flatten several side branches (by default every toboggan/* branch) into one new branch on
    /// the base: every distinct commit replayed once, in each branch's own order, branch by branch.
    /// Halts with a report at the first conflict or build failure; writes only a new branch.
    Squish(SquishArgs),
    /// Merge a built result into the checked-out branch as a merge commit, keeping each commit's
    /// author and message (docs/verbs.md, Merge). Refuses a tree no build has passed unless
    /// --untested, a detached HEAD and an operation in progress; carries uncommitted edits over;
    /// retires what the checked-out branch then holds; never pushes.
    Merge(MergeArgs),
    /// Take commits fetched with git into the work branch: they are built by themselves, then with
    /// everything integrated and staged replayed on top, and only when that builds does the work
    /// branch move onto them (docs/verbs.md, Pull). Never fetches and never pushes; on any failure
    /// the branch, the batches and the old result stay as they were.
    Pull(PullArgs),
    /// Take back the last merge: the checked-out branch returns to the commit before it and the
    /// batches the merge retired are live again. Only for a merge the tool made that is the
    /// branch's newest commit and is not pushed; uncommitted edits are kept.
    Undo(UndoArgs),
    /// Bring branches back from the attic (`toboggan overview` lists them).
    Restore(RestoreArgs),
    /// Take commits out of the stack after they were exported or integrated (docs/verbs.md, Leave
    /// out): the next squish, integrate, merge or pull replays everything without them. No branch
    /// is rewritten; a built result that holds them has to be integrated again before it can be
    /// merged. Without commits, lists what is left out.
    LeaveOut(LeaveOutArgs),
    /// Take left-out commits into the stack again.
    PutBack(PutBackArgs),
    /// Explain why a commit does not cherry-pick: each hunk checked on its own as present, moved,
    /// applying or conflicting, the tree commit that last changed each conflicting hunk's lines,
    /// and the verdict (included, partly carried, superseded, conflict). Read-only.
    Verdict(VerdictArgs),
    /// Reference trees (BKT_REFERENCE): list them with their tips, fetch the ones that name a URL
    /// (--fetch, into a cache that borrows the kernel's objects), and show what each tree did with
    /// the given commits: carried verbatim, carried changed, or reverted.
    Refs(RefsArgs),
    /// Resolve a conflicting commit once, by hand: apply it onto the base in a work tree of its own
    /// as a sweep would (recorded resolutions, reference trees); when that leaves a conflict, open
    /// the resolve screen on it (keep A, take B, graft, trim lines; E for $VISUAL/$EDITOR), and
    /// record the result with rerere. Every later sweep, integrate and squish then applies it
    /// wherever the same conflict appears. --forget drops the recorded resolution.
    Resolve(ResolveArgs),
    /// Exit 0 when nothing toboggan is running in the repository holds state that a reset, clean or
    /// checkout of it could destroy; otherwise list the running jobs and exit 1. For build scripts
    /// to call before they reset the tree. Called from a job's own build (BKT_WORKTREE set), that
    /// job is not counted.
    BuildSafe(BuildSafeArgs),
    /// Secure every open CVE in the build on one stack (branch toboggan-secure): upstream CVE
    /// fixes picked below and above the high-water mark in alternating batches, introducers with no
    /// fix reverted, each batch built once and bisected on a break. Resumes per base; SIGUSR1
    /// pauses, SIGUSR2 resumes. Report in <git-common-dir>/benos-kernel-tool/secure/report.txt.
    Secure(SecureArgs),
    /// Clear toboggan's state in the repository, asking before each step: stop the secure
    /// worker, move <git-common-dir>/benos-kernel-tool aside (benos-kernel-tool.old-<time>), prune
    /// git's work tree registry, delete each toboggan ref (shas listed in refs.txt).
    Reset(ResetArgs),
    /// Query or steer the running secure worker over its control socket: `status` (prints its
    /// status as JSON), `pause`, `resume`, `stop`. Exit 1 when no worker answers.
    Worker(WorkerArgs),
    /// Restart the running toboggan processes that were started from an older build of this binary
    /// (`toboggan self-update` does this after building). The secure worker and sweeps resume where
    /// they were; an open browser restarts, keeping its marks, once its list is in front.
    Restart,
}

#[derive(Args)]
struct WorkerArgs {
    #[command(flatten)]
    repo: crate::config::RepoOpts,
    /// status, pause, resume or stop.
    #[arg(value_parser = ["status", "pause", "resume", "stop"])]
    command: String,
}

#[derive(Args)]
struct ResetArgs {
    #[command(flatten)]
    repo: crate::config::RepoOpts,
    /// Print what would be done.
    #[arg(short = 'n', long)]
    dry_run: bool,
    /// Answer yes to every question (for scripts).
    #[arg(short = 'y', long)]
    yes: bool,
}

#[derive(Args)]
struct VerdictArgs {
    #[command(flatten)]
    repo: crate::config::RepoOpts,

    #[command(flatten)]
    vulns: crate::config::VulnsOpts,

    /// The commit to examine (an upstream candidate, or a commit of a toboggan/* branch).
    commit: String,

    /// Examine against this revision in a temporary work tree instead of the files in the
    /// repository's checkout (a kernel checkout takes a while).
    #[arg(long)]
    at: Option<String>,

    /// Write the hunks that are missing and apply on their own, as a patch, to this file.
    #[arg(long, value_name = "FILE")]
    reduced: Option<PathBuf>,
}

#[derive(Args)]
struct ResolveArgs {
    #[command(flatten)]
    repo: crate::config::RepoOpts,

    #[command(flatten)]
    base: crate::config::BaseOpts,

    /// The commit whose conflict to resolve.
    commit: String,

    /// Forget the recorded resolution instead.
    #[arg(long)]
    forget: bool,
}

#[derive(Args)]
struct RefsArgs {
    #[command(flatten)]
    repo: crate::config::RepoOpts,

    /// Fetch every reference tree that names a URL before looking.
    #[arg(long)]
    fetch: bool,

    /// Commits to look up.
    commits: Vec<String>,
}

#[derive(Args)]
struct MergeArgs {
    #[command(flatten)]
    repo: crate::config::RepoOpts,

    #[command(flatten)]
    vulns: crate::config::VulnsOpts,

    /// The side branch to merge (for example toboggan/20261202-120000).
    branch: String,

    /// Merge even though no build has passed the tree the merge makes (docs/verbs.md M5): the
    /// result is then the user's to vouch for.
    #[arg(long)]
    untested: bool,
}

#[derive(Args)]
struct PullArgs {
    /// The fetched branch (origin/<branch>). Default: the work branch's upstream, else the one
    /// remote branch of the same name.
    from: Option<String>,

    #[command(flatten)]
    repo: crate::config::RepoOpts,

    #[command(flatten)]
    build: crate::config::BuildOpts,

    #[command(flatten)]
    vulns: crate::config::VulnsOpts,

    #[command(flatten)]
    susfs: crate::config::SusfsOpts,

    /// Show what is fetched and what would be stacked on it; build and write nothing.
    #[arg(short = 'n', long)]
    dry_run: bool,

    /// The result branch to write (the browser names it, to follow its logs).
    #[arg(long, hide = true)]
    into: Option<String>,

    /// The results file whose verdicts are carried over (the browser's joined run).
    #[arg(long, hide = true)]
    verdicts: Option<PathBuf>,

    /// Build timeout in seconds.
    #[arg(long, default_value_t = 1800)]
    timeout: u64,

    /// Maximum lines kept from a failing build log in the report.
    #[arg(long, default_value_t = 20)]
    excerpt_lines: usize,
}

#[derive(Args)]
struct UndoArgs {
    #[command(flatten)]
    repo: crate::config::RepoOpts,
}

#[derive(Args)]
struct LeaveOutArgs {
    #[command(flatten)]
    repo: crate::config::RepoOpts,

    /// The commits: as they are on a toboggan/* branch, or the upstream commits they were picked
    /// from.
    commits: Vec<String>,
}

#[derive(Args)]
struct PutBackArgs {
    #[command(flatten)]
    repo: crate::config::RepoOpts,

    /// The commits, named as for `leave-out`.
    #[arg(required_unless_present = "all")]
    commits: Vec<String>,

    /// Everything that is left out.
    #[arg(long, conflicts_with = "commits")]
    all: bool,
}

#[derive(Args)]
struct RestoreArgs {
    #[command(flatten)]
    repo: crate::config::RepoOpts,

    /// The branches (toboggan/<name>) or attic refs to bring back. A branch retired more than once
    /// comes back as it was last.
    #[arg(required = true)]
    names: Vec<String>,
}

#[derive(Args)]
struct SquishArgs {
    /// Branches to squish, in layer order (left to right). Default: every toboggan/* branch.
    branches: Vec<String>,

    #[command(flatten)]
    repo: crate::config::RepoOpts,

    #[command(flatten)]
    vulns: crate::config::VulnsOpts,

    /// The new branch to write (must not exist).
    #[arg(long)]
    into: String,

    /// Base the new branch starts from. Default: the work branch (docs/verbs.md, Terms).
    #[arg(long, default_value = "HEAD")]
    base: String,

    /// Layer right to left: the first branch is applied last and wins a collision between two
    /// versions of the same change (default: left to right, the last branch wins).
    #[arg(long)]
    right_to_left: bool,

    /// A branch carrying more commits than this that the base lacks is excluded.
    #[arg(long, default_value_t = squish::MAX_UNIQUE)]
    max_unique: usize,

    /// Squish excluded (divergent) branches too.
    #[arg(long)]
    include_divergent: bool,

    /// Show the plan (layers, duplicates, paths changed by more than one branch); write nothing.
    #[arg(short = 'n', long)]
    dry_run: bool,

    /// Continue past problems instead of halting at the first: a commit that conflicts is dropped
    /// and the replay goes on; a build that breaks is bisected for the breaker, which is dropped,
    /// and the rest rebuilt. Every dropped commit is listed in the report.
    #[arg(long = "continue")]
    keep_going: bool,

    /// Write per-commit outcome records (the integrate record format) into this directory; the
    /// browser reads them to mark the result in its list.
    #[arg(long, hide = true)]
    records: Option<PathBuf>,

    /// Build command and directory; the command runs once on the result, and a failure halts.
    /// Without one the result is not built.
    #[command(flatten)]
    build: crate::config::BuildOpts,

    /// Skip the build even when a build command is configured.
    #[arg(long)]
    no_build: bool,

    /// Leave out the commits the newest integrate dropped (approved state, docs/verbs.md M2):
    /// a merge's strict integrate does not meet them again.
    #[arg(long)]
    skip_approved: bool,

    /// Build timeout in seconds.
    #[arg(long, default_value_t = 1800)]
    timeout: u64,

    /// Maximum lines kept from a failing build log in the report.
    #[arg(long, default_value_t = 20)]
    excerpt_lines: usize,
}

#[derive(Args)]
struct OverviewArgs {
    #[command(flatten)]
    repo: crate::config::RepoOpts,

    /// The starting point the carried commits are counted from (BKT_BASE).
    #[command(flatten)]
    base: crate::config::BaseOpts,
}

#[derive(Args)]
struct PendingArgs {
    #[command(flatten)]
    repo: crate::config::RepoOpts,

    /// What the side branches are compared against. Default: the checked-out branch (what `merge`
    /// and `M` merge into).
    #[arg(long, default_value = "HEAD")]
    into: String,

    /// Read only this branch instead of every toboggan/* branch. Repeatable.
    #[arg(long = "branch", value_name = "BRANCH")]
    branches: Vec<String>,

    /// Write the list to this file instead of standard output.
    #[arg(short, long)]
    out: Option<PathBuf>,
}

#[derive(Args)]
struct BuildSafeArgs {
    #[command(flatten)]
    repo: crate::config::RepoOpts,

    /// The work tree of the job the caller belongs to; set by toboggan for every build it runs.
    #[arg(long, env = crate::config::key::WORKTREE)]
    own_worktree: Option<PathBuf>,

    /// Print nothing; the exit status alone answers.
    #[arg(long, short)]
    quiet: bool,
}

#[derive(Args)]
struct ExportArgs {
    #[command(flatten)]
    repo: crate::config::RepoOpts,

    #[command(flatten)]
    base: crate::config::BaseOpts,

    /// Upstream commits to pick (sha or ref~N).
    picks: Vec<String>,

    /// Commit in the base to revert. Repeatable.
    #[arg(long = "revert", value_name = "REV")]
    reverts: Vec<String>,

    /// File of revisions, one per line: `pick <rev>` or `revert <rev>` (a bare revision is a pick;
    /// `#` comments and text after the revision are ignored).
    #[arg(long)]
    list: Option<PathBuf>,

    /// Output directory. Default: toboggan-patches/<YYYYMMDD-HHMMSS> under the current directory.
    #[arg(short, long)]
    out: Option<PathBuf>,

    #[command(flatten)]
    patches: crate::config::PatchDirOpts,

    /// Apply each commit alone onto the base (every patch applies to the base by itself) instead of
    /// stacking them into one cumulative series.
    #[arg(long)]
    independent: bool,

    /// Branch left holding the stacked commits (one per patch). Default: toboggan/<output dir name>.
    #[arg(long, conflicts_with = "no_branch")]
    branch: Option<String>,

    /// Do not leave a branch.
    #[arg(long)]
    no_branch: bool,

    #[command(flatten)]
    vulns: crate::config::VulnsOpts,

    /// Carry the changes that take the fix of a CVE out of the tree as well: its revert, or the pick of
    /// an upstream revert of it. Without it they are named and not made (docs/verbs.md R1, R5).
    #[arg(long)]
    reopen: bool,
}

#[derive(Args)]
struct RunArgs {
    #[command(flatten)]
    repo: crate::config::RepoOpts,

    #[command(flatten)]
    base: crate::config::BaseOpts,

    /// Candidate worklist as a range, oldest first. A bare ref TIP means base..TIP (all upstream past
    /// the base); a range expression A..B (or A...B) is taken verbatim, selecting an arbitrary upstream
    /// slice independent of the base.
    #[arg(long, conflicts_with_all = ["candidates", "stdin"])]
    range: Option<String>,

    /// File of candidate revisions, one per line (first token per line).
    #[arg(long, conflicts_with_all = ["range", "stdin"])]
    candidates: Option<PathBuf>,

    /// Read the candidate revision list from standard input.
    #[arg(long, conflicts_with_all = ["range", "candidates"])]
    stdin: bool,

    #[command(flatten)]
    build: crate::config::BuildOpts,

    /// Run directory holding the work tree, logs, and results. Defaults beneath the git common dir.
    #[arg(long)]
    run_dir: Option<PathBuf>,

    /// Name for the default run directory under <git-common-dir>/benos-kernel-tool/runs/.
    #[arg(long, default_value = "default")]
    name: String,

    /// Per-build timeout in seconds.
    #[arg(long, default_value_t = 1800)]
    timeout: u64,

    /// Re-run candidates already present in the results file.
    #[arg(long)]
    redo: bool,

    /// Skip the baseline build of the unmodified base.
    #[arg(long)]
    skip_baseline: bool,

    /// Only check that each candidate applies; record a clean apply as `applies` (a build
    /// candidate) without building it. A later run without this flag builds those.
    #[arg(long)]
    apply_only: bool,

    #[command(flatten)]
    compiled: crate::config::CompiledOpts,

    /// A compiled set that cannot be generated (the build wrote no <run-dir>/out) is skipped with a
    /// warning instead of failing the run. Used by the browser for the run's own compiled.txt.
    #[arg(long, hide = true)]
    compiled_set_optional: bool,

    /// A file that marks this sweep as not completed; removed once it completes. Used by the
    /// browser for a config-change sweep, which resumes while the file exists.
    #[arg(long, hide = true)]
    pending_marker: Option<PathBuf>,

    /// Path prefixes (comma-separated, repeatable) whose candidates are classified irrelevant when every
    /// changed path lies under one. For tree regions the build does not enforce, e.g. android/abi_gki_.
    #[arg(long, env = crate::config::key::PREFIX, value_delimiter = ',')]
    ignore_paths: Vec<String>,

    #[command(flatten)]
    vulns: crate::config::VulnsOpts,

    /// Maximum lines kept from a failing build log as the stored error excerpt.
    #[arg(long, default_value_t = 20)]
    excerpt_lines: usize,
}

#[derive(Args)]
struct ReportArgs {
    /// Results file to summarize. When omitted, the file is resolved from the run directory, the same
    /// way `run` locates it.
    results: Option<PathBuf>,

    #[command(flatten)]
    repo: crate::config::RepoOpts,

    /// Run directory to read results from. Overrides --repo/--name.
    #[arg(long)]
    run_dir: Option<PathBuf>,

    /// Run name under <git-common-dir>/benos-kernel-tool/runs/. Defaults to the most recent run, or
    /// `default` when one exists.
    #[arg(long)]
    name: Option<String>,
}

#[derive(Args)]
struct BrowseArgs {
    #[command(flatten)]
    repo: crate::config::RepoOpts,

    #[command(flatten)]
    base: crate::config::BaseOpts,

    #[command(flatten)]
    upstream: crate::config::UpstreamOpts,

    /// Results file to join. When omitted it is resolved as `report` resolves it; with no run at all,
    /// every upstream commit shows as not swept.
    #[arg(long)]
    results: Option<PathBuf>,

    /// Run directory whose results are joined. Overrides --name.
    #[arg(long)]
    run_dir: Option<PathBuf>,

    /// Run name under <git-common-dir>/benos-kernel-tool/runs/.
    #[arg(long)]
    name: Option<String>,

    #[command(flatten)]
    patches: crate::config::PatchDirOpts,

    #[command(flatten)]
    vulns: crate::config::VulnsOpts,

    #[command(flatten)]
    compiled: crate::config::CompiledOpts,

    #[command(flatten)]
    build: crate::config::BuildOpts,

    /// Start on the integrated chain's tip (`toboggan/integrated`, moved by `K`) when it is ahead
    /// of --base. Without this flag the browser starts on --base itself: integrate replays every
    /// pending side branch onto it, so the chain is no longer needed to build on earlier work.
    #[arg(long)]
    chain: bool,

    /// Accepted for compatibility: starting on --base is now the default.
    #[arg(long, hide = true)]
    hard_base: bool,

    /// Start only the background secure worker (see `secure`), detached, and exit. The browser
    /// attaches to a running worker when it opens.
    #[arg(short = 'd', long)]
    daemon: bool,

    /// Cores the background secure worker's builds may use (pinned with taskset, run at niceness
    /// BKT_BG_NICE, exported as BKT_JOBS). Unset or 0: the browser starts no worker of its own.
    #[arg(long, env = crate::config::key::BG_CORES)]
    bg_cores: Option<usize>,

    /// View the list opens with: `compiled` hides rows that touch no compiled file (as `R`) once a
    /// compiled set is loaded; `all` shows every row.
    #[arg(long, env = crate::config::key::START_FILTER, default_value = crate::config::default::START_FILTER,
          value_parser = ["compiled", "all"])]
    start_filter: String,
}

#[derive(Args)]
struct SecureArgs {
    #[command(flatten)]
    repo: crate::config::RepoOpts,

    /// Make what the worker has secured a batch (toboggan/secure-<stamp>) for squish, integrate and
    /// merge, and exit; no worker is started and a running one goes on.
    #[arg(long)]
    stage: bool,

    #[command(flatten)]
    base: crate::config::BaseOpts,

    #[command(flatten)]
    upstream: crate::config::UpstreamOpts,

    #[command(flatten)]
    vulns: crate::config::VulnsOpts,

    #[command(flatten)]
    compiled: crate::config::CompiledOpts,

    #[command(flatten)]
    build: crate::config::BuildOpts,

    /// Commits per batch.
    #[arg(long, default_value_t = crate::secure::DEFAULT_CHUNK)]
    chunk: usize,

    /// Cores the worker's builds and git processes may use (overrides BKT_BG_CORES); all when unset.
    /// The worker always runs in the background role, so BKT_CORES does not apply to it.
    #[arg(long, env = crate::config::key::BG_CORES)]
    cores: Option<usize>,

    /// Per-build timeout in seconds (time paused does not count).
    #[arg(long, default_value_t = 7200)]
    timeout: u64,

    /// Ref to follow (HEAD, a branch): when it moves off the base, start over on where it points.
    #[arg(long)]
    follow: Option<String>,

    /// Exit once every CVE fix has an outcome, instead of idling for new CVE records.
    #[arg(long)]
    once: bool,

    /// Free space on the repository's disk (e.g. 20G) at or below which the worker waits instead
    /// of checking out or building.
    #[arg(long, env = crate::config::key::DISK_MIN, value_parser = parse_disk_min)]
    disk_min: Option<u64>,

    /// Skip the first scan (baseline build, compiled set and backlog sweep into the base's run)
    /// and stack CVE fixes only.
    #[arg(long, env = crate::config::key::NO_FIRST_SCAN)]
    no_first_scan: bool,

    /// Seconds between pulls of the vulns repository while idle (0: never pull).
    #[arg(long, env = crate::config::key::VULNS_PULL, default_value_t = crate::secure::DEFAULT_VULNS_PULL.as_secs())]
    vulns_pull: u64,

    /// Seconds between fetches of the upstream branch from its remote (0: never fetch). No other
    /// branch of the kernel repository is fetched.
    #[arg(long, env = crate::config::key::UPSTREAM_FETCH, default_value_t = crate::fetch::DEFAULT_EVERY.as_secs())]
    upstream_fetch: u64,
}

#[derive(Args)]
struct ListArgs {
    #[command(flatten)]
    repo: crate::config::RepoOpts,

    #[command(flatten)]
    base: crate::config::BaseOpts,

    #[command(flatten)]
    upstream: crate::config::UpstreamOpts,

    /// Results file to join. When omitted it is resolved as `report` resolves it; with no run at all,
    /// every upstream commit shows as not swept.
    results: Option<PathBuf>,

    /// Run directory whose results are joined. Overrides --name.
    #[arg(long)]
    run_dir: Option<PathBuf>,

    /// Run name under <git-common-dir>/benos-kernel-tool/runs/.
    #[arg(long)]
    name: Option<String>,

    /// Upstream rows shown above the base (nearest first). Ignored with --all.
    #[arg(long, default_value_t = 30)]
    above: usize,

    /// History rows shown below the base. Ignored with --all.
    #[arg(long, default_value_t = 5)]
    below: usize,

    /// Show every upstream row that passes the filters, not a window around the base.
    #[arg(long)]
    all: bool,

    /// Status filter: all, actionable (builds, conflict, build breaks), builds, conflict.
    #[arg(long, default_value = "all")]
    status: String,

    /// Only commits that fix or introduce a CVE.
    #[arg(long)]
    cve: bool,

    /// Hide commits the sweep settled (already applied, irrelevant).
    #[arg(long)]
    hide_settled: bool,

    /// Case-insensitive substring over sha and subject.
    #[arg(long)]
    grep: Option<String>,

    /// Only commits on or after this date (YYYY-MM-DD).
    #[arg(long)]
    since: Option<String>,

    /// Only commits before this date (YYYY-MM-DD).
    #[arg(long)]
    until: Option<String>,

    /// Only commits in these states, comma-separated labels as in the list (e.g. CVE-REV,CVE-OPEN).
    #[arg(long)]
    state: Option<String>,

    #[command(flatten)]
    compiled: crate::config::CompiledOpts,

    #[command(flatten)]
    vulns: crate::config::VulnsOpts,
}

#[derive(Args)]
struct CvesArgs {
    #[command(flatten)]
    repo: crate::config::RepoOpts,

    #[command(flatten)]
    base: crate::config::BaseOpts,

    #[command(flatten)]
    upstream: crate::config::UpstreamOpts,

    /// Results file to join (resolved as `report` resolves it when omitted).
    #[arg(long)]
    results: Option<PathBuf>,

    /// Run directory whose results are joined. Overrides --name.
    #[arg(long)]
    run_dir: Option<PathBuf>,

    /// Run name under <git-common-dir>/benos-kernel-tool/runs/.
    #[arg(long)]
    name: Option<String>,

    #[command(flatten)]
    vulns: crate::config::VulnsOpts,

    #[command(flatten)]
    compiled: crate::config::CompiledOpts,

    /// History commits below the base to examine for introducers (newest first).
    #[arg(long, default_value_t = 5000)]
    history: usize,

    /// Judge by the code instead of the history: compare the published fix of every CVE with the
    /// files as they stand in the base. Nothing is built or checked out.
    #[arg(long)]
    code: bool,
}

#[derive(Args)]
struct SusfsArgs {
    #[command(flatten)]
    repo: crate::config::RepoOpts,

    #[command(flatten)]
    susfs: crate::config::SusfsOpts,

    /// The tree to fit it to: any revision, or the version of a release merged by toboggan
    /// (5.10.276).
    #[arg(default_value = "HEAD")]
    tree: String,

    /// Where the patches go. A directory of their own in the git directory when omitted.
    #[arg(long)]
    out: Option<PathBuf>,

    /// Show the result without writing the patches, and list what is left to decide instead of
    /// asking.
    #[arg(long)]
    dry_run: bool,
}

#[derive(Args)]
struct PointReleaseArgs {
    #[command(flatten)]
    repo: crate::config::RepoOpts,

    #[command(flatten)]
    base: crate::config::BaseOpts,

    #[command(flatten)]
    upstream: crate::config::UpstreamOpts,

    /// The release to move to: a version (5.10.276), or any revision of the upstream. Its tip when
    /// omitted.
    #[arg(long)]
    to: Option<String>,

    #[command(flatten)]
    compiled: crate::config::CompiledOpts,

    /// Write the upstream commits the tree lacks to this file, as `export --list` reads them.
    #[arg(long)]
    lacking: Option<PathBuf>,

    #[command(flatten)]
    vulns: crate::config::VulnsOpts,

    /// List the releases above the tree instead: what each leaves to decide and the CVEs it closes.
    #[arg(long, conflicts_with_all = ["lacking", "merge", "to", "with"])]
    list: bool,

    /// Make the merge of the release `--to` names and keep it for `toboggan pull`. Conflicts are
    /// decided on the resolve screen. No branch moves.
    #[arg(long, requires = "to", conflicts_with = "lacking")]
    merge: bool,

    /// With --merge: make the merge anew where one is kept, and ask again for everything that was
    /// picked by hand before.
    #[arg(long, requires = "merge")]
    afresh: bool,

    /// With --merge: take back in the commits this tree reverted and the release builds on.
    #[arg(long, requires = "merge")]
    take_in: bool,

    /// With --merge: leave such reverts, and decide the places they are in on the resolve screen.
    #[arg(long, requires = "merge", conflicts_with = "take_in")]
    keep_reverts: bool,

    /// Show what the rules decide in the merge of the release `--to` names, each place with its
    /// reason and lines, and what is left. Nothing is merged.
    #[arg(long, requires = "to", conflicts_with_all = ["lacking", "merge", "with"])]
    pub rules: bool,

    /// Mend what a rule can in the kept merge of the release `--to` names, from the log of a build
    /// of it that failed. `toboggan pull` does this by itself.
    #[arg(long, value_name = "LOG", requires = "to",
          conflicts_with_all = ["lacking", "merge", "rules", "with"])]
    mend: Option<PathBuf>,

    /// Decide again what was decided by hand in the newest release merge of the work branch: the
    /// places the check doubts, or all of them when it doubts none. The new picks become a commit on
    /// top of the branch, kept for `toboggan pull`; no branch moves.
    #[arg(long, conflicts_with_all = ["list", "merge", "rules", "mend", "with", "lacking", "to"])]
    redo: bool,

    /// Check what was decided by hand in the newest release merge of the work branch: what each
    /// pick lost, and whether the other side would have been the better one. Nothing is changed.
    #[arg(long, conflicts_with_all = ["list", "merge", "rules", "mend", "with", "lacking", "to",
          "redo"])]
    picks: bool,

    /// Keep this commit, made on top of the merge (the fixes its build needs), as the merge of the
    /// release `--to` names.
    #[arg(long, requires = "to", conflicts_with_all = ["lacking", "merge"])]
    with: Option<String>,
}

#[derive(Args)]
struct RevertImpactArgs {
    /// Commits to hypothetically revert (one or more revisions).
    #[arg(required = true)]
    commits: Vec<String>,

    #[command(flatten)]
    repo: crate::config::RepoOpts,

    #[command(flatten)]
    vulns: crate::config::VulnsOpts,

    /// Directory for the throwaway work tree used by the combined-revert conflict check. Defaults beneath
    /// the git common dir.
    #[arg(long)]
    run_dir: Option<PathBuf>,
}

#[derive(Args)]
struct CompiledSetArgs {
    #[command(flatten)]
    repo: crate::config::RepoOpts,

    /// The build's output directory (Kbuild `OUT_DIR` / `O=`), holding the `.cmd` files.
    #[arg(long)]
    out_dir: PathBuf,

    /// Write the path list here instead of standard output.
    #[arg(short, long)]
    output: Option<PathBuf>,
}

#[derive(Args)]
struct IntegrateArgs {
    /// Chosen commits to stack (revisions). May be combined with --candidates / --stdin.
    commits: Vec<String>,

    #[command(flatten)]
    repo: crate::config::RepoOpts,

    #[command(flatten)]
    base: crate::config::BaseOpts,

    /// File of chosen revisions, one per line (first token per line).
    #[arg(long)]
    candidates: Option<PathBuf>,

    /// Read the chosen revision list from standard input.
    #[arg(long)]
    stdin: bool,

    /// Take the selection from a branch: every non-merge commit in base..<branch>, in order (for
    /// example the branch an export leaves).
    #[arg(long, value_name = "BRANCH")]
    stack: Option<String>,

    #[command(flatten)]
    build: crate::config::BuildOpts,

    /// Run directory for the integration work tree and logs. Defaults beneath the git common dir.
    #[arg(long)]
    run_dir: Option<PathBuf>,

    /// Name for the default run directory under <git-common-dir>/benos-kernel-tool/integrate/.
    #[arg(long, default_value = "default")]
    name: String,

    /// Build timeout in seconds.
    #[arg(long, default_value_t = 1800)]
    timeout: u64,

    /// On success, leave the validated stack as this branch in the repository.
    #[arg(long)]
    branch: Option<String>,

    /// Upstream tip defining the candidate universe. When given, a conflict or build break also lists the
    /// other commits in base..upstream touching the affected files, as possible gap-closers.
    #[arg(long)]
    upstream: Option<String>,

    /// Maximum lines kept from a failing build log as the stored error excerpt.
    #[arg(long, default_value_t = 20)]
    excerpt_lines: usize,
}

/// Parse the command line and run the selected subcommand.
pub fn main() -> Result<()> {
    use crate::events::{self, Outcome};
    use clap::{CommandFactory, FromArgMatches};
    crate::config::load();
    crate::restart::init();
    let matches = Cli::command()
        .after_help(crate::config::env_help())
        .get_matches();
    let name = matches.subcommand_name().unwrap_or("browse").to_string();
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    events::init();
    events::emit(&events::Event::Started {
        version: events::VERSION,
        command: name.clone(),
    });
    let result = dispatch(cli);
    // A command that knows its outcome has reported it; otherwise the return value decides.
    match &result {
        Ok(()) => events::finish(Outcome::Ok, None, format!("{name}: done"), None, None, None),
        Err(e) => events::finish(Outcome::Failed, None, format!("{e:#}"), None, None, None),
    }
    result
}

fn dispatch(cli: Cli) -> Result<()> {
    match cli.command {
        None => browse_cmd(cli.browse),
        Some(Command::Browse(a)) => browse_cmd(a),
        Some(Command::Run(a)) => run(a),
        Some(Command::Report(a)) => report(a),
        Some(Command::List(a)) => list(a),
        Some(Command::RevertImpact(a)) => revert_impact(a),
        Some(Command::CompiledSet(a)) => compiled_set(a),
        Some(Command::Integrate(a)) => integrate_cmd(a),
        Some(Command::Export(a)) => export_cmd(a),
        Some(Command::Cves(a)) => cves_cmd(a),
        Some(Command::PointRelease(a)) => point_release_cmd(a),
        Some(Command::Susfs(a)) => susfs_cmd(a),
        Some(Command::Pending(a)) => pending_cmd(a),
        Some(Command::Overview(a)) => overview_cmd(a),
        Some(Command::Squish(a)) => squish_cmd(a),
        Some(Command::Merge(a)) => merge_cmd(a),
        Some(Command::Pull(a)) => pull_cmd(a),
        Some(Command::Undo(a)) => undo_cmd(a),
        Some(Command::Restore(a)) => restore_cmd(a),
        Some(Command::LeaveOut(a)) => leave_out_cmd(a),
        Some(Command::PutBack(a)) => put_back_cmd(a),
        Some(Command::Verdict(a)) => verdict_cmd(a),
        Some(Command::Refs(a)) => refs_cmd(a),
        Some(Command::Resolve(a)) => resolve_cmd(a),
        Some(Command::BuildSafe(a)) => build_safe_cmd(a),
        Some(Command::Secure(a)) => secure_cmd(a),
        Some(Command::Worker(a)) => {
            let reply = crate::control::send(&a.repo.resolve()?, &a.command)?;
            println!("{}", serde_json::to_string(&reply.status)?);
            Ok(())
        }
        Some(Command::Restart) => crate::restart::restart_all(),
        Some(Command::Reset(a)) => crate::reset::run(&crate::reset::Options {
            repo: a.repo.resolve()?,
            dry_run: a.dry_run,
            yes: a.yes,
        }),
    }
}

fn parse_disk_min(s: &str) -> std::result::Result<u64, String> {
    crate::config::parse_size(s).ok_or_else(|| format!("not a size (like 20G): {s}"))
}

fn secure_cmd(a: SecureArgs) -> Result<()> {
    use crate::config::{self, Role};
    if a.stage {
        let (branch, n) = crate::secure::stage(&a.repo.resolve()?)?;
        println!("{branch}: {n} commit(s) staged from the secure stack");
        return Ok(());
    }
    config::set_role(Role::Background);
    if let Some(n) = a.cores.filter(|&n| n > 0) {
        config::set_cores(Role::Background, n);
    }
    let repo = a.repo.resolve()?;
    let mut base = a.base.base;
    if let Some(r) = crate::restart::resumed() {
        // The base has moved on with the followed ref; without one it is the base as it was.
        if let Some(now) = a.follow.clone().or_else(|| r.base.clone()) {
            base = now;
        }
        if r.paused {
            crate::build::pause();
        }
    }
    let base =
        crate::work::resolve(&repo, &base).with_context(|| format!("resolving base {base}"))?;
    crate::restart::allow(true);
    let cfg = crate::secure::Config {
        repo,
        base_rev: base.clone(),
        upstream: a.upstream.upstream,
        vulns_dir: absolute(&a.vulns.require()?)?,
        compiled_set: a
            .compiled
            .compiled_set
            .as_deref()
            .map(absolute)
            .transpose()?,
        build_cmd: a.build.require_cmd()?,
        build_dir: a.build.build_dir,
        chunk: a.chunk,
        cores: config::configured_cores(Role::Background),
        timeout: Duration::from_secs(a.timeout),
        follow: a.follow,
        once: a.once,
        first_scan: !a.no_first_scan,
        disk_min: a.disk_min.filter(|&b| b > 0),
        vulns_pull: Duration::from_secs(a.vulns_pull),
        upstream_fetch: Duration::from_secs(a.upstream_fetch),
    };
    crate::secure::run(&cfg)?;
    crate::restart::exec_if_stopped(&base)
}

/// The `secure` arguments the browser and `-d` start the worker with.
pub fn secure_args(
    base: &str,
    upstream: &str,
    vulns: &Path,
    compiled: Option<&Path>,
    build_cmd: &str,
    build_dir: Option<&Path>,
    cores: Option<usize>,
    follow: Option<&str>,
) -> Vec<String> {
    let mut v = vec![
        "--base".to_string(),
        base.to_string(),
        "--upstream".to_string(),
        upstream.to_string(),
        "--vulns-dir".to_string(),
        vulns.to_string_lossy().into_owned(),
        "--build-cmd".to_string(),
        build_cmd.to_string(),
    ];
    if let Some(c) = compiled {
        v.extend([
            "--compiled-set".to_string(),
            c.to_string_lossy().into_owned(),
        ]);
    }
    if let Some(d) = build_dir {
        v.extend(["--build-dir".to_string(), d.to_string_lossy().into_owned()]);
    }
    if let Some(n) = cores {
        v.extend(["--cores".to_string(), n.to_string()]);
    }
    if let Some(f) = follow {
        v.extend(["--follow".to_string(), f.to_string()]);
    }
    v
}

/// The ref the worker follows for a browser opened on `base`: the integrated chain when the browser
/// started on it, else `base` as given when it is a ref (not a sha); none with --hard-base on a
/// sha.
fn follow_ref(base: &str, on_chain: bool) -> Option<String> {
    if on_chain {
        return Some(crate::gate::ns::full(crate::gate::ns::CHAIN));
    }
    let is_sha = base.len() >= 7 && base.chars().all(|c| c.is_ascii_hexdigit());
    (!is_sha).then(|| base.to_string())
}

fn squish_cmd(a: SquishArgs) -> Result<()> {
    let repo = a.repo.resolve()?;
    let repo_for_skip = repo.clone();
    // An integrate leaves per-commit records and has its report beside them; the preview's squish
    // has neither.
    let (kind, report) = match &a.records {
        Some(d) => ("integrate", d.join("report.txt")),
        None => ("squish", squish::preview_report(&repo)?),
    };
    crate::job::begin(crate::job::Job {
        repo: repo.clone(),
        kind,
        report,
        marker: None,
    });
    let mut cfg = squish::Config {
        base: if a.base == "HEAD" {
            crate::work::rev(&repo)
        } else {
            a.base
        },
        repo,
        branches: a.branches,
        into: a.into,
        order: if a.right_to_left {
            squish::Order::RightToLeft
        } else {
            squish::Order::LeftToRight
        },
        max_unique: a.max_unique,
        include_divergent: a.include_divergent,
        build_cmd: if a.no_build {
            None
        } else {
            a.build.build_cmd.filter(|c| !c.trim().is_empty())
        },
        build_dir: a.build.build_dir,
        timeout: Duration::from_secs(a.timeout),
        keep_going: a.keep_going,
        records_dir: a.records,
        max_excerpt_lines: a.excerpt_lines,
        skip: if a.skip_approved {
            crate::merge::approved_drops(&repo_for_skip)
        } else {
            Default::default()
        },
        notes: Vec::new(),
    };
    if a.dry_run {
        print!("{}", squish::render_plan(&squish::plan(&cfg)?));
        println!(
            "
(dry run: nothing written)"
        );
        return Ok(());
    }
    cfg.notes = guard_reopened(&cfg.repo, &a.vulns)?;
    let out = squish::run(&cfg)?;
    print!(
        "
{}",
        squish::render(&out)
    );
    if cfg.keep_going {
        for b in squish::retire_replaced(&cfg.repo, &out)? {
            println!("squish: {b} replaced, retired to the attic");
        }
    }
    println!("report: {}", out.report.display());
    squish::finish_event(&out);
    if out.halt.is_some() {
        std::process::exit(1);
    }
    Ok(())
}

fn overview_cmd(a: OverviewArgs) -> Result<()> {
    let repo = a.repo.resolve()?;
    let origin = (a.base.base != "HEAD").then_some(a.base.base.as_str());
    print!("{}", crate::overview::gather(&repo, origin)?.render());
    Ok(())
}

fn pending_cmd(a: PendingArgs) -> Result<()> {
    let repo = a.repo.resolve()?;
    let into_sha = crate::work::resolve(&repo, &a.into)?;
    let into = if a.into == "HEAD" {
        crate::work::label(&repo)
    } else {
        a.into.clone()
    };
    let p = pending::scan(&repo, &into_sha, &a.branches)?;
    let text = pending::render(&p, &into, &into_sha);
    let picks = p.picks().count();
    let reverts = p
        .entries
        .iter()
        .filter(|e| e.source.is_some() && e.direction == git::Direction::Revert)
        .count();
    let own = p.entries.iter().filter(|e| e.source.is_none()).count();
    match &a.out {
        Some(path) => {
            std::fs::write(path, &text).with_context(|| format!("writing {}", path.display()))?;
            eprintln!(
                "{picks} pick(s), {reverts} revert(s), {own} commit(s) without an upstream source, \
                 from {} branch(es), written to {}",
                p.branches.len(),
                path.display()
            );
        }
        None => print!("{text}"),
    }
    Ok(())
}

/// `cves --code`: every CVE's fix against the base's code (`code_check`).
/// The files the build compiles, for a check of the tree at `base`: the configured set, else that of
/// the run kept for the base.
fn compiled_for(
    repo: &Path,
    base: &str,
    configured: Option<PathBuf>,
) -> Result<Option<std::collections::HashSet<String>>> {
    // With none configured, the set of the run kept for this base, as in the browser.
    let compiled = match configured {
        Some(p) => Some(p),
        None => base_run(repo, base)?.and_then(|r| Some(r.parent()?.join("compiled.txt"))),
    };
    Ok(
        match compiled.filter(|p| candidates::compiled_set_present(p)) {
            Some(p) => {
                eprintln!("compiled set {}", p.display());
                Some(candidates::load_compiled_set(&p)?)
            }
            None => {
                eprintln!(
                    "no usable compiled set: commits to code that is not built are listed too"
                );
                None
            }
        },
    )
}

/// The releases above the work branch: list them, or merge one for `pull`.
fn releases_cmd(repo: &Path, a: &PointReleaseArgs) -> Result<()> {
    use crate::release::{self, Merged};
    if let (Some(log), Some(to)) = (&a.mend, a.to.as_deref()) {
        let log = std::fs::read(log).with_context(|| format!("reading {}", log.display()))?;
        let name = release::ref_name(to);
        match release::mend(repo, &name, &String::from_utf8_lossy(&log))? {
            Some((sha, done)) => {
                done.iter().for_each(|l| println!("{l}\n"));
                println!("{name} is now {}", git::short(&sha));
                println!(
                    "line by line: {}",
                    release::report_path(repo, to)?.display()
                );
            }
            None => println!("no rule answers for the errors of this build"),
        }
        return Ok(());
    }
    let work = crate::work::head(repo)?;
    let (upstream, _) = git::resolve_upstream(repo, &a.upstream.upstream)?;
    let index = match &a.vulns.vulns_dir {
        Some(d) => Some(annotate::CveIndex::build(d)?),
        None => None,
    };
    let base = crate::work::base_of(repo, &work)?;
    let compiled = compiled_for(repo, &base, a.compiled.compiled_set.clone())?;
    let given = release::Given {
        cves: index.as_ref(),
        compiled: compiled.as_ref(),
    };
    eprintln!("looking at the releases of {upstream}");
    let all = match a.to.as_deref() {
        Some(to) => release::upto(repo, &work, &upstream, given, to)?,
        None => release::list(repo, &work, &upstream, given)?,
    };
    let Some(to) = a.to.as_deref() else {
        print!("{}", all.text());
        return Ok(());
    };
    let one = all.find(to)?;
    if a.merge && !a.afresh && release::ready(repo, &work, one)?.is_some() {
        println!("{to} was merged before and that merge is used; --afresh makes it anew");
    }
    if a.rules {
        print!("{}", release::preview(repo, &all, one, given)?);
        return Ok(());
    }
    let kept = match &a.with {
        Some(rev) => release::adopt(repo, &work, one, rev)?,
        None if !one.reverts.is_empty() && !a.take_in && !a.keep_reverts => {
            println!(
                "{to} builds on what this tree reverted: {}.\nWith --take-in it is taken back in, \
                 each in a commit of its own; with --keep-reverts the places go to the resolve \
                 screen. Nothing was merged.",
                one.reverted()
            );
            std::process::exit(1);
        }
        None => match release::merge(
            repo,
            &all,
            one,
            given,
            release::Wish {
                take_in: a.take_in,
                afresh: a.afresh,
            },
        )? {
            Merged::Kept(name) => name,
            Merged::Open(f) => {
                println!("{}", f.message(to));
                std::process::exit(1);
            }
        },
    };
    let report = release::report_path(repo, to)?;
    if std::fs::metadata(&report).is_ok_and(|m| m.len() > 0) {
        println!("what the rules decided, line by line: {}", report.display());
    }
    println!("{to} is merged as {kept}; no branch moved. Build it and move onto it with\n");
    println!("  toboggan pull {kept}");
    Ok(())
}

/// `--picks` and `--redo`: the newest release merge of the work branch.
fn past_release(repo: &Path, a: &PointReleaseArgs) -> Result<()> {
    use crate::release::{self, Merged};
    let index = match &a.vulns.vulns_dir {
        Some(d) => Some(annotate::CveIndex::build(d)?),
        None => None,
    };
    let head = crate::work::head(repo)?;
    let Some(past) = release::past(repo, &head)? else {
        println!("nothing was decided by hand in a release merge of this branch");
        return Ok(());
    };
    if a.picks {
        println!("{} ({}):\n", past.version, git::short(&past.merge));
        for l in crate::picks::report(&past.picks(repo, &head, index.as_ref())?) {
            println!("{l}");
        }
        return Ok(());
    }
    match release::again(repo, &past, &head, index.as_ref())? {
        Merged::Kept(name) => {
            println!("the new picks are kept as {name}; no branch moved. Build and move with\n");
            println!("  toboggan pull {name}");
        }
        Merged::Open(f) => {
            println!("{}", f.message(&past.version));
            std::process::exit(1);
        }
    }
    Ok(())
}

fn point_release_cmd(a: PointReleaseArgs) -> Result<()> {
    let repo = a.repo.resolve()?;
    if a.redo || a.picks {
        return past_release(&repo, &a);
    }
    if a.list || a.merge || a.rules || a.mend.is_some() || a.with.is_some() {
        return releases_cmd(&repo, &a);
    }
    let base = crate::work::resolve_base(&repo, &a.base.base)
        .with_context(|| format!("resolving base {}", a.base.base))?;
    let set = compiled_for(&repo, &base, a.compiled.compiled_set)?;
    let (upstream, _) = git::resolve_upstream(&repo, &a.upstream.upstream)?;
    let to = a.to.as_deref();
    let plan = crate::point_release::plan(&repo, &base, &upstream, to, set.as_ref())?;
    print!("{}", plan.text());
    if let Some(path) = a.lacking {
        std::fs::write(&path, plan.list())
            .with_context(|| format!("writing {}", path.display()))?;
        eprintln!("list of the commits the tree lacks: {}", path.display());
    }
    Ok(())
}

fn susfs_cmd(a: SusfsArgs) -> Result<()> {
    use crate::susfs;
    let repo = a.repo.resolve()?;
    let dir = a.susfs.susfs_dir.with_context(|| {
        let key = crate::config::key::SUSFS_DIR;
        format!("a susfs4ksu checkout is required: --susfs-dir or {key}")
    })?;
    let patch = susfs::patch_in(&dir)?;
    let release = crate::release::ref_name(&a.tree);
    let rev = match git::ref_value(&repo, &release)? {
        Some(sha) => sha,
        None => git::resolve(&repo, &a.tree)?,
    };
    let ask = |s: &crate::resolve::Session| {
        crate::resolve::decide(
            s,
            &s.files,
            &format!("tree {}", git::short(&rev)),
            "SUSFS",
            None,
        )
    };
    let screen = !a.dry_run && std::io::IsTerminal::is_terminal(&std::io::stdout());
    let fit = susfs::fit_with(&repo, &rev, &patch, screen.then_some(&ask))?;
    print!("{}", fit.text());
    if !fit.present && !a.dry_run {
        let out = match a.out {
            Some(d) => std::path::absolute(d)?,
            None => susfs::out_dir(&repo, &fit.version)?,
        };
        fit.write(&out)?;
        println!(
            "\nsettings for the kernel build script:\n\n{}",
            fit.settings(&out)
        );
    }
    if !fit.done() {
        std::process::exit(1);
    }
    Ok(())
}

fn cves_code(a: CvesArgs) -> Result<()> {
    let repo = a.repo.resolve()?;
    let base = crate::work::resolve_base(&repo, &a.base.base)
        .with_context(|| format!("resolving base {}", a.base.base))?;
    let set = compiled_for(&repo, &base, a.compiled.compiled_set)?;
    let vulns = a.vulns.require()?;
    let upstream = &a.upstream.upstream;
    let all = crate::code_check::run(&repo, &base, upstream, &vulns, set.as_ref())?;
    report::print_code_check(&repo, &base, &all)
}

fn cves_cmd(a: CvesArgs) -> Result<()> {
    if a.code {
        return cves_code(a);
    }
    let repo = a.repo.resolve()?;
    let results_path = resolve_join(&repo, a.results, a.run_dir, a.name.as_deref())?;
    let mut cat = catalog::Catalog::open(
        &repo,
        &a.base.base,
        &a.upstream.upstream,
        results_path.as_deref(),
    )?;
    cat.load_history(a.history)?;
    let vulns = a.vulns.require()?;
    enrich(&mut cat, a.compiled.compiled_set.as_deref(), Some(&vulns))?;
    // Relevance of rows without a record is read from git, for the rows the census reports on.
    if cat.has_compiled() {
        let cve_rows: Vec<usize> = (0..cat.rows.len())
            .filter(|&i| cat.rows[i].introduces_cve() || cat.rows[i].fixes_cve())
            .collect();
        for i in cve_rows {
            cat.resolve_relevance(i);
        }
    }
    // The survey covers the whole history, beyond the rows read above.
    let survey = crate::survey::run(&repo, &cat.base, &cat.upstream, cat.cve_index());
    for n in &survey.notes {
        eprintln!("survey: {n}");
    }
    cat.apply_survey(survey);
    report::print_cves(&cat);
    Ok(())
}

fn export_cmd(a: ExportArgs) -> Result<()> {
    use crate::git::Direction;
    let repo = a.repo.resolve()?;
    let item = |sha: &str, direction| export::Item {
        sha: sha.to_string(),
        direction,
        note: None,
    };
    let mut items: Vec<export::Item> = a.picks.iter().map(|s| item(s, Direction::Pick)).collect();
    items.extend(a.reverts.iter().map(|s| item(s, Direction::Revert)));
    if let Some(file) = &a.list {
        let text =
            std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or("").trim();
            let mut words = line.split_whitespace();
            match (words.next(), words.next()) {
                (None, _) => {}
                (Some("pick"), Some(rev)) => items.push(item(rev, Direction::Pick)),
                (Some("revert"), Some(rev)) => items.push(item(rev, Direction::Revert)),
                (Some(rev), _) => items.push(item(rev, Direction::Pick)),
            }
        }
    }
    if items.is_empty() {
        bail!("nothing to export: give revisions to pick, --revert <rev>, or --list <file>");
    }
    let cves = match &a.vulns.vulns_dir {
        Some(dir) => Some(
            annotate::CveIndex::build(dir)
                .with_context(|| format!("building CVE index from {}", dir.display()))?,
        ),
        None => None,
    };
    let out_dir = a
        .out
        .unwrap_or_else(|| export::stamped_dir(&a.patches.patch_dir));
    let branch = if a.no_branch || a.independent {
        None
    } else {
        Some(a.branch.unwrap_or_else(|| export::default_branch(&out_dir)))
    };
    let mut may_reopen = std::collections::HashSet::new();
    if a.reopen {
        for i in &items {
            may_reopen.insert(git::resolve(&repo, &i.sha)?);
        }
    }
    let cfg = export::Config {
        may_reopen,
        repo,
        base: a.base.base,
        items,
        out_dir,
        independent: a.independent,
        cves,
        branch,
    };
    let e = export::run(&cfg)?;
    print!("{}", export::summary_text(&e, cfg.independent));
    println!("patches: {}", e.out_dir.display());
    Ok(())
}

/// Resolve the results file a browser or list joins: an explicit file, then a run directory, then a
/// named run, otherwise the most recent run (none when the repository has no runs).
fn resolve_join(
    repo: &Path,
    results: Option<PathBuf>,
    run_dir: Option<PathBuf>,
    name: Option<&str>,
) -> Result<Option<PathBuf>> {
    Ok(if let Some(p) = results {
        Some(p)
    } else if let Some(dir) = run_dir {
        Some(dir.join("results.jsonl"))
    } else if let Some(name) = name {
        Some(default_run_dir(repo, name)?.join("results.jsonl"))
    } else {
        resolve_latest_results(repo).ok()
    })
}

/// Load the optional relevance and CVE layers onto a catalog: a compiled set (skipped with a note when
/// the file is missing or empty) and a CVE index (which adds to the CVE lists of every row, swept or
/// not). With both, the relevance of the upstream CVE fixes is settled, since an introduced CVE whose
/// every fix touches no compiled file is not in the build.
/// Load the compiled set and CVE index into `cat`. Returns whether a vulns path was given whose
/// index holds no records (a wrong path).
fn enrich(
    cat: &mut catalog::Catalog,
    compiled: Option<&Path>,
    vulns: Option<&Path>,
) -> Result<bool> {
    let mut empty = false;
    if let Some(path) = compiled {
        if candidates::compiled_set_present(path) {
            cat.set_compiled(candidates::load_compiled_set(path)?);
        } else {
            eprintln!(
                "compiled set {} missing, empty or without drivers; relevance unknown",
                path.display()
            );
        }
    }
    if let Some(dir) = vulns {
        eprintln!("indexing CVEs from {} ...", dir.display());
        let idx = {
            let _busy = crate::busy::Line::start("indexing CVEs");
            annotate::CveIndex::build(dir)
                .with_context(|| format!("building CVE index from {}", dir.display()))?
        };
        let (f, i) = idx.len();
        empty = f == 0 && i == 0;
        if empty {
            eprintln!(
                "warning: no CVE records under {} (expected the kernel.org vulns repository or \
                 its cve/ folder); no CVE states will show",
                dir.display()
            );
        }
        let _busy = crate::busy::Line::start("matching CVEs to commits");
        cat.set_cve_index(idx)?;
        let fixes: Vec<usize> = (0..cat.base_index)
            .filter(|&i| cat.rows[i].fixes_cve())
            .collect();
        cat.resolve_relevance_many(&fixes);
    }
    Ok(empty)
}

fn browse_cmd(a: BrowseArgs) -> Result<()> {
    let repo = a.repo.resolve()?;
    // A chain of integrated batches ahead of the base is where work continues: the base moves to
    // its tip, and with no run chosen the verdicts come from the run kept for that tip.
    let chain = if a.chain && !a.hard_base {
        crate::merge::chain_head(&repo, &a.base.base)?
    } else {
        None
    };
    let explicit = a.results.is_some() || a.run_dir.is_some() || a.name.is_some();
    let base = match &chain {
        Some(tip) => tip.clone(),
        None if a.base.base == "HEAD" => {
            // Reading HEAD first repairs a checkout of a deleted tool branch (`gate::restore_head`).
            git::head(&repo)?;
            crate::work::rev(&repo)
        }
        None => a.base.base.clone(),
    };
    let note = chain.as_ref().map(|tip| {
        format!(
            "continuing on the integrated chain {} at {} (ahead of {}) as --chain asked; 'M' merges \
             the chain",
            crate::merge::CHAIN,
            crate::git::short(tip),
            a.base.base
        )
    });
    // A merge is not a base of its own (`work::base_of`). Verdicts an earlier version swept against
    // one hold for the commit it stands for, whose tree is the same.
    let base = match git::resolve(&repo, &base) {
        Ok(tip) => match crate::work::base_of(&repo, &tip)? {
            real if real != tip => {
                if let Err(e) = crate::pull::adopt_run(&repo, &tip, &real) {
                    eprintln!("warning: verdicts of the merge {tip} not carried over: {e:#}");
                }
                real
            }
            _ => base,
        },
        Err(_) => base,
    };
    let results_path = match &chain {
        Some(tip) if !explicit => Some(
            git::common_dir(&repo)?
                .join("benos-kernel-tool")
                .join("runs")
                .join(crate::merge::run_name_for(tip))
                .join("results.jsonl"),
        ),
        // With no run named, the run kept for this base (`base-<sha12>`, which a sweep from the
        // browser makes when the base has moved) comes before `default` and the newest run: their
        // verdicts may belong to another base.
        _ if !explicit && base_run(&repo, &base)?.as_deref().is_some_and(Path::exists) => {
            base_run(&repo, &base)?
        }
        _ => resolve_join(&repo, a.results, a.run_dir, a.name.as_deref())?,
    };
    let label = match &results_path {
        Some(p) => p
            .parent()
            .and_then(|d| d.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| p.display().to_string()),
        None => "no run".to_string(),
    };
    let mut cat = {
        let _busy = (!a.daemon).then(|| crate::busy::Line::start("reading the commit list"));
        catalog::Catalog::open(
            &repo,
            &base,
            &a.upstream.for_browser(&repo),
            results_path.as_deref(),
        )?
    };
    // The compiled-set path is made absolute against the launch directory, so the sweep child and
    // the notes shown in the browser name the same file. With none configured, the joined run's own
    // `compiled.txt` is used; a sweep from the browser generates it there.
    let compiled_path = match &a.compiled.compiled_set {
        Some(p) => Some(absolute(p)?),
        None => results_path
            .as_deref()
            .and_then(Path::parent)
            .map(|d| d.join("compiled.txt")),
    };
    if a.daemon {
        let (Some(vulns), Some(cmd)) = (&a.vulns.vulns_dir, &a.build.build_cmd) else {
            bail!(
                "the secure worker needs a vulns checkout and a build command (BKT_VULNS_DIR, \
                 BKT_BUILD_CMD)"
            );
        };
        if let Some((pid, b)) = crate::secure::running(&repo) {
            println!(
                "a secure worker is already running (pid {pid}, base {})",
                crate::git::short(&b)
            );
            return Ok(());
        }
        let args = secure_args(
            &cat.base,
            &cat.upstream_name,
            &absolute(vulns)?,
            compiled_path.as_deref(),
            cmd,
            a.build.build_dir.as_deref(),
            a.bg_cores.filter(|&n| n > 0),
            follow_ref(&a.base.base, chain.is_some()).as_deref(),
        );
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("toboggan"));
        let mut full = vec!["--repo".to_string(), repo.to_string_lossy().into_owned()];
        full.extend(args);
        let (mut child, unit) = crate::secure::spawn_detached(&exe, &repo, &full)?;
        let how = match unit {
            Some(unit) => {
                let st = child.wait()?;
                if !st.success() {
                    bail!(
                        "systemd-run could not start unit {unit} ({st}); BKT_DETACH=plain starts \
                         the worker without systemd"
                    );
                }
                format!("user unit {unit}")
            }
            None => format!("pid {}", child.id()),
        };
        println!(
            "secure worker started ({how}); log {}, report {}",
            crate::secure::dir(&repo)?.join("worker.log").display(),
            crate::secure::dir(&repo)?.join("report.txt").display()
        );
        return Ok(());
    }
    // The browser takes the screen, so a vulns path without records is said in its status line.
    let empty_vulns = enrich(
        &mut cat,
        compiled_path.as_deref(),
        a.vulns.vulns_dir.as_deref(),
    )?;
    let note = if empty_vulns {
        Some(format!(
            "no CVE records under {} (BKT_VULNS_DIR): no CVE states, no yellow bar",
            a.vulns.vulns_dir.as_deref().unwrap().display()
        ))
    } else if let Some(p) = compiled_path
        .as_deref()
        .filter(|p| candidates::compiled_set_incomplete(p))
    {
        Some(format!(
            "{} lists no drivers and is not used: relevance is unknown until the next sweep (S) \
             makes it again",
            p.display()
        ))
    } else {
        note
    };
    let opts = browse::Options {
        patch_dir: a.patches.patch_dir,
        vulns_dir: a.vulns.vulns_dir,
        build_cmd: a.build.build_cmd,
        build_dir: a.build.build_dir,
        compiled_set: compiled_path,
        note,
        compiled_in_run: a.compiled.compiled_set.is_none(),
        bg_cores: a.bg_cores.filter(|&n| n > 0),
        follow: follow_ref(&a.base.base, chain.is_some()),
        start_compiled: a.start_filter == "compiled",
        origin: (a.base.base != "HEAD").then(|| a.base.base.clone()),
    };
    browse::run(cat, label, opts)
}

/// `<runs>/base-<sha12>/results.jsonl` for `base` resolved in `repo`.
fn base_run(repo: &Path, base: &str) -> Result<Option<PathBuf>> {
    let Ok(sha) = git::resolve(repo, base) else {
        return Ok(None);
    };
    Ok(Some(
        git::common_dir(repo)?
            .join("benos-kernel-tool")
            .join("runs")
            .join(crate::merge::run_name_for(&sha))
            .join("results.jsonl"),
    ))
}

/// `p` as an absolute path: unchanged when already absolute, else joined to the current directory.
/// The file need not exist.
fn absolute(p: &Path) -> Result<PathBuf> {
    if p.is_absolute() {
        Ok(p.to_path_buf())
    } else {
        Ok(std::env::current_dir()
            .context("reading the current directory")?
            .join(p))
    }
}

fn integrate_cmd(a: IntegrateArgs) -> Result<()> {
    use std::io::Read;
    let repo = a.repo.resolve()?;

    let mut revs: Vec<String> = a.commits.clone();
    let push_lines = |text: &str, revs: &mut Vec<String>| {
        let mut reverts = 0;
        for line in text.lines() {
            if let Some(rev) = candidates::list_pick(line, &mut reverts) {
                revs.push(rev.to_string());
            }
        }
        if reverts > 0 {
            eprintln!(
                "[candidates] {reverts} `revert` line(s) skipped; integrate stacks picks only"
            );
        }
    };
    if let Some(file) = &a.candidates {
        let text = std::fs::read_to_string(file)
            .with_context(|| format!("reading candidate list {}", file.display()))?;
        push_lines(&text, &mut revs);
    }
    if a.stdin {
        let mut s = String::new();
        std::io::stdin()
            .read_to_string(&mut s)
            .context("reading candidate list from stdin")?;
        push_lines(&s, &mut revs);
    }
    if let Some(branch) = &a.stack {
        let mut stack = git::log_range(&repo, &format!("{}..{branch}", a.base.base))?;
        if stack.is_empty() {
            bail!("--stack {branch}: no commits in {}..{branch}", a.base.base);
        }
        stack.reverse();
        revs.extend(stack.into_iter().map(|c| c.commit.sha));
    }
    if revs.is_empty() {
        bail!(
            "no commits given; pass revisions, --candidates <file>, --stdin, or --stack <branch>"
        );
    }

    let run_dir = match a.run_dir {
        Some(d) => d,
        None => git::common_dir(&repo)?
            .join("benos-kernel-tool")
            .join("integrate")
            .join(&a.name),
    };

    let cfg = integrate::IntegrateConfig {
        repo,
        base_rev: a.base.base,
        candidates: revs,
        build_cmd: a.build.require_cmd()?,
        build_dir: a.build.build_dir,
        run_dir,
        timeout: Duration::from_secs(a.timeout),
        branch: a.branch,
        upstream: a.upstream,
        max_excerpt_lines: a.excerpt_lines,
        stack: a.stack,
    };
    integrate::run(&cfg)
}

fn compiled_set(a: CompiledSetArgs) -> Result<()> {
    let paths = compiled::generate(&a.repo.repo, &a.out_dir)?;
    match &a.output {
        Some(p) => {
            std::fs::write(p, format!("{}\n", paths.join("\n")))
                .with_context(|| format!("writing {}", p.display()))?;
            eprintln!("compiled-set: {} paths -> {}", paths.len(), p.display());
        }
        None => {
            for p in &paths {
                println!("{p}");
            }
            eprintln!("compiled-set: {} paths", paths.len());
        }
    }
    Ok(())
}

fn revert_impact(a: RevertImpactArgs) -> Result<()> {
    let repo = a.repo.resolve()?;
    let cve_index = match &a.vulns.vulns_dir {
        Some(dir) => {
            let idx = annotate::CveIndex::build(dir)
                .with_context(|| format!("building CVE index from {}", dir.display()))?;
            Some(idx)
        }
        None => None,
    };
    revert::run(&repo, &a.commits, cve_index.as_ref(), a.run_dir)
}

fn list(a: ListArgs) -> Result<()> {
    let repo = a.repo.resolve()?;
    let results_path = resolve_join(&repo, a.results, a.run_dir, a.name.as_deref())?;
    let date = |s: &Option<String>, flag: &str| -> Result<Option<i64>> {
        match s {
            Some(v) => catalog::parse_date(v)
                .map(Some)
                .ok_or_else(|| anyhow::anyhow!("{flag} takes a date as YYYY-MM-DD, not '{v}'")),
            None => Ok(None),
        }
    };
    let filter = catalog::Filter {
        status: match a.status.as_str() {
            "all" => catalog::StatusFilter::All,
            "actionable" => catalog::StatusFilter::Actionable,
            "builds" => catalog::StatusFilter::Builds,
            "conflict" => catalog::StatusFilter::Conflict,
            other => bail!("--status takes all, actionable, builds, or conflict, not '{other}'"),
        },
        cve_only: a.cve,
        hide_settled: a.hide_settled,
        relevant_only: false,
        only: None,
        states: match &a.state {
            None => None,
            Some(list) => {
                let mut set = std::collections::BTreeSet::new();
                for w in list.split(',') {
                    match catalog::State::parse(w) {
                        Some(st) => {
                            set.insert(st);
                        }
                        None => bail!(
                            "--state: unknown state '{w}'; use labels as in the list (CVE-REV, \
                             CVE-OPEN, CVE-FIX, CVE-OK, green, conflict, breaks, -, tree, irrel, error)"
                        ),
                    }
                }
                Some(set)
            }
        },
        text: a.grep,
        since: date(&a.since, "--since")?,
        until: date(&a.until, "--until")?,
    };

    let mut cat = catalog::Catalog::open(
        &repo,
        &a.base.base,
        &a.upstream.upstream,
        results_path.as_deref(),
    )?;
    enrich(
        &mut cat,
        a.compiled.compiled_set.as_deref(),
        a.vulns.vulns_dir.as_deref(),
    )?;
    if !a.all {
        cat.load_history(a.below.clamp(1, catalog::HISTORY_CHUNK))?;
    }
    report::print_catalog(
        &cat,
        &filter,
        results_path.as_deref(),
        a.all,
        a.above,
        a.below,
    );
    Ok(())
}

/// The default run directory for a repository and run name.
fn default_run_dir(repo: &Path, name: &str) -> Result<PathBuf> {
    Ok(git::common_dir(repo)?
        .join("benos-kernel-tool")
        .join("runs")
        .join(name))
}

fn report(a: ReportArgs) -> Result<()> {
    // Explicit file wins; then an explicit run directory; then a named run; otherwise the most recent
    // run under the repository's runs directory, falling back to `default`.
    let results_path = if let Some(p) = a.results {
        p
    } else if let Some(dir) = a.run_dir {
        dir.join("results.jsonl")
    } else {
        let repo = a.repo.resolve()?;
        if let Some(name) = &a.name {
            default_run_dir(&repo, name)?.join("results.jsonl")
        } else {
            resolve_latest_results(&repo)?
        }
    };
    if !results_path.exists() {
        bail!(
            "no results at {}; run a sweep first, or pass the results file or --run-dir",
            results_path.display()
        );
    }
    report::print(&results_path)
}

/// The results file of the most recently modified run, or the `default` run when present. Used when
/// `report` is given no file, run directory, or name.
fn resolve_latest_results(repo: &Path) -> Result<PathBuf> {
    let runs = git::common_dir(repo)?
        .join("benos-kernel-tool")
        .join("runs");
    let default = runs.join("default").join("results.jsonl");
    if default.exists() {
        return Ok(default);
    }
    let mut newest: Option<(std::time::SystemTime, PathBuf)> = None;
    if let Ok(entries) = std::fs::read_dir(&runs) {
        for entry in entries.flatten() {
            let candidate = entry.path().join("results.jsonl");
            if let Ok(meta) = std::fs::metadata(&candidate) {
                let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
                if newest.as_ref().map(|(t, _)| mtime > *t).unwrap_or(true) {
                    newest = Some((mtime, candidate));
                }
            }
        }
    }
    newest.map(|(_, p)| p).ok_or_else(|| {
        anyhow::anyhow!(
            "no runs found under {}; run a sweep first, or pass the results file or --run-dir",
            runs.display()
        )
    })
}

fn run(a: RunArgs) -> Result<()> {
    let repo = a.repo.resolve()?;
    let run_dir = match a.run_dir {
        Some(d) => d,
        None => default_run_dir(&repo, &a.name)?,
    };
    crate::job::begin(crate::job::Job {
        repo: repo.clone(),
        kind: "sweep",
        report: spine::sweep_report(&run_dir),
        marker: a.pending_marker,
    });

    let resumed = crate::restart::resumed();
    let base = resumed.and_then(|r| r.base.clone()).unwrap_or(a.base.base);
    let base =
        crate::work::resolve(&repo, &base).with_context(|| format!("resolving base {base}"))?;
    // Candidates read from standard input cannot be read again.
    if !a.stdin {
        crate::restart::allow(true);
    }

    let mut candidates = if let Some(tip) = &a.range {
        candidates::from_range(&repo, &base, tip)?
    } else if let Some(file) = &a.candidates {
        candidates::from_revs(&repo, candidates::RevSource::File(file.clone()))?
    } else if a.stdin {
        candidates::from_revs(&repo, candidates::RevSource::Stdin)?
    } else {
        bail!("one of --range, --candidates, or --stdin is required");
    };

    // A redo sweep classifies everything it is given; what it did before it restarted itself stands.
    if let Some(sha) = resumed.and_then(|r| r.after.as_ref()).filter(|_| a.redo) {
        if let Some(i) = candidates.iter().position(|c| c.sha == *sha) {
            candidates.drain(..=i);
        }
    }

    if candidates.is_empty() {
        eprintln!("no candidates; nothing to do");
        return Ok(());
    }

    // A missing, empty or incomplete --compiled-set file is generated by the spine from the run's own
    // build output once the baseline has populated it; an existing one is loaded, and completed then.
    let (compiled_set, compiled_set_generate) = match &a.compiled.compiled_set {
        Some(p) if candidates::compiled_set_present(p) => {
            (Some(candidates::load_compiled_set(p)?), Some(p.clone()))
        }
        Some(p) => (None, Some(p.clone())),
        None => (None, None),
    };

    let cve_index = match &a.vulns.vulns_dir {
        Some(dir) => {
            let idx = annotate::CveIndex::build(dir)
                .with_context(|| format!("building CVE index from {}", dir.display()))?;
            let (fix_shas, intro_shas) = idx.len();
            eprintln!(
                "CVE index: {fix_shas} fixing, {intro_shas} introducing shas from {}",
                dir.display()
            );
            Some(idx)
        }
        None => None,
    };

    let mut cfg = spine::RunConfig {
        repo,
        base_rev: base.clone(),
        candidates,
        build_cmd: a.build.require_cmd()?,
        build_dir: a.build.build_dir,
        skip_baseline: a.skip_baseline
            || (resumed.is_some() && spine::baseline_ok(&run_dir, &base)),
        run_dir,
        timeout: Duration::from_secs(a.timeout),
        redo: a.redo,
        apply_only: a.apply_only,
        stop_after_applies: None,
        compiled_set,
        compiled_set_generate,
        compiled_set_optional: a.compiled_set_optional,
        ignore_prefixes: a.ignore_paths,
        cve_index,
        max_excerpt_lines: a.excerpt_lines,
        progress: None,
    };

    let swept = spine::run(&mut cfg);
    crate::restart::exec_if_stopped(&base)?;
    let results_path = match swept {
        Ok(p) => p,
        Err(e) => {
            if let Some(b) = e.downcast_ref::<spine::BaseMoved>() {
                crate::events::finish(
                    crate::events::Outcome::Refused,
                    Some("base_moved"),
                    b.to_string(),
                    None,
                    None,
                    None,
                );
            }
            return Err(e);
        }
    };
    eprintln!("results: {}", results_path.display());
    // Printed before the `finished` event, which closes the job's report.
    let printed = report::print(&results_path);
    if crate::build::interrupted() {
        crate::events::finish(
            crate::events::Outcome::Stopped,
            None,
            "sweep stopped; verdicts so far are kept",
            None,
            None,
            Some(&results_path),
        );
    } else {
        crate::events::finish(
            crate::events::Outcome::Ok,
            None,
            "sweep finished",
            None,
            None,
            Some(&results_path),
        );
    }
    printed
}

fn build_safe_cmd(a: BuildSafeArgs) -> Result<()> {
    let repo = a.repo.resolve()?;
    let jobs = crate::active::blocking(&repo, a.own_worktree.as_deref())?;
    let locks = crate::active::git_locks(&repo);
    if !a.quiet {
        for j in &jobs {
            let age = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs())
                .saturating_sub(j.started);
            println!(
                "running: pid {} for {}, work tree {}\n         {}",
                j.pid,
                crate::browse::short_duration(Duration::from_secs(age)),
                j.worktree.display(),
                j.command
            );
        }
        for l in &locks {
            println!(
                "git lock: {} (left by an interrupted git command, or one running now; remove it \
                 once no git process is running)",
                l.display()
            );
        }
        if jobs.is_empty() {
            println!(
                "build-safe: no toboggan job holds state in {}",
                repo.display()
            );
        } else {
            println!(
                "build-safe: NOT SAFE, {} toboggan job(s) running in {}; stop them (Esc in the \
                 browser) or wait",
                jobs.len(),
                repo.display()
            );
        }
    }
    if !jobs.is_empty() {
        std::process::exit(1);
    }
    Ok(())
}

fn verdict_cmd(a: VerdictArgs) -> Result<()> {
    let repo = a.repo.resolve()?;
    let sha = crate::git::resolve(&repo, &a.commit)?;
    let index = match &a.vulns.vulns_dir {
        Some(d) => Some(crate::annotate::CveIndex::build(d)?),
        None => None,
    };
    // The temporary work tree lives beside the other job trees and is removed on drop.
    let tree = match &a.at {
        Some(at) => {
            let at = crate::git::resolve(&repo, at)?;
            let path = crate::git::common_dir(&repo)?
                .join("benos-kernel-tool")
                .join("verdict")
                .join("worktree");
            Some(crate::worktree::Worktree::create(&repo, &path, &at)?)
        }
        None => None,
    };
    let wt = tree.as_ref().map_or(repo.as_path(), |t| t.path());
    let mut exam = crate::verdict::examine(wt, &sha, index.as_ref())?;
    if !exam.verdict.is_included() {
        exam.references = crate::reference::lookup(&repo, &sha).unwrap_or_default();
    }
    let subject = crate::git::git_out(&repo, &["log", "-n1", "--format=%s", &sha])?;
    println!("{} {}", crate::git::short(&sha), subject.trim());
    for l in exam.detail() {
        println!("  {l}");
    }
    if let Some(out) = &a.reduced {
        match crate::verdict::reduced_patch(wt, &sha)? {
            Some(p) => {
                std::fs::write(out, p).with_context(|| format!("writing {}", out.display()))?;
                println!(
                    "reduced patch (missing hunks that apply): {}",
                    out.display()
                );
            }
            None => println!("no missing hunk applies on its own; no reduced patch written"),
        }
    }
    Ok(())
}

fn resolve_cmd(a: ResolveArgs) -> Result<()> {
    let repo = a.repo.resolve()?;
    let sha = crate::git::resolve(&repo, &a.commit)?;
    let onto = crate::git::resolve(&repo, &a.base.base)?;
    let done = if a.forget {
        crate::resolve::forget(&repo, &sha, &onto)?
    } else {
        crate::resolve::interactive(&repo, &sha, &onto)?
    };
    println!("{}", done.message(crate::git::short(&sha)));
    Ok(())
}

fn refs_cmd(a: RefsArgs) -> Result<()> {
    let repo = a.repo.resolve()?;
    let refs = crate::config::references();
    if refs.is_empty() {
        println!(
            "no reference trees: set {} to name=<ref> or name=<url>#<branch> entries",
            crate::config::key::REFERENCE
        );
        return Ok(());
    }
    if a.fetch {
        for line in crate::reference::fetch_all(&repo) {
            println!("{line}");
        }
    }
    for (r, tip) in crate::reference::tips(&repo, &refs) {
        let source = r.url.as_deref().unwrap_or("(this repository)");
        match tip {
            Ok(t) => {
                println!(
                    "{}: {source} {} at {}",
                    r.name,
                    r.branch,
                    crate::git::short(&t)
                );
                if crate::reference::contained(&repo, &t) {
                    println!(
                        "  already contained in HEAD: it carries nothing this tree lacks and is \
                         skipped in lookups; name a tree that is not merged here"
                    );
                }
            }
            Err(e) => println!("{}: {source} {}: {e}", r.name, r.branch),
        }
    }
    for c in &a.commits {
        let sha = crate::git::resolve(&repo, c)?;
        let subject = crate::git::git_out(&repo, &["log", "-n1", "--format=%s", &sha])?;
        println!("\n{} {}", crate::git::short(&sha), subject.trim());
        let hits = crate::reference::lookup(&repo, &sha)?;
        if hits.is_empty() {
            println!("  no reference tree carries or reverts it");
        }
        for h in hits {
            println!("  {}", h.line());
        }
    }
    Ok(())
}

fn pull_cmd(a: PullArgs) -> Result<()> {
    use crate::pull;
    let repo = a.repo.resolve()?;
    if a.dry_run {
        match pull::fetched(&repo, a.from.as_deref())? {
            Some(f) => {
                println!("{}", f.line());
                if let Some(r) = &f.stale {
                    println!("{} moved since {r} was built", f.into);
                }
            }
            None => println!("no fetched branch to pull from: name one (origin/<branch>)"),
        }
        println!("(dry run: nothing written)");
        return Ok(());
    }
    let records = crate::integrate::browser_dir(&repo)?;
    std::fs::create_dir_all(&records)?;
    let report = records.join("report.txt");
    crate::job::begin(crate::job::Job {
        repo: repo.clone(),
        kind: "integrate",
        report: report.clone(),
        marker: None,
    });
    let Some(build_cmd) = a.build.build_cmd.filter(|c| !c.trim().is_empty()) else {
        bail!("a pull is checked by building it: set BKT_BUILD_CMD or pass --build-cmd");
    };
    let notes = guard_reopened(&repo, &a.vulns)?;
    let out = pull::run(&pull::Config {
        notes,
        vulns: a.vulns.vulns_dir.clone(),
        susfs: a.susfs.susfs_dir,
        from: a.from,
        into: a.into.unwrap_or_else(squish::new_result_name),
        build_cmd,
        build_dir: a.build.build_dir,
        timeout: Duration::from_secs(a.timeout),
        max_excerpt_lines: a.excerpt_lines,
        records_dir: records,
        verdicts: a.verdicts,
        repo,
    })?;
    print!("\n{}", pull::render(&out));
    pull::finish_event(&out, &report);
    if !matches!(out.end, pull::End::Moved | pull::End::UpToDate) {
        std::process::exit(1);
    }
    Ok(())
}

fn undo_cmd(a: UndoArgs) -> Result<()> {
    let u = crate::merge::undo(&a.repo.repo)?;
    println!(
        "undid the merge of {}: {} is back at {}",
        u.was.branch,
        u.was.into,
        crate::git::short(&u.head)
    );
    if let Some(note) = crate::merge::carried_note(&u.carried) {
        println!("{note}");
    }
    for b in &u.restored {
        println!("{b} is live again");
    }
    Ok(())
}

fn leave_out_cmd(a: LeaveOutArgs) -> Result<()> {
    let repo = a.repo.resolve()?;
    if a.commits.is_empty() {
        let entries = crate::leave_out::load(&repo)?;
        if entries.is_empty() {
            println!("nothing is left out");
        }
        for e in &entries {
            println!("{}", e.line());
        }
        return Ok(());
    }
    let changes = crate::leave_out::find(&repo, &a.commits)?;
    let n = crate::leave_out::leave_out(&repo, &changes)?;
    for c in &changes {
        println!(
            "left out: {} {} {}",
            crate::leave_out::word(c.key.1),
            git::short(&c.key.0),
            c.subject
        );
    }
    println!("{n} commit(s) newly left out; integrate again ('I' in 'V') to build without them");
    Ok(())
}

fn put_back_cmd(a: PutBackArgs) -> Result<()> {
    let repo = a.repo.resolve()?;
    let entries = crate::leave_out::load(&repo)?;
    let mut keys: Vec<crate::leave_out::Key> = Vec::new();
    if a.all {
        keys.extend(entries.iter().map(|e| e.key.clone()));
    }
    for name in &a.commits {
        let sha = git::resolve(&repo, name)?;
        let of_branch = crate::pending::change_of(&git::message(&repo, &sha)?, &sha);
        let before = keys.len();
        keys.extend(
            entries
                .iter()
                .filter(|e| e.key.0 == sha || e.key == of_branch)
                .map(|e| e.key.clone()),
        );
        if keys.len() == before {
            bail!("{name} is not left out; nothing was changed");
        }
    }
    crate::reopen::allow(&repo, &keys)?;
    crate::leave_out::put_back(&repo, &keys)?;
    for e in entries.iter().filter(|e| keys.contains(&e.key)) {
        println!("back in: {}", e.line());
    }
    println!("integrate again ('I' in 'V') to build with what was put back");
    Ok(())
}

fn restore_cmd(a: RestoreArgs) -> Result<()> {
    let repo = &a.repo.repo;
    let attic = crate::overview::attic(repo);
    let mut entries = Vec::new();
    for n in &a.names {
        // Oldest retirement first: the last match is the newest.
        match attic
            .iter()
            .rev()
            .find(|e| e.ref_name == *n || e.branch == *n || e.leaf() == n)
        {
            Some(e) => entries.push(e.clone()),
            None => bail!("{n} is not in the attic"),
        }
    }
    let done = crate::merge::restore(repo, &entries)?;
    for e in &entries {
        if done.contains(&e.branch) {
            println!("{} is live again", e.branch);
        } else {
            println!(
                "{} left in the attic: a branch of that name is live",
                e.branch
            );
        }
    }
    Ok(())
}

/// Leave the reverts out that open a CVE again or close none (docs/verbs.md R2, R6): the lines that
/// name them. Without a vulns checkout nothing is known about them.
fn guard_reopened(repo: &Path, vulns: &crate::config::VulnsOpts) -> Result<Vec<String>> {
    let Some(dir) = &vulns.vulns_dir else {
        return Ok(Vec::new());
    };
    let index = annotate::CveIndex::build(dir)?;
    Ok(crate::reopen::guard(repo, &index)?.notes())
}

fn merge_cmd(a: MergeArgs) -> Result<()> {
    for l in guard_reopened(&a.repo.repo, &a.vulns)? {
        println!("{l}");
    }
    let m = crate::merge::merge(&a.repo.repo, &a.branch, a.untested)?;
    println!(
        "merged {} into {}: {} commit(s), merge commit {}",
        a.branch,
        m.into,
        m.commits,
        crate::git::short(&m.head)
    );
    if let Some(note) = m.carried_note() {
        println!("{note}");
    }
    if m.untested {
        println!("note: merged with --untested; no build has passed the merged tree");
    }
    for b in &m.retired {
        println!("retired {b} to the attic: {} holds it", m.into);
    }
    println!(
        "nothing was pushed. Undo with: toboggan undo. Keep working on it with: \
         --base {} --name {}",
        m.into,
        crate::merge::run_name_for(&m.head)
    );
    crate::events::finish(
        crate::events::Outcome::Ok,
        m.untested.then_some("untested"),
        format!(
            "merged {} into {}: {} commit(s)",
            a.branch, m.into, m.commits
        ),
        Some(&m.into),
        Some(&m.head),
        None,
    );
    Ok(())
}
