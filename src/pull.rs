// Pull: take commits fetched outside the tool into the work branch without giving up what is
// staged or integrated (docs/verbs.md, Pull).
//
// The tool fetches only the upstream branch (`fetch.rs`). After a `git fetch` the remote-tracking
// branch is ahead of the work branch, while the integrated chain and the batches still stand on the
// old one. `run` checks the combination before anything moves:
//
//   1. the target: the fetched tip, or, when the work branch has commits the fetched one lacks (a
//      merge not pushed yet), a merge commit of the two, made from commits alone;
//   2. the target is built by itself, so a break in the fetched commits is told apart from a break
//      in the stack;
//   3. the newest built result and every batch are replayed onto the target by squish and built,
//      conflicts and breakers dropped as in an integrate;
//   4. only then the work branch fast-forwards to the target, the integrated chain moves to the new
//      result, and the sweep verdicts that still hold are carried to the new base.
//
// Anything short of step 4 leaves the work branch, the chain, the batches and the old result as
// they were. When the work branch was already moved outside the tool, the target is the work
// branch and the same steps put the stack back on it.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, Context, Result};

use crate::annotate::CveIndex;
use crate::build::BuildOutcome;
use crate::gate::{self, ns};
use crate::git;
use crate::results::{self, Record, Status};
use crate::squish;

/// What a pull would take in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetched {
    /// The work branch and its commit.
    pub into: String,
    pub work: String,
    /// The fetched branch as named (`origin/main`) and its commit.
    pub from: String,
    pub tip: String,
    /// Commits (merges included) `from` has that the work branch lacks.
    pub new: usize,
    /// Commits the work branch has that `from` lacks; with `new`, the two have parted.
    pub own: usize,
    /// The newest built result, when it does not descend from the work branch: the branch was
    /// moved outside the tool after the result was built.
    pub stale: Option<String>,
}

impl Fetched {
    /// Whether there is anything to do.
    pub fn due(&self) -> bool {
        self.new > 0 || self.stale.is_some()
    }

    /// One line on what is fetched, for the overview and the report.
    pub fn line(&self) -> String {
        let Fetched {
            into, from, new, ..
        } = self;
        match (self.new, self.own) {
            (0, _) => format!("{from} has nothing {into} lacks"),
            (_, 0) => format!("{from} has {new} commit(s) {into} lacks"),
            (_, own) => format!(
                "{from} has {new} commit(s) {into} lacks, and {into} has {own} it lacks: they are \
                 joined with a merge commit"
            ),
        }
    }
}

/// The state of `from` (none given: the work branch's fetched counterpart, `git::upstream_of`)
/// against the work branch. `None` without a work branch, or without a counterpart to default to.
pub fn fetched(repo: &Path, from: Option<&str>) -> Result<Option<Fetched>> {
    let Some(into) = crate::work::branch(repo) else {
        return Ok(None);
    };
    let from = match from {
        Some(f) => f.to_string(),
        None => match git::upstream_of(repo, &into)? {
            Some(f) => f,
            None => return Ok(None),
        },
    };
    let work = git::resolve(repo, &ns::full(&into))?;
    let tip = git::resolve(repo, &from)?;
    let (own, new) = git::ahead_behind(repo, &work, &tip)?;
    let stale = match crate::merge::newest_result(repo)? {
        Some((b, t))
            if !git::is_ancestor(repo, &work, &t)? && !git::is_ancestor(repo, &t, &work)? =>
        {
            Some(b)
        }
        _ => None,
    };
    Ok(Some(Fetched {
        into,
        work,
        from,
        tip,
        new,
        own,
        stale,
    }))
}

/// What a pull asks for.
pub struct Config {
    pub repo: PathBuf,
    /// The fetched branch; none: the work branch's counterpart.
    pub from: Option<String>,
    /// The result branch to write (`toboggan/squish-<stamp>`).
    pub into: String,
    pub build_cmd: String,
    pub build_dir: Option<PathBuf>,
    pub timeout: Duration,
    pub max_excerpt_lines: usize,
    /// Where the per-commit outcomes go (`integrate::browser_dir`).
    pub records_dir: PathBuf,
    /// The results file whose verdicts are carried over; none: the run kept for the base the tool
    /// works on now.
    pub verdicts: Option<PathBuf>,
    /// `squish::Config::notes` for the stack put back on the target.
    pub notes: Vec<String>,
    /// Checkout of the CVE records, for the check of what was decided in a release merge.
    pub vulns: Option<PathBuf>,
    /// Checkout of susfs4ksu, whose patch is fitted to a release that built.
    pub susfs: Option<PathBuf>,
}

/// How a pull ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    /// Nothing fetched that the work branch lacks, and no result to put back on it.
    UpToDate,
    /// The target built, and so did the stack on it: the work branch is on it.
    Moved,
    /// Built, but the work branch could not be moved: why. The result, if any, stands.
    NotMoved(String),
    /// The fetched commits do not build by themselves.
    TargetBreaks {
        code: i32,
    },
    /// The replay of the stack stopped, or left nothing of it.
    StackFailed,
    TimedOut,
    Interrupted,
}

/// The result of a pull.
pub struct Outcome {
    pub fetched: Fetched,
    pub end: End,
    /// The commit the stack was built on.
    pub target: String,
    /// The replay of the stack, when anything was staged or integrated.
    pub stack: Option<squish::Outcome>,
    /// Sweep verdicts carried to the new base.
    pub carried: Carried,
    pub edits: Option<String>,
    /// The old result, once retired in favour of the new one.
    pub retired: Option<String>,
    /// Error lines and log of a target that does not build.
    pub excerpt: String,
    /// What was mended in a release merge to make it build, one line for each file.
    pub mended: Vec<String>,
    /// What a person decided in a release merge, checked: a line for the report each.
    pub picks: Vec<String>,
    /// How the SUSFS patch fits a release that built: a line for the report each.
    pub susfs: Vec<String>,
    pub log: PathBuf,
}

/// The verdicts taken over to a new base.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Carried {
    /// Conflicts, already-applied and irrelevant commits, kept as they were.
    pub kept: usize,
    /// Commits that built, kept as `applies`: they still apply, the build has to be made again.
    pub applies: usize,
    /// Verdicts left behind: a file the commit touches changed, or the build broke.
    pub stale: usize,
}

/// The commit to build on and move the work branch to: the fetched tip, the work branch when it
/// holds the tip already, or a merge of the two.
fn target(repo: &Path, f: &Fetched) -> Result<String> {
    if f.new == 0 {
        return Ok(f.work.clone());
    }
    if f.own == 0 {
        return Ok(f.tip.clone());
    }
    gate::join(
        repo,
        &f.work,
        &f.tip,
        &format!("Merge {} into {}", f.from, f.into),
    )?
    .map_err(|paths| {
        anyhow::anyhow!(
            "{} and {} change the same lines in {}; nothing was changed. Merge them by hand (git \
             merge {}), then pull again to put the stack on the merge",
            f.from,
            f.into,
            paths.join(", "),
            f.from
        )
    })
}

/// Check the fetched commits with everything staged and integrated on top, and move onto them.
pub fn run(cfg: &Config) -> Result<Outcome> {
    let repo = &cfg.repo;
    let Some(f) = fetched(repo, cfg.from.as_deref())? else {
        match crate::work::branch(repo) {
            Some(b) => bail!(
                "{b} follows no remote branch: name the fetched one (toboggan pull origin/<branch>), \
                 or set it with git branch --set-upstream-to"
            ),
            None => bail!("no work branch: HEAD is detached; check out the branch to pull into"),
        }
    };
    if git::merge_base(repo, &f.work, &f.tip).is_err() {
        bail!("{} and {} share no history", f.from, f.into);
    }
    // The base the list works on until now: the integrated chain, when it is ahead.
    let was = match crate::merge::chain_head(repo, &f.work)? {
        Some(tip) => tip,
        None => crate::work::base_of(repo, &f.work)?,
    };
    let mut out = Outcome {
        target: f.work.clone(),
        fetched: f,
        end: End::UpToDate,
        stack: None,
        carried: Carried::default(),
        edits: None,
        retired: None,
        excerpt: String::new(),
        mended: Vec::new(),
        picks: Vec::new(),
        susfs: Vec::new(),
        log: PathBuf::new(),
    };
    if !out.fetched.due() {
        return Ok(out);
    }
    // Told before the builds rather than after them.
    if let Some(why) = gate::advance_blocker(repo, &out.fetched.into)? {
        bail!("not pulling into {}: {why}", out.fetched.into);
    }
    out.target = target(repo, &out.fetched)?;
    println!(
        "pull: {}; building {} by itself first",
        out.fetched.line(),
        git::short(&out.target)
    );

    let build = |target: &str| {
        squish::build_commit(
            repo,
            &cfg.into,
            target,
            &cfg.build_cmd,
            cfg.build_dir.as_deref(),
            cfg.timeout,
        )
    };
    let (mut built, mut log) = build(&out.target)?;
    // A release merge is mended as long as a rule answers for what the build broke; each round
    // changes the tree, so none of them comes twice.
    let mut flipped = HashSet::new();
    while matches!(built, BuildOutcome::Failed { .. }) && out.target == out.fetched.tip {
        let text = String::from_utf8_lossy(&std::fs::read(&log)?).into_owned();
        let from = &out.fetched.from;
        let (how, sha, done) = match crate::release::mend(repo, from, &text)? {
            Some((sha, done)) => ("mended by rule", sha, done),
            None => match crate::release::flip(repo, from, &text, &mut flipped)? {
                Some((sha, done)) => ("a pick is the cause and was flipped", sha, done),
                None => break,
            },
        };
        println!(
            "pull: the build broke; {how}, building {}",
            git::short(&sha)
        );
        done.iter().for_each(|l| println!("  {l}"));
        (out.target, out.fetched.tip) = (sha.clone(), sha);
        out.mended.extend(done);
        (built, log) = build(&out.target)?;
    }
    out.picks = checked(cfg, &out);
    match built {
        BuildOutcome::Ok => out.susfs = susfs(cfg, &out),
        BuildOutcome::Failed { code } => {
            out.excerpt = crate::build::error_excerpt(&log, cfg.max_excerpt_lines);
            out.log = log;
            out.end = End::TargetBreaks { code };
            return Ok(out);
        }
        BuildOutcome::TimedOut => {
            out.end = End::TimedOut;
            return Ok(out);
        }
        BuildOutcome::Interrupted => {
            out.end = End::Interrupted;
            return Ok(out);
        }
    }

    // The stack: the newest result first (its versions are the ones a build passed), then every
    // batch.
    let old = crate::merge::newest_result(repo)?.map(|(b, _)| b);
    let mut layers: Vec<String> = old.iter().cloned().collect();
    layers.extend(
        git::branches_under(repo, ns::BRANCH_PREFIX)?
            .into_iter()
            .filter(|b| ns::is_batch(b)),
    );
    if !layers.is_empty() {
        // The newest integrate's drops are what `M` takes as approved for the old result, so a
        // pull that ends without a new one puts them back.
        let records = crate::integrate::records_path(&cfg.records_dir);
        let before = std::fs::read(&records).ok();
        let ran = squish::run(&squish::Config {
            repo: repo.clone(),
            base: out.target.clone(),
            branches: layers,
            into: cfg.into.clone(),
            order: squish::Order::LeftToRight,
            max_unique: squish::MAX_UNIQUE,
            include_divergent: false,
            build_cmd: Some(cfg.build_cmd.clone()),
            build_dir: cfg.build_dir.clone(),
            timeout: cfg.timeout,
            max_excerpt_lines: cfg.max_excerpt_lines,
            keep_going: true,
            records_dir: Some(cfg.records_dir.clone()),
            skip: HashSet::new(),
            notes: cfg.notes.clone(),
        });
        if !matches!(&ran, Ok(s) if s.branch.is_some()) {
            match before {
                Some(b) => std::fs::write(&records, b)?,
                None => {
                    let _ = std::fs::remove_file(&records);
                }
            }
        }
        let s = ran?;
        let left_nothing = s.branch.is_none() && !s.dropped.is_empty();
        let halt = s.halt.clone();
        out.stack = Some(s);
        match halt {
            Some(squish::Halt::Interrupted) => {
                out.end = End::Interrupted;
                return Ok(out);
            }
            Some(squish::Halt::TimedOut) => {
                out.end = End::TimedOut;
                return Ok(out);
            }
            Some(_) => {
                out.end = End::StackFailed;
                return Ok(out);
            }
            None if left_nothing => {
                out.end = End::StackFailed;
                return Ok(out);
            }
            None => {}
        }
    }

    let result = out.stack.as_ref().and_then(|s| s.branch.clone());
    out.end = match gate::advance_branch(
        repo,
        &out.fetched.into,
        &out.fetched.work,
        &out.target,
        &format!("pull {}", out.fetched.from),
    ) {
        Ok(carried) => {
            out.edits = crate::merge::carried_note(&carried);
            End::Moved
        }
        Err(e) => End::NotMoved(format!("{e:#}")),
    };
    // A result descends from the old work branch as well as from the new one, so the chain can
    // stand on it whether or not the branch moved; without one there is only the branch.
    let base = match (&out.stack, &result) {
        (Some(s), Some(_)) => s.head.clone(),
        _ if out.end == End::Moved => Some(out.target.clone()),
        _ => None,
    };
    if let Some(base) = base {
        crate::merge::set_chain(repo, &base)?;
        let from = match &cfg.verdicts {
            Some(p) => p.clone(),
            None => crate::secure::base_run_dir(repo, &was)?.join("results.jsonl"),
        };
        // The list works on the newest real commit of what the chain stands on.
        let base = crate::work::base_of(repo, &base)?;
        out.carried = carry_verdicts(repo, &from, &base)?;
    }
    if let (Some(old), Some(new)) = (old, &result) {
        if old != *new {
            out.retired = match &out.stack {
                Some(s) => squish::retire_replaced(repo, s)?.pop(),
                None => None,
            };
        }
    }
    Ok(out)
}

/// The SUSFS patch fitted to the release merge that is pulled, its patches written; empty for
/// anything else or without a checkout. It only informs, as `checked` does.
fn susfs(cfg: &Config, out: &Outcome) -> Vec<String> {
    let Some(dir) = &cfg.susfs else {
        return Vec::new();
    };
    if !crate::release::is_kept(&out.fetched.from) {
        return Vec::new();
    }
    let fitted = || -> Result<Vec<String>> {
        let patch = crate::susfs::patch_in(dir)?;
        let fit = crate::susfs::fit(&cfg.repo, &out.target, &patch)?;
        let mut lines = vec![fit.line()];
        if !fit.present && fit.done() {
            let at = crate::susfs::out_dir(&cfg.repo, &fit.version)?;
            fit.write(&at)?;
            lines.extend(fit.settings(&at).lines().map(str::to_string));
            lines.push(format!(
                "what each patch does and why: {}/README.txt",
                at.display()
            ));
        } else if !fit.present {
            lines.push(format!("decide with: toboggan susfs {}", fit.version));
        }
        Ok(lines)
    };
    fitted().unwrap_or_else(|e| vec![format!("the SUSFS patch could not be checked: {e:#}")])
}

/// The check of what a person decided in the release merge that is pulled; empty for anything else.
/// It only informs, so a check that fails says so and stops nothing.
fn checked(cfg: &Config, out: &Outcome) -> Vec<String> {
    if !crate::release::is_kept(&out.fetched.from) {
        return Vec::new();
    }
    let index = cfg.vulns.as_ref().map(|d| CveIndex::build(d));
    let index = index.and_then(Result::ok);
    let picks = || -> Result<Vec<crate::picks::Pick>> {
        match crate::release::past(&cfg.repo, &out.target)? {
            Some(p) => p.picks(&cfg.repo, &out.target, index.as_ref()),
            None => Ok(Vec::new()),
        }
    };
    match picks() {
        Ok(p) => crate::picks::report(&p),
        Err(e) => vec![format!("the picks could not be checked: {e:#}")],
    }
}

/// Copy the verdicts of `from` that still hold on `base` into the run kept for `base`.
///
/// Whether a commit applies depends on the files it touches, so a conflict or an already-applied
/// commit keeps its verdict when none of them differs between the two bases. An irrelevant commit
/// touches nothing that is compiled on either. A build depends on the whole tree: a commit that
/// built is carried as `applies`, and a break is not carried, since the pull may have cured it.
/// Commits the run for `base` has a verdict on already are left alone.
pub fn carry_verdicts(repo: &Path, from: &Path, base: &str) -> Result<Carried> {
    let mut n = Carried::default();
    let to = crate::secure::base_run_dir(repo, base)?.join("results.jsonl");
    if from == to {
        return Ok(n);
    }
    let have = results::load(&to)?;
    let mut changed: HashMap<String, Option<HashSet<String>>> = HashMap::new();
    let mut lines = Vec::new();
    for rec in results::load_ordered(from)? {
        if rec.base == base || have.contains_key(&rec.candidate) {
            continue;
        }
        // `None`: the old base is gone, so nothing can be said about its verdicts.
        let diff = changed
            .entry(rec.base.clone())
            .or_insert_with(|| git::paths_between(repo, &rec.base, base).ok());
        let same = diff.as_ref().is_some_and(|d| {
            !rec.changed_paths.is_empty() && rec.changed_paths.iter().all(|p| !d.contains(p))
        });
        let status = match rec.status {
            // Not one file differs: the same tree under another commit, where every verdict holds.
            _ if diff.as_ref().is_some_and(HashSet::is_empty) => rec.status,
            Status::Irrelevant => Status::Irrelevant,
            Status::Conflict | Status::AlreadyApplied | Status::Applies if same => rec.status,
            Status::Builds if same => Status::Applies,
            _ => {
                n.stale += 1;
                continue;
            }
        };
        match status {
            Status::Applies => n.applies += 1,
            _ => n.kept += 1,
        }
        let log_path = rec.log_path.filter(|_| status != Status::Applies);
        lines.push(serde_json::to_string(&Record {
            base: base.to_string(),
            status,
            log_path,
            ..rec
        })?);
    }
    if lines.is_empty() {
        return Ok(n);
    }
    // Written in one go: thousands of verdicts, one open per record otherwise.
    use std::io::Write;
    if let Some(d) = to.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&to)
        .and_then(|mut f| f.write_all((lines.join("\n") + "\n").as_bytes()))
        .with_context(|| format!("writing {}", to.display()))?;
    Ok(n)
}

/// Take the verdicts swept against the merge commit `merge` over to `real`, the commit it stands
/// for (`work::base_of`), once.
pub fn adopt_run(repo: &Path, merge: &str, real: &str) -> Result<()> {
    let dir = crate::secure::base_run_dir(repo, merge)?;
    let from = dir.join("results.jsonl");
    let done = dir.join(format!("carried-to-{}", git::short(real)));
    if !from.exists() || done.exists() {
        return Ok(());
    }
    carry_verdicts(repo, &from, real)?;
    std::fs::write(&done, "").with_context(|| format!("writing {}", done.display()))
}

/// The outcome line of a pull (`OK: ...`, `HALTED: ...`), as `squish::verdict_line` reads it.
pub fn verdict(o: &Outcome) -> String {
    let f = &o.fetched;
    let at = git::short(&o.target);
    let unmoved = format!("{} and everything staged are as they were", f.into);
    match &o.end {
        End::UpToDate => format!(
            "nothing to pull: {}, and nothing integrated stands on an older {}",
            f.line(),
            f.into
        ),
        End::Moved | End::NotMoved(_) => {
            let stack = match &o.stack {
                Some(s) if s.branch.is_some() => {
                    let dropped = match s.dropped.len() {
                        0 => String::new(),
                        n => format!(", {n} dropped"),
                    };
                    format!(
                        "the stack builds on it as {}{dropped}",
                        s.branch.as_deref().unwrap_or_default()
                    )
                }
                Some(_) => "it holds everything that was staged".to_string(),
                None => "nothing was staged".to_string(),
            };
            match &o.end {
                End::NotMoved(why) => format!(
                    "HALTED: {at} builds and {stack}, but {} was not moved onto it: {why}",
                    f.into
                ),
                _ if f.new == 0 => format!("OK: {} at {at} builds; {stack}", f.into),
                _ => format!(
                    "OK: {} moved to {at} ({} commit(s) from {}); {stack}",
                    f.into, f.new, f.from
                ),
            }
        }
        End::TargetBreaks { code } => format!(
            "HALTED: {} does not build at {at} before anything is stacked on it (exit {code}); \
             {unmoved}",
            if f.new == 0 { &f.into } else { &f.from }
        ),
        End::StackFailed => format!(
            "HALTED: {at} builds, but nothing staged goes onto it; {} was not moved",
            f.into
        ),
        End::TimedOut => format!("HALTED: a build timed out; {unmoved}"),
        End::Interrupted => format!("STOPPED: interrupted; {unmoved}"),
    }
}

/// The report: the stack's own (`squish::render`), then the pull's.
pub fn render(o: &Outcome) -> String {
    let mut s = String::new();
    if let Some(stack) = &o.stack {
        // The stack's outcome line gives way to the pull's, the one the report is read for.
        for l in squish::render(stack).lines() {
            if squish::verdict_line(l).is_some() {
                s.push_str("stack: ");
            }
            s.push_str(l);
            s.push('\n');
        }
        s.push('\n');
    }
    s.push_str(&verdict(o));
    s.push('\n');
    if !o.mended.is_empty() {
        s.push_str("  mended to make the release build:\n");
        for l in &o.mended {
            s.push_str(&format!("    {l}\n"));
        }
    }
    if !o.picks.is_empty() {
        s.push_str("  decided by hand in the merge of the release, checked:\n");
        for l in &o.picks {
            s.push_str(&format!("    {l}\n"));
        }
        s.push_str(
            "    to decide again: 'V', Enter on the release row, first line (or toboggan \
             point-release --redo)\n",
        );
    }
    if let Some((first, more)) = o.susfs.split_first() {
        s.push_str(&format!("  {first}\n"));
        for l in more {
            s.push_str(&format!("    {l}\n"));
        }
    }
    if let End::TargetBreaks { .. } = o.end {
        s.push_str(&format!("  log: {}\n", o.log.display()));
        for l in o.excerpt.lines() {
            s.push_str(&format!("    {l}\n"));
        }
        if let Some(how) = crate::release::how_to_mend(&o.fetched.from) {
            s.push_str(&format!("  {how}\n"));
        }
    }
    if let Some(e) = &o.edits {
        s.push_str(&format!("  {e}\n"));
    }
    if let Some(r) = &o.retired {
        s.push_str(&format!("  {r} replaced, retired to the attic\n"));
    }
    let c = o.carried;
    if c != Carried::default() {
        s.push_str(&format!(
            "  sweep verdicts: {} still hold, {} that built still apply (to be built again), {} \
             are open again\n",
            c.kept, c.applies, c.stale
        ));
    }
    s
}

/// Report `o` as the command's `finished` event.
pub fn finish_event(o: &Outcome, report: &Path) {
    use crate::events::Outcome as E;
    let (outcome, reason) = match &o.end {
        End::UpToDate => (E::Nothing, None),
        End::Moved => (E::Ok, None),
        End::NotMoved(_) => (E::Halted, Some("not_moved")),
        End::TargetBreaks { .. } => (E::Halted, Some("breaks")),
        End::StackFailed => (E::Halted, Some("all_dropped")),
        End::TimedOut => (E::Halted, Some("timeout")),
        End::Interrupted => (E::Stopped, None),
    };
    crate::events::finish(
        outcome,
        reason,
        verdict(o),
        o.stack.as_ref().and_then(|s| s.branch.as_deref()),
        o.stack.as_ref().and_then(|s| s.head.as_deref()),
        Some(report),
    );
}
