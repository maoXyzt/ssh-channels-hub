"""Prepare release notes with cargo-release and read the same section in CI."""

import argparse
from datetime import datetime, timezone
import os
from pathlib import Path
import re
import subprocess
import sys
import tomllib

CHANGELOG = Path("CHANGELOG.md")
UNRELEASED = "## [Unreleased]"
PENDING = re.compile(rf"^{re.escape(UNRELEASED)}[ \t]*$", re.M)
VERSION = r"[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?"
HEADING = re.compile(rf"^## \[({VERSION})\] - (\d{{4}}-\d{{2}}-\d{{2}})[ \t]*$", re.M)


def sections(text):
    headings = list(HEADING.finditer(text))
    if len(PENDING.findall(text)) != 1 or not headings:
        raise ValueError("Expected one Unreleased section followed by version history")
    front = text[:headings[0].start()]
    if not PENDING.search(front):
        raise ValueError("Unreleased must precede all versions")
    prefix, pending = PENDING.split(front)
    if prefix.strip() != "# Changelog" or re.search(r"^## ", pending, re.M):
        raise ValueError("Invalid Unreleased section")
    history = {}
    for i, match in enumerate(headings):
        version = match[1]
        end = headings[i + 1].start() if i + 1 < len(headings) else len(text)
        body = text[match.end():end].strip()
        if version in history or not body or re.search(r"^## ", body, re.M):
            raise ValueError(f"Duplicate, empty or malformed release section at {version}")
        history[version] = text[match.start():end].strip()
    return pending.strip("\n") if pending.strip() else "", history


def extract(text, version):
    pending, history = sections(text)
    if pending or next(iter(history)) != version:
        raise ValueError(f"Expected empty Unreleased and latest section [{version}]")
    return history[version]


def prepare(text, previous, version, generated):
    pending, history = sections(text)
    if next(iter(history)) != previous or version in history:
        raise ValueError("Previous version mismatch or new version already recorded")
    if generated and generated.splitlines()[0] != UNRELEASED:
        raise ValueError("Unexpected git-cliff output")
    changes = generated.removeprefix(UNRELEASED).strip()
    body = "\n\n".join(part for part in (pending, changes) if part)
    if re.search(r"^## ", body, re.M):
        raise ValueError("Use ### for release note subheadings")
    date = datetime.now(timezone.utc).date()
    entry = f"## [{version}] - {date}\n\n{body}"
    old = text[HEADING.search(text).start():]
    updated = f"# Changelog\n\n{UNRELEASED}\n\n{entry}\n\n{old}"
    extract(updated, version)
    return updated


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=["prepare", "preview", "extract"])
    parser.add_argument("version", nargs="?")
    args = parser.parse_args()
    text = CHANGELOG.read_text(encoding="utf-8")
    hook = args.command == "prepare"
    if hook and (args.version or os.environ.get("DRY_RUN") not in {"true", "false"}):
        parser.error("Use preview VERSION outside cargo-release")
    version = os.environ.get("NEW_VERSION") if hook else args.version
    if not version or not re.fullmatch(VERSION, version):
        parser.error("Expected a version without the v prefix")
    if args.command == "extract":
        print(extract(text, version))
        return

    if hook:
        previous = os.environ.get("PREV_VERSION")
    else:
        manifest = tomllib.loads(Path("Cargo.toml").read_text(encoding="utf-8"))
        previous = manifest["package"]["version"]
    if not previous or not re.fullmatch(VERSION, previous):
        parser.error("Missing or invalid previous version")
    base = f"v{previous}"
    subprocess.run(["git", "merge-base", "--is-ancestor", base, "HEAD"], check=True)
    generated = subprocess.check_output(
        ["git-cliff", "--config", "cliff.toml", "--strip", "header",
         "--ignore-tags", ".*", f"{base}..HEAD"], encoding="utf-8",
    ).strip()
    updated = prepare(text, previous, version, generated)
    print(extract(updated, version))
    if hook and os.environ["DRY_RUN"] == "false":
        CHANGELOG.write_text(updated, encoding="utf-8")


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        sys.exit(f"Changelog error: {error}")
