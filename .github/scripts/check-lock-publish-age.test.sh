#!/usr/bin/env bash
# Tests check-lock-publish-age.py against a file:// sparse index and a temporary git
# repository, without network access.
set -euo pipefail

script="$(cd "$(dirname "$0")" && pwd)/check-lock-publish-age.py"
# Without this, Python's own exit status 2 for a missing file would satisfy the exit 2 cases.
[[ -f "$script" ]] || {
  echo "FAIL: checker not found: $script" >&2
  exit 1
}
# Resolved here because the cases run outside the project, where a version-manager shim may differ.
python="$(python3 -c 'import sys; print(sys.executable)')"

tmp="$(mktemp -d)"
server_pid=''
stop_server() {
  if [[ -n "$server_pid" ]]; then
    kill "$server_pid" 2>/dev/null || true
    wait "$server_pid" 2>/dev/null || true
    server_pid=''
  fi
}
trap 'stop_server; rm -rf "$tmp"' EXIT

# CI runners have no git identity, and a developer's signing or hook settings must not apply.
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
export GIT_AUTHOR_NAME=test GIT_AUTHOR_EMAIL=test@example.invalid
export GIT_COMMITTER_NAME=test GIT_COMMITTER_EMAIL=test@example.invalid
unset PUBLISH_AGE_CONFIG PUBLISH_AGE_EXEMPTIONS

now=1800000000
day=86400
old=$((now - 30 * day))
young=$((now - day))
crates_io='registry+https://github.com/rust-lang/crates.io-index'
zero=0000000000000000000000000000000000000000
current=setup

die() {
  echo "FAIL: $current: $1" >&2
  cat "$tmp/log" >&2 2>/dev/null || true
  exit 1
}

# package <name> <version> [<source>]
package() {
  printf '[[package]]\nname = "%s"\nversion = "%s"\n' "$1" "$2"
  if [[ -n "${3:-}" ]]; then printf 'source = "%s"\n' "$3"; fi
  printf '\n'
}

registry() { package "$1" "$2" "$crates_io"; }

lock() {
  printf 'version = 4\n\n'
  cat
}

# index_path <name>: the sparse-index location of a crate.
index_path() {
  local lower
  lower="$(printf '%s' "$1" | tr '[:upper:]' '[:lower:]')"
  case ${#lower} in
    1) echo "1/$lower" ;;
    2) echo "2/$lower" ;;
    3) echo "3/${lower:0:1}/$lower" ;;
    *) echo "${lower:0:2}/${lower:2:2}/$lower" ;;
  esac
}

rfc3339() {
  "$python" -c 'import datetime, sys
print(datetime.datetime.fromtimestamp(int(sys.argv[1]), datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"))' "$1"
}

# publish_at <relative index path> <name> <version> [<epoch seconds>]; no epoch omits pubtime.
publish_at() {
  mkdir -p "$tmp/index/$(dirname "$1")"
  local pubtime=''
  if [[ -n "${4:-}" ]]; then pubtime=",\"pubtime\":\"$(rfc3339 "$4")\""; fi
  printf '{"name":"%s","vers":"%s","deps":[],"cksum":"00","features":{},"yanked":false%s}\n' \
    "$2" "$3" "$pubtime" >>"$tmp/index/$1"
}

# publish <name> <version> [<epoch seconds>]
publish() { publish_at "$(index_path "$1")" "$@"; }

config() {
  cat >"$tmp/repo/.cargo/config.toml"
}

cooldown() {
  printf '[registry]\nglobal-min-publish-age = "%s"\n' "$1" | config
}

exemptions() {
  cat >"$tmp/repo/.github/publish-age-exemptions.txt"
}

# fresh <case name>: a repository whose base commit locks the workspace crate and `kept`,
# a 7 day cooldown, no exemptions and an index knowing `kept` 1.0.0.
fresh() {
  current="$1"
  rm -rf "$tmp/repo" "$tmp/index" "$tmp/log"
  mkdir -p "$tmp/repo/.cargo" "$tmp/repo/.github" "$tmp/index"
  git -C "$tmp/repo" init -q
  {
    package app 0.1.0
    registry kept 1.0.0
  } | lock >"$tmp/repo/Cargo.lock"
  git -C "$tmp/repo" add Cargo.lock
  git -C "$tmp/repo" commit -q -m base
  base="$(git -C "$tmp/repo" rev-parse HEAD)"
  cooldown '7 days'
  exemptions </dev/null
  publish kept 1.0.0 "$old"
}

# head_lock: the head Cargo.lock is the base one plus the packages on stdin.
head_lock() {
  {
    package app 0.1.0
    registry kept 1.0.0
    cat
  } | lock >"$tmp/repo/Cargo.lock"
}

# adds <name> <version> <epoch seconds>: a published crates.io version new in the head lock.
adds() {
  registry "$1" "$2" | head_lock
  publish "$1" "$2" "$3"
}

# check <argument>...: runs the checker in the repository.
check() {
  status=0
  (cd "$tmp/repo" &&
    CRATES_INDEX_URL="${index_url:-file://$tmp/index}" PUBLISH_AGE_NOW="$now" \
      "$python" "$script" "$@") >"$tmp/log" 2>&1 || status=$?
}

# expect <exit status> [<argument>...]; the arguments default to `--base <base commit>`.
expect() {
  local want="$1"
  shift
  if [[ $# -eq 0 ]]; then set -- --base "$base"; fi
  check "$@"
  [[ "$status" == "$want" ]] || die "exit status $status, expected $want"
  if grep -q '^Traceback' "$tmp/log"; then die "uncaught exception"; fi
}

logged() { grep -q -- "$1" "$tmp/log" || die "output does not contain: $1"; }
not_logged() {
  if grep -q -- "$1" "$tmp/log"; then die "output contains: $1"; fi
}

# annotated <level> <text>...: one annotation line of that level holds every text.
annotated() {
  local lines text
  lines="$(grep "^::$1" "$tmp/log" || true)"
  shift
  for text in "$@"; do
    lines="$(grep -F -- "$text" <<<"$lines" || true)"
  done
  [[ -n "$lines" ]] || die "no annotation with: $*"
}

# commit_all: commits the whole working tree, deletions included.
commit_all() {
  git -C "$tmp/repo" add -A -f
  git -C "$tmp/repo" commit -q --allow-empty -m change
}

# release <tag>: commits the working tree and tags the commit.
release() {
  commit_all
  git -C "$tmp/repo" tag "$1"
}

# unrelated: a further commit that leaves the lockfile alone.
unrelated() {
  echo "$RANDOM" >>"$tmp/repo/unrelated"
  commit_all
}

# commit_base: the base revision becomes the current working tree, config included.
commit_base() {
  commit_all
  base="$(git -C "$tmp/repo" rev-parse HEAD)"
}

# --- outcomes ---

fresh "young version"
adds fresh-crate 2.0.0 "$young"
expect 1
annotated error fresh-crate 2.0.0 "$(rfc3339 "$young" | cut -c1-19)"

fresh "old version"
adds fresh-crate 2.0.0 "$old"
expect 0
not_logged '^::error'
not_logged '^::warning'

fresh "nothing added"
expect 0
not_logged '^::error'

fresh "a young version already in the base lock is not checked"
: >"$tmp/index/$(index_path kept)"
publish kept 1.0.0 "$young"
expect 0
not_logged '^::error'

fresh "new version of a locked crate"
{ registry kept 1.1.0; } | head_lock
publish kept 1.1.0 "$young"
expect 1
annotated error kept 1.1.0

fresh "the index line of the locked version decides"
publish fresh-crate 1.0.0 "$young"
adds fresh-crate 2.0.0 "$old"
publish fresh-crate 3.0.0 "$young"
expect 0

fresh "every young version is reported"
{
  registry first-young 1.0.0
  registry second-young 1.0.0
} | head_lock
publish first-young 1.0.0 "$young"
publish second-young 1.0.0 "$young"
expect 1
annotated error first-young
annotated error second-young

fresh "sparse source is checked"
package fresh-crate 2.0.0 'sparse+https://index.crates.io/' | head_lock
publish fresh-crate 2.0.0 "$young"
expect 1
annotated error fresh-crate

fresh "path and git packages are skipped"
{
  package local-crate 1.0.0
  package git-crate 1.0.0 'git+https://example.invalid/repo?rev=1#0123456789'
} | head_lock
expect 0
not_logged '^::error'

fresh "missing pubtime"
registry fresh-crate 2.0.0 | head_lock
publish fresh-crate 2.0.0
expect 0
annotated warning fresh-crate

fresh "age equal to the cooldown is eligible"
adds fresh-crate 2.0.0 $((now - 7 * day))
expect 0

fresh "one second short of the cooldown"
adds fresh-crate 2.0.0 $((now - 7 * day + 1))
expect 1

fresh "pubtime in the future"
adds fresh-crate 2.0.0 $((now + day))
expect 1

fresh "explicit head lock"
{
  package app 0.1.0
  registry other-young 1.0.0
} | lock >"$tmp/repo/other.lock"
publish other-young 1.0.0 "$young"
expect 1 --base "$base" other.lock
annotated error other-young

# --- exemptions ---

fresh "exempted young version"
adds fresh-crate 2.0.0 "$young"
echo 'fresh-crate 2.0.0 urgent security fix' | exemptions
expect 0
annotated notice fresh-crate 2.0.0
not_logged '^::warning'

fresh "comments, blank lines, pre-release and build versions"
{
  registry fresh_crate 2.0.0-rc.1
  registry other-crate 1.0.0+build.5
} | head_lock
publish fresh_crate 2.0.0-rc.1 "$young"
publish other-crate 1.0.0+build.5 "$young"
printf '%s\n' '# a comment' '' '   # an indented comment' '   ' \
  'fresh_crate 2.0.0-rc.1 urgent fix' 'other-crate 1.0.0+build.5 urgent fix' | exemptions
expect 0

fresh "exemption of another version"
adds fresh-crate 2.0.0 "$young"
echo 'fresh-crate 2.0.1 urgent fix' | exemptions
expect 1
annotated error fresh-crate 2.0.0

fresh "exemption of another crate"
adds fresh-crate 2.0.0 "$young"
echo 'other-crate 2.0.0 urgent fix' | exemptions
expect 1

fresh "stale exemption: version not in the lock"
echo 'gone-crate 1.0.0 urgent fix' | exemptions
expect 0
annotated warning gone-crate 1.0.0

fresh "stale exemption: version older than the cooldown"
adds fresh-crate 2.0.0 "$old"
echo 'fresh-crate 2.0.0 urgent fix' | exemptions
expect 0
annotated warning fresh-crate 2.0.0

for line in \
  'fresh-crate 2.0.0' \
  'fresh-crate 2.0.0   ' \
  'fresh-crate' \
  'fresh-crate ^2.0.0 reason' \
  'fresh-crate >=2.0.0 reason' \
  'fresh-crate =2.0.0 reason' \
  'fresh-crate 2.* reason' \
  'fresh-crate * reason' \
  'fresh-crate 2.0 reason' \
  'fresh/crate 2.0.0 reason'; do
  fresh "malformed exemption: '$line'"
  adds fresh-crate 2.0.0 "$old"
  printf '%s\n' "$line" | exemptions
  expect 1
  annotated error
done

fresh "missing exemptions file, old version"
rm "$tmp/repo/.github/publish-age-exemptions.txt"
adds fresh-crate 2.0.0 "$old"
expect 0
not_logged '^::warning'

fresh "missing exemptions file, young version"
rm "$tmp/repo/.github/publish-age-exemptions.txt"
adds fresh-crate 2.0.0 "$young"
expect 1
annotated error fresh-crate 2.0.0

# --- cooldown value ---

fresh "zero cooldown with a unit"
adds fresh-crate 2.0.0 "$young"
cooldown '0 days'
expect 0
annotated notice

fresh "zero cooldown"
adds fresh-crate 2.0.0 "$young"
cooldown 0
expect 0
annotated notice

fresh "no cooldown configured"
adds fresh-crate 2.0.0 "$young"
printf '[build]\nwarnings = "deny"\n' | config
expect 0
annotated notice

fresh "registries.crates-io overrides a zero global value"
adds fresh-crate 2.0.0 "$young"
printf '[registry]\nglobal-min-publish-age = "0"\n[registries.crates-io]\nmin-publish-age = "7 days"\n' | config
expect 1

fresh "registries.crates-io overrides a set global value"
adds fresh-crate 2.0.0 "$young"
printf '[registry]\nglobal-min-publish-age = "7 days"\n[registries.crates-io]\nmin-publish-age = "0"\n' | config
expect 0

fresh "commented-out override is ignored"
adds fresh-crate 2.0.0 "$young"
printf '[registry]\nglobal-min-publish-age = "7 days"\n# global-min-publish-age = "0"\n' | config
expect 1

fresh "commented-out cooldown"
adds fresh-crate 2.0.0 "$young"
printf '[registry]\n# global-min-publish-age = "7 days"\n' | config
expect 0
annotated notice

fresh "the key in another table is ignored"
adds fresh-crate 2.0.0 "$young"
printf '[registry]\nglobal-min-publish-age = "7 days"\n[other]\nglobal-min-publish-age = "0"\n' | config
expect 1

for value in '7' 'days' '7 fortnights' '-1 days' '1.5 days' 'soon' ''; do
  fresh "invalid cooldown: '$value'"
  adds fresh-crate 2.0.0 "$old"
  cooldown "$value"
  expect 1
  annotated error
done

for unit in second:1 minute:60 hour:3600 day:86400 week:604800 month:2629746; do
  name="${unit%:*}"
  seconds="${unit#*:}"
  for value in "1 $name:$seconds" "2 ${name}s:$((2 * seconds))"; do
    text="${value%:*}"
    age="${value#*:}"
    fresh "$text: age equal to the cooldown"
    cooldown "$text"
    adds fresh-crate 2.0.0 $((now - age))
    expect 0
    fresh "$text: one second short"
    cooldown "$text"
    adds fresh-crate 2.0.0 $((now - age + 1))
    expect 1
  done
done

fresh "default config and exemption paths can be overridden"
adds fresh-crate 2.0.0 "$young"
printf '[registry]\nglobal-min-publish-age = "7 days"\n' >"$tmp/repo/other-config.toml"
echo 'fresh-crate 2.0.0 urgent fix' >"$tmp/repo/other-exemptions.txt"
cooldown 0
PUBLISH_AGE_CONFIG=other-config.toml expect 1
PUBLISH_AGE_CONFIG=other-config.toml PUBLISH_AGE_EXEMPTIONS=other-exemptions.txt expect 0
annotated notice fresh-crate

# --- cooldown source: the stricter of the base and head configs ---

fresh "head lowers the cooldown"
commit_base
cooldown '1 day'
adds fresh-crate 2.0.0 $((now - 3 * day))
expect 1
annotated notice 'lower than base' '1 day' '7 days'
annotated error fresh-crate 2.0.0

fresh "head adds a zero registry override"
commit_base
printf '[registry]\nglobal-min-publish-age = "7 days"\n[registries.crates-io]\nmin-publish-age = "0"\n' | config
adds fresh-crate 2.0.0 "$young"
expect 1
annotated notice 'lower than base'

fresh "head deletes the config"
commit_base
rm "$tmp/repo/.cargo/config.toml"
adds fresh-crate 2.0.0 "$young"
expect 1
annotated error fresh-crate 2.0.0

fresh "head raises the cooldown"
commit_base
cooldown '14 days'
adds fresh-crate 2.0.0 $((now - 10 * day))
expect 1
not_logged 'lower than base'

fresh "base registry override beats its global value"
printf '[registry]\nglobal-min-publish-age = "0"\n[registries.crates-io]\nmin-publish-age = "7 days"\n' | config
commit_base
cooldown 0
adds fresh-crate 2.0.0 "$young"
expect 1

# fresh() commits no config, so the base side of these is an absent file.
for case in 3:1 8:0; do
  fresh "base without a config, version ${case%:*} days old"
  adds fresh-crate 2.0.0 $((now - ${case%:*} * day))
  expect "${case#*:}"

  fresh "base config without the key, version ${case%:*} days old"
  printf '[build]\nwarnings = "deny"\n' | config
  commit_base
  cooldown '7 days'
  adds fresh-crate 2.0.0 $((now - ${case%:*} * day))
  expect "${case#*:}"
done

# unconfigured <absent|no_key|zero>: a config that sets no cooldown.
unconfigured() {
  case "$1" in
    absent) rm -f "$tmp/repo/.cargo/config.toml" ;;
    no_key) printf '[build]\nwarnings = "deny"\n' | config ;;
    zero) cooldown 0 ;;
  esac
}

for base_side in absent no_key zero; do
  for head_side in absent no_key zero; do
    fresh "no cooldown on either side: base $base_side, head $head_side"
    unconfigured "$base_side"
    commit_base
    unconfigured "$head_side"
    adds fresh-crate 2.0.0 "$young"
    expect 0
    annotated notice
    not_logged '^::error'
  done
done

for invalid in '[registry]\nglobal-min-publish-age = "soon"\n' '[registry\n'; do
  fresh "invalid base config: $invalid"
  printf '%b' "$invalid" | config
  commit_base
  cooldown '7 days'
  adds fresh-crate 2.0.0 "$old"
  expect 2
  annotated error
done

fresh "invalid head value over a valid base"
commit_base
cooldown soon
adds fresh-crate 2.0.0 "$old"
expect 1
annotated error

# --- since the last release ---

fresh "a young version stays flagged on the next push"
release v0.1.0
adds fresh-crate 2.0.0 "$young"
commit_all
unrelated
expect 1 --since-release
annotated notice v0.1.0
annotated error fresh-crate 2.0.0

fresh "a lowered cooldown after the release does not apply"
release v0.1.0
cooldown '1 day'
adds fresh-crate 2.0.0 $((now - 3 * day))
commit_all
unrelated
expect 1 --since-release
annotated notice 'lower than base'

fresh "a tag on HEAD is not the baseline"
release v0.1.0
adds fresh-crate 2.0.0 "$young"
release v0.2.0
expect 1 --since-release
annotated notice v0.1.0
annotated error fresh-crate 2.0.0

fresh "a version in the release is not checked"
adds fresh-crate 2.0.0 "$young"
release v0.1.0
unrelated
expect 0 --since-release
annotated notice v0.1.0
not_logged '^::error'

# Without a tag the baseline is empty, so even `kept` from the first commit is checked.
for tags in none head; do
  fresh "no release tag before HEAD ($tags tagged), old entries only"
  adds fresh-crate 2.0.0 "$old"
  commit_all
  if [[ "$tags" == head ]]; then git -C "$tmp/repo" tag v0.1.0; fi
  expect 0 --since-release
  annotated notice 'checking every entry'
  not_logged '^::error'

  fresh "no release tag before HEAD ($tags tagged), one young entry"
  : >"$tmp/index/$(index_path kept)"
  publish kept 1.0.0 "$young"
  unrelated
  if [[ "$tags" == head ]]; then git -C "$tmp/repo" tag v0.1.0; fi
  expect 1 --since-release
  annotated notice 'checking every entry'
  annotated error kept 1.0.0
done

fresh "HEAD without a parent"
: >"$tmp/index/$(index_path kept)"
publish kept 1.0.0 "$young"
expect 1 --since-release
annotated notice 'checking every entry'
annotated error kept 1.0.0

# Each ignored tag sits on a commit that already locks the young version: choosing it would pass.
for tag in nightly v1.2 vX.Y.Z; do
  fresh "tag $tag is not a release"
  release v0.1.0
  adds fresh-crate 2.0.0 "$young"
  release "$tag"
  unrelated
  expect 1 --since-release
  annotated notice v0.1.0
  annotated error fresh-crate 2.0.0
done

fresh "a release tag on a side branch is not a baseline"
release v0.1.0
adds fresh-crate 2.0.0 "$young"
commit_all
main_branch="$(git -C "$tmp/repo" symbolic-ref --short HEAD)"
git -C "$tmp/repo" checkout -q -b side
unrelated
git -C "$tmp/repo" tag v9.9.9
git -C "$tmp/repo" checkout -q "$main_branch"
echo change >"$tmp/repo/main-only"
commit_all
expect 1 --since-release
annotated notice v0.1.0
annotated error fresh-crate 2.0.0

fresh "the nearest release tag wins"
release v0.9.0
adds fresh-crate 2.0.0 "$young"
release v0.10.0
unrelated
expect 0 --since-release
annotated notice v0.10.0
not_logged '^::error'

fresh "exempted version since the release, then aged"
release v0.1.0
adds fresh-crate 2.0.0 "$young"
echo 'fresh-crate 2.0.0 urgent security fix' | exemptions
commit_all
unrelated
expect 0 --since-release
annotated notice fresh-crate 2.0.0
not_logged '^::warning'
now=$((now + 8 * day)) expect 0 --since-release
annotated warning fresh-crate 2.0.0

# --- merge commits, as a pull request is checked ---

# start_branch: further commits go to `change`, branched from the current commit.
start_branch() {
  main_branch="$(git -C "$tmp/repo" symbolic-ref --short HEAD)"
  git -C "$tmp/repo" checkout -q -b change
}

end_branch() { git -C "$tmp/repo" checkout -q "$main_branch"; }

# merge_branch: HEAD becomes a merge commit with the parents (main, change).
merge_branch() { git -C "$tmp/repo" merge -q --no-ff -m merge change; }

fresh "merge commit: the baseline follows the first parent"
release v0.1.0
start_branch
adds fresh-crate 2.0.0 "$young"
commit_all
end_branch
echo moved >"$tmp/repo/main-only"
release v0.2.0
merge_branch
expect 1 --since-release
annotated notice v0.2.0
annotated error fresh-crate 2.0.0

fresh "merge commit: the branch removes an exemption"
release v0.1.0
adds fresh-crate 2.0.0 "$young"
echo 'fresh-crate 2.0.0 urgent security fix' | exemptions
commit_all
start_branch
exemptions </dev/null
commit_all
end_branch
unrelated
merge_branch
expect 1 --since-release
annotated error fresh-crate 2.0.0

fresh "merge commit: the branch raises the cooldown"
cooldown '2 days'
release v0.1.0
adds fresh-crate 2.0.0 $((now - 3 * day))
commit_all
start_branch
cooldown '7 days'
commit_all
end_branch
unrelated
merge_branch
expect 1 --since-release
annotated error fresh-crate 2.0.0

# --- base revision ---

fresh "all-zero base"
adds fresh-crate 2.0.0 "$old"
expect 2 --base "$zero"
annotated error

fresh "unknown base"
adds fresh-crate 2.0.0 "$old"
expect 2 --base 1111111111111111111111111111111111111111
annotated error

fresh "base without a lockfile"
git -C "$tmp/repo" rm -q --cached Cargo.lock
git -C "$tmp/repo" commit -q -m 'no lock'
expect 2 --base "$(git -C "$tmp/repo" rev-parse HEAD)"
annotated error

fresh "empty base"
adds fresh-crate 2.0.0 "$young"
git -C "$tmp/repo" add Cargo.lock
expect 2 --base ''
annotated error

# --- retries ---

cat >"$tmp/server.py" <<'PY'
"""Serves the index; the first <count> requests are answered with <status> instead."""
import functools, http.server, pathlib, sys

root, status, count, port_file, requests = sys.argv[1:]
failures = int(count)


class Handler(http.server.SimpleHTTPRequestHandler):
    def do_GET(self):
        global failures
        with open(requests, "a") as log:
            log.write(self.path + "\n")
        if failures:
            failures -= 1
            self.send_error(int(status))
        else:
            super().do_GET()

    def log_message(self, *_):
        pass


server = http.server.HTTPServer(("127.0.0.1", 0), functools.partial(Handler, directory=root))
partial = pathlib.Path(port_file + ".partial")
partial.write_text(str(server.server_port))
partial.rename(port_file)
server.serve_forever()
PY

# serve <status> <count>: an HTTP index failing its first <count> requests with <status>.
serve() {
  stop_server
  rm -f "$tmp/port"
  : >"$tmp/requests"
  "$python" -I "$tmp/server.py" "$tmp/index" "$1" "$2" "$tmp/port" "$tmp/requests" >"$tmp/server.log" 2>&1 &
  server_pid=$!
  local attempt
  for attempt in {1..100}; do
    if [[ -f "$tmp/port" ]]; then return; fi
    sleep 0.1
  done
  cat "$tmp/server.log" >&2
  die "index server did not start after $attempt attempts"
}

requests() { grep -c . "$tmp/requests" || true; }

# check_served <exit status>: runs the checker against the server of `serve`.
check_served() {
  no_proxy=127.0.0.1 index_url="http://127.0.0.1:$(cat "$tmp/port")" expect "$1"
}

fresh "a server error is retried"
adds fresh-crate 2.0.0 "$old"
serve 503 1
check_served 0
[[ "$(requests)" == 2 ]] || die "$(requests) requests, expected 2"

fresh "a client error is not retried"
adds fresh-crate 2.0.0 "$old"
serve 404 1
check_served 2
annotated error fresh-crate
[[ "$(requests)" == 1 ]] || die "$(requests) requests, expected 1"
stop_server

# --- index layout ---

for entry in a:1/a cc:2/cc syn:3/s/syn serde:se/rd/serde Inflector:in/fl/inflector; do
  name="${entry%:*}"
  path="${entry#*:}"
  fresh "index path of $name"
  registry "$name" 9.0.0 | head_lock
  publish_at "$path" "$name" 9.0.0 "$young"
  expect 1
  annotated error "$name" 9.0.0
done

# --- environment failures exit 2, never 1 ---

fresh "version missing from the index"
adds fresh-crate 2.0.0 "$old"
{ registry fresh-crate 2.0.1; } | head_lock
expect 2
annotated error fresh-crate

fresh "crate missing from the index"
registry unknown-crate 1.0.0 | head_lock
expect 2
annotated error unknown-crate

fresh "unreachable index"
adds fresh-crate 2.0.0 "$old"
index_url=http://127.0.0.1:1 expect 2
annotated error

fresh "index line that is not JSON"
registry fresh-crate 2.0.0 | head_lock
mkdir -p "$tmp/index/fr/es"
echo 'not json' >"$tmp/index/fr/es/fresh-crate"
expect 2
annotated error

fresh "unparseable pubtime"
registry fresh-crate 2.0.0 | head_lock
mkdir -p "$tmp/index/fr/es"
echo '{"name":"fresh-crate","vers":"2.0.0","pubtime":"yesterday"}' >"$tmp/index/fr/es/fresh-crate"
expect 2
annotated error

fresh "unparseable head lock"
echo '[[package' >"$tmp/repo/Cargo.lock"
expect 2
annotated error

fresh "unexpected head lock shape"
printf 'version = 4\n[[package]]\nversion = "1.0.0"\nsource = "%s"\n' "$crates_io" >"$tmp/repo/Cargo.lock"
expect 2
annotated error

fresh "missing head lock"
rm "$tmp/repo/Cargo.lock"
expect 2
annotated error

fresh "unparseable head cargo config"
adds fresh-crate 2.0.0 "$old"
echo '[registry' | config
expect 1
annotated error

# usage_error <argument>...: refused before anything is checked.
usage_error() {
  check "$@"
  [[ "$status" == 2 ]] || die "exit status $status, expected 2 for: $*"
  if grep -q '^Traceback' "$tmp/log"; then die "uncaught exception"; fi
}

fresh "no arguments"
usage_error

fresh "neither mode"
adds fresh-crate 2.0.0 "$old"
usage_error "$base"
usage_error Cargo.lock

fresh "both modes"
adds fresh-crate 2.0.0 "$old"
release v0.1.0
unrelated
usage_error --base "$base" --since-release
usage_error --since-release --base "$base"

fresh "base mode without a revision"
usage_error --base

fresh "absolute config path"
adds fresh-crate 2.0.0 "$old"
PUBLISH_AGE_CONFIG="$tmp/repo/.cargo/config.toml" expect 2
annotated error

# A faked version works on any interpreter; `tomllib` stays importable, so only the check can fail.
fresh "old Python is refused"
status=0
(cd "$tmp/repo" && "$python" - "$script" --base "$base" >"$tmp/log" 2>&1 <<'PY') || status=$?
import collections, runpy, sys
Version = collections.namedtuple("Version", "major minor micro releaselevel serial")
sys.version_info = Version(3, 10, 0, "final", 0)
sys.argv = sys.argv[1:]
runpy.run_path(sys.argv[0], run_name="__main__")
PY
[[ "$status" == 2 ]] || die "exit status $status, expected 2"
logged '3\.11'

# A real old interpreter, where one exists, also catches an unguarded `import tomllib`.
if [[ -x /usr/bin/python3 ]] && /usr/bin/python3 -c 'import sys; sys.exit(sys.version_info >= (3, 11))'; then
  fresh "real Python older than 3.11"
  status=0
  (cd "$tmp/repo" && /usr/bin/python3 "$script" --base "$base") >"$tmp/log" 2>&1 || status=$?
  [[ "$status" == 2 ]] || die "exit status $status, expected 2"
  logged '3\.11'
fi

echo "check-lock-publish-age.py: all tests passed"
