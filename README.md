# Tandem

A native, dual-pane file manager for GNOME on Ubuntu 26.04, written in Rust with
GTK4 and Libadwaita. Left and right panes are independent (tabs, history,
filter, sort, view mode and terminal per tab), so an asset folder on one side
and a project folder on the other can be worked on side by side. A **Tandem**
toggle in the header bar collapses the window to a single column when two
panes are not needed.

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
| Rust crates | `gtk4` 0.11.5 (feature `gnome_50`), `libadwaita` 0.9.2 (features `v1_9`, `gtk_v4_22`), `vte4` 0.10.0 (`v0_84`), `gio` 0.22 (feature `v2_88`), `glib` 0.22, `gdk-pixbuf` 0.22, `serde` 1, `serde_json` 1; dev: `tempfile` 3 |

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

Both are written atomically (temp file + rename) and are ignored when corrupt.

## Packaging (.deb)

```bash
scripts/build-deb.sh                       # cargo build --release + dpkg-deb
sudo apt install ./dist/tandem_0.1.0_amd64.deb
```

The script stages and builds `dist/tandem_<version>_<arch>.deb` (ignored by git)
with:

- `/usr/bin/tandem`
- `/usr/share/applications/dev.tandem.Tandem.desktop`
- `/usr/share/icons/hicolor/scalable/apps/dev.tandem.Tandem.svg`
- `/usr/share/metainfo/dev.tandem.Tandem.metainfo.xml`
- `/usr/share/doc/tandem/{README.md,LICENSE.md,copyright}`

Runtime dependencies: `libgtk-4-1`, `libadwaita-1-0`, `libvte-2.91-gtk4-0`,
`libglib2.0-0t64`, `libgdk-pixbuf-2.0-0`, `libc6`; `gvfs-backends` is
recommended for remote locations. The desktop file passes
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

## Keyboard shortcuts

| Shortcut | Action |
| --- | --- |
| `Tab` / `Shift+Tab` | Switch panes (file view focus; ignored in single mode) |
| `Ctrl+L` | Edit the active location (`~`, relative paths, absolute paths, URIs) |
| `Alt+Left` / `Alt+Right` / `Alt+Up` | Back, forward, parent folder |
| `Ctrl+T` / `Ctrl+W` | New tab / close tab (the last tab is kept) |
| `Ctrl+H` | Toggle hidden files |
| `Space` / `Esc` | Toggle preview / clear filter, close preview, hide terminal |
| `F2` / `F4` | Rename selection / toggle terminal |
| `F5` / `F6` | Copy / move selection to the opposite pane |
| `Delete` | Move selection to Trash |
| `F8` | Toggle Tandem (two panes / one column) |
| `F9` | Toggle sidebar |
| `Ctrl+Shift+N` | New folder |
| `Ctrl+F` | Focus the filter entry |
| `Ctrl+D` | Toggle bookmark for the current folder |
| `Ctrl+A` | Select all |
| `Ctrl+1` / `Ctrl+2` | List view / grid view |
| `F1` | Keyboard shortcuts window |
| `Ctrl+Q` | Save session and quit |

File shortcuts are scoped to the file view: entries, dialogs and the terminal
receive their own editing and shell keys (the terminal only yields `F4`/`F1`).
Typing printable characters in the file view starts a filter; `Backspace`
edits it, `Esc` clears it.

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

`tests/ui.rs` automates the three v0.1 acceptance scenarios that need a running
GTK main loop (it skips itself when neither `DISPLAY` nor `WAYLAND_DISPLAY` is
set; run it with a display, e.g.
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

- Drag and drop, transfer queue across restarts, batch rename, ripgrep content
  search, command palette, saved workspaces, remote locations beyond GVFS
  listing, archive/PDF/video previews, undo and folder sync are v0.2/v0.3 work
  and are not implemented.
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
| `src/window.rs` | Main window state, actions, key controller, tandem toggle, session build/save |
| `src/pane.rs` | Pane: tab bar/view, toolbar, breadcrumbs, location/filter entries, status bar, terminal per tab |
| `src/browser.rs` | Directory model (`GtkDirectoryList` → filter → sort → multi-selection), list/grid views, history, filtering, preview integration |
| `src/preview.rs` | Preview panel (image/text/info), async workers with generation tokens |
| `src/terminal.rs` | VTE terminal pane, on-demand shell spawn |
| `src/sidebar.rs` | Places, bookmarks, volumes and eject handling |
| `src/transfer.rs` | Transfer worker thread, progress bar, cancel, conflict dialog, result dialogs/toasts |
| `src/dialogs.rs` | Rename/New Folder prompt, confirm/error dialogs, About, shortcuts window |
| `src/menus.rs` | `Gio::Menu` models for the main and pane menus |
| `src/filter.rs` | Name filter, natural ordering, sort specs (unit-tested) |
| `src/location.rs` | Typed location parsing: `~`, relative, absolute, URIs |
| `src/session.rs` | Settings/session structs and atomic XDG persistence |
| `src/ops.rs` | Copy/move/rename/new-folder/Trash engine with integrity rules |
| `src/format.rs` | Size/date/mode formatting, breadcrumbs, display names |
| `style.css` | Focus ring, preview card, sidebar, rows, terminal padding |
| `tests/ops.rs` | File-operation integration tests |
| `tests/ui.rs` | GTK main-loop acceptance tests (large dir switching, shell across tabs, unavailable location/bookmark restore) |
| `packaging/` | Desktop entry, app icon, AppStream metainfo, Debian copyright |
| `scripts/build-deb.sh` | Builds `dist/tandem_<version>_<arch>.deb` |
| `GNOME-File-Manager.md` | Project brief and roadmap (local file, git-ignored) |
