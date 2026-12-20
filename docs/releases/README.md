# Release notes

Every release gets a short page in this folder. The page tells the story of the release; the
full, itemized list lives in [CHANGELOG.md](../../CHANGELOG.md), which is also the source for the
in-app **What's New** panel and the update manifest.

## Rules

- Add user-facing changes to `CHANGELOG.md` under `## [Unreleased]` while working.
- Before tagging, move those entries into a dated `## [<version>] - YYYY-MM-DD` section.
- Add `docs/releases/<version>.md` when the release needs a longer explanation than the
  changelog's bullets. Keep it short and link back to the changelog.
- Stable releases use plain `MAJOR.MINOR.PATCH` versions. Dev builds use a prerelease such as
  `0.2.0-dev.1`; their notes are generated from merged PR titles into `dev-notes.json`, with
  `Unreleased` as the fallback.
- The release workflow writes the published notes from the manifest, which is generated from
  `CHANGELOG.md`. Do not rewrite notes after a release; publish a new version instead.
- Name files exactly after the version without a leading `v` (`0.1.0.md`, `0.2.0-dev.1.md`).

## What's New in the app

Settings → Environment shows the notes for the running build. A stable build reads its own
version's changelog section; a dev build reads `Unreleased`. An available update shows the
manifest's `notes` field beside the version.
