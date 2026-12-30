# Tidy

A small Windows app that tidies a messy folder (Downloads, Desktop, Documents) into neat folders.
It never deletes or overwrites anything, and the last tidy can always be undone.
The window is available in English and Bahasa Indonesia.

## What it does

- **By kind:** Documents (PDF, Word, Spreadsheets, Presentations, Text, Ebooks), Images (Photos, Graphics,
  Screenshots), Videos, Music, Archives, Programs (Installers, Android), Code.
- **By name:** files with a similar name go into one folder. `Invoice 2026-01.pdf`, `Invoice 2026-02.pdf` and
  `Invoice 2026-03.pdf` end up in `Documents/PDF/Invoice`. The minimum group size is adjustable (default 3).
- **Loose folders (optional):** gathered under `Folders`, by name (`Project A`, `Project B`, `Project C` go together)
  or by what they hold (`Projects`, `Images`, ...). Off by default, because shortcuts to a moved folder can break.
- **Per month (optional):** `Images/Photos/2026-12`.

Always: *Preview first* shows exactly what would move where, and nothing changes until you press *Tidy*.

## Safety rules

- Nothing is deleted. Nothing is overwritten: a clash becomes `name (2).ext`.
- Only the top level of the chosen folder is looked at. Sub-folders are left alone (unless the folders option is on).
- Files changed in the last 10 minutes, half-downloaded files (`.crdownload`, `.part`, `.tmp`), shortcuts and
  hidden files are skipped.
- Drive roots, Windows, Program Files and the user profile folder itself are refused.
- *Undo last tidy* puts every item back, and removes the empty folders the tidy made. The undo log is
  `%APPDATA%\Tidy\undo.json`.

## Updates

Tidy checks the newest release of this repository when it starts. If there is a newer version it downloads
`Tidy.exe`, checks the size and SHA-256 that GitHub reports, replaces itself (the old file stays as `Tidy.exe.old`
until the next start) and restarts, unless you have already started working. The only thing sent is a generic
`Tidy/<version>` user agent. Turn it off with the *Update automatically* box (a file `no-auto-update` in
`%APPDATA%\Tidy`).

This needs the repository, or at least its releases, to be **public**: a private repository cannot be read by
the app.

## Build and release

```
# tests (the core has no GUI dependencies)
cargo test --no-default-features --lib

# Windows exe, cross-built on Linux (needs gcc-mingw-w64-x86-64)
rustup target add x86_64-pc-windows-gnu
cargo build --release --target x86_64-pc-windows-gnu

```

To publish a version: bump `version` in `Cargo.toml`, push, then run **Actions -> Release -> Run workflow**.
It tests, builds `Tidy.exe` and creates the release `v<version>` for you. (By hand: build as above and attach the
file, named exactly `Tidy.exe`, to a new release on GitHub.) Running Tidy copies from earlier versions then
update themselves the next time they start.
