#!/usr/bin/env bash
# Wait for the "CI Success" job of the ci.yml push run on master for one commit.
# Exits 0 only when that job of the latest run attempt concluded "success".
#
# Usage: wait-ci-success.sh <commit-sha>
# Environment: GH_TOKEN, GH_REPO (defaults to the repository of the checkout);
#   RUN_APPEAR_TIMEOUT, WAIT_TIMEOUT and POLL_INTERVAL in seconds.
set -euo pipefail

if [[ $# -ne 1 || ! "$1" =~ ^[0-9a-f]{40}$ ]]; then
  echo "usage: $0 <40-character-commit-sha>" >&2
  exit 2
fi

sha="$1"
run_appear_timeout="${RUN_APPEAR_TIMEOUT:-300}"
wait_timeout="${WAIT_TIMEOUT:-3600}"
poll_interval="${POLL_INTERVAL:-30}"

state="no response yet"
url=""
errors=0

fail() {
  echo "::error::$1${url:+ ($url)}"
  exit 1
}

retry_after_error() {
  errors=$((errors + 1))
  state="API error or unexpected response: $1"
  echo "$state; attempt $errors, retrying"
  sleep $((poll_interval * (errors < 4 ? errors : 4)))
}

SECONDS=0
while true; do
  if ((SECONDS >= wait_timeout)); then
    fail "timed out after ${wait_timeout}s waiting for CI Success of $sha; last state: $state"
  fi

  # The filters are repeated in jq so that an ignored query parameter cannot widen the match.
  if ! run="$(gh api "repos/{owner}/{repo}/actions/workflows/ci.yml/runs?event=push&branch=master&head_sha=$sha&per_page=100" |
    jq -rs --arg sha "$sha" '
      if length != 1 or (.[0].workflow_runs | type) != "array" then error("no workflow_runs array") else . end
      | [.[0].workflow_runs[] | select(.head_sha == $sha and .event == "push" and .head_branch == "master")]
      | max_by(.run_number) // empty
      | [.id, .run_attempt, .status, .html_url] | @tsv')"; then
    retry_after_error "listing CI runs"
    continue
  fi

  if [[ -z "$run" ]]; then
    errors=0
    state="no ci.yml push run on master"
    if ((SECONDS >= run_appear_timeout)); then
      fail "no ci.yml push run on master for $sha after ${run_appear_timeout}s"
    fi
    echo "$state for $sha yet (${SECONDS}s)"
    sleep "$poll_interval"
    continue
  fi

  IFS=$'\t' read -r run_id attempt run_status url <<<"$run"

  if ! job="$(gh api --paginate "repos/{owner}/{repo}/actions/runs/$run_id/attempts/$attempt/jobs?per_page=100" |
    jq -rs '
      if length == 0 or any(.[]; (.jobs | type) != "array") then error("no jobs array") else . end
      | [.[].jobs[] | select(.name == "CI Success")]
      | if length == 0 then "missing"
        elif any(.[]; .status == "completed" and .conclusion != "success") then
          "concluded " + ([.[] | select(.status == "completed" and .conclusion != "success") | .conclusion // "null"][0])
        elif all(.[]; .status == "completed") then "success"
        else "pending " + ([.[] | select(.status != "completed") | .status][0])
        end')"; then
    retry_after_error "listing jobs of run $run_id attempt $attempt"
    continue
  fi
  errors=0
  state="run attempt $attempt is $run_status, CI Success: $job"

  case "$job" in
    success)
      echo "CI Success passed for $sha, attempt $attempt: $url"
      exit 0
      ;;
    concluded\ *)
      fail "CI Success of $sha $job in attempt $attempt"
      ;;
    missing)
      if [[ "$run_status" == "completed" ]]; then
        fail "the CI run of $sha completed (attempt $attempt) without a CI Success job"
      fi
      ;;
  esac

  echo "$state (${SECONDS}s): $url"
  sleep "$poll_interval"
done
