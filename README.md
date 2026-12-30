# rbaloo

[![CI](https://github.com/MarkHiarley/rbaloo/actions/workflows/ci.yml/badge.svg)](https://github.com/MarkHiarley/rbaloo/actions/workflows/ci.yml)

Lightweight full-text file indexer and search for Linux/KDE, written in Rust as
a drop-in alternative to KDE Baloo: indexes file names, path directories and
content (text/code/HTML/PDF) and watches changes in real time via inotify, with
low CPU, I/O and disk usage.

- Single binary (~10 MiB), no KDE/Qt/KFileMetaData/Xapian/LMDB dependencies for
  indexing or search.
- [Tantivy](https://github.com/quickwit-oss/tantivy) index (BM25 + positions) and
  [redb](https://github.com/cberner/redb) metadata store.
- **Content is not stored** in the index (indexed only); snippets are re-read
  on demand — ~3× smaller index per document than Baloo.
- Incremental indexing (mtime + size): only changed files are re-extracted.
- `nice 10` + `ionice idle` by default, 2 threads.
- Native exclusions: hidden paths, `.gitignore` (inside repos), `node_modules`,
  `target`, `dist`, `build`, caches, `snap`, binary globs, etc.
- inotify watcher registered only on indexable directories (never descends into
  `.cache`, `node_modules`, `.git`, trash…).
- PDF via `pdftotext` (poppler) when available; HTML tags stripped; binaries are
  indexed by name only.

Native KDE integration:

- **KRunner** D-Bus runner (`org.kde.rbaloo`, `org.kde.krunner1` interface) —
  results open with `xdg-open` (honoring `XDG_ACTIVATION_TOKEN`) and have an
  "Open containing folder" action (`dolphin --select`).
- **Dolphin** native search bar via the official `kio_filenamesearch` extension
  point, plus a "Search with rbaloo…" context menu.
- **rbaloo-search**: native Qt6 window (Breeze theme/icons) with live search,
  snippets, open/reveal/copy actions.
- Systemd user services, zsh completion and man page.

## Requirements

- Linux (tested on Manjaro/Arch, KDE Plasma 6.8, KF6 6.33, Qt 6.12).
- Rust stable with edition 2024 (built with rustc 1.99).
- Optional: `qt6-base` (only to build `rbaloo-search`), `poppler` (`pdftotext`
  for PDF content), KRunner/Dolphin for the KDE integrations.

## Build and install

Prebuilt Linux x86_64 binaries are published on the
[Releases](https://github.com/MarkHiarley/rbaloo/releases) page.

```bash
git clone https://github.com/MarkHiarley/rbaloo.git
cd rbaloo
cargo test
cargo build --release
install -m 0755 target/release/rbaloo ~/.local/bin/rbaloo
```

Or run the integration installer (builds CLI + Qt GUI and installs KRunner,
desktop entry, Dolphin context menu and man page):

```bash
./integrations/install.sh
```

Optional flags:

- `--disable-baloo` — masks Baloo user units (`kde-baloo.service`,
  `kde-baloo-idle-monitor.service`, `plasma-baloorunner.service`), removes
  `~/.local/share/baloo`, disables indexing in `baloofilerc` and disables the
  Baloo KRunner runner. The `baloo`/`baloo-widgets` packages stay installed
  because Dolphin/Gwenview/Plasma hard-depend on their libraries.
- `--dolphin-search` — installs the `kio_filenamesearch` helper pointing to
  `rbaloo` and sets `dolphinrc [Search] What=FileContents` so Dolphin's search
  bar uses the rbaloo index (name + path + content).
- `--zsh-completion` — installs `_rbaloo` into
  `/usr/local/share/zsh/site-functions` (uses `sudo`).
- `--all` — enables all three options.

Manual service setup (if not using the installer):

```bash
cargo build --release
install -m 0755 target/release/rbaloo ~/.local/bin/rbaloo
mkdir -p ~/.local/bin ~/.config/rbaloo ~/.config/systemd/user
rbaloo config > ~/.config/rbaloo/config.toml
cp contrib/rbaloo.service ~/.config/systemd/user/
cp contrib/rbaloo-krunner.service ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now rbaloo.service rbaloo-krunner.service
```

Logs: `journalctl --user -u rbaloo.service -f`.

## Configuration (`~/.config/rbaloo/config.toml`)

```toml
index_paths = ["~"]
exclude_names = ["node_modules", "target", "dist", "build", ".git", "snap", ...]
exclude_globs = ["*.o", "*.so", "*.pyc", "*.min.js", "*.iso", ...]
index_hidden = false
content_indexing = true
max_content_bytes = 2097152   # 2 MiB per text file
max_pdf_bytes = 20971520      # 20 MiB per PDF
threads = 2
nice = 10
ioprio_idle = true
db_path = "~/.local/share/rbaloo"
follow_symlinks = false
pdf_extractor = "auto"        # "auto" | "off"
```

`rbaloo config` prints the effective configuration. Missing file = defaults.

## CLI usage

```bash
rbaloo scan                    # incremental scan + orphan removal
rbaloo scan --force            # re-extract everything
rbaloo scan ~/Downloads        # index specific paths without sweeping the rest
rbaloo watch                   # initial scan + watcher (used by systemd)
rbaloo search report           # name + path + content (AND between terms)
rbaloo search --any foo bar    # OR between terms
rbaloo search --name-only arq  # name/path only
rbaloo search --content-only x # content only
rbaloo search --ext pdf terms  # filter by extension
rbaloo search --under ~/Downloads invoice  # restrict to a directory
rbaloo search --json x         # JSON output with score/snippet
rbaloo status --json           # documents, size, last scan
rbaloo optimize                # merge segments + garbage collect
rbaloo clear ~/Downloads/x.pdf # remove specific paths from the index
rbaloo purge --yes             # delete index + metadata
rbaloo krunner                 # KRunner D-Bus runner (started by systemd)
```

Search covers the file name (with token prefix matching: `rbal` finds
`rbaloo`), directories in the path (`handover` finds files inside
`handover-pdf-chatvolt`) and content. With `--name-only`, "name" includes path
directories.

## KDE integration details

- **KRunner**: runner metadata at
  `~/.local/share/krunner/dbusplugins/rbaloo.desktop` ("File Search (rbaloo)")
  and service `rbaloo-krunner.service`. The legacy Baloo runner is disabled via
  `~/.config/krunnerrc` (`[Plugins] baloosearchEnabled=false`).
- **Dolphin native search** (magnifier / Ctrl+F): the `kio_filenamesearch`
  worker loads `~/.local/share/kio_filenamesearch/kio-filenamesearch-grep`,
  which calls `rbaloo dolphin-search "$@"` (internal helper that prints
  NUL-separated paths relative to the current directory, restricted with
  `--under`, or the whole index for "Everywhere"). `dolphinrc` uses
  `[Search] What=FileContents` (the mode that invokes the external helper);
  the helper matches name + path + content. "Here" and "Everywhere" work
  (Everywhere searches only the rbaloo index, not the whole disk). The "File
  names" mode falls back to KDE's built-in KIO scan.
- **Dolphin context menu**: "Search with rbaloo…" on directories opens
  `rbaloo-search --under <folder>`.
- **rbaloo-search**: Qt6 window in the application menu
  (`rbaloo-search.desktop`); columns Name / Path / Snippet, Breeze icons,
  debounce, Enter/double-click opens, right-click: Open, Open containing folder
  in Dolphin, Copy path; Esc clears/closes; ↓ moves to results; options
  `rbaloo-search [--under DIR] [--config FILE] [query]`.
- **Shell**: zsh completion and man page (`man rbaloo`).
- **Services**: `rbaloo.service` (indexer + inotify watcher) and
  `rbaloo-krunner.service` (KRunner D-Bus runner).

## Benchmarks

Machine: Intel Core 5 210H (8C/12T), 31 GiB RAM, 2 TB NVMe (Predator GM7000),
btrfs `compress=zstd:1`, Manjaro, Plasma 6.8. Config: `threads=2`, `nice=10`,
`ioprio_idle=true`, content indexing on.

### Real home directory (`~`)

| Metric | Value |
|---|---:|
| Indexed documents | 298,346 files (0 errors) |
| Extracted content | 3.6 GiB of text/PDF |
| Initial scan (wall) | **73.5 s** |
| Initial scan CPU | 89.3 s user + 7.8 s sys (~97 s CPU; ~1.3 cores avg) |
| Peak RSS of initial scan | 1,073 MiB (peak comes from Tantivy merges) |
| Index size (6 segments) | **899.1 MiB** (`meta.redb` 130 MiB + Tantivy ~753 MiB) |
| Size after `optimize` (1 segment) | **880 MiB** (merge: 8.5 s, 809 MiB RSS) |
| Incremental scan (no changes) | **2.08 s** (3.2 s CPU, 132 MiB RSS) |
| Search `--no-snippet` (20 runs) | avg **4.2 ms** (median 4.1, max 7.8) |
| Search with snippet (10 runs) | median **5.9 ms** (avg 53 ms, max 145 ms; spikes re-read PDFs) |
| Watcher | 69,979 directories watched (13% of `max_user_watches=524288`) |
| Idle watcher | **0.0% CPU** (measured over 5 s), RSS ~176 MiB |
| Watcher detection latency | ~1.2 s (700 ms debounce) |
| Thermal during scan | package 86 °C → 77 °C (fans ramping; 2 threads nice 10) |

### Synthetic controlled corpus

3,120 files (2,400 txt, 409 code, 191 html, 120 binaries; 300 files inside
`node_modules` excluded), 49.9 MiB of extracted content:

| Metric | Value |
|---|---:|
| Initial scan | 0.50 s wall / 0.66 s CPU / 62.1 MiB RSS |
| Index | 11.2 MiB (3.6 KiB/doc) |
| Incremental scan | 24 ms wall / 13.9 MiB RSS |
| 20 searches without snippets | 62 ms total (~3.1 ms/search incl. startup) |
| `optimize` | 24 ms / 20.6 MiB RSS |

### Same document count as Baloo

Separate benchmark database (in `/var/tmp`, without touching the live index):
`index_hidden = true` and relaxed exclusions — keeps `node_modules`, `.git`,
`dist`, `target`, `.cache`, `.npm`, `.config`, `.venv`, etc.; includes `.local`,
`.gradle`, `snap`, `.cargo`, `.next`, `build` — reaching **1,058,655 documents**
(Baloo: 1,062,673; -0.38%), with content extraction enabled (10.2 GiB of
text/PDF extracted).

| Metric | Value |
|---|---:|
| Documents | 1,058,655 (0 errors) |
| Initial scan | **199.6 s** wall / 294.9 s user + 38.6 s sys (~1.67 cores avg) |
| Peak RSS of scan | 1,443 MiB |
| Index (9 segments) | **3.0 GiB** (2.9 GiB after `optimize`) |
| `optimize` | 39.0 s / 34.1 s CPU / 2,651 MiB RSS; 9 → 1 segment |
| Incremental scan | **10.2 s** wall / 15.2 s CPU / 162 MiB RSS |
| Search `--no-snippet` | avg **15.5 ms** (median 12.1, max 33.3) |
| Search with snippet | median 19.5 ms (avg 59.8, max 182) |
| Calibration without content (count only) | 32.7 s / 70 s CPU / 333 MiB RSS |
| Thermal | 89 °C before → 66 °C after (2 threads, nice 10, ionice idle) |

### Comparison with Baloo (snapshot before disabling it)

Numbers observed from Baloo on the same machine before disabling it:

| | Baloo | rbaloo |
|---|---:|---:|
| Indexed files | 1,062,673 | 298,346 |
| Index size | **10.13 GiB** (11 GiB on disk) | **899 MiB** (880 MiB after optimize) |
| Index per document | ~9.8 KiB | **~3.0 KiB** (~3.3× smaller) |
| CPU during indexing | extractor at ~76% of 1 core (normal priority) | scan with 2 threads, nice 10 / ionice idle |
| Memory | `baloo_file` ~330 MB swapped + extractor ~10.5% RAM (~3.3 GB RSS) | scan 1.07 GiB peak; watcher 176 MiB RSS |
| I/O | btrfs kworkers busy, load ~8 on 12 threads | idle I/O |
| Thermal | 100 °C / throttling (208k package throttle events) | 86 °C peak during scan, 77 °C at end |

Caveat: the Baloo snapshot indexed more than 3× as many files as rbaloo's
defaults. At the same document count benchmark above (1,058,655 vs 1,062,673,
-0.38%), the comparison is direct: **2.9–3.0 GiB vs 10.13 GiB index (~3.4×
smaller)** and **2.97 KiB vs 9.8 KiB per document (~3.3× smaller)**. Baloo's
total indexing time was not measured (it was in content indexing when
observed), so no exact "how many times faster" ratio is claimed; rbaloo's
measured cost is 199.6 s wall / 333.5 s CPU for 1.06M documents with 2 threads,
nice 10 and idle I/O (vs Baloo's extractor at ~76% of 1 core at normal
priority).

## Limitations

- Dolphin's native search integration depends on "Search in: File contents"
  mode (configured by `install.sh --dolphin-search`); in "File names" mode
  Dolphin uses KDE's built-in KIO scan.
- Content extraction: text/code/Markdown/HTML/PDF (`pdftotext`). `.docx`, `.odt`
  and `.xlsx` are indexed by name/path only.
- No Baloo tags, ratings or comments; no KDE "recent files" integration.
- The watcher covers ~70k directories via inotify (13% of the current limit);
  raise `fs.inotify.max_user_watches` if you index more.
- PDFs are extracted by spawning `pdftotext` per file (20 MiB limit).

## Tests

- 16 unit tests (config/classify/store/schema/extract/search/krunner, including
  regex escaping for `--under`, runner icons/URLs, safe path validation and the
  Dolphin helper).
- 4 CLI integration tests (`tests/cli.rs`): scan/search/incremental
  update/delete/clear/purge cycle, `--under`, `dolphin-search` helper (NUL +
  relative paths), specific-path scan, and live watcher
  (create/modify/delete).
- Manual coverage: real home directory, equal-count benchmark (1,058,655),
  real PDF, systemd services, live watcher, priority (`nice=10`, `ionice idle`),
  KRunner (plugin listed; `Actions` and `Match` invoked by KRunner over D-Bus;
  Baloo no longer called), Dolphin native search via
  `kioclient list filenamesearch:...` (from a directory and "Everywhere"), Qt
  GUI rendered on Wayland/Breeze (screenshot), zsh completion (`_rbaloo`), man
  page, Dolphin context menu, masked Baloo units and no Baloo processes.

## License

MIT — see [LICENSE](LICENSE).
