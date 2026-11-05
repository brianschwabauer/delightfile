# Snapshots: deleted files and earlier versions, from the snapshots the machine already keeps

This folder, `plans/snapshots/`, is the source of truth for the feature. It follows
`plans/other-platforms/00-ground-rules.md` (Linux does not change, the platform seam,
honest stubs, no new dependencies, progress marked here). Task IDs (`N0.1`, `N1.4`…)
are stable.

## What it is

A file manager already knows the folder you are in. That is the whole case for doing
this here rather than in a launcher: "what used to be in this folder" and "what did
this file look like on Tuesday" are questions about a *place*, and answering them for
one folder is a handful of directory reads, where answering them for a whole home
folder is a filesystem-wide diff (snapper's `status` over 1.4 TB took 29 s for a
two-hour window on Brian's machine).

Three things, in the order they get built:

1. **Time travel** (`g S`, "snapshots"; capitals because the lowercase letters under
   `g` are the bookmarks', `s` and `v` among them). A card lists the snapshots that hold this
   folder, newest first, each with what differs from now ("3 deleted, 1 changed").
   Picking one shows *this folder as it was then*: the same list, previews, `Tab`
   metadata and search, read-only, with a chip saying when. Rows that are gone now
   are marked **deleted**, rows that differ **changed**. `r` restores the selection
   into the live folder (`Enter` opens, as everywhere: looking at the old copy comes
   first); `←` at the snapshot's root leaves the snapshot. Nothing about the snapshot is browsed outside the snapshot.
2. **Versions** (`g V` on a file). A card lists the snapshots where this file differs
   from the one before it, with each version's time and size, the preview showing the
   one under the cursor. `Enter` restores it beside the current one
   (`name (Tue 3 PM).ext`), `r` replaces the current one (the current one goes to the
   trash first, so `u` gives it back).
3. **Deleted here** (`g U`, "undelete": `D` is the Desktop bookmark on macOS and
   Windows). The live
   folder's list gains, dimmed and at the bottom, the names that are in the newest
   snapshot holding them but not on disk now, with when they were last seen. `r`
   restores.

Restoring is a **copy** through the paste machinery (`ops::paste`), so it gets the
conflict card ("keep both / replace / skip"), the task's progress and cancel, and a
journal record: `u` takes a restore back like any paste. The snapshot itself is never
written to.

## Will it work on other machines?

Yes, wherever the machine keeps snapshots delightfile can read, which is most of the
setups people actually use. Every snapshot system reduces to the same two facts:

- **which snapshots hold a path** — a list of (time, label, a folder that is the
  snapshot's copy of some live folder), and
- **where a live path is inside one** — a prefix swap.

Everything above that (time travel, versions, deleted here, restore) is written once
against those two facts and knows nothing about ZFS or snapper. A backend is the only
place a snapshot system is named.

| Backend | Platform | How a folder's snapshots are found | Readable by the user? |
|---|---|---|---|
| **ZFS** | Linux (and any OpenZFS) | `<dataset root>/.zfs/snapshot/<name>/`, found by walking up from the folder | Yes, always: snapshots keep the files' own permissions |
| **snapper** (btrfs) | Linux (openSUSE, Arch, Fedora setups) | `<subvolume>/.snapshots/<n>/snapshot/` with `<n>/info.xml` (date in UTC, description) | Only when the config has `ALLOW_USERS` + `SYNC_ACL=yes` (snapper's own switch for exactly this; one `sudo snapper -c <config> set-config …`). Otherwise the card says so and names the command |
| **Timeshift** (rsync mode) | Linux (Mint, Ubuntu desktops) | `<device>/timeshift/snapshots/<YYYY-MM-DD_HH-MM-SS>/localhost/<path>`, `info.json` for the comment | Yes when the backup device is mounted; the files keep their permissions |
| **Timeshift** (btrfs mode) | Linux | `<device>/timeshift-btrfs/snapshots/<date>/@` (`/`) and `@home` (`/home`) | Only while Timeshift has the device mounted (root-only); reported as unreadable |
| **Folder of dated copies** (btrbk, plain rsync jobs, `cp --reflink` scripts) | any | `[snapshots] folders` in `delightfile.toml`: a folder whose children are dated copies of a live folder (`home.20261105T1300`) | Yes, by construction |
| **Time Machine** | macOS | `tmutil listbackups` (or the `.timemachine` mounts it lists) → `<backup>/Data/<path>` | With Full Disk Access granted to delightfile. Phase N3, verified on hardware |
| **File History** | Windows | `%LOCALAPPDATA%\Microsoft\Windows\FileHistory\Configuration\Config1.xml` names the target; versions live as `name (YYYY_MM_DD HH_MM_SS UTC).ext` under `<target>\FileHistory\<user>\<pc>\Data\C\…` | Yes: the user's own backups. Phase N3, verified on a Windows VM |

Not supported, on purpose: LVM snapshots (not mounted anywhere), APFS local snapshots
and Volume Shadow Copies (both need administrator rights to mount or enumerate), and
Timeshift's btrfs mode while it is not running. Each one is a backend that answers
"none" rather than a special case anywhere else.

A machine with no snapshots at all still has the trash (`g t`, unchanged), and the
cards say "No snapshots hold this folder" rather than hiding the keys: the keys are in
the help either way, and finding out is the help.

## How it reads

- `df_core::snapshots` (portable): the types (`Snapshot`, `Source`, `Coverage`), the
  date parsing every backend shares, and the three queries — `covering(path)`,
  `deleted_in(folder, &[Snapshot])`, `versions_of(file, &[Snapshot])` — plus
  `live_path` for a restore. Pure functions over the filesystem; tested on `TempTree`
  fixtures that lay out `.zfs/snapshot/…`, `.snapshots/<n>/…` and Timeshift trees.
- `platform::snapshots::find(path, &Places) -> Vec<Found>` (the seam): ZFS, snapper
  and Timeshift on Linux; an honest "none" stub on macOS and Windows until N3, with
  `SUPPORTED: bool` so the app can tell "nothing here" from "not on this platform".
- The queries do directory reads only, on the UI thread for now: one `read_dir` of the folder
  per snapshot for `deleted_in`, one `stat` per snapshot for `versions_of`. A folder
  with 60 hourly snapshots answers in milliseconds, which is what lets the time-travel
  card show counts per snapshot and "deleted here" be a toggle rather than a job.

## Tasks

### N0 — the core (`df-core`)

- [x] **N0.1** `crates/df-core/src/snapshots.rs` — `Snapshot { source, taken, label,
      root, live_root }`, `Source`, `Coverage::{Here(Vec<Snapshot>), Unreadable {
      source, hint }, Nothing}`, `Snapshot::path_of(live) -> Option<PathBuf>`,
      `Snapshot::live_of(inside) -> Option<PathBuf>`. Done when: unit tests cover the
      prefix swap both ways, a path outside the snapshot's live root, and `..`.
- [x] **N0.2** Date parsing shared by the backends: snapper's UTC `YYYY-MM-DD
      HH:MM:SS`; the dates people put in names (`2026-11-05_13-00-01`,
      `20261105T1300`, `autosnap_2026-11-05_13:00:01_hourly`). Done when: tested
      against each, and a name with no date falls back to the folder's mtime.
- [x] **N0.3** `platform::snapshots` on Linux: walk up from the folder; at each
      ancestor, `.zfs/snapshot/*` (ZFS) and `.snapshots/*/info.xml` (snapper);
      Timeshift under `/timeshift` and under each mounted filesystem's root
      (`/proc/self/mounts`). A `.snapshots` that refuses to list is
      `Coverage::Unreadable` with the `snapper -c <config> set-config ALLOW_USERS=…
      SYNC_ACL=yes` hint, the config named from `snapper --csvout list-configs` when
      snapper is on `PATH`. Done when: tested on fixture trees for each layout,
      including an unreadable one (`#[cfg(unix)]`, mode 000).
- [x] **N0.4** Stubs for macOS and Windows: `find` answers nothing, `SUPPORTED =
      false`. Done when: `build/xcheck.sh` checks both targets.
- [x] **N0.5** `deleted_in(folder, snapshots) -> Vec<Gone { name, kind, last_seen:
      Snapshot }>`: names in any snapshot's copy of the folder that are not in the
      folder now, each with the newest snapshot that still has it. `versions_of(file,
      snapshots) -> Vec<Version { snapshot, path, size, modified }>`: newest first,
      consecutive identical ones (size + mtime) collapsed to the newest. Done when:
      tested, including a folder that did not exist in older snapshots and a file
      replaced by a folder.

### N1 — time travel (`df-app`)

- [x] **N1.1** Being in a snapshot is a *navigation*, not a virtual listing
      (`crates/df-app/src/app/snapshots.rs`): the snapshot's copy is a real folder, so
      the tab simply goes there, and `notice_snapshot` reads the path on every arrival
      (`rewatch`, and at startup) with `snapshots::containing`. Chip "As of Sat 4 Apr
      15:29" in the top cluster (the trash chip's slot), tooltip naming the snapshot.
      `←` at the snapshot's root goes to the live folder. Verified on the real
      snapper snapshots of `/home`.
- [x] **N1.2** `g S`: the card of snapshots holding this folder, newest first, a
      "Now" row when inside one, each with its counts against now ("3 deleted · 1
      changed", "same as now", "this folder wasn't there yet"), and the `Unreadable`
      and "none" sentences as toasts. Counts are computed as the card opens, on the
      UI thread: 65 snapshots of a small folder answer instantly; a worker is the
      fix if a big folder ever stalls it.
- [x] **N1.3** Row notes in a snapshot listing: `deleted since` / `changed since`, by
      name against the live folder, in the linemode column.
- [x] **N1.4** `r` in a snapshot restores the selection (or row) through
      `paste_into` into the live folder, conflict card and journal included; a live
      folder that is gone says to restore it from the level above. Every verb in the
      archive's inert list (`inert_in_archive`) except `r` refuses with "Snapshots
      are read-only — r restores into the folder now".

### N2 — versions and deleted here (`df-app`)

- [ ] **N2.1** `g V`: the versions card for the file under the cursor. **Done:** the
      card (Now + each differing version, size and time) and `Enter` → the version
      in its snapshot with the cursor on it, where `r` restores it over the live one
      through the conflict card. **Open:** the preview following the card's cursor,
      restore-beside (`name (Tue 3 PM).ext`) and replace-via-trash from the card.
- [ ] **N2.2** `g U`: deleted names in the live listing, dimmed, last, with "deleted
      since <time>" in the linemode column; `r` restores. Off by default; the toggle
      is per tab like `.`.
- [ ] **N2.3** Help, the command palette, which-key, the README's Keys table.

### N3 — other platforms

- [ ] **N3.1** macOS Time Machine backend (`tmutil listbackups`; Full Disk Access
      named in the "unreadable" sentence). Verified on hardware (`07-verification.md`).
- [ ] **N3.2** Windows File History backend (its `Config1.xml`, the versioned names).
      Verified on the Windows VM.
- [ ] **N3.3** `[snapshots] folders` in `delightfile.toml` for dated-copy folders
      (btrbk and friends), on every platform.

## Decisions log

- **2026-11-05** Restore is a copy through `ops::paste`, not a `snapper undochange` or
  a backend-specific call: it is the one operation every backend supports with the
  user's own rights, and it brings conflicts, progress and undo with it.
- **2026-11-05** Snapshots are found by walking up from the folder, not by asking a
  daemon. Every backend above leaves a recognisable folder; asking `snapper` would
  need its D-Bus permission and would not find ZFS or Timeshift. The one process run
  is `snapper --csvout list-configs`, and only to name the config in the
  "unreadable" hint.
- **2026-11-05** Time travel is navigation into the snapshot's real folder, not a
  `Virtual::Snapshot` listing (N1.1 as first written). The rows are already at real
  paths, so previews, `Tab`, filter and search needed nothing, and reading the state
  from the path means a bookmark, a typed path or `delightfile /home/.snapshots/…`
  all arrive in the same state as the card does.
- **2026-11-05** `Enter` in a snapshot opens the file rather than restoring it.
  Opening is what `Enter` does everywhere else, and seeing the old copy is usually
  the step before deciding to restore it.
