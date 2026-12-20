#!/usr/bin/env python3
"""Publishes release.json and dev-notes.json on the one-commit dev-notes branch.

Usage:
  publish_state.py <release-manifest.json> [dev-notes.json]

Environment: GH_TOKEN, GITHUB_REPOSITORY, GITHUB_SHA, VERSION, CHANNEL, TAG.
The branch is replaced with a single parentless commit holding both files.
"""
import base64
import datetime
import json
import os
import pathlib
import re
import subprocess
import sys

BRANCH = "dev-notes"


def die(message: str) -> None:
    print(f"error: {message}", file=sys.stderr)
    raise SystemExit(1)


def gh_api(args, payload=None):
    command = ["gh", "api", *args]
    data = None
    if payload is not None:
        command += ["--input", "-"]
        data = json.dumps(payload)
    result = subprocess.run(
        command,
        input=data,
        text=True,
        capture_output=True,
        env=os.environ,
    )
    if result.returncode != 0:
        raise RuntimeError((result.stderr or result.stdout).strip() or "gh api failed")
    output = result.stdout.strip()
    if not output:
        return None
    return json.loads(output)


def fetch_file(path: str):
    result = subprocess.run(
        ["gh", "api", f"repos/{repo}/contents/{path}?ref={BRANCH}", "--jq", ".content"],
        text=True,
        capture_output=True,
        env=os.environ,
    )
    if result.returncode != 0:
        error = result.stderr or result.stdout
        if "404" in error or "Not Found" in error:
            return None
        raise RuntimeError(error.strip())
    content = result.stdout.strip()
    return base64.b64decode(content).decode("utf-8") if content else None


def valid_text(value, limit):
    return (
        isinstance(value, str)
        and 0 < len(value) <= limit
        and all(ord(char) >= 32 and (ord(char) < 127 or ord(char) > 159) for char in value)
    )


def validate_dev_notes(document, version, commit):
    if not isinstance(document, dict) or set(document) != {"schema", "builds"}:
        die("dev-notes.json must have exactly schema and builds")
    if document["schema"] != 1:
        die("dev-notes.json schema must be 1")
    builds = document["builds"]
    if not isinstance(builds, list) or not 1 <= len(builds) <= 40:
        die("dev-notes.json must have between 1 and 40 builds")
    versions = []
    url_pattern = re.compile(
        rf"^https://github\.com/{re.escape(repo)}/(pull/[0-9]{{1,7}}|commit/[0-9a-f]{{40}})$"
    )
    for index, build in enumerate(builds):
        if not isinstance(build, dict) or set(build) != {
            "commit",
            "items",
            "published_at",
            "version",
        }:
            die("each dev-notes build must have commit, items, published_at and version")
        if not isinstance(build["version"], str) or not re.fullmatch(
            r"0\.0\.0-dev-[0-9]+", build["version"]
        ):
            die(f"invalid dev-notes version: {build['version']!r}")
        if build["version"] in versions:
            die(f"duplicate dev-notes version: {build['version']}")
        versions.append(build["version"])
        if not isinstance(build["commit"], str) or not re.fullmatch(
            r"[0-9a-f]{40}", build["commit"]
        ):
            die(f"invalid dev-notes commit for {build['version']}")
        if not isinstance(build["published_at"], str) or not re.fullmatch(
            r"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}Z",
            build["published_at"],
        ):
            die(f"invalid dev-notes published_at for {build['version']}")
        try:
            datetime.datetime.strptime(build["published_at"], "%Y-%m-%dT%H:%M:%SZ")
        except ValueError:
            die(f"invalid dev-notes published_at for {build['version']}")
        items = build["items"]
        if not isinstance(items, list) or len(items) > 40:
            die(f"invalid dev-notes items for {build['version']}")
        for item in items:
            if not isinstance(item, dict) or set(item) != {"title", "url"}:
                die("each dev-notes item must have title and url")
            if not valid_text(item["title"], 200):
                die("each dev-notes title must be 1–200 printable characters")
            if not isinstance(item["url"], str) or not url_pattern.fullmatch(item["url"]):
                die(f"dev-notes URL points outside this repository: {item['url']!r}")
        if index == 0:
            if build["version"] != version or build["commit"] != commit:
                die("the first dev-notes build must be this version and commit")
    return document


manifest_path = pathlib.Path(sys.argv[1])
dev_notes_path = pathlib.Path(sys.argv[2]) if len(sys.argv) > 2 else None
version = os.environ.get("VERSION", "").strip()
channel = os.environ.get("CHANNEL", "").strip()
tag = os.environ.get("TAG", "").strip()
sha = os.environ.get("GITHUB_SHA", "").strip()
repo = os.environ.get("GITHUB_REPOSITORY", "").strip()
if not all([version, channel, tag, sha, repo]):
    die("VERSION, CHANNEL, TAG, GITHUB_SHA and GITHUB_REPOSITORY are required")
if channel not in ("stable", "dev"):
    die(f"unsupported release channel: {channel}")
if tag != f"v{version}":
    die(f"tag {tag} does not match version {version}")

manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
if manifest.get("version") != version or manifest.get("channel") != channel:
    die("release manifest does not match the planned version and channel")
url = manifest.get("url", "")
if not isinstance(url, str) or not url.startswith(
    f"https://github.com/{repo}/releases/download/{tag}/"
):
    die(f"release manifest URL is not this GitHub release: {url!r}")
if channel == "stable":
    expected_notes_url = f"https://github.com/{repo}/releases/tag/{tag}"
    expected_notes = pathlib.Path(f"docs/releases/{version}.md").read_text(encoding="utf-8").strip()
    if manifest.get("notes", "").strip() != expected_notes:
        die("stable manifest notes do not match docs/releases/<version>.md")
else:
    expected_notes_url = f"https://raw.githubusercontent.com/{repo}/{BRANCH}/dev-notes.json"
    if manifest.get("notes_url") != expected_notes_url:
        die("dev manifest notes_url does not point at dev-notes.json")
if manifest.get("notes_url") != expected_notes_url:
    die(f"manifest notes_url must be {expected_notes_url}")
for key in ("published_at", "sha256"):
    if not isinstance(manifest.get(key), str) or not manifest[key]:
        die(f"manifest is missing {key}")

existing_release = fetch_file("release.json")
if existing_release is None:
    feed = {"releases": {}}
else:
    feed = json.loads(existing_release)
    if not isinstance(feed, dict) or not isinstance(feed.get("releases"), dict):
        die("existing release.json is not a releases object")
feed["releases"][channel] = {
    "channel": channel,
    "version": version,
    "url": url,
    "notes": manifest.get("notes", ""),
    "notes_url": expected_notes_url,
    "published_at": manifest["published_at"],
    "sha256": manifest["sha256"],
}

existing_notes = fetch_file("dev-notes.json")
existing_doc = {"schema": 1, "builds": []}
if existing_notes is not None:
    try:
        parsed = json.loads(existing_notes)
    except json.JSONDecodeError:
        parsed = None
    if isinstance(parsed, dict) and parsed.get("schema") == 1 and isinstance(
        parsed.get("builds"), list
    ):
        existing_doc = parsed

if channel == "dev":
    if dev_notes_path is None:
        die("dev releases need the generated dev-notes.json")
    new_doc = validate_dev_notes(
        json.loads(dev_notes_path.read_text(encoding="utf-8")), version, sha
    )
    merged = [new_doc["builds"][0]] + [
        build for build in existing_doc["builds"] if build.get("version") != version
    ]
    notes_doc = {"schema": 1, "builds": merged[:40]}
else:
    notes_doc = {"schema": 1, "builds": existing_doc["builds"][:40]}

release_text = json.dumps(feed, indent=2, ensure_ascii=False) + "\n"
while True:
    notes_text = json.dumps(notes_doc, indent=2, ensure_ascii=False) + "\n"
    if len(notes_text.encode("utf-8")) <= 200000 or len(notes_doc["builds"]) <= 1:
        break
    notes_doc["builds"] = notes_doc["builds"][:-1]


def make_blob(text: str) -> str:
    return gh_api(
        [f"repos/{repo}/git/blobs", "--method", "POST"],
        {"content": base64.b64encode(text.encode("utf-8")).decode("ascii"), "encoding": "base64"},
    )["sha"]


release_blob = make_blob(release_text)
notes_blob = make_blob(notes_text)
tree = gh_api(
    [f"repos/{repo}/git/trees", "--method", "POST"],
    {
        "tree": [
            {"path": "release.json", "mode": "100644", "type": "blob", "sha": release_blob},
            {"path": "dev-notes.json", "mode": "100644", "type": "blob", "sha": notes_blob},
        ]
    },
)
commit = gh_api(
    [f"repos/{repo}/git/commits", "--method", "POST"],
    {"message": f"Release state for {version}", "tree": tree["sha"], "parents": []},
)

existing_ref = subprocess.run(
    ["gh", "api", f"repos/{repo}/git/ref/heads/{BRANCH}"],
    text=True,
    capture_output=True,
    env=os.environ,
)
if existing_ref.returncode == 0:
    gh_api(
        [f"repos/{repo}/git/refs/heads/{BRANCH}", "--method", "PATCH"],
        {"sha": commit["sha"], "force": True},
    )
else:
    error = existing_ref.stderr or existing_ref.stdout
    if "404" not in error and "Not Found" not in error:
        raise RuntimeError(error.strip())
    gh_api(
        [f"repos/{repo}/git/refs", "--method", "POST"],
        {"ref": f"refs/heads/{BRANCH}", "sha": commit["sha"]},
    )

print(
    f"Published release state for {version} ({channel}) on {BRANCH}: {commit['sha']} "
    f"({len(notes_doc['builds'])} dev builds)."
)
