# Laqtah Windows packaging

The installer is an Inno Setup 6 script. It installs per user (no admin), copies the pinned
FFmpeg sidecars next to `laqtah.exe`, and creates the Start Menu shortcut that carries the
`Laqtah` AppUserModelID. Toasts and the tray use the same identity. Uninstall removes the
shortcut and the optional `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\Laqtah` value; it
never touches the user's library.

Media commands (probe, thumbnails, playback, editor export, selftest and the recorder) resolve
`ffmpeg.exe`/`ffprobe.exe` next to `laqtah.exe` first. Keep both sidecars in the staged directory;
the package does not modify the user's `PATH`.

## Stage and build

On a Windows 10/11 x64 machine with Rust MSVC, the Windows SDK and Inno Setup 6:

```powershell
pwsh -File packaging\windows\package.ps1 -FfmpegDir C:\deps\ffmpeg
```

`-FfmpegDir` must contain the pinned `ffmpeg.exe` and `ffprobe.exe`. The script refuses to
package without them; it never downloads binaries. `-VcRuntimeDir` copies the VC++ runtime
DLLs when they are not statically linked. `-SkipBuild` reuses `target\release\laqtah.exe`.

The staged tree and a `SHA256SUMS.txt` are written to `target\packaging\windows\stage\`; the
installer is written to `target\packaging\windows\output\`.

## Evidence to record

Before publishing a package, record with the release artifacts:

- the FFmpeg build version, source URL, configure flags and SHA-256;
- the VC++ runtime version (or that the binary uses the static runtime);
- the optional RNNoise model version, license and SHA-256;
- the installer SHA-256 and a clean-VM install/uninstall run.

## Not in the package

The user's library under `Videos` is never installed or removed. There is no Windows service,
no `PATH` change, and no OBS, FFmpeg or developer-tool prerequisite for the user.
