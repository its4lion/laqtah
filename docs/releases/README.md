# Release notes

Every stable release has a page at `docs/releases/<X.Y.Z>.md`. That file is required by the
stable release workflow and is used as the GitHub release notes, the update manifest notes and
the in-app **What's New** panel for that version.

## Rules

- Stable releases use plain `MAJOR.MINOR.PATCH` versions in every crate (`scripts/set-version.sh`).
- Add `docs/releases/<X.Y.Z>.md` before dispatching a stable release. The stable plan fails
  without it and if the `v<X.Y.Z>` tag already exists.
- Keep the page short: title, a short story, and `##` sections with bulleted changes. Include
  pull-request links where useful; the file is published as the GitHub release notes.
- Dev builds are automatic on every push to `dev` as `0.0.0-dev-<run number>` and are GitHub
  pre-releases. Their notes are generated from first-parent non-internal commits by
  `scripts/release-dev-notes.sh` into `dev-notes.json` on the one-commit `dev-notes` branch.
- Do not rewrite notes after a release; publish a new version instead.

## What's New in the app

Stable builds read their own `docs/releases/<version>.md` page. Dev builds show the changes
listed in `dev-notes.json` for the offered dev build. The update feed (`release.json`) and
`dev-notes.json` are both on the one-commit `dev-notes` branch.
