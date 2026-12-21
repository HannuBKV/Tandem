# Tandem

A native, dual-pane file manager for GNOME on Ubuntu 26.04, written in Rust with
GTK4 and Libadwaita. Left and right panes are independent (tabs, history,
filter, sort, view mode and terminal per tab), so an asset folder on one side
and a project folder on the other can be worked on side by side. A **Tandem**
toggle in the header bar collapses the window to a single column when two
panes are not needed. v0.2 adds drag and drop, a visible transfer queue, batch
rename with a live diff, content search, a command palette, folder jumping,
linked tabs, saved workspaces, GVFS remote folders and archives, and PDF/video
previews. v0.3 adds a reviewed one-way folder sync, duplicate detection,
SHA-256 checksums, undo for rename/batch rename/new folder/Trash, a flat
recursive view, configurable keyboard shortcuts, optional Vim navigation,
custom actions, and Git status indicators. v0.4 adds developer-project
detection with explicit build actions, a Hermes launcher for the active project
folder, and CPU 3D previews for GLB, OBJ and FBX assets.

## Stack and versions (verified on this host)

| Component | Version |
| --- | --- |
| OS | Ubuntu 26.04.1 LTS (resolute), x86_64 |
| Desktop | GNOME Shell 50.1, Wayland session |
| GTK | 4.22.4 (`libgtk-4-dev` 4.22.4+ds-0ubuntu0.2) |
| Libadwaita | 1.9.1 (`libadwaita-1-dev` 1.9.1-0ubuntu0.2) |
| VTE (GTK4) | 0.84.0 (`libvte-2.91-gtk4-dev` 0.84.0-2) |
| GLib / GIO | 2.88.0 (`libglib2.0-dev` / `libgio-2.0-dev` 2.88.0-1ubuntu0.1) |
| gdk-pixbuf | 2.44.5 (`libgdk-pixbuf-2.0-dev`, already present) |
| Rust / Cargo | 1.100.1 |
| Rust crates | `gtk4` 0.11.5 (feature `gnome_50`), `libadwaita` 0.9.2 (features `v1_9`, `gtk_v4_22`), `vte4` 0.10.0 (`v0_84`), `gio` 0.22 (feature `v2_88`), `glib` 0.22, `gdk-pixbuf` 0.22, `serde` 1, `serde_json` 1, `sha2` 0.10, `flate2` 1 (pure-Rust zlib for compressed FBX arrays); dev: `tempfile` 3 |

### System packages

The development headers are the only root-level requirement:

```bash
sudo apt install libgtk-4-dev libadwaita-1-dev libvte-2.91-gtk4-dev
```

`rustfmt` and `clippy` are needed for the checks below (`rustup component add rustfmt clippy`).

## Build, test and launch

```bash
cargo build                 # debug build
cargo run                   # build and launch the app
cargo test                  # unit tests + file-operation integration tests
cargo fmt --check
cargo clippy --all-targets
```

Launch with `cargo run` inside a GNOME session (Wayland or X11). If you
automate the UI under XWayland, `GDK_BACKEND=x11 cargo run` makes the window
appear as an X11 client.

Configuration and session data live in the XDG config directory:

- `~/.config/tandem/settings.json` — hidden files, sidebar, tandem mode, bookmarks
- `~/.config/tandem/session.json` — window size, pane split, panes, tabs, active pane/tab, view mode, sort, pin state
- `~/.config/tandem/workspaces.json` — saved workspaces (name → panes, active pane, split position)
- `~/.config/tandem/shortcuts.json` — custom keyboard shortcut overrides written by **Customize Shortcuts…**
- `~/.config/tandem/actions.json` — user-defined custom actions written by **Custom Actions…**

All are written atomically (temp file + rename) and ignored when corrupt.

## Packaging (.deb)

```bash
scripts/build-deb.sh                       # cargo build --release + dpkg-deb
sudo apt install ./dist/tandem_0.4.0_amd64.deb
```

The script stages and builds `dist/tandem_<version>_<arch>.deb` (ignored by git)
with:

- `/usr/bin/tandem`
- `/usr/share/applications/dev.tandem.Tandem.desktop`
- `/usr/share/icons/hicolor/scalable/apps/dev.tandem.Tandem.svg`
- `/usr/share/metainfo/dev.tandem.Tandem.metainfo.xml`
- `/usr/share/doc/tandem/{README.md,LICENSE.md,copyright}`

Runtime dependencies: `libgtk-4-1`, `libadwaita-1-0`, `libvte-2.91-gtk4-0`,
`libglib2.0-0t64`, `libgdk-pixbuf-2.0-0`, `libc6`; recommended helpers:
`gvfs-backends` (SFTP/SMB/WebDAV and archive mounts), `ripgrep` (content
search), `poppler-utils` (`pdftocairo` for PDF previews),
`gstreamer1.0-tools` (video frame previews) and `git` (status indicators; optional). Content search also looks for
`~/.local/bin/rg` and honours `$TANDEM_RG`. The desktop file passes
`desktop-file-validate` and the metainfo passes `appstreamcli validate --no-net`.
The app sets its own window icon when `dev.tandem.Tandem` is installed in the
icon theme.

## v0.1 features

- [x] **Browse** — resizable split view (`GtkPaned`, two independent
  `AdwTabView`s), breadcrumbs, Ctrl+L editable location bar, back/forward/up
  history (restores selection and scroll), accent focus ring on the active
  pane, follows the system light/dark theme, loading / empty / no-match /
  permission-denied states with a recovery page (Go Home, Close Tab).
- [x] **Organize** — independent tabs per pane with pinning, shared sidebar
  (places, bookmarks, mounted volumes with eject/unmount), list and grid
  views, sorting by name/size/modified/type, folders-first and reverse
  toggles, hidden-file toggle, instant type-to-filter.
- [x] **Inspect** — preview panel (Space) for images (decoded off the UI thread,
  capped at 32 MB / 512 px preview), text files (up to 2 MB, first 256 KB
  shown, binary detection) and file details; stale preview results are
  discarded by generation number; Enter opens files with the default app.
- [x] **Use the shell** — F4 toggles a VTE terminal in the active tab, spawned
  in the tab's current local directory. Running shells survive tab/pane
  switching and are never sent a `cd`; a new F4 after exit starts a fresh shell
  in the current directory. Remote folders show an explanatory message.
- [x] **Manage files** — New Folder (button, Ctrl+Shift+N, menu), Rename (F2,
  with replace confirmation), Copy/Move to the opposite pane (F5/F6), Trash
  (Delete), multiple selection, progress bar with Cancel, explicit conflict
  dialog (Replace / Skip / Keep Both / Cancel, "Apply to all"), error dialog
  with partial-completion reporting, success toast.
- [x] **Restore the session** — pane width, tabs, active pane, locations and
  view modes are persisted on close and restored on start; missing or
  unavailable folders show the recovery page instead of failing.
- [x] **Tandem toggle** — header-bar toggle (and F8 / main menu) shows two
  panes or a single column. In single mode the active pane fills the window;
  the hidden pane keeps its tabs/location alive and comes back with the saved
  split position. Mode persists in `settings.json`; cross-pane copy/move are
  disabled while only one column is shown.
- [x] **New Folder button** — header-bar `folder-new-symbolic` button, enabled
  when the active tab is a local folder.
- [x] **Packaging** — desktop entry, scalable app icon, AppStream metainfo and
  an Ubuntu `.deb` built by `scripts/build-deb.sh`.

## v0.2 features

- [x] **Drag and drop** — drag the selected rows as a file list to another app
  or pane; dropping local files onto a pane copies them into that folder
  through the transfer queue (no drag image/cursor overlay; dropping is
  copy-only, use F6 for moving).
- [x] **Transfer queue** — the transfer bar shows "N queued" with a popover
  listing pending operations and a Remove button for each; the current
  operation's progress/cancel/conflict handling is unchanged.
- [x] **Batch rename** — F2 on multiple selected files (or the menu/command
  palette) opens a wide dialog with two modes: name pattern (`{name}`, `{ext}`,
  `{n}`; extension kept automatically unless `{ext}` is used) and Find &
  Replace on the stem. A live old → new list marks unchanged/duplicate/
  invalid/existing-name conflicts and disables Rename until clean. Applying
  uses a two-phase rename so swaps and cycles work, with validation before
  anything touches disk.
- [x] **Jump to Folder** — Ctrl+Shift+L opens a searchable quick switcher with
  recent folders, bookmarks, places, ancestors of the current folder and its
  immediate subfolders.
- [x] **Content search** — Ctrl+Shift+F opens a ripgrep page for the current
  folder: debounced search-as-you-type, `file:line + snippet` results,
  hidden-file toggle respected, max 300 matches (truncation noted), errors
  (bad regex, missing `rg`) shown inline; click a result to open the file,
  Esc returns to the folder.
- [x] **Command palette** — Ctrl+Shift+P with a filterable list of ~35
  commands (navigation, view/sort, files, workspaces, bookmarks, remote,
  shortcuts, about, quit) plus entries for saved workspaces.
- [x] **Linked tabs** — link the active tabs of both panes (menu/command
  palette); both tab pages show a link indicator and navigating inside one
  root mirrors the relative path into the partner tab. Navigating outside the
  linked root unlinks and reports it; closing a linked tab unlinks.
- [x] **Saved workspaces** — Save/Open Workspace (menu, palette, chooser
  dialog); a workspace stores both panes' tabs, active tab/pane and split,
  persists in `workspaces.json`, and restores by replacing the panes' tabs
  (forcing Tandem mode) and the split.
- [x] **Remote folders (GVFS)** — typing or connecting to `sftp://`, `smb://`,
  `dav://`, `davs://`, `ftp://`, `afp://` or `nfs://` mounts through GIO with
  the GTK mount dialog when credentials are needed, then lists the folder.
  Remote mounts appear under Devices in the sidebar. Failed mounts show the
  recovery page; **Retry** / Ctrl+R remounts or re-enumerates and recovers
  after a dropped connection.
- [x] **Archive browsing** — activating a zip/tar/7z/rar/iso/etc. file mounts it
  through the GVFS archive backend and browses it like a folder (breadcrumbs
  show `archive.zip › inner › …`, inner folders work, read-only).
- [x] **PDF and video previews** — Space on a PDF renders page 1 with
  `pdftocairo` (caption "PDF — page 1"); video files render the first frame
  with GStreamer plus a caption from `gst-discoverer-1.0`
  ("Video · 480×270 · 0:02"). Both run on worker threads with a 12 s timeout
  and fall back to the info page with an explanation when helpers are missing.
- [x] **Sidebar** — special folders fall back to the conventional `~/Documents`,
  `~/Downloads`, `~/Pictures`, `~/Music`, `~/Videos`, `~/Desktop`,
  `~/Templates`, `~/Public` when `user-dirs.dirs` is unavailable, and the
  Devices section has a collapsible disclosure header.

## v0.3 features

- [x] **Reviewed one-way folder sync** — Tools ▸ One-Way Sync to Other Pane…
  plans an additive sync from the active local folder to the other pane's local
  folder: files/directories are listed with NEW / UPDATE / SAME / CONFLICT tags,
  the destination-only entries are never deleted, symlinks are preserved as
  symlinks, folder-vs-file clashes are reported as CONFLICT and skipped. The
  sync button is disabled when there are no changes; applying happens in a
  worker thread using the copy engine (`Replace` policy for reviewed updates)
  and each copied regular file is re-hashed and verified against the source
  SHA-256, with a report/toast at the end.
- [x] **Duplicate detection** — Tools ▸ Find Duplicate Files… scans the active
  folder tree by size then SHA-256 (worker thread), opens a wide review dialog
  listing each group with KEEP / TRASH tags, total reclaimable bytes and a
  destructive **Move N to Trash** button that keeps the first copy of every
  group, trashes the rest and pushes one undo entry. Empty files and symlinks
  are ignored; the scan is local-only.
- [x] **SHA-256 verification** — Tools ▸ Show SHA-256 Checksum… hashes the
  single selected local file on a worker thread and shows the lowercase hex
  digest in a read-only monospace entry (selectable/copyable) with the file
  size; also used internally for sync verification and duplicate groups.
- [x] **Undo for supported operations** — Ctrl+Z / Tools ▸ Undo Last Action
  (and `u` in Vim navigation) pops an in-memory undo stack (max 30): single
  rename, batch rename (swaps/cycles undone through the same two-phase rename
  engine), new folder (only if the folder is still empty), and Trash restore
  (moves items back from the freedesktop Trash using the `Path=` and
  `DeletionDate=` entries in `trashinfo`, latest entry first). Failures leave
  the undo entry on the stack and show an error dialog; copy/move/sync are not
  undoable.
- [x] **Flat recursive view** — Tools ▸ Flat Recursive View lists every file
  below the current local folder in one list with relative paths, sizes and an
  in-memory filter box (matches the relative path, debounced). Scanning runs on
  a worker thread with hidden-file toggle support, a 20,000-entry scan cap and
  a 1,000-row render cap (both noted in the status line); symlinks are listed
  but never followed; Escape or the menu action exits back to the folder view.
- [x] **Configurable keyboard shortcuts** — Tools ▸ Customize Shortcuts… edits
  the bindable actions in a scrollable dialog with Default buttons, live
  validation (modifier/key syntax, duplicates rejected, defaults cannot be
  cleared) and saves overrides to `shortcuts.json`. Defaults match the v0.1/v0.2
  bindings; all configurable keys go through the saved config (including
  `Ctrl+L`, `Ctrl+F`, `Ctrl+T`, `Ctrl+W`, `Ctrl+H`, `Ctrl+D`, `Ctrl+Shift+N`,
  `Ctrl+R`, `Ctrl+Q`, `Ctrl+Shift+F/L/P`, `Ctrl+Z`).
- [x] **Vim navigation (optional)** — toggle **Vim Navigation** in Tools/menu or
  the command palette (persisted in `settings.json` as `vim_keys`): in the file
  view `j`/`k` move selection, `h` goes to the parent folder, `l` opens the
  selection, `gg` selects the first row, `G` the last, `/` focuses the filter,
  `:` opens the command palette and `u` undoes. When on, printable keys no
  longer start the quick filter except via `/`; normal typing is restored when
  off.
- [x] **Custom actions** — Tools ▸ Custom Actions… opens an editor for
  user-defined commands (name, command, arguments, optional comma-separated
  extensions, folders-only flag) stored in `actions.json`. Arguments support
  `%f` (first selected path), `%F` (all selected paths as separate arguments,
  or all paths when arguments are empty) and `%d` (current folder). Actions
  appear in the command palette, in Tools ▸ Run Custom Action… when they match
  the selection, and spawn detached with the current folder as working
  directory.
- [x] **Git status indicators** — for local folders inside a Git repository a
  worker runs `git status --porcelain=v1 -z --untracked-files=all`; immediate
  children get a colored badge (M modified/renamed, A added, D deleted,
  U untracked, ! conflict, • folder containing changes) and the status bar
  appends `git:<branch> (N changed)`. Refreshes on navigation and reload; no
  background repository polling.
- [x] **Separate-project evaluations** — `docs/future-projects.md` evaluates S3,
  remote-to-remote transfers, Office previews and performance on millions of
  entries with recommended scope, effort and risks.

## v0.4 features

- [x] **Developer project detection** — the active local folder is checked
  (and its ancestors up to `$HOME`, max 12 levels) for markers, in this order:
  **Unreal Engine** (`*.uproject`), **Rust** (`Cargo.toml`), **Node.js**
  (`package.json`), **Python** (`pyproject.toml`, `setup.py`, `setup.cfg`,
  `requirements.txt`, `Pipfile`, `pytest.ini`, `tox.ini`) and **Blender**
  (`*.blend` files in the folder). The pane toolbar shows a project button when
  the project has actions; its popover lists the project kind/name/root, notes
  and each action with the exact command line before you click it.
- [x] **Explicit build actions** — actions are never run automatically:
  - Rust: `cargo build`, `cargo test`, `cargo clippy --all-targets`.
  - Node.js: package-manager detection (`pnpm-lock.yaml`, `yarn.lock`,
    `bun.lock`/`bun.lockb`, otherwise npm) → `<pm> install` plus
    `<pm> run <script>` for common scripts (build, test, start, dev, lint,
    check) followed by any other `package.json` scripts (up to 24).
  - Python: `python3 -m pip install -r requirements.txt`, editable
    `python3 -m pip install -e .`, `pipenv install`, and pytest
    (`python3 -m pytest -q`) when tests/config are present.
  - Unreal Engine: `UnrealEditor <project>.uproject`; when `UE_ROOT` (or a
    conventional engine location) has
    `Engine/Build/BatchFiles/Linux/Build.sh`, a build action for
    `<Name>Editor Linux Development -project=<uproject>` is added; otherwise a
    note explains how to enable it.
  - Blender: open the most recently modified `.blend` in `blender`, plus open
    Blender without a file.
  Choose an action from the toolbar project popover, **Tools ▸ Project
  Actions…** (searchable chooser) or the command palette; the command line is
  sent to the active tab's embedded terminal (opening it if needed) with
  `cd -- <project root> && <command>`, so output stays visible and Ctrl+C works.
- [x] **Launch Hermes Here** — Tools ▸ Launch Hermes Here / command palette
  opens the embedded terminal and starts `hermes` in the detected project root
  (or the current folder when no project marker is found). Override the
  executable with `TANDEM_HERMES=/path/to/hermes` if needed.
- [x] **3D asset previews (GLB, OBJ, FBX)** — Space on a `.glb`, `.obj` or
  `.fbx` renders a 512×384 flat-shaded, z-buffered isometric thumbnail on a
  worker thread (CPU software rasterizer, no GPU/OpenGL) with a caption such as
  `3D · OBJ · 8 vertices · 12 triangles`:
  - **GLB** (glTF 2.0 binary): indexed and non-indexed triangle primitives,
    `POSITION` float VEC3 accessors with byte strides, node `matrix` or
    TRS (translation / quaternion rotation / scale) transforms, scene roots;
    external buffers and Draco-compressed primitives show a clear error/skip.
  - **OBJ**: `v` vertices, polygon `f` faces triangulated as fans, positive and
    negative indices, `v/vt/vn` tokens, comments; faces referencing missing
    vertices are rejected.
  - **FBX**: binary FBX 32-bit and 64-bit (7500+) node records, nested
    `Objects`/`Geometry` discovery, `Vertices` double/float arrays and
    `PolygonVertexIndex` arrays (including zlib-compressed arrays via
    `flate2`), polygon triangulation; ASCII FBX `Vertices` /
    `PolygonVertexIndex` blocks are parsed as a fallback.
  Previews are capped at 128 MiB files, 400,000 vertices and 800,000
  triangles; larger or unsupported models fall back to the info page with an
  explanation. `docs/future-projects.md` records the GPU decision.
- [x] **3D thumbnail benchmark** — `examples/bench_model3d.rs`
  (`cargo run --release --example bench_model3d`) measures the CPU path.
  Measured on this host (Intel Core i9-14900KF, single thread, 512×384 RGBA):

  | Triangles | Render (ms) | Triangles/s |
  | ---: | ---: | ---: |
  | 2,048 | 2.0 | 1.0 M |
  | 8,192 | 2.3 | 3.5 M |
  | 20,000 | 2.2 | 9.0 M |
  | 45,000 | 3.4 | 13.4 M |
  | 96,800 | 5.3 | 18.3 M |
  | 199,712 | 9.7 | 20.7 M |

  OBJ parsing measured 0.4 ms / 5,000 triangles, 1.6 ms / 20,000 and 4.1 ms /
  45,000 (1.4 MiB source). CPU thumbnails are fast enough for previews at these
  sizes, so GPU acceleration is not added in v0.4.

## Keyboard shortcuts

| Shortcut | Action |
| --- | --- |
| `Tab` / `Shift+Tab` | Switch panes (file view focus; ignored in single mode) |
| `Ctrl+L` | Edit the active location (`~`, relative paths, absolute paths, URIs) |
| `Alt+Left` / `Alt+Right` / `Alt+Up` | Back, forward, parent folder |
| `Ctrl+T` / `Ctrl+W` | New tab / close tab (the last tab is kept) |
| `Ctrl+H` | Toggle hidden files |
| `Space` / `Esc` | Toggle preview / clear filter, close preview, hide terminal |
| `F2` / `F4` | Rename selection (multi-selection opens Batch Rename) / toggle terminal |
| `F5` / `F6` | Copy / move selection to the opposite pane |
| `Delete` | Move selection to Trash |
| `F8` | Toggle Tandem (two panes / one column) |
| `F9` | Toggle sidebar |
| `Ctrl+Shift+N` | New folder |
| `Ctrl+F` | Focus the filter entry |
| `Ctrl+Shift+F` | Search file contents (ripgrep) in the current folder |
| `Ctrl+Shift+L` | Jump to Folder |
| `Ctrl+Shift+P` | Command palette |
| `Ctrl+R` | Reload / reconnect the current folder |
| `Ctrl+D` | Toggle bookmark for the current folder |
| `Ctrl+Z` | Undo last supported action (rename, batch rename, new folder, Trash) |
| `Ctrl+A` | Select all |
| `Ctrl+1` / `Ctrl+2` | List view / grid view |
| `F1` | Keyboard shortcuts window |
| `Ctrl+Q` | Save session and quit |

File shortcuts are scoped to the file view: entries, dialogs and the terminal
receive their own editing and shell keys (the terminal only yields `F4`/`F1`).
Typing printable characters in the file view starts a filter; `Backspace`
edits it, `Esc` clears it.

Shortcuts marked above as configurable are stored in `shortcuts.json` and can
be rebound in **Tools ▸ Customize Shortcuts…** (invalid or duplicate bindings
are rejected live; a **Default** button restores the built-in binding). `F1`,
`F2`, `F4`, `F5`, `F6`, `F8`, `F9`, `Delete`, `Space`, `Tab`, `Enter`, the
`Alt+Arrow` history keys and `Ctrl+1`/`Ctrl+2` remain fixed. With Vim
Navigation enabled the file view uses `j`/`k`/`h`/`l`, `gg`/`G`, `/`, `:` and
`u` as described above; all other printable keys do nothing until it is turned
off.

## File operations and data integrity

The engine lives in `src/ops.rs`, is UI-independent and is exercised by
`tests/ops.rs`:

- Directories cannot be copied or moved into themselves or a descendant; a
  source cannot be copied onto itself.
- Symlinks are preserved as symlinks (file, directory, broken and looping
  links are never followed, so cycles cannot recurse).
- Nothing is overwritten silently. `Replace`, `Skip`, `Keep Both` (generates
  `name (copy).ext`, `name (copy 2).ext`, …) and `Cancel` are resolved per
  conflict through the UI dialog.
- Copies are staged as `.tandem-tmp-<pid>-<n>` entries inside the destination
  directory and renamed into place only after the file/tree is complete.
  Replacing an existing entry renames it to a temp backup first and restores
  it if the commit fails, so a cancelled or failed copy leaves the original
  destination byte-for-byte intact and leaves no temp entries behind.
- Writes are chunked (256 KiB) with cancellation checks between chunks; every
  file is `fsync`ed before commit; file permissions are preserved.
- Cross-filesystem moves copy, then verify the tree (entry names, file sizes,
  symlink targets), and only then remove the source. Verification or removal
  failures are reported as partial completion with the destination complete
  and the source kept wherever it could not be removed.
- Trash goes through GIO. If Trash is unavailable the item is left in place and
  the error explains why — there is no automatic permanent delete.
- FIFOs/sockets/devices are skipped and counted as unsupported.

`tests/ui.rs` automates the acceptance scenarios that need a running GTK main
loop (it skips itself when neither `DISPLAY` nor `WAYLAND_DISPLAY` is set; run
it with a display, e.g.
`WAYLAND_DISPLAY=wayland-0 XDG_RUNTIME_DIR=/run/user/1000 cargo test --test ui`):

1. Navigating to a 3000-entry folder returns immediately; switching tabs while
   it loads and redirecting the tab to another folder never leaks the late
   directory contents into the new view.
2. A shell command (`sleep 0.6; echo alive > marker`) keeps running in its
   original terminal while another tab is active; the same shell PID is still
   running after switching back.
3. Restarting with an unavailable saved location and a dead bookmark restores
   the other pane's files, shows the error/recovery state for the missing
   location, leaves the other pane untouched and recovers when navigating to a
   valid folder.
4. Linked tabs mirror `Textures/` into the partner pane's root, and navigating
   outside the linked root unlinks without moving the partner.
5. Saved workspaces persist to `workspaces.json` and restore both panes' tabs,
   locations and the active pane after the window was mutated.
6. Opening a zip in the browser mounts it through the GVFS archive backend,
   lists its entries, enters an inner folder and shows `bundle.zip › sub`
   breadcrumbs (skipped if `gvfsd-archive` or `zip` is missing).
7. PDF and video previews reach the image page with the expected captions
   (`PDF — page 1`, `Video · …`), generated on the fly with `pdftocairo` and
   `ffmpeg`+GStreamer when available.
8. v0.3: Git badges in a real temporary repository (M/U/• and subfolder scope,
   branch in the status line), flat recursive view with hidden filtering,
   multi-level entries and debounced filtering, Vim selection movement
   (`select_first`/`move_selection`/`select_last`), undo of rename and new
   folder plus empty-queue undo, custom action execution through the real
   spawn path with `%f` expansion, and loading a customized `shortcuts.json`
   (`Ctrl+Alt+H` rebound for Toggle Hidden; the default `Ctrl+H` no longer
   matches).
9. v0.4: Node.js project detection from `package.json` (npm actions incl.
   scripts), executing the detected `npm run test` action in the real embedded
   terminal and checking its output file, ancestor-root resolution from a
   subfolder, CPU OBJ preview (`3D · OBJ · 4 vertices · 2 triangles`), explicit
   `run_in_terminal` shell command with a marker file, and the Hermes launcher
   with a mock `TANDEM_HERMES` script verifying it starts in the project root
   even when browsing a subfolder.

`tests/remote.rs` starts a small in-process WebDAV server, browses it through
GVFS in a real window, turns the server off to check the error state, turns it
back on and verifies Retry/reload recovery plus subfolder navigation (skipped
without a display or `gvfsd-dav`).

Library tests cover the v0.2 planners (archive URI encoding/parsing, batch
rename naming/collision rules, linked-tab path mapping, ripgrep argument
building + vimgrep parsing + a real `rg` run, workspace persistence, PDF/video
caption parsing, sidebar fallback/queue logic) and the v0.3 modules: SHA-256
FIPS vectors and streaming file hash, sync planning/apply/idempotency/type
conflicts/updated symlinks, duplicate grouping/reclaimable bytes, flat scan
sorting/hidden/symlink/cancel/limit/filter, shortcut parsing/matching/
validation/persistence and Vim key mapping, custom action store/matching/
argument expansion/validation, Git porcelain parsing (rename pairs, scoped
subfolder, conflicts) plus a real temporary Git repository, undo rename/batch
swap/new-folder guards, and `trashinfo` restore (latest entry, missing payload,
existing target). v0.4 adds project detection tests for Rust (package name,
ancestor lookup), Node (scripts ordering, npm/pnpm/yarn lock detection, no
scripts note), Python (pip/pytest/Pipenv actions, empty-marker notes), Blender
(newest `.blend` selection), Unreal Engine (with and without a fake engine
`Build.sh`), shell quoting, and 3D tests for OBJ faces/negative indices,
synthetic GLB (indexed, non-indexed, node translation and quaternion rotation),
binary FBX 7400 and 7500+ fixtures (nested `Objects`/`Geometry`, zlib-compressed
arrays), ASCII FBX, the z-buffered rasterizer and the preview caption.

Test fixtures are disposable temp directories (and `/dev/shm` for the
cross-device tests, skipped automatically when unavailable), with an isolated
`XDG_CONFIG_HOME`. Tests cover:
nested trees with empty folders, hidden files, unicode/newline/non-UTF-8
names and symlinks; copy-into-self rejection; every conflict decision;
cancellation during replace; simulated full disk (fault injection) during
replace and new-file copy; same-filesystem atomic move + conflicts; cross-fs
move success, cancel, permission failure and write failure; rename/new-folder
/name validation; Trash failure leaving the item in place; legacy settings
defaults; location parsing; natural sorting; filename filtering.

## Known limitations / not covered by automated tests

- Drag and drop is implemented with GTK's `GdkFileList` drag source and drop
  target (drop = copy into the target pane's folder), but synthetic pointer
  drags are not reliable in the automation harness, so drag-out/drag-in was
  verified by code path and compile checks only. Dropping onto a folder row or
  moving by drop is not implemented (use F6 to move).
- Remote support uses the same GVFS mount path for SFTP, SMB, WebDAV, FTP, AFP
  and NFS; only WebDAV is covered end-to-end by `tests/remote.rs` (with a local
  server), so SFTP/SMB auth dialogs and server-specific quirks were not tested
  against live servers. Remote folders are browse/open only: file operations,
  terminal and archive/PDF/video previews stay disabled there.
- Archive browsing is read-only through the GVFS archive backend; activating
  a file inside an archive is handed to the default application as an
  `archive://` URI (may not open in every app), and nested archives are not
  supported.
- PDF/video previews show only page 1 / the first frame and depend on
  `pdftocairo` and GStreamer (`gst-launch-1.0`, `gst-discoverer-1.0`); missing
  helpers fall back to the info page with an explanation.
- Content search uses `rg` from `$TANDEM_RG`, `/usr/bin/rg`, `/usr/local/bin/rg`,
  `~/.local/bin/rg` or `$PATH`; it respects ripgrep's ignore files and the
  hidden-file toggle, returns at most 300 matches (2 per file) and searches
  file contents only in local folders.
- Popover snapshots (Jump to Folder, Command Palette) were captured while the
  window held focus; in scripted X11 runs an unfocused window can make a
  popover map then autohide immediately, so that harness behaviour was not
  treated as an app bug. Live filtering/execution in the palette was validated
  by unit-level construction and snapshots, not by scripted pointer clicks.
- The conflict dialog, context menus and toolbar buttons were exercised through
  keyboard shortcuts and a mix of direct UI actions; right-click context menus
  and the conflict dialog's buttons rely on the same action handlers that the
  keyboard paths use but were not all clicked through individually on this
  desktop (a HiDPI XWayland pointer-scaling issue in the automation harness
  made synthetic clicks unreliable).
- Visual UI verification was done on Ubuntu 26.04.1 under GNOME Shell 50.1 with
  the X11 backend (`GDK_BACKEND=x11`) because the automation harness can only
  capture/act on X11 windows. The automated UI acceptance test
  (`tests/ui.rs`) and the packaged `.deb` binary were run on the native Wayland
  session (no visual capture), so Wayland-specific rendering was not inspected
  screenshot-by-screenshot.
- v0.3 sync is additive only: destination-only entries are never removed and
  it does not implement mirror mode or deletions. Planning hashes every source
  file and every same-name destination file on the calling thread before the
  dialog opens (large trees make the dialog appear late); applying copies in a
  worker thread and verifies each copied regular file's SHA-256, but a hash
  mismatch is reported without deleting the copied file. Folder-vs-file
  conflicts are skipped and count as non-blocking.
- Duplicate detection reads candidate files with the same size in full to
  compute SHA-256; only the first 60 groups are listed in the review dialog
  (the button still acts on every group), empty files and symlinks are ignored,
  and there is no per-group or per-file checkbox. The scan and review dialog
  buttons were validated through the planner/scanner tests and the UI code path,
  not scripted dialog clicks.
- Undo history is in-memory per window (lost on quit, max 30 entries). Trash
  undo restores the most recent `trashinfo` entry whose decoded `Path=` equals
  the original path; it does not detect a different file manually placed in
  Trash under the same path or restore per-file permissions across mounts.
  Copy, move, sync and duplicate-trash are not undoable except that duplicate
  removal is recorded as a Trash undo entry.
- Flat recursive view scans at most 20,000 entries (files only, directories are
  not rows) and renders at most 1,000 filtered rows; opening a row launches the
  default application and filtering matches the relative path string, not
  file contents. Search and flat views are mutually exclusive; both only work
  in local folders.
- Git indicators are computed once per navigation/reload by running the `git`
  CLI (not a library) and only mark immediate children of the current folder;
  folders aggregate to a single • badge and nested repository changes are not
  detailed until navigated into. There is no file-watcher driven auto-refresh,
  stash/submodule/ignored status display, or blame/history UI. `git` missing
  from `PATH` simply hides the indicators.
- Custom actions run detached with stdin/stdout/stderr set to null: there is no
  output capture, terminal, exit-status dialog or undo, and the editor's
  argument field splits tokens on whitespace without shell-style quoting. All
  selected paths must match the action's extension/folders-only filter; if the
  action is not shown in Run Custom Action… or the palette, the filter did not
  match (or the selection was empty). Editor save validates names/commands and
  rejects duplicates; the editor/custom-action dialogs themselves were checked
  by compile and code path, while store/matching/expansion/spawn were tested.
- Configurable shortcuts cover the action list above only; fixed keys (`F1`,
  `F2`, `F4`, `F5`, `F6`, `F8`, `F9`, `Delete`, `Space`, `Tab`, `Enter`,
  `Alt+Arrow`, `Ctrl+1`, `Ctrl+2`) cannot be rebound. Matching requires the
  exact modifier set (extra modifiers do not fall through) and is layout
  aware via GDK key names; the Customize Shortcuts dialog's live validation,
  Default buttons and save path were tested at the config/validation layer and
  through the UI code path, not by scripted button clicks. Vim navigation
  implements only the listed motions (no counts, visual mode, marks, search
  history or `dd`-style edits).
- SHA-256 dialog flow and the one-way sync / duplicate review dialogs were
  verified through their unit-tested planners and real UI hooks (Git, flat view,
  undo, custom spawn, shortcut loading); the modal dialogs' buttons were not
  clicked through by the automation harness on this desktop.
- v0.4 project detection is marker-based and reports at most one project per
  folder, with precedence Unreal Engine → Rust → Node.js → Python → Blender.
  It does not inspect Cargo workspaces, npm/pnpm workspaces, Python
  environments, multiple `.uproject` files or nested monorepos beyond the
  nearest ancestor. A folder containing only loose `.py` files is not detected
  as a Python project. Node actions cap at 24 scripts and list scripts from the
  top-level `package.json` only.
- Project actions are built from static templates (no arbitrary shell
  expansion, no environment setup, no virtualenv activation). Python and Node
  actions assume `python3`, `pip`, `pipenv`, the detected package manager and
  `UnrealEditor`/`blender` are on `PATH`. The Unreal build action is only
  offered when `UE_ROOT`/common engine paths contain
  `Engine/Build/BatchFiles/Linux/Build.sh`; detection and the generated command
  line were tested against a synthetic engine layout, not a real Unreal Engine
  installation, and Blender opening/rendering was not exercised against real
  `.blend` files in automated tests. Actions do not report exit status or
  capture output beyond what stays visible in the embedded terminal; if the
  terminal's shell is busy, the command line is queued into it. No action
  history, cancellation button or automatic execution is implemented.
- Launch Hermes splits `TANDEM_HERMES` (or `hermes`) on whitespace, so quoted
  arguments containing spaces are not supported there. Automated tests use a
  mock executable to verify the working directory/project root; the real
  interactive `hermes` TUI inside VTE was not launched by the test harness.
  Launching is unavailable for remote/archive locations.
- 3D previews are thumbnails only: the CPU rasterizer is flat shaded and ignores
  textures, materials, UVs, vertex normals, skinning, morph targets and
  animations. GLB external buffers, Draco compression and non-triangle
  primitives are skipped/unsupported; FBX `Model` transforms, cameras, lights
  and units are ignored (geometry is rendered in local coordinates); ASCII FBX
  parsing expects `Vertices`/`PolygonVertexIndex` blocks. Real-world exotic FBX
  exports and very large scenes may fail cleanly or render unrotated/offset
  geometry. Parsing/render tests use synthetic OBJ/GLB/FBX fixtures (binary
  7400/7500, compressed arrays, ASCII) plus an end-to-end OBJ preview in
  `tests/ui.rs`; GLB/FBX were not exercised against files exported by DCC tools
  and the 3D preview was snapshot-reviewed only for an OBJ cube. Files over
  128 MiB / 400k vertices / 800k triangles are rejected with a note.
- The 3D benchmark uses synthetic wavy grids on one host (i9-14900KF), so
  absolute milliseconds vary by CPU; it justifies keeping previews CPU-only,
  not a claim about interactive 3D rendering or GPU acceleration.
- A GtkDirectoryList race was observed in the v0.4 UI test: creating a file in
  the displayed folder and navigating away immediately can leave the old
  folder's new entry mixed into the new listing until reload. The app test
  waits for the directory monitor to deliver the change before navigating;
  the GTK-level race is not worked around in the app.
- Special files (FIFOs, sockets, device nodes) are skipped rather than copied.
- Directory permissions are not preserved from the source (files keep their
  mode); copied directories receive default permissions.
- Renames use `std::fs::rename` within the same filesystem; replacing a
  non-empty directory with another directory can fail and is reported.
- Filename filter matches file names only (not paths or content); hidden
  files are filtered out unless `Ctrl+H` is on.
- There is no thumbnail generation for images in grid view (icons are shown;
  the preview panel shows the actual image).

## Source layout

| File | Purpose |
| --- | --- |
| `src/main.rs`, `src/app.rs` | Entry point, `AdwApplication`, CSS loading |
| `src/window.rs` | Main window state, actions, key controller, tandem toggle, session build/save, workspaces, linked tabs, quick switcher entry points, batch rename dialog, project-action chooser, Hermes launcher, sync/dupes/checksum/undo/custom-action/shortcut dialogs |
| `src/pane.rs` | Pane: tab bar/view, toolbar, breadcrumbs, location/filter entries, project button popover, status bar, terminal per tab, tab replacement for workspaces |
| `src/browser.rs` | Directory model (`GtkDirectoryList` → filter → sort → multi-selection), list/grid views, history, filtering, preview integration, DnD, remote mount/reload, archive opening, content-search and flat pages, Git badge polling, selection movement helpers |
| `src/preview.rs` | Preview panel (image, PDF, video first frame, 3D model thumbnail, text, info), async workers with generation tokens |
| `src/search.rs`, `src/search_ui.rs` | Ripgrep argument building/vimgrep parsing/runner; embedded content-search page |
| `src/flat.rs`, `src/flat_ui.rs` | Flat recursive scan/filter (worker thread); embedded flat-view page |
| `src/gitstatus.rs` | `git status --porcelain=v1 -z` parsing and child mark aggregation (worker thread) |
| `src/hash.rs` | Streaming SHA-256 file/bytes hashing |
| `src/sync.rs` | One-way additive sync plan, conflict detection, apply + SHA-256 verification |
| `src/dupes.rs` | Duplicate grouping by size then SHA-256, reclaimable bytes, removal list |
| `src/undo.rs` | Undo operations for rename, batch rename, new folder and Trash restore |
| `src/keys.rs` | Shortcut action catalog, accelerator parsing/matching, `shortcuts.json`, Vim key mapping |
| `src/actions.rs` | Custom action definitions, matching, token expansion and `actions.json` |
| `src/project.rs` | Unreal/Rust/Node/Python/Blender project detection, explicit action specs and shell quoting |
| `src/model3d.rs` | Pure-CPU OBJ/GLB/FBX parsing and flat-shaded z-buffered RGBA thumbnail rasterizer |
| `examples/bench_model3d.rs` | CPU 3D thumbnail benchmark (render + OBJ parse timings) |
| `src/quickjump.rs` | Quick switcher popover used by Jump to Folder and the command palette |
| `src/batch.rs` | Batch rename rules, name pattern tokens, collision/duplicate detection |
| `src/links.rs` | Linked-tab relative path mapping |
| `src/archive.rs` | Archive mount URI building/parsing, archive name detection |
| `src/terminal.rs` | VTE terminal pane, on-demand shell spawn, explicit command-line runner with queued input |
| `src/sidebar.rs` | Places (with fallback folders), bookmarks, collapsible Devices section with remote mounts, eject handling |
| `src/transfer.rs` | Transfer worker thread, progress bar, cancel, conflict dialog, result dialogs/toasts |
| `src/dialogs.rs` | Rename/New Folder prompt, confirm/error dialogs, About, shortcuts window |
| `src/menus.rs` | `Gio::Menu` models for the main and pane menus |
| `src/filter.rs` | Name filter, natural ordering, sort specs (unit-tested) |
| `src/location.rs` | Typed location parsing: `~`, relative, absolute, URIs |
| `src/session.rs` | Settings/session/workspaces structs and atomic XDG persistence |
| `src/ops.rs` | Copy/move/rename/new-folder/Trash engine with integrity rules |
| `src/format.rs` | Size/date/mode formatting, breadcrumbs, display names |
| `style.css` | Focus ring, preview card, sidebar, rows, terminal padding |
| `tests/ops.rs` | File-operation integration tests |
| `tests/ui.rs` | GTK main-loop acceptance tests (9 scenarios: large dir switching, shell across tabs, unavailable location/bookmark restore, linked tabs, workspaces, archive browsing, PDF/video previews; v0.3 Git/flat/undo/Vim/custom-action/shortcut checks; v0.4 project actions/terminal/OBJ preview/Hermes launcher) |
| `tests/remote.rs` | WebDAV through GVFS: browse, disconnect error, reconnect recovery, subfolder navigation |
| `packaging/` | Desktop entry, app icon, AppStream metainfo, Debian copyright |
| `scripts/build-deb.sh` | Builds `dist/tandem_<version>_<arch>.deb` |
| `docs/future-projects.md` | Evaluations for S3, remote-to-remote, Office previews, millions of entries |
| `GNOME-File-Manager.md` | Project brief and roadmap (local file, git-ignored) |
