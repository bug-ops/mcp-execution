#!/usr/bin/env bash
# Tests wait-ci-success.sh with a stub `gh` command, without network access.
set -euo pipefail

script="$(cd "$(dirname "$0")" && pwd)/wait-ci-success.sh"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
export STATE="$tmp/state"
sha=1111111111111111111111111111111111111111

mkdir "$tmp/bin"
# Answers the n-th request of a kind from "<kind>.<n>", then from "<kind>"; "ERROR" fails the call.
cat >"$tmp/bin/gh" <<'STUB'
#!/usr/bin/env bash
url="${*: -1}"
case "$url" in
  */actions/workflows/ci.yml/runs\?*) kind=runs ;;
  */jobs\?*) kind=jobs ;;
  *) exit 64 ;;
esac
echo "$url" >>"$STATE/urls"
n=$(($(cat "$STATE/$kind.count" 2>/dev/null || echo 0) + 1))
echo "$n" >"$STATE/$kind.count"
file="$STATE/$kind.$n"
[[ -f "$file" ]] || file="$STATE/$kind"
[[ "$(cat "$file")" == ERROR ]] && exit 1
cat "$file"
STUB
chmod +x "$tmp/bin/gh"

die() {
  echo "FAIL: $current: $1" >&2
  cat "$tmp/log" >&2 2>/dev/null || true
  exit 1
}

fresh() {
  current="$1"
  rm -rf "$STATE" "$tmp/log"
  mkdir "$STATE"
}

# run_json <status> [run_attempt] [id] [run_number] [event] [branch] [head_sha]
run_json() {
  jq -nc --arg status "$1" --argjson attempt "${2:-1}" --argjson id "${3:-7}" --argjson number "${4:-3}" \
    --arg event "${5:-push}" --arg branch "${6:-master}" --arg sha "${7:-$sha}" \
    '{id: $id, run_attempt: $attempt, run_number: $number, status: $status, event: $event,
      head_branch: $branch, head_sha: $sha, html_url: "https://example.invalid/runs/\($id)"}'
}

# runs_json <run>...
runs_json() {
  printf '%s\n' "$@" | jq -sc '{workflow_runs: .}'
}

# jobs_json <status> <conclusion|null> [name]
jobs_json() {
  jq -nc --arg status "$1" --arg conclusion "$2" --arg name "${3:-CI Success}" \
    '{jobs: [{name: $name, status: $status,
      conclusion: (if $conclusion == "null" then null else $conclusion end)}]}'
}

# expect <exit status> <output pattern>; timeouts come from the caller's environment.
expect() {
  local status=0
  PATH="$tmp/bin:$PATH" POLL_INTERVAL=0 \
    RUN_APPEAR_TIMEOUT="${RUN_APPEAR_TIMEOUT:-10}" WAIT_TIMEOUT="${WAIT_TIMEOUT:-10}" \
    "$script" "$sha" >"$tmp/log" 2>&1 || status=$?
  [[ "$status" == "$1" ]] || die "exit status $status, expected $1"
  grep -q -- "$2" "$tmp/log" || die "output does not contain: $2"
}

green="$(jobs_json completed success)"
red="$(jobs_json completed failure)"
other="$(jobs_json completed success Check)"
running="$(runs_json "$(run_json in_progress)")"
completed="$(runs_json "$(run_json completed)")"

fresh "green run"
echo "$completed" >"$STATE/runs"
echo "$green" >"$STATE/jobs"
expect 0 'CI Success passed'
grep -qF "runs?event=push&branch=master&head_sha=$sha&" "$STATE/urls" || die "runs query is not filtered"
grep -qF '/runs/7/attempts/1/jobs?' "$STATE/urls" || die "jobs of the attempt not queried"

fresh "run appears, then CI Success goes from unlisted to success while the run is in progress"
runs_json >"$STATE/runs.1"
echo "$running" >"$STATE/runs"
echo "$other" >"$STATE/jobs.1"
jobs_json queued null >"$STATE/jobs.2"
jobs_json in_progress null >"$STATE/jobs.3"
echo "$green" >"$STATE/jobs"
expect 0 'CI Success passed'
[[ "$(cat "$STATE/jobs.count")" == 4 ]] || die "did not keep polling until success"

fresh "CI Success on the second page of jobs"
echo "$completed" >"$STATE/runs"
printf '%s\n%s\n' "$other" "$green" >"$STATE/jobs"
expect 0 'CI Success passed'

for conclusion in failure cancelled skipped timed_out neutral null; do
  fresh "CI Success concluded $conclusion"
  echo "$completed" >"$STATE/runs"
  jobs_json completed "$conclusion" >"$STATE/jobs"
  expect 1 "concluded $conclusion"
done

fresh "run completed without CI Success"
echo "$completed" >"$STATE/runs"
echo "$other" >"$STATE/jobs"
expect 1 'without a CI Success job'

fresh "no run"
runs_json >"$STATE/runs"
echo "$green" >"$STATE/jobs"
RUN_APPEAR_TIMEOUT=0 expect 1 'no ci.yml push run on master'

fresh "only runs of another event, branch or commit"
runs_json "$(run_json completed 1 1 1 schedule)" "$(run_json completed 1 2 2 pull_request)" \
  "$(run_json completed 1 3 3 push develop)" \
  "$(run_json completed 1 4 4 push master 2222222222222222222222222222222222222222)" >"$STATE/runs"
echo "$green" >"$STATE/jobs"
RUN_APPEAR_TIMEOUT=0 expect 1 'no ci.yml push run on master'

fresh "highest run number and its latest attempt"
runs_json "$(run_json completed 1 8 4)" "$(run_json completed 3 9 5)" "$(run_json completed 1 6 2)" >"$STATE/runs"
echo "$red" >"$STATE/jobs"
expect 1 'concluded failure in attempt 3'
grep -qF '/runs/9/attempts/3/jobs?' "$STATE/urls" || die "wrong run or attempt queried"

# A bad response must be retried, not read as a verdict: the red job that follows decides.
for bad in ERROR '' '{}' 'not json' '{"message":"rate limit"}'; do
  fresh "bad runs response: ${bad:-empty}"
  echo "$bad" >"$STATE/runs.1"
  echo "$completed" >"$STATE/runs"
  echo "$red" >"$STATE/jobs"
  expect 1 'concluded failure'

  fresh "bad jobs response: ${bad:-empty}"
  echo "$completed" >"$STATE/runs"
  echo "$bad" >"$STATE/jobs.1"
  echo "$red" >"$STATE/jobs"
  expect 1 'concluded failure'
done

fresh "persistent API error"
echo ERROR >"$STATE/runs"
WAIT_TIMEOUT=2 expect 1 'timed out .*API error'

fresh "CI Success never finishes"
echo "$running" >"$STATE/runs"
jobs_json in_progress null >"$STATE/jobs"
WAIT_TIMEOUT=2 expect 1 'timed out .*CI Success: pending in_progress'

current="abbreviated commit SHA"
status=0
"$script" 1111111 >"$tmp/log" 2>&1 || status=$?
[[ "$status" == 2 ]] || die "exit status $status, expected 2"

echo "wait-ci-success.sh: all tests passed"
