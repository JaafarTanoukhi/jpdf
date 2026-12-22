"""Prepare jpdf's Cargo.toml version and RELEASE_NOTES.md for a release.

Mirrors EtherDrop's release preparation: normal releases increment the patch
version relative to the newest vMAJOR.MINOR.PATCH tag; raising the version in
Cargo.toml explicitly selects a minor or major release. When RELEASE_NOTES.md
has not been edited since the previous release, notes are generated from the
commit titles since that tag.
"""

import os
import re
import subprocess
from pathlib import Path


def parse_version(value: str) -> tuple[int, int, int]:
    if not re.fullmatch(r"v?\d+\.\d+\.\d+", value):
        raise ValueError(f"Invalid release version: {value}")
    return tuple(int(part) for part in value.removeprefix("v").split("."))


def next_version(current: str, previous: str | None) -> str:
    current_parts = parse_version(current)
    if previous is None or current_parts > parse_version(previous):
        return current
    major, minor, patch = parse_version(previous)
    return f"{major}.{minor}.{patch + 1}"


def git(*args: str) -> str:
    return subprocess.check_output(["git", *args], text=True, encoding="utf-8").strip()


def package_body(cargo: str) -> re.Match[str]:
    package = re.search(r"(?ms)^\[package\]\n(?P<body>.*?)(?=^\[|\Z)", cargo)
    if not package:
        raise ValueError("Cargo.toml has no [package] section")
    return package


def current_version(cargo: str) -> str:
    body = package_body(cargo).group("body")
    match = re.search(r'(?m)^version = "([^"]+)"', body)
    if not match:
        raise ValueError("Cargo.toml [package] has no version line")
    return match.group(1)


def replace_package_version(cargo: str, version: str) -> str:
    package = package_body(cargo)
    body, count = re.subn(
        r'(?m)^version = "[^"]+"',
        f'version = "{version}"',
        package.group("body"),
        count=1,
    )
    if count != 1:
        raise ValueError("Cargo.toml [package] has no version line")
    return cargo[: package.start("body")] + body + cargo[package.end("body") :]


def friendly_commit_note(subject: str) -> str | None:
    """Turn a feat/fix/perf commit subject into a user-facing bullet.

    Other commit types (docs, ci, chore, test, refactor, release commits and
    unprefixed subjects) are skipped. The type prefix and optional scope are
    stripped, and the remaining text is sentence-cased.
    """
    match = re.fullmatch(
        r"(feat|fix|perf)(?:\([^)]*\))?!?:\s*(.+)", subject.strip(), re.IGNORECASE
    )
    if not match:
        return None
    text = " ".join(match.group(2).split()).rstrip(".")
    if not text:
        return None
    return text[0].upper() + text[1:]


def friendly_release_notes(version: str, subjects: list[str]) -> str:
    notes: list[str] = []
    seen: set[str] = set()
    for subject in subjects:
        note = friendly_commit_note(subject)
        if note is not None and note.casefold() not in seen:
            seen.add(note.casefold())
            notes.append(note)
    lines = [f"What's new in jpdf v{version}", ""]
    lines.extend(f"- {note}" for note in notes)
    return "\n".join(lines) + "\n"


def ensure_notes_heading(notes: str, version: str) -> str:
    lines = notes.splitlines()
    if not lines or not re.fullmatch(r"What's new in jpdf v\d+\.\d+\.\d+", lines[0]):
        raise ValueError(
            'RELEASE_NOTES.md must start with a "What\'s new in jpdf vX.Y.Z" heading.'
        )
    lines[0] = f"What's new in jpdf v{version}"
    return "\n".join(lines) + "\n"


def prepare_release(root: Path) -> str:
    cargo_path = root / "Cargo.toml"
    cargo = cargo_path.read_text(encoding="utf-8")
    current = current_version(cargo)
    tags = [tag for tag in git("tag", "--list").splitlines() if re.fullmatch(r"v\d+\.\d+\.\d+", tag)]
    previous_tag = max(tags, key=parse_version) if tags else None
    if previous_tag is not None:
        head = git("rev-parse", "HEAD")
        if head == git("rev-parse", previous_tag) and parse_version(current) <= parse_version(previous_tag):
            raise RuntimeError(
                f"Nothing new to release: HEAD is already tagged {previous_tag}."
            )
    version = next_version(current, previous_tag)
    cargo_path.write_text(replace_package_version(cargo, version), encoding="utf-8")

    notes_path = root / "RELEASE_NOTES.md"
    notes = notes_path.read_text(encoding="utf-8")
    if previous_tag and notes.strip() == git("show", f"{previous_tag}:RELEASE_NOTES.md"):
        subjects = git("log", f"{previous_tag}..HEAD", "--format=%s", "--no-merges").splitlines()
        notes_path.write_text(
            friendly_release_notes(version, subjects), encoding="utf-8"
        )
    else:
        notes_path.write_text(ensure_notes_heading(notes, version), encoding="utf-8")

    return version


if __name__ == "__main__":
    prepared = prepare_release(Path.cwd())
    print(f"Preparing jpdf v{prepared}")
    github_output = os.environ.get("GITHUB_OUTPUT")
    if github_output:
        with Path(github_output).open("a", encoding="utf-8") as output:
            output.write(f"version={prepared}\n")
