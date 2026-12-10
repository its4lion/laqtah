# Windows helper scripts

> **Partly historical.** `build.ps1` and `test.ps1` were written for the abandoned libobs
> direction. The Windows path is now WGC + WASAPI + bundled FFmpeg; see
> [plan/windows.md](../../plan/windows.md). `package.ps1` is the current packaging entry point
> and is documented in [dist/windows/README.md](../../dist/windows/README.md).

`build.ps1` and `test.ps1` are for the first Windows validation session. `package.ps1` stages
the release and builds the installer. None were run on this Linux machine; treat them as a
checklist, not as proven tooling.

## build.ps1

Builds Release. The `CLIP_LIBOBS_MODULES` variable and the libobs module checkout are no longer
used; the current Windows engine lives in `crates/laqtah-engine/src/engine/wgc/`.

## test.ps1

Runs the gate with the same shape as on Linux: fmt check, clippy with warnings denied, and
the full test suite single-threaded. Capture-specific tests must skip with a reason on a
machine without a display, never fail.

```powershell
./scripts/windows/build.ps1
./scripts/windows/test.ps1
```
