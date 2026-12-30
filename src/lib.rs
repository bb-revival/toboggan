// toboggan (also installed as benos-kt): backport triage for ACK android12-5.10 fixes.
//
// The spine applies each candidate commit onto a pristine checkout of the target base, runs a
// configurable build command, and classifies the outcome (builds / build-breaks / build-timeout /
// conflict / already-applied / irrelevant). Results are an append-only JSONL store so a run resumes
// after an interruption. The report subcommand prints a triage-ordered summary until the browser
// front-end (gitomic's reused commit browser) lands.
//
// The build is not described here: the `--build-cmd` string maps the exported BKT_* variables onto the
// build system's own (for example `KERNEL_DIR=$BKT_WORKTREE OUT_DIR=$BKT_RUNDIR/out build.sh build`), so
// this tool carries no build-system or credential specifics.

pub mod active;
pub mod advice;
pub mod annotate;
pub mod archive;
pub mod browse;
pub mod build;
pub mod busy;
pub mod candidates;
pub mod catalog;
pub mod cli;
pub mod code_check;
pub mod compiled;
pub mod config;
pub mod conflict;
pub mod control;
pub mod diagnose;
pub mod events;
pub mod export;
pub mod fetch;
pub mod gate;
pub mod git;
pub mod integrate;
pub mod job;
pub mod leave_out;
pub mod memo;
pub mod mend;
pub mod merge;
pub mod overview;
pub mod peek;
pub mod pending;
pub mod picks;
pub mod point_release;
pub mod progress;
pub mod pull;
pub mod reference;
pub mod refresh;
pub mod refused;
pub mod release;
pub mod reopen;
pub mod report;
pub mod reset;
pub mod resolve;
pub mod resolve_ui;
pub mod restart;
pub mod results;
pub mod revert;
pub mod secure;
pub mod settle;
pub mod spine;
pub mod squish;
pub mod stack;
mod suggest;
pub mod survey;
pub mod susfs;
pub mod text;
pub mod verdict;
pub mod work;
pub mod worktree;
