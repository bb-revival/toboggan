#!/usr/bin/env bash
# Store a run's log as asset `run-<number>.log` of the prerelease `ci-logs`, and drop all but the
# newest KEEP. Called by .forgejo/workflows/verify.yml; needs TOKEN, STATUS and the GITHUB_* variables
# of a job.
set -euo pipefail
log=$1
KEEP=40
TAG=ci-logs
api="$GITHUB_SERVER_URL/api/v1/repos/$GITHUB_REPOSITORY"
call() { curl -fsS -H "Authorization: token $TOKEN" "$@"; }
field() { python3 -c 'import json,sys; print(json.load(sys.stdin)["id"])'; }

name="run-$GITHUB_RUN_NUMBER.log"
out=$(mktemp -d)/$name
{
    echo "run $GITHUB_RUN_NUMBER  $STATUS  $GITHUB_EVENT_NAME  $GITHUB_REF  $GITHUB_SHA"
    # Terminal colours removed.
    [ -f "$log" ] && sed 's/\x1b\[[0-9;]*[A-Za-z]//g' "$log" || echo "(no step wrote a log)"
} >"$out"

id=$(call "$api/releases/tags/$TAG" 2>/dev/null | field) ||
    id=$(call -X POST -H 'Content-Type: application/json' "$api/releases" -d "{\"tag_name\":\"$TAG\",
        \"name\":\"CI logs\",\"prerelease\":true,\"target_commitish\":\"$GITHUB_SHA\",
        \"body\":\"Logs of the newest workflow runs, written by ci/publish-log.sh. Not a release.\"}" | field)

# A run started again replaces its log; the oldest logs beyond KEEP go.
call "$api/releases/$id/assets" | python3 -c '
import json, re, sys
name, keep = sys.argv[1], int(sys.argv[2])
runs = []
for a in json.load(sys.stdin):
    m = re.fullmatch(r"run-(\d+)\.log", a["name"])
    if a["name"] == name:
        print(a["id"])
    elif m:
        runs.append((int(m[1]), a["id"]))
for _, i in sorted(runs, reverse=True)[keep - 1:]:
    print(i)' "$name" "$KEEP" | while read -r asset; do
    call -X DELETE "$api/releases/$id/assets/$asset"
done
call -X POST -F "attachment=@$out" "$api/releases/$id/assets?name=$name" >/dev/null
echo "stored $name"
