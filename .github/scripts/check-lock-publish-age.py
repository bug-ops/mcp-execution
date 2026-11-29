#!/usr/bin/env python3
"""Reject Cargo.lock versions from crates.io that are younger than the publish-age cooldown.

Cargo applies the cooldown only while resolving, so versions already written to the lockfile
are never re-checked. This compares the lockfile with the one of a baseline: the nearest release
tag before HEAD (CI, for pull requests and pushes) or a given revision (local use). The cooldown
is the stricter of the baseline's and the working tree's, so a change cannot relax the rule it is
checked by.

Usage: check-lock-publish-age.py (--base REV | --since-release) [HEAD_LOCK]

Environment: PUBLISH_AGE_CONFIG, PUBLISH_AGE_EXEMPTIONS, CRATES_INDEX_URL, PUBLISH_AGE_NOW.

Exit status: 0 pass, 1 policy failure, 2 the check could not be carried out.
"""

from __future__ import annotations

import sys

# Must precede `import tomllib`, which older interpreters lack.
if sys.version_info < (3, 11):
    print("::error::check-lock-publish-age.py needs Python 3.11 or later")
    sys.exit(2)

import argparse
import http.client
import json
import os
import re
import subprocess
import time
import tomllib
import urllib.error
import urllib.request
from collections.abc import Iterator
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path
from typing import NewType

CrateName = NewType("CrateName", str)
Version = NewType("Version", str)
Seconds = NewType("Seconds", int)

CRATES_IO_SOURCES = frozenset(
    {
        "registry+https://github.com/rust-lang/crates.io-index",
        "sparse+https://index.crates.io/",
    }
)
# Seconds per unit as cargo counts them; a month is 1/12 of a Gregorian year.
UNIT_SECONDS = {
    "second": 1,
    "minute": 60,
    "hour": 3600,
    "day": 86400,
    "week": 604800,
    "month": 2629746,
}
COOLDOWN_PATTERN = re.compile(rf"([0-9]+) +({'|'.join(UNIT_SECONDS)})s?")
CRATE_NAME_PATTERN = re.compile(r"[A-Za-z0-9_-]+")
_NUMBER = r"(?:0|[1-9][0-9]*)"
EXEMPTION_PATTERN = re.compile(
    rf"({CRATE_NAME_PATTERN.pattern})[ \t]+"
    rf"({_NUMBER}\.{_NUMBER}\.{_NUMBER}(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?)[ \t]+"
    r"(\S.*)"
)
# The glob of the release workflow's tag trigger, limited to versions.
RELEASE_TAG_GLOB = "v[0-9]*.[0-9]*.[0-9]*"
FETCH_TIMEOUT_SECONDS = 20
RETRY_DELAYS_SECONDS = (1, 2)


class PolicyError(Exception):
    """The repository breaks the cooldown policy (exit status 1)."""


class CheckError(Exception):
    """The check could not be carried out (exit status 2)."""


@dataclass(frozen=True, order=True)
class Package:
    name: CrateName
    version: Version

    def __str__(self) -> str:
        return f"{self.name} {self.version}"


@dataclass(frozen=True)
class Cooldown:
    seconds: Seconds
    text: str


NO_COOLDOWN = Cooldown(Seconds(0), "0")


@dataclass(frozen=True)
class BaseRevision:
    """Compare with a given revision."""

    revision: str


@dataclass(frozen=True)
class SinceRelease:
    """Compare with the nearest release tag before HEAD."""


Mode = BaseRevision | SinceRelease


@dataclass(frozen=True)
class Baseline:
    """What the working tree is compared with; the defaults stand for no baseline at all."""

    packages: frozenset[Package] = frozenset()
    cooldown: Cooldown = NO_COOLDOWN


def annotate(level: str, message: str) -> None:
    """Prints a GitHub Actions workflow command."""
    escaped = message.replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A")
    print(f"::{level}::{escaped}", flush=True)


def parse_cooldown(text: str) -> Cooldown:
    """The crates.io cooldown of a cargo config; raises `ValueError` on an invalid config."""
    config = tomllib.loads(text)
    try:
        value = config.get("registries", {}).get("crates-io", {}).get("min-publish-age")
        if value is None:
            value = config.get("registry", {}).get("global-min-publish-age")
    except AttributeError as error:
        raise ValueError("registry settings are not tables") from error
    if value is None or value == "0":
        return NO_COOLDOWN
    match = COOLDOWN_PATTERN.fullmatch(value) if isinstance(value, str) else None
    if match is None:
        raise ValueError(f"invalid publish-age cooldown {value!r}")
    return Cooldown(Seconds(int(match[1]) * UNIT_SECONDS[match[2]]), value)


def head_cooldown(path: Path) -> Cooldown:
    """The cooldown of the working tree, which the change under check can still fix."""
    try:
        return parse_cooldown(path.read_text(encoding="utf-8"))
    except FileNotFoundError:
        return NO_COOLDOWN
    except ValueError as error:
        raise PolicyError(f"{path}: {error}") from error


def base_cooldown(commit: str, path: Path) -> Cooldown:
    """The cooldown at the baseline; merged history cannot be fixed by the change under check."""
    if not git("ls-tree", "--name-only", commit, "--", str(path)):
        return NO_COOLDOWN
    try:
        return parse_cooldown(git("show", f"{commit}:./{path}"))
    except ValueError as error:
        raise CheckError(f"{path} at {commit}: {error}") from error


def read_exemptions(path: Path) -> dict[Package, str]:
    """The exempted versions and the reason of each."""
    try:
        text = path.read_text(encoding="utf-8")
    except FileNotFoundError:
        return {}
    exemptions: dict[Package, str] = {}
    malformed: list[str] = []
    for number, raw_line in enumerate(text.splitlines(), start=1):
        line = raw_line.strip()
        if not line or line.startswith("#"):
            continue
        match = EXEMPTION_PATTERN.fullmatch(line)
        if match is None:
            malformed.append(
                f"{path}:{number}: expected '<crate> <version> <reason>', got {line!r}"
            )
            continue
        exemptions[Package(CrateName(match[1]), Version(match[2]))] = match[3]
    if malformed:
        raise PolicyError("\n".join(malformed))
    return exemptions


def crates_io_packages(lock_text: str) -> frozenset[Package]:
    """The crates.io entries of a lockfile; path, git and other registries are left out."""

    def entries() -> Iterator[Package]:
        for entry in tomllib.loads(lock_text)["package"]:
            if entry.get("source") not in CRATES_IO_SOURCES:
                continue
            name, version = entry["name"], entry["version"]
            if not isinstance(name, str) or not CRATE_NAME_PATTERN.fullmatch(name):
                raise CheckError(f"unexpected crate name in Cargo.lock: {name!r}")
            if not isinstance(version, str):
                raise CheckError(f"unexpected version of {name} in Cargo.lock: {version!r}")
            yield Package(CrateName(name), Version(version))

    return frozenset(entries())


def git(*arguments: str) -> str:
    result = subprocess.run(["git", *arguments], capture_output=True, encoding="utf-8", check=False)
    if result.returncode != 0:
        raise CheckError(f"git {' '.join(arguments)} failed: {result.stderr.strip()}")
    return result.stdout


def resolve_commit(revision: str) -> str:
    # Resolving first rejects an empty revision, which `git show` would read from the index.
    return git("rev-parse", "--verify", "--end-of-options", f"{revision}^{{commit}}").strip()


def release_before_head() -> str | None:
    """The nearest release tag strictly before HEAD, which excludes a tag on HEAD itself."""
    if len(git("rev-list", "--parents", "--max-count=1", "HEAD").split()) == 1:
        return None
    if not git("tag", "--merged", "HEAD^", "--list", RELEASE_TAG_GLOB):
        return None
    return git("describe", "--tags", "--abbrev=0", "--match", RELEASE_TAG_GLOB, "HEAD^").strip()


def read_baseline(mode: Mode, config: Path) -> Baseline:
    if isinstance(mode, BaseRevision):
        commit = resolve_commit(mode.revision)
    else:
        tag = release_before_head()
        if tag is None:
            annotate("notice", "no release tag before HEAD; checking every entry")
            return Baseline()
        annotate("notice", f"comparing with release tag {tag}")
        commit = resolve_commit(f"refs/tags/{tag}")
    # The lockfile is read first: it proves the revision usable before a file counts as absent.
    packages = crates_io_packages(git("show", f"{commit}:Cargo.lock"))
    return Baseline(packages, base_cooldown(commit, config))


def index_path(name: CrateName) -> str:
    """The location of a crate in a sparse index."""
    lower = name.lower()
    if len(lower) <= 2:
        return f"{len(lower)}/{lower}"
    if len(lower) == 3:
        return f"3/{lower[0]}/{lower}"
    return f"{lower[:2]}/{lower[2:4]}/{lower}"


def fetch(url: str) -> str:
    """Reads an index file, retrying server and network failures but no client error."""
    delays = iter(RETRY_DELAYS_SECONDS)
    while True:
        try:
            with urllib.request.urlopen(url, timeout=FETCH_TIMEOUT_SECONDS) as response:
                return response.read().decode("utf-8")
        except urllib.error.HTTPError as error:
            if error.code < 500:
                raise CheckError(f"{url}: HTTP {error.code}") from error
            failure: Exception = error
        except urllib.error.URLError as error:
            if isinstance(error.reason, FileNotFoundError):
                raise CheckError(f"{url}: not found") from error
            failure = error
        except (OSError, http.client.HTTPException) as error:
            failure = error
        delay = next(delays, None)
        if delay is None:
            raise CheckError(f"{url}: {failure}") from failure
        time.sleep(delay)


class SparseIndex:
    """Publish times from a sparse registry index, fetched once per crate."""

    def __init__(self, url: str) -> None:
        self._url = url
        self._files: dict[CrateName, str] = {}

    def pubtime(self, package: Package) -> datetime | None:
        """When the version was published, `None` when the index does not say."""
        try:
            if package.name not in self._files:
                self._files[package.name] = fetch(f"{self._url}/{index_path(package.name)}")
            for line in self._files[package.name].splitlines():
                record = json.loads(line)
                if record["vers"] != package.version:
                    continue
                text = record.get("pubtime")
                if text is None:
                    return None
                published = datetime.fromisoformat(text)
                if published.tzinfo is None:
                    raise ValueError(f"pubtime without a time zone: {text!r}")
                return published
        except (CheckError, ValueError, KeyError, TypeError) as error:
            raise CheckError(f"cannot read the index entry of {package}: {error}") from error
        raise CheckError(f"{package} is not in the index")


def effective_cooldown(base: Cooldown, head: Cooldown) -> Cooldown:
    if head.seconds >= base.seconds:
        return head
    annotate(
        "notice",
        f"head cooldown {head.text} is lower than base {base.text}; checking with {base.text}",
    )
    return base


def check(mode: Mode, head_lock: Path) -> None:
    """Reports every added version that is too new and raises `PolicyError` if there is one."""
    config = Path(os.environ.get("PUBLISH_AGE_CONFIG", ".cargo/config.toml"))
    if config.is_absolute():
        raise CheckError(f"PUBLISH_AGE_CONFIG must be a repository-relative path: {config}")
    exemption_file = Path(
        os.environ.get("PUBLISH_AGE_EXEMPTIONS", ".github/publish-age-exemptions.txt")
    )
    baseline = read_baseline(mode, config)
    cooldown = effective_cooldown(baseline.cooldown, head_cooldown(config))
    exemptions = read_exemptions(exemption_file)
    if not cooldown.seconds:
        annotate("notice", "no publish-age cooldown is configured, publish ages not checked")
        return

    head = crates_io_packages(head_lock.read_text(encoding="utf-8"))
    added = head - baseline.packages
    index = SparseIndex(os.environ.get("CRATES_INDEX_URL", "https://index.crates.io"))
    now = float(os.environ.get("PUBLISH_AGE_NOW") or time.time())

    for package in sorted(exemptions.keys() - head):
        annotate("warning", f"stale exemption: {package} is not in {head_lock}")

    young: list[str] = []
    for package in sorted(added | (exemptions.keys() & head)):
        published = index.pubtime(package)
        if published is None:
            annotate("warning", f"{package} has no pubtime in the index, treated as old enough")
        if published is None or now - published.timestamp() >= cooldown.seconds:
            if package in exemptions:
                annotate("warning", f"stale exemption: {package} is older than the cooldown")
            continue
        if package not in added:
            continue
        stamp = published.astimezone(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
        message = f"{package} was published {stamp}, younger than the {cooldown.text} cooldown"
        if package in exemptions:
            annotate("notice", f"{message}; exempted: {exemptions[package]}")
        else:
            young.append(f"{message}; wait, or add an exemption to {exemption_file}")

    for message in young:
        annotate("error", message)
    if young:
        raise PolicyError(f"{len(young)} added version(s) younger than the cooldown")


def parse_arguments(arguments: list[str]) -> tuple[Mode, Path]:
    """Exits with status 2 on a usage error."""
    parser = argparse.ArgumentParser(prog="check-lock-publish-age.py", allow_abbrev=False)
    modes = parser.add_mutually_exclusive_group(required=True)
    modes.add_argument("--base", metavar="REV", help="compare with this revision")
    modes.add_argument(
        "--since-release", action="store_true", help="compare with the last release tag"
    )
    parser.add_argument("head_lock", metavar="HEAD_LOCK", nargs="?", default="Cargo.lock")
    parsed = parser.parse_args(arguments)
    mode = SinceRelease() if parsed.base is None else BaseRevision(parsed.base)
    return mode, Path(parsed.head_lock)


def main(arguments: list[str]) -> int:
    mode, head_lock = parse_arguments(arguments)
    try:
        check(mode, head_lock)
    except PolicyError as error:
        for line in str(error).split("\n"):
            annotate("error", line)
        return 1
    except CheckError as error:
        annotate("error", str(error))
        return 2
    # Anything unforeseen must not exit 1, which means a policy failure.
    except Exception as error:
        annotate("error", f"publish-age check failed: {type(error).__name__}: {error}")
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
