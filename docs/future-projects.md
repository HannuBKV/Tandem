# v0.3 separate-project evaluations

The v0.3 plan lists S3, remote-to-remote transfers, Office previews and
performance on directories with millions of entries as items to evaluate as
separate projects rather than fold into the core file manager. This note
records the evaluation and the recommended project shape for each.

## S3 / object storage

**Goal.** Browse and transfer objects in S3-compatible buckets (AWS S3, MinIO,
R2) without pretending they are a POSIX folder.

**Options**

1. **Mount through an external FUSE bridge** (`rclone mount`, `s3fs-fuse`,
   `mountpoint-s3`) and let Tandem browse the mount as a local folder. Cheapest
   path, but it adds a daemon dependency, loses bucket semantics (prefixes, no
   real folders, eventual consistency quirks) and makes failure modes opaque.
2. **GVFS/`gio` backend.** GVFS has no official S3 backend; writing one means
   maintaining a separate D-Bus service in C and the same POSIX mismatch.
3. **Native object-store panel** inside Tandem: a new location type
   (`s3://bucket/prefix`) backed by a Rust crate such as the AWS SDK for Rust
   (`aws-sdk-s3`) with lazy paginated listing, presigned/streaming upload and
   download, and a bucket/prefix breadcrumb UI that does not assume folders.

**Recommendation.** Option 3 as a separate project. It needs its own credential
handling (environment/`~/.aws` profiles; never store keys in `settings.json`),
a boxed async runtime bridged into the GLib main loop, metadata caching and a
transfer queue that streams directly to/from object storage instead of going
through the local `ops` engine. Tests can run against MinIO in a container.
Effort: high (comparable to the remote-folder feature plus credentials and
pagination); risk: credential safety and large-object streaming.

## Remote-to-remote transfers

**Goal.** Copy or move between two mounted remote locations (e.g. SFTP → SMB)
without routing everything through local disk.

**Design sketch.** Both sides are GIO files, so a streaming copy can read
`InputStream` on the source and write `OutputStream` on the destination in
chunks with cancellation and progress, optionally computing SHA-256 while
streaming to verify. GIO already streams when a `g_file_copy` crosses GVFS
mounts; Tandem's current `ops.rs` only handles local paths, so this would be a
new GIO-based transfer path with its own conflict handling (Replace / Skip /
Keep Both is harder remotely), directory recursion, symlink/attribute policy
(remote backends differ) and resume for large files. A move should copy+verify
then delete, matching the local cross-device rule.

**Recommendation.** Separate project after the local transfer engine is stable.
Start with copy-only between two GVFS mounts and a local integration test using
two in-process WebDAV servers (`tests/remote.rs` already provides one server
pattern). Effort: moderate–high; risk: partial failures and backend-specific
metadata; do not attempt for SFTP/SMB without live servers to test against.

## Office previews

**Goal.** Preview `.docx`, `.xlsx`, `.pptx` (and ODF equivalents) inside the
preview panel.

**Options**

1. **Headless LibreOffice → PDF → first page.** Reuses the existing
   `pdftocairo` pipeline (`soffice --headless --convert-to pdf` into a private
   temp profile, then render page 1). Accurate layout, but a heavy optional
   runtime dependency, multi-second cold starts, single-instance server issues
   and sandboxing concerns for untrusted documents.
2. **Text extraction only.** `zip` + XML parsing of OOXML (`word/document.xml`,
   `xl/sharedStrings.xml` + sheets, `ppt/slides/slide*.xml`) in a worker thread
   gives a searchable text preview in milliseconds with small Rust crates and no
   external process. Loses layout/tables/images but fits the existing text
   preview page.

**Recommendation.** Separate project beginning with option 2 behind a
"Preview office text" mode, with a size cap and zip-bomb limits, then an
optional LibreOffice backend if layout fidelity is requested. Effort: moderate;
risk: parser edge cases and security of arbitrary ZIP/XML input.

## Millions of entries

**Current behaviour and limits.** `GtkDirectoryList` enumerates asynchronously
in batches, which keeps navigation responsive, but the model materialises a
`GFileInfo` per entry before Tandem's `FilterListModel` and `SortListModel`.
Natural sorting compares full names in Rust and runs for the entire set;
selection bitsets and row factories are virtualised by GTK so visible memory is
bounded, while model memory is not. At one million entries expect hundreds of
MB for `GFileInfo` objects plus a noticeable sort/filter pass and heavy monitor
churn.

**What to measure first (separate project).** Synthetic trees of 100k / 500k /
1M files on tmpfs; record time-to-first-row, peak RSS (`/usr/bin/time -v`),
filter latency and memory after sorting; profile with Sysprof. Use the results
to decide whether Tandem needs:

- a custom `GListModel` backed by a compact sorted index instead of per-row
  `GFileInfo` objects, with on-demand attribute loading;
- chunked/asynchronous sorting and filtering with generation checks (the
  pattern already used by preview/search);
- cached sort keys and byte-wise comparisons to avoid per-compare allocations;
- disabling live directory monitoring / auto-refresh above a configurable
  threshold, with an explicit Refresh action.

**Recommendation.** Treat this as a benchmarking and model-refactor project
after collecting numbers; do not guess. Do not ship a "millions of files"
claim without the benchmark harness. Effort: high; risk: large refactor of the
browser model that must keep tabs, history, selection and preview behaviour.

## GPU acceleration for 3D thumbnails

The v0.4 preview path renders GLB/OBJ/FBX thumbnails on the CPU with a
flat-shaded software rasterizer (512×384 RGBA). `examples/bench_model3d.rs`
measured on the development host (Intel Core i9-14900KF, single thread):

| Triangles | Render (ms) | Triangles/s |
| ---: | ---: | ---: |
| 2,048 | 2.0 | 1.0 M |
| 8,192 | 2.3 | 3.5 M |
| 20,000 | 2.2 | 9.0 M |
| 45,000 | 3.4 | 13.4 M |
| 96,800 | 5.3 | 18.3 M |
| 199,712 | 9.7 | 20.7 M |

OBJ parsing stayed under 5 ms up to 45,000 triangles. For one-shot preview
thumbnails this is well inside interactive latency, so **GPU acceleration is
not warranted for the preview feature** — adding a GL context inside a GTK4
window would add a rendering surface and driver-dependent failure modes for no
user-visible gain at these sizes. Revisit only if Tandem gains an interactive
rotating viewport or needs to open multi-million-triangle scenes; at that point
measure a dedicated OpenGL/Vulkan or offscreen GSK renderer project separately.

## Summary

| Project | First step | Effort | Main risk |
| --- | --- | --- | --- |
| S3 | Native `s3://` panel over `aws-sdk-s3`, MinIO test server | High | Credentials, streaming, pagination |
| Remote-to-remote | GIO stream copy between two WebDAV test servers | Moderate–high | Partial failures, backend metadata |
| Office previews | OOXML text extraction (zip+XML) first | Moderate | Untrusted document parsing |
| Millions of entries | Synthetic benchmarks + model refactor plan | High | Model memory and sort latency |
