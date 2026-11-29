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
trap 'rm -rf "$tmp"' EXIT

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

# expect <exit status> [<argument>...]; the arguments default to the base commit.
expect() {
  local want="$1"
  shift
  if [[ $# -eq 0 ]]; then set -- "$base"; fi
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
expect 1 "$base" other.lock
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

# --- cooldown value ---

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

# --- base revision ---

fresh "all-zero base"
adds fresh-crate 2.0.0 "$young"
expect 0 "$zero"
annotated notice

fresh "unknown base"
adds fresh-crate 2.0.0 "$old"
expect 2 1111111111111111111111111111111111111111
annotated error

fresh "base without a lockfile"
git -C "$tmp/repo" rm -q --cached Cargo.lock
git -C "$tmp/repo" commit -q -m 'no lock'
expect 2 "$(git -C "$tmp/repo" rev-parse HEAD)"
annotated error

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

fresh "unparseable cargo config"
adds fresh-crate 2.0.0 "$old"
echo '[registry' | config
expect 2
annotated error

fresh "no arguments"
check
[[ "$status" == 2 ]] || die "exit status $status, expected 2"

# A faked version works on any interpreter; `tomllib` stays importable, so only the check can fail.
fresh "old Python is refused"
status=0
(cd "$tmp/repo" && "$python" - "$script" "$base" >"$tmp/log" 2>&1 <<'PY') || status=$?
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
  (cd "$tmp/repo" && /usr/bin/python3 "$script" "$base") >"$tmp/log" 2>&1 || status=$?
  [[ "$status" == 2 ]] || die "exit status $status, expected 2"
  logged '3\.11'
fi

echo "check-lock-publish-age.py: all tests passed"
