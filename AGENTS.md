# delightfile

A keyboard-first file manager for Wayland in Rust, painted on the GPU with winit, egui and wgpu. It replaced yazi as Brian's daily file manager on Hyprland. The GitHub repo is public and ships macOS and Windows builds too.

## What is live on this machine

- `~/.local/bin/delightfile` is a symlink to this checkout's `target/release/delightfile`. `cargo build --release` replaces the program Brian is using, which is also his desktop's file manager, file picker portal (`--portal`) and FileManager1 service. Build release when he asks ("commit and build").
- Leave running delightfile processes alone; one may be mid-copy.
- The undo journal at `$XDG_STATE_HOME/delightfile/journal` is shared with the system launcher, which runs `delightfile op <verb> --json` from `~/.local/share/system/config/quickshell/Launcher/providers/FileOps.qml`. The README documents that output and its exit codes.

## Layout

- `crates/df-core` is headless: filesystem model, op journal, keymap, config, tasks, previews, SFTP and rclone. No winit, egui or wgpu.
- `crates/df-app` is the binary. There are no widgets; everything is drawn on one `egui::Painter`.
- `crates/dv-*` came from delightviewer, by way of delightvideo.
- `plans/` docs are the source of truth while a feature is built, and agents mark tasks done in them. `plans/other-platforms/00-ground-rules.md` governs every macOS or Windows change.
- The original `PLAN.md` was deleted when finished, but code still cites `PLAN §N`. Read it with `git show 6aee8d1^:PLAN.md`.

## Commands

- `timeout -k 10 1800 cargo test --workspace`
- `cargo clippy --workspace --all-targets -- -D warnings -A clippy::chunks_exact_to_as_chunks`, as CI's Linux job runs it. That lint is a known baseline.
- `cargo fmt --check`
- `build/xcheck.sh <target> clippy ...` type-checks the macOS or Windows build from Linux. It cannot link or run them.
- To look at the UI without opening a window, use the ignored snapshot test in `crates/df-app/src/app/tests/snapshot.rs`. Its header has the command, which points the XDG dirs and `TMPDIR` at scratch so the real journal and thumbnail cache stay untouched.

## Release

CI builds and tests Linux, macOS and Windows on pushes to `main` and `port/**`. A tag `v<version>` matching `[workspace.package] version` in `Cargo.toml` runs `release.yml`, which makes a draft pre-release for Brian to publish.

## Rules

- A macOS or Windows change must not change Linux behavior. Platform code lives under `platform/` in df-core and df-app, nothing outside it uses `#[cfg(target_os)]`, and a missing feature returns `DfError::Unsupported`.
- Design for other people's machines too, not only Brian's.
- Arrow keys navigate; there is no hjkl. `j`, `k` and `l` are video transport and work from the middle pane, which has focus except while `F6` or `g` and an arrow is walking the sidebar.
- Rust naming follows rustfmt and clippy, so Brian's camelCase-function rule does not apply here. `unwrap_used` and `unsafe_code` warn, and each `unsafe` needs a comment saying why.
