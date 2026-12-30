# Verbs: squish, integrate, merge, pull, leave out, secure

This file is the contract for the verbs that turn picked commits, and commits fetched from a remote,
into work-branch history.
Squish is the mechanism; integrate and merge do not combine branches any other way: their content
is what squish gives them. The original design of squish is issue #2.
Every other description (README, `?` help, footer hints, wiki, issue comments) links here instead
of restating it. A change to any rule below changes this file and its contract test in the same
commit; a receipt states "verb contract: unchanged" or names the rule that changed.

Terms:

- **Work branch**: the branch checked out in the repository (`main`, `lineage-23.2`, ...). While a
  branch of the tool's own is checked out (the preview or a result, to build and boot it), the work
  branch is still the user's branch that was checked out before it: the list's base, `V` and the
  secure worker stay on it, and nothing the test branch holds counts as merged.
  The titles of the list and of `V` name it. When the list's base is on another branch (`--base` /
  `BKT_BASE`; neither holds the other), the title of the list names both, and `I` builds nothing: it
  asks to move the list to the work branch, where the marks are checked again.
- **Batch**: one `toboggan/<stamp>` branch written by exporting marks (`P`, or the first step of
  `I`). Batches are the user's staged choices.
- **Combined result**: one branch holding every live batch replayed onto the work branch
  (`toboggan/squish-<stamp>`).
- **Base**: the tree the list sweeps against. After a green integrate it is the newest combined
  result (`toboggan/integrated` points at it). A merge commit is never the base when it adds nothing
  of its own (every `M` makes such a merge): the base is then the newest commit it brought in, so
  what was swept and built there stands (Ben, 2026-12-23).

## Squish (`B`, `toboggan squish`): the mechanism

> Essentially the merge process of integrate without the build, so the user can use that
> constructed branch externally: build the kernel and put it in a ROM to make sure it boots and
> runs. Squish should do it correctly, since it is the mechanism that integrate and merge use; they
> do not re-implement something else, their content is given to them via squish. The delicate part
> is that nothing gets clobbered or re-conflicted. (Ben, issues #2 and #33)

Must:

- S1. Replay every unique commit of the given batches (default: every batch) as its own commit
  (author, message, provenance trailer kept; never flattened into one commit), in chronological
  order, each batch in its own order. The reverts of all batches come first, from the base back to
  the oldest commit reverted, whichever batch holds them; a built result replayed as a layer keeps
  its order. The base is the newest built result when the work branch is
  an ancestor of it, else the work branch, with that result as a first layer when the work branch
  does not hold it (`merge::combine_base`). A commit whose source the base already carries is not
  replayed.
- S2. De-duplicate: a commit carried by several batches (same sha, same provenance, or same
  patch-id) is replayed once, at its first position.
- S3. Direction decides collisions: left to right, the later batch's version of a duplicate wins;
  right to left, the earlier one's. A built result's version wins over a batch's in either
  direction: it is the one a build passed, conflicts resolved. The losing version is named in the
  report.
- S4. Replay recorded conflict resolutions (rerere) so a conflict settled once is not met again.
- S5. Exclude batches that diverge from the work branch beyond the limit (an android12-5.10-sized
  gap) unless asked explicitly.
- S6. Report every commit: replayed, duplicate (and which copy won), conflict, or dropped. Nothing
  is lost silently.
- S7. Write one new branch and nothing else; strict mode (the default) halts at the first conflict
  and writes nothing; continue mode (used by integrate) leaves the conflicting commit out and
  reports it.
- S8. The result of a plain squish is `toboggan/squish-preview`, a branch that can be checked out,
  moved on every squish. When it starts from a built result, commits the newest integrate dropped
  stay out of it and are named in the report, so the preview is the tree a merge would make. It is
  never a built result, whatever it holds: `M` does not merge it. When the built result it starts
  from holds everything staged already, the preview is that result.

Must never:

- S9. Build. (`B` passes no build command; the engine builds only when integrate or merge
  hands it one.)
- S10. Move, rewrite, retire or delete a source branch; move the base; merge into the work branch;
  push.

## Integrate (`I`): squish + build

> Takes all the staged batches, which are their own little branches, combines them all together
> properly and does the build process, but leaves the individual branches unmerged. It advances the
> base and keeps that state to build against next round. (Ben, issue #33)

Must:

- I1. Get its content from squish (continue mode) over every live batch, on the base S1 names:
  no other combine step. When the result already holds everything asked for, the run starts from the
  work branch instead and builds it all again; when only dropped commits are left, those are built
  again and remembered breaks are not taken on trust.
- I2. Build the squish result once; on a break, find the breaker, drop it, and build again. Every
  drop is listed in the report. A pick that fails because it defines something a second time is
  not a breaker when the tree has the whole change already, in another place or shape: it is listed
  as already carried.
- I3. On green: move the base (and `toboggan/integrated`) to the result and sweep the next round
  against it. A green result, drops included, is approved state for merge.
- I7. Go through every marked commit on one press: at most `BKT_BATCH` at a time from the base
  outwards, each batch on the result of the one before it, the sweep of I3 after the last. A commit
  that does not apply when its batch is made stays marked and is named in the report. A batch with
  nothing left of it does not hold up the next; a stop or a failed build run does, and leaves the
  rest marked.
- I4. Retire superseded integrate results to the attic (`refs/toboggan/attic/`).

Must never:

- I5. Merge into the work branch.
- I6. Retire, delete or rewrite a batch branch.

## Merge (`M`, `toboggan merge`): the final export

> The final export. If a merge is run without the integrate step first, it runs integrate as part
> of the process; with no errors or conflicts it merges, otherwise the user explicitly drops
> commits or fixes the issues, so they are to blame for what gets merged. Post-integrated state is
> approved. (Ben, issue #33)

Must:

- M1. When the newest built result holds every live batch's commits (but the newest integrate's
  approved drops) and the work branch is an ancestor of it, merge it without building again.
- M2. Otherwise run integrate first with squish in strict mode: any conflict or break stops the
  merge with nothing merged, and names the commits for the user to fix or drop.
- M3. Merge as one merge commit on the work branch (`Merge toboggan/squish-<stamp> into <work
  branch>`, listing the commits), keeping uncommitted edits and untracked files (as in P4).
- M4. After the merge, retire the merged batches to the attic.
- M6. Be reversible until it is pushed or committed on: `u` in `V` and `toboggan undo` put the work
  branch back on the commit before the merge, keep uncommitted edits, and make the branches the
  merge retired live again.
- M7. Refuse while a branch of the tool's own is checked out, naming the work branch.

Must never:

- M5. Push, or merge a tree that no build has passed.

## Pull (`p` in `V`, `toboggan pull`): move the base onto fetched commits

> I need the ability to fetch on my repo externally, then have toboggan allow me to pull those
> changes into an existing base / integrated / unmerged state to run the build checks and then have
> toboggan recognize that the base can be safely moved on top of those checked commits without
> throwing everything away. (Ben, 2026-12-23)

Must:

- P1. Take the fetched branch as git left it: the one named, else the work branch's upstream, else
  the one remote-tracking branch of its name.
- P2. Build the target by itself first. The target is the fetched tip; when both sides have commits
  the other lacks, a merge commit of the two; when the work branch was already moved outside the
  tool, the work branch. A target that does not build, or a merge that conflicts, stops the pull.
- P3. Get the stack from squish (continue mode): the newest built result, then every live batch,
  onto the target, built once with conflicts and breakers dropped and listed (S1-S7, I2).
- P4. Only when that builds: fast-forward the work branch to the target keeping uncommitted edits
  (an untracked file where the target has a tracked one is kept in `.git/toboggan-untracked/`),
  move the base and `toboggan/integrated` to the new result, and retire the result it replaces. The
  old result stays live when a commit replayed from it was dropped.
- P5. Carry the sweep verdicts that still hold: a conflict or an already-applied commit when no file
  it touches differs between the two bases, an irrelevant one always. A commit that built is carried
  as `applies`, since a build depends on the whole tree. A break is not carried.
- P6. On any other end leave the work branch, the base, the batches, the old result and its approved
  drops as they were.

Must never:

- P7. Fetch, push, or rewrite a commit of either side.
- P8. Merge the stack into the work branch (that is `M`), or retire, delete or rewrite a batch.

## Point release (the row in `V`, `toboggan point-release`): move onto an upstream release

> envision a "rebase" option in the V window that brings up the different point releases ... I lean
> towards the smaller increments personally. (Ben, 2026-12-28, issue #58)

Must:

- T1. Start from where the code stands: the upstream commit closest to the tree by content is the
  merge base, for a tree that took releases without recording it.
- T2. List every release above that one with what its merge leaves to decide and, with CVE records,
  how many CVEs whose fix the tree lacks it closes. Both count from the tree up to that release.
- T3. Decide conflicts on the resolve screen (issue #36), recorded by rerere: what is decided once is
  not asked for again, in this release or a later one.
  A recorded pick the check (T16) finds the other side better for is asked for again.
- T4. Hand the merge commit to pull (P2-P6): the work branch moves onto it only when it builds.
- T5. When it does not build and no rule mends it, say how to add what it needs and go on
  (`--with`).
- T7. Settle a conflict without a person only where the answer follows from the three sides or from
  the history (`Rule`): the lines came from picks the release holds, the tree moved them, only
  names or comments differ, and so on. Anything else goes to the resolve screen.
- T8. Mend a build error only where the log names both sides of the clash, and only on the tree's
  side: a macro or function whose name the release now defines, a copy of a kernel function that the
  release changed. Build again, and mend again, until it builds or no rule answers.
- T9. An error in a file that is the release's own is the upstream's. Take the later upstream commit
  that mends it.
- T10. Name the reverts of the tree that the release builds on, before anything is merged. Taken back
  in only when agreed to, each whole and in a commit of its own.
- T11. Write down every place a rule decided and every line a mend changed: the lines, the reason,
  and what was put there.
- T14. Show, at each conflict a person is asked about, what the reference trees (`BKT_REFERENCE`)
  have there, with the tree's name and version, and whether it is at this release yet.
- T16. Say at each conflict what either side loses, and check every pick: the tree's own lines gone, a
  line the tree had taken out back again, the release's change missing. A pick that looks wrong is
  asked for once more, with the reason, before anything is built.
- T17. When the build has an error in lines a person picked and no rule mends it, take the other side
  there and build again, once for each place.
- T18. Put every pick into the report of the build, the doubtful ones first, with what it lost.
- T19. Let what was picked be decided again after the branch moved, for the newest release merge of
  the branch: the new picks are a commit on top, built before the branch moves onto it (P2-P6).

- T21. Ask, for a release merged onto the same commit before with picks by hand, whether that merge is
  used or made anew. Anew asks for every pick again; the earlier merge is replaced when the new one
  is complete.
- T22. Not ask about a driver the last build has and the device does not: no device tree of that build
  describes its device, and nothing that runs makes that device or calls the driver. The open places
  keep the tree's lines and are listed with the release's (T11). Anything that cannot be told for certain
  is asked about.
- T23. Where the release only adds lines to ones the tree has rewritten, start the insertion (`m`) with
  the added lines alone; for a call that lets go of something, after the last use of it.

Must never:

- T6. Move a branch, or keep a merge in which a conflict is open.
- T12. Record a rule's answer as a decision of a person: rules are applied afresh each time.
- T13. Change the release's side of a build error, or a file the build did not fail in.
- T15. Let a reference tree decide a conflict of a release.
- T20. Change a pick because of the check alone, or ask for it a third time: picked twice, it stands.

## SUSFS (`toboggan susfs`, and after a release was pulled): fit its patch to the tree

> Essentially "fuzzy patches, but smarter" because it knows exactly what those patches are and what
> they're supposed to do

Must:

- U1. Say for a tree whether the published SUSFS patch applies to it, hunk for hunk as the kernel build
  applies it, without fuzz.
- U2. Work from the versions of the files the patch names: the change is merged into the tree's files
  from there, so its place follows from the code and not from lines that look alike.
- U3. Give for every place the lines, where they go and why, and write them as one patch for each file,
  to apply after the published one. The patches are applied once before they are handed over, and the
  result has to be the merged file.
- U4. Name what SUSFS uses and the tree does not have. Where SUSFS copied a line that this tree has in
  another form, the copy takes the tree's form.
- U5. List the functions that SUSFS changes and that are not what they were when it was made.

Must never:

- U6. Change the tree, a branch or the published patch, or write over patches that are not its own. A
  place that the text does not answer for is asked on the resolve screen, or named when nobody can be
  asked.

## Leave out (`Enter` on a branch in `V`, `toboggan leave-out` / `put-back`): edit the stack

> there should be a way to edit the branches post-integration, with the understanding that integrate
> will need to be ran again for it to have any kind of validity. (Ben, 2026-12-24)

Must:

- L1. Take a change (a pick or a revert, by the commit it carries) out of everything squish combines:
  `B`, `I`, `M` and `p` replay the stack without it, whichever batch or result holds a copy, and the
  report names it.
- L2. Take the built result out of use while it holds a change left out: `M` does not merge it, and the
  next integrate starts from the work branch, replays the result (its versions of the other commits
  are the ones a build passed) and the batches without the change, builds, and retires that result.
- L3. Be reversible: a change put back is part of the next squish or integrate again. The merge that
  ends an integrate counts a change left out as settled, but a batch left out whole stays live.
- L4. Put a change back when it is picked or reverted again (`P`, `I`, `toboggan export`).
- L5. Hold for the secure worker: it neither stacks nor offers a change left out.

Must never:

- L6. Rewrite, move or delete a branch, or merge a tree that was not built without the change.

A commit that needs one left out conflicts or breaks in the replay: `I` drops and names it (I2), `M`
stops there (M2).

## Reopened CVEs: a rule for every verb

> fix toboggan so that CVEs don't continue to get re-opened (Ben, 2026-12-28)

Must:

- R1. Not mark or stack the revert of a commit that holds the fix of a CVE, and name it with the CVE:
  `Space` leaves such a commit alone, and `P`, `I` and `toboggan export` do not write its revert.
- R2. Put such a revert on the leave-out list when a batch or a built result holds it already: when `V`
  opens and before every squish, integrate, merge and pull. L1-L3 then hold for it.
- R3. Make the revert when it was asked for: `r` on the commit, `export --reopen`, or putting it back.
- R4. Let the revert through when a pick staged with it fixes the same CVE.

- R5. Hold the pick of an upstream commit that is itself a revert of such a fix (`This reverts commit X
  which is commit Y upstream.`) to R1-R4, unless the CVE record says the series never had the flaw.
- R6. Put the revert of a commit that introduced a CVE on the leave-out list, as R2 does, when the code
  of the checked-out branch holds the fix of every CVE it introduced. The code decides (`cves --code`),
  and in doubt the revert stays: a fix that Android took out again is not in the code. R3 holds for it.
- R7. Name, in the report of a squish, integrate and pull, each revert that stays although every CVE it
  is for has a published fix, with that fix and its version. Nothing is left out for it.

Without a vulns checkout no fix is known, and none of this applies.

## Secure (`I` / `B` on the secure row in `V`, `I` in the `w` report, `toboggan secure --stage`)

> The secure branch should have a special section in the 'V' window with the appropriate features to
> roll it into the include branch. (Ben, issue #54)

Must:

- K1. Make the worker's stack a batch, `toboggan/secure-<stamp>`, at its tip, and leave the rest to
  squish, integrate and merge: `I` and `B` then combine it with every other live batch. A stack
  built on an older base is taken as well, and shown as such; `I` builds it on the present one.
- K2. Count as ready only what the worker secured and the work branch, the newest built result and the
  live batches do not carry, less what was left out or dropped by the newest integrate. With
  nothing ready, nothing is staged.
- K3. Run reverts first, from the base back to the oldest, then picks: on the worker's stack, and in
  the squish of a batch staged from it, even when it is the only batch.
- K4. In the `w` report, list exactly the commits of the part shown, whatever the list's own filters
  hide: first what is ready, then (`s`) the report's other parts, then all of it.

Must never:

- K5. Move or rewrite the worker's branch or its saved state, or stop the worker for good.

## Sweep (`S`): establish the compatability of commits to the stack

> the difference between 34k commits with no idea where to begin and merging 270 commits
> in one day. checks to see if a commit is relevant or irrelevant to the target platform / device
> results are either: builds, conflicts, breaks, or irrelevant. map related commits and which files
> are touched. use that data to assess which commits sould be re-swept after a base-moving event
> or whether the cached data is still trust worthy. sweep runs in the background whenever it is
> needed. sweep can be manually triggered with `S` menu, but should be smart enough that
> it is not routinely required to manually sweep. assocatons between the commits should
> allow that data to be relevant regardless of the base moving (mosty). 

Must:

- W2. `r` in `V` also sweeps again the staged picks that failed on this base, and has the next
  integrate build remembered breaks again.
- W1. When the base is not the one the staged picks were last checked on (on opening, or when the
  checked-out branch moves under the open browser), sweep in the background the picks on live
  batches that no built result descending from the work branch holds and that have no verdict on
  this base; on an unmoved base, sweep nothing. `r` in `V` asks for the same check.

## Where each rule lives

| rule | code | test |
|---|---|---|
| S1 | `squish::plan` (batches by `gate::ns::is_batch`; `carried` filter), `merge::combine_base` | `tests/squish.rs` `continue_keeps_the_integrated_chain`, `integrate_builds_on_the_last_result_and_retires_what_it_supersedes` |
| S2, S3 | `squish::plan` | `default_set_folds_duplicates_and_writes_a_new_branch`, `differing_duplicate_keeps_the_winning_layer` |
| S4 | `git::stack_commit_with` (rerere) | `src/resolve.rs` `a_hand_resolution_is_replayed_by_later_stacks_and_can_be_forgotten` |
| S5 | `squish::plan` | `divergent_branch_is_excluded_by_default` |
| S6, S7 | `squish::run`, `squish::render` | `conflict_halts_and_names_the_earlier_commit`, `skipped_commits_are_left_out_and_reported` |
| S8 | `squish::run` (`PREVIEW`) | `the_preview_is_moved_on_every_squish`, `tests/merge.rs` `browser_squish_writes_the_preview_and_m_integrates_then_merges` |
| S9, S10 | `browse/integrate.rs` `start_squish_with` (`Combine::Squish`: `--no-build`) | `browser_squish_writes_the_preview_and_m_integrates_then_merges` |
| I1-I3 | `start_squish_with` (`Combine::Integrate`), `browse/job.rs` `tick_job`, `keep_working` | `keep_working_chains_batches_and_m_merges_the_whole_chain` |
| I7 | `browse/rounds.rs`, `drop_settled_marks` | `tests/batch.rs` |
| I4, I6 | `squish::retire_superseded` | `integrate_builds_on_the_last_result_and_retires_what_it_supersedes`, `continue_drops_the_conflict_and_the_breaker_and_writes_the_rest` |
| I5 | integrate never calls `merge::merge` | `keep_working_chains_batches_and_m_merges_the_whole_chain` |
| M1 | `browse/overview.rs` `merge_plan`, `merge::newest_result`, `merge::unintegrated` | `keep_working_chains_batches_and_m_merges_the_whole_chain` |
| M2 | `merge_plan`, `Combine::Merge` (`--skip-approved`), `tick_job` | `browser_squish_writes_the_preview_and_m_integrates_then_merges`, `skipped_commits_are_left_out_and_reported` |
| M3 | `gate::merge_into_head` | `merge_guards_then_merges_with_a_merge_commit`, `merge_keeps_uncommitted_edits_the_merge_does_not_touch` |
| Work branch named; `I` on another branch | `browse/branch.rs` | `tests/way_back.rs` `integrate_waits_while_the_list_is_on_another_branch` |
| Base after a merge | `work::base_of` (list, `V`, secure worker) | `tests/way_back.rs` `the_base_after_a_merge_is_the_newest_commit_merged` |
| M4 | `merge::retire_merged` | `merge_guards_then_merges_with_a_merge_commit`, `the_overview_lists_a_green_integrate_merges_it_and_retires_it` |
| M5 | `merge::merge` (`tested`) | `merge_refuses_a_tree_no_build_has_passed` |
| M6 | `merge::undo`, `gate::undo_head_merge` | `tests/way_back.rs` `a_merge_is_undone_and_its_batches_are_live_again` |
| M7, work branch | `work.rs`, `gate::merge_blocker` | `tests/way_back.rs` `a_checked_out_preview_is_a_test_not_the_work_branch` |
| I2 (already carried) | `stack::build_dropping_breakers`, `stack::apply_as`, `verdict::carried_already` | `src/stack.rs` `a_breaker_the_tree_has_already_is_not_a_breaker`, `src/verdict.rs` `a_change_defined_twice_is_found_in_the_vendors_shape` |
| S8 (drops), I1 (again) | `start_squish_with` | `tests/way_back.rs` `the_preview_leaves_out_what_integrate_dropped`, `a_bad_result_is_discarded_and_everything_is_built_again` |
| S1 (reverts first) | `squish::reverts_first`, `export::order_reverts` | `tests/squish.rs` `reverts_of_all_batches_run_from_the_base_back_to_the_oldest` |
| S3 (result wins) | `squish::plan` | `tests/pull.rs` `the_results_version_of_a_commit_wins_over_the_batchs` |
| P1 | `pull::fetched`, `git::upstream_of` | `the_branch_and_the_stack_move_onto_what_was_fetched` |
| P2 | `pull::target`, `gate::join`, `squish::build_commit` | `fetched_commits_that_do_not_build_move_nothing`, `parted_branches_are_joined_and_a_clash_is_refused`, `a_branch_moved_outside_the_tool_gets_its_stack_back` |
| P3 | `pull::run`, `squish::run` | `a_staged_commit_that_breaks_on_the_fetched_ones_is_dropped_alone`, `staged_work_the_fetched_commits_hold_already_is_not_stacked_again` |
| P4 | `pull::run`, `gate::advance_branch`, `browse/job.rs` `tick_job` | `the_branch_and_the_stack_move_onto_what_was_fetched`, `p_in_the_overview_pulls_and_the_list_goes_on_from_the_result` |
| P5 | `pull::carry_verdicts` | `verdicts_that_still_hold_are_carried_to_the_new_base` |
| P6 | `pull::run` | `a_stack_that_goes_nowhere_leaves_the_branch_and_the_drops_as_they_were` |
| T1, T2 | `release::list`, `point_release::closest` | `tests/release.rs` `a_release_is_merged_from_where_the_code_stands_and_built_before_the_branch_moves` |
| T3, T6 | `release::merge`, `resolve::start_merge` | `a_conflict_decided_once_is_not_asked_for_again` |
| T4, T5 | `release::adopt`, `pull::run` | `a_release_is_merged_from_where_the_code_stands_and_built_before_the_branch_moves`, `the_overview_lists_the_releases_and_moves_onto_the_one_chosen` |
| T1 (recorded merges) | `point_release::closest` | `tests/release_rules.rs` `picks_the_release_holds_come_with_the_release` |
| T7 | `settle.rs`, `release/files.rs` | `src/settle.rs` unit tests, `picks_the_release_holds_come_with_the_release`, `a_file_whose_changes_were_all_picked_stays`, `a_change_to_lines_the_tree_moved_is_made_where_they_are` |
| T8, T13 | `mend::mend`, `pull::run` | `a_name_the_release_defines_as_well_is_mended_in_the_trees_file`, `a_copy_of_a_function_follows_the_one_it_was_copied_from`, `a_pull_mends_a_release_until_it_builds` |
| T9 | `mend::later` | `a_pull_mends_a_release_until_it_builds` |
| T10 | `release/files.rs` `reverts`, `release::take_back` | `a_revert_in_the_way_is_named_and_undone_only_when_agreed_to` |
| T11 | `release::report_path`, `mend::report` | `picks_the_release_holds_come_with_the_release`, `a_name_the_release_defines_as_well_is_mended_in_the_trees_file` |
| T14 | `peek::look`, `resolve::decide` | `tests/peek.rs` `trees_are_read_at_their_folder_and_told_from_the_release` |
| T15 | `resolve_ui::hunk_view` | `src/resolve_ui.rs` `what_other_trees_have_is_shown_and_decides_nothing` |
| T16, T20 | `picks.rs`, `resolve::rounds` | `src/resolve.rs` `a_pick_that_looks_wrong_is_asked_for_once_more_and_then_stands`, `tests/picks.rs` `a_pick_that_loses_the_trees_own_code_is_doubted_and_the_other_is_not`, `a_line_the_tree_moved_away_must_not_come_back`, `a_pick_without_what_the_release_adds_is_doubted_whichever_side_it_is` |
| T17, T18 | `release::flip`, `pull::run`, `pull::checked` | `a_pick_that_does_not_build_is_flipped_and_the_report_has_every_pick` |
| T19 | `release::again`, `resolve::reopen_merge`, `browse/releases.rs` | `deciding_again_puts_a_commit_on_the_branch_and_keeps_what_came_after`, `a_recorded_pick_is_dropped_when_the_merge_is_decided_again`, `tests/release.rs` `the_list_offers_to_decide_the_last_release_again` |
| T3 (recorded picks), T21 | `release::merge_with`, `App::plan_release` | `tests/picks.rs` `a_release_merged_before_is_used_or_made_anew_with_every_question`, `tests/release.rs` `a_release_merged_before_asks_whether_to_make_it_anew` |
| T22 | `src/release/unused.rs`, `settle::keep` | `tests/release_rules.rs` `a_driver_without_a_device_keeps_the_trees_lines_and_is_listed` |
| T23 | `src/suggest.rs`, `File::only_added` | `suggest.rs` tests, `resolve_ui.rs` `m_starts_with_what_the_release_adds_where_it_belongs` |
| U1, U2, U3, U5 | `src/susfs.rs` | `tests/susfs.rs` `a_tree_the_patch_fits_needs_nothing_more`, `a_hunk_whose_neighbours_changed_is_put_where_it_belongs`, `lines_go_after_a_check_the_tree_gained_there` |
| U3 (after a release) | `pull::susfs` | `tests/release_rules.rs` `a_release_that_builds_says_how_susfs_fits_it` |
| U4 | `susfs::unknown_names`, `susfs::trees_line` | `a_copied_line_reads_as_the_trees_own` |
| U6 | `susfs::fit_with`, `Fit::write` | `what_the_text_does_not_tell_is_left_to_a_person`, `a_version_that_is_not_there_and_a_patch_of_someone_else_are_told` |
| T12 | `release::merge` | `a_rule_is_not_recorded_as_a_decision` |
| L1, L6 | `leave_out.rs`, `squish::plan` | `tests/leave_out.rs` `a_commit_is_left_out_of_a_result_and_the_rest_is_built_and_merged`, `a_commit_without_a_source_is_left_out_of_every_copy`, `a_commit_left_out_for_a_merge_request_arrives_once` |
| L2 | `leave_out::held_by`, `merge::combine_base`, `merge::ready_result`, `merge::merge`, `squish::retire_replaced` | `a_commit_is_left_out_of_a_result_and_the_rest_is_built_and_merged`, `leaving_everything_out_returns_to_the_work_branch` |
| L3 | `leave_out::put_back`, `merge::settled`, `merge::retire_merged` | `a_commit_put_back_is_in_the_next_result` |
| L4 | `export::run` | `picking_a_left_out_commit_again_puts_it_back` |
| L5 | `secure::run_base`, `App::secure_offer` | `tests/secure.rs` `the_worker_does_not_stack_what_was_left_out` (stacking) |
| K1, K5 | `secure::stage`, `App::include_secure` | `tests/secure_stage.rs` `the_overview_row_integrates_the_stack_and_m_merges_it`, `b_on_the_row_writes_the_preview_with_the_users_batch`, `staging_makes_a_batch_whose_reverts_run_first` |
| K2 | `secure::stack` | `a_stack_on_an_older_base_and_one_that_grew_are_taken_in`, `what_is_left_out_is_not_ready` |
| K3 | `secure::schedule`, `secure::queue`, `squish::reverts_first` | `staging_makes_a_batch_whose_reverts_run_first`, `tests/secure.rs` `batches_run_the_reverts_then_alternate_bands_oldest_first` |
| K4 | `browse/secure.rs` `show_secure_part`, `pump_secure_rows` | `the_secure_report_lists_the_commits_of_the_part_shown`, `a_commit_older_than_the_history_read_joins_the_reports_list` |
| W2 | `browse/refresh.rs` | `tests/merge.rs` `staged_picks_are_swept_again_once_when_the_base_moved` |
| W1 | `refresh::staged`, `browse/refresh.rs` | `staged_picks_are_swept_again_once_when_the_base_moved`, `a_reset_that_leaves_the_integrated_chain_behind_is_followed_and_rechecked` |
| R1, R4 | `export::run_until`, `browse/marks.rs` `mark_current` | `tests/reopen.rs` `a_batch_is_made_without_the_revert_of_a_fix`, `tests/advice.rs` |
| R2 | `reopen::guard` | `an_older_batch_loses_the_revert_until_it_is_put_back` |
| R3 | `reopen::allow` | `a_revert_of_a_fix_that_was_asked_for_is_made_and_stays`, `an_older_batch_loses_the_revert_until_it_is_put_back` |
| R6 | `reopen::answered`, `reopen::guard` | `a_revert_for_a_cve_the_tree_has_fixed_is_left_out` |
| R7 | `reopen::Guarded::notes`, `squish::render_plan` | `a_revert_with_a_published_fix_stays_and_names_it` |
| R5 | `reopen::loss`, `annotate::reverted` | `an_upstream_revert_of_a_fix_is_not_picked`, `src/annotate.rs` `a_revert_does_not_carry_what_it_takes_out` |

## Housekeeping (not a verb)

- `V` offers to move batches and results the work branch already holds to the attic (`merge::held`);
  nothing is moved without `y`. A batch with a commit the work branch lacks is never offered, even
  when an integrate dropped that commit.
- `D` in `V` moves the selected branches, or the one under the cursor, to the attic after `y`. The
  integrated chain and a checked-out branch stay.
- `D` on the newest result discards it: the integrated chain and the list go back to the work branch.
- `R` in `V` and `toboggan restore` bring branches back from the attic.
- `G` in `V` and `toboggan reset` reclaim the attic and old build trees; neither runs `git gc`.
- (Proposed, not decided) One toboggan instance per repository at a time: a second browser on the
  same repository opens read-only or refuses.
- `h` functions as a directional key, moving the cursor. some items exist off the side of the screen until they are summoned with `h`. the h context menu for commits is an exmaple of this. 
- escape is the only "back" key 
- search must always be summoned with `/` and should never be the default state that they keyboard enters into. 
- All picks must be run, never blocked by a remembered failure. If they are to be blocked by memeory, it must be smart enough to know whether it will break in the current configuration (packages may have been reverted that allow it to build clean), not simply that it has broken in the past. 
- The color & symbol classification of commits on the list must match the report status. If status is known, that should be the last characteristic applied to a list item (so that it is "on top" of all other attrtibutes). 
