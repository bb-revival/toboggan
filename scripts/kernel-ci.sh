#!/bin/bash
# Builds test branches of the kernel repository on this machine and sends the logs back.
#
#   scripts/kernel-ci.sh           wait for branches named ci/*, build each new commit, until Ctrl-C
#   scripts/kernel-ci.sh --once    build what is waiting, then stop
#
# For a branch ci/<name>, the commit is fetched into the existing clone, checked out in a work tree of
# its own and built with BKT_BUILD_CMD, the command toboggan builds with. The result goes to the branch
# ci-log/<name> of the same remote: `result` (ok or failed, commit, time taken), `errors.txt`, `log.gz`
# and `config`. make runs with -k, so one build lists the errors of every file.
#
# The clone's checkout, branches and tags are not touched. Login details in URLs are removed from the log.
# Settings are read from .env (BKT_REPO, BKT_BUILD_DIR, BKT_BUILD_CMD). Optional:
#   KERNEL_CI_REMOTE   the remote to watch; default: the only remote, else the one on dgsd.ph
#   KERNEL_CI_DIR      work tree, build output and logs, kept between builds; default: ~/.cache/kernel-ci
#   KERNEL_CI_EVERY    seconds between looks; default: 20
set -uo pipefail

die() { echo "kernel-ci: $*" >&2; exit 1; }
say() { echo "$(date +%H:%M:%S) $*"; }

case "${1:-}" in
  "") once="" ;;
  --once) once=1 ;;
  *) die "unknown argument: $1 (only --once)" ;;
esac

here="$(cd "$(dirname "$0")/.." && pwd)"
cd "$here" || exit 1
if [[ -f .env ]]; then . ./.env; fi
[[ -n "${BKT_REPO:-}" && -n "${BKT_BUILD_CMD:-}" ]] || die "BKT_REPO and BKT_BUILD_CMD are not set (.env)"
repo="$(cd "$BKT_REPO" && pwd)" || die "no kernel repository at $BKT_REPO"
build_dir=""
if [[ -n "${BKT_BUILD_DIR:-}" ]]; then build_dir="$(cd "$BKT_BUILD_DIR" && pwd)" || exit 1; fi
state="${KERNEL_CI_DIR:-$HOME/.cache/kernel-ci}"
every="${KERNEL_CI_EVERY:-20}"
mkdir -p "$state/logs" || exit 1
state="$(cd "$state" && pwd)"
tree="$state/tree"
touch "$state/done"

# One instance at a time: the work tree and the output directory are shared.
exec 9> "$state/lock"
flock -n 9 || die "already running (lock: $state/lock)"

# No background maintenance: it would repack the whole kernel clone.
kgit() { git -C "$repo" -c gc.auto=0 -c maintenance.auto=false "$@"; }

remote="${KERNEL_CI_REMOTE:-}"
if [[ -z "$remote" ]]; then
  mapfile -t all < <(kgit remote)
  if [[ ${#all[@]} -eq 1 ]]; then
    remote="${all[0]}"
  else
    mapfile -t all < <(kgit remote -v | awk '/dgsd\.ph/ && /\(push\)/ {print $1}')
    [[ ${#all[@]} -eq 1 ]] || die "set KERNEL_CI_REMOTE to one of: $(kgit remote | xargs)"
    remote="${all[0]}"
  fi
fi
kgit ls-remote --heads "$remote" 'refs/heads/ci/*' > /dev/null || die "cannot read the remote $remote"

# Send the result of `name` as a commit without history on ci-log/<name>.
publish() {
  local name="$1" dir="$2" index="$state/index" f blob commit
  rm -f "$index"
  for f in result errors.txt log.gz config; do
    [[ -f "$dir/$f" ]] || continue
    blob="$(kgit hash-object -w --no-filters "$dir/$f")" || return 1
    GIT_INDEX_FILE="$index" kgit update-index --add --cacheinfo "100644,$blob,$f" || return 1
  done
  commit="$(GIT_AUTHOR_NAME=kernel-ci GIT_AUTHOR_EMAIL=kernel-ci@localhost \
    GIT_COMMITTER_NAME=kernel-ci GIT_COMMITTER_EMAIL=kernel-ci@localhost \
    kgit commit-tree -m "$(head -n1 "$dir/result")" "$(GIT_INDEX_FILE="$index" kgit write-tree)")" || return 1
  kgit push -q --no-verify "$remote" "+$commit:refs/heads/ci-log/$name"
}

build() {
  local sha="$1" name="$2" dir="$state/logs/${2//\//_}-${1:0:12}" start status
  say "$name ${sha:0:12}: fetching"
  mkdir -p "$dir"
  if ! kgit fetch -q --no-tags --no-write-fetch-head "$remote" "+refs/heads/ci/$name:refs/kernel-ci/$name"; then
    say "$name: the fetch failed; trying again at the next look"
    return 1
  fi
  if [[ -e "$tree/.git" ]]; then
    git -C "$tree" checkout -q --detach --force "$sha" && git -C "$tree" clean -qfdx
  else
    kgit worktree prune
    kgit worktree add -q --detach "$tree" "$sha"
  fi || { say "$name: could not check out ${sha:0:12} in $tree"; return 1; }
  kgit update-ref -d "refs/kernel-ci/$name"

  say "$name ${sha:0:12}: building"
  start=$SECONDS
  (
    cd "${build_dir:-$tree}" || exit 1
    # Link-time optimisation runs on one core and finds no build error of interest here.
    export LTO=none
    export BKT_WORKTREE="$tree" BKT_BASE="$sha" BKT_CANDIDATE="$sha" BKT_RUNDIR="$state" MAKEFLAGS=-k
    exec sh -c "$BKT_BUILD_CMD"
  ) < /dev/null 9>&- 2>&1 | sed -uE 's#://[^/@[:space:]]+@#://***@#g' > "$dir/log"
  status=${PIPESTATUS[0]}
  if [[ $status -eq 0 ]]; then echo -n ok; else echo -n "failed ($status)"; fi > "$dir/result"
  echo " $sha $((SECONDS - start))s" >> "$dir/result"
  grep -nE 'error:|undefined (reference|symbol)|undefined!|\*\*\* ' "$dir/log" > "$dir/errors.txt"
  gzip -9 < "$dir/log" > "$dir/log.gz"
  if [[ -f "$state/out/.config" ]]; then cp "$state/out/.config" "$dir/config"; fi
  echo "$sha $name" >> "$state/done"
  say "$name: $(cat "$dir/result"), log: $dir/log"
  publish "$name" "$dir" || say "$name: the log could not be sent to $remote; it is kept in $dir"
}

say "watching ci/* on $remote for $repo; Ctrl-C stops"
while true; do
  while read -r sha ref; do
    name="${ref#refs/heads/ci/}"
    [[ "$name" =~ ^[A-Za-z0-9._/-]+$ ]] || continue
    grep -qxF "$sha $name" "$state/done" || build "$sha" "$name"
  done < <(kgit ls-remote --heads "$remote" 'refs/heads/ci/*' 2> /dev/null)
  if [[ -n "$once" ]]; then break; fi
  sleep "$every"
done
