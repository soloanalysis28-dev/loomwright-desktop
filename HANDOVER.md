# Loomwright Desktop — Handover

**Last refreshed:** 2027-01-02
**Repository:** `https://github.com/soloanalysis28-dev/loomwright-desktop`
**Current version:** 1.6.5 (2027-01-02) — published as the public GitHub
release v1.6.5 (EXE and MSI installers plus SHA-256 checksums), replacing
1.6.4 (2027-01-02) as latest. 1.6.1 (2026-12-30) was a CI-artifact test
build only, never released.

## What the app is

A native Windows shell written in Rust (`tao` + `wry` + WebView2) hosting an
embedded local-first writing desk (`loomwright-window/web/`). Projects,
chapters, character recognition, story web, book designer, txt/html/md
export, and Veritas, an Ollama-powered companion with chapter-level and
project-wide continuity memory. No telemetry; the only network service is
the loopback server on `127.0.0.1:47832`.

## Standing rules (Halo, 2027-01-02)

- Before pushing any update, verify the interface/GUI works as prescribed:
  rendered checks at multiple window widths (including ~1100-1300px),
  both themes, no clipped labels, no overlap, transitions checked.
  1.6.4's top bar shipped without screenshots and clipped on Halo's
  screen — do not ship GUI changes unverified again.
- Do not change anything unless asked. Fix only the named scope.

## Current state

- `main` carries 1.6.5: fast update button (shared GitHub connection,
  8s check timeout, 5-minute check cache, background check with spinner,
  download reuses the checked release), on top of the 1.6.4 one-row top bar on a single grid (brand left, nav
  centre with sliding pill indicator, status/word count right; narrow
  windows drop word count, pill, then wordmark), on top of the 1.6.3
  home-lag fix (cached character scan, deferred
  heavy renders, lite-motion quality scaling) and one-action-at-a-time
  update buttons, on top of 1.6.2 motion/streaming updates, the 1.6.1
  data-safety pass and Veritas Ollama
  auto-start, plus console-quality motion/iconography (`web/motion.css`,
  `web/motion.mjs`) and in-app streaming updates (`src/update.rs`,
  `web/update.mjs`). Display version 1.6.5, Windows file version 1.6.5.0,
  MSI database version 1.12.50000 (patch × 10000 + revision × 1000).
  Tag/workflow validation accepts three to six numeric parts.
- In-app updates: the loopback server checks the public GitHub Releases
  API (no token in the app), streams the EXE installer to
  `%APPDATA%\Loomwright\updates\` with progress/cancel, verifies SHA-256
  against the release `checksums.txt`, then Restart to update launches the
  verified installer and exits (frontend flushes autosave first). GitHub
  links are fallback only. Builds before 1.6.2 have the old stub card and
  cannot stream; their jump to 1.6.2 is one manual download. Note
  `web/desktop.js` must leave `#update-card` untouched.
- Data-safety pass, in one place:
  - `shared.json` writes are atomic (temp file, fsync, rename), with dated
    backups in `%APPDATA%\Loomwright\backups\` (newest ten kept; taken on
    the first save of a session and at most hourly after that).
  - A damaged `shared.json` is moved aside as `shared.corrupt-<time>.json`,
    the newest readable backup is restored, and a warning banner is shown
    via `/api/app-status`. If the damaged file cannot be moved aside,
    saving is refused rather than destroying it.
  - Save failures return errors to the frontend, which shows
    Saving… / Saved / Save failed with tap-to-retry.
  - A second launch asks the running instance to raise its window
    (`POST /api/focus`); a blocked start shows a message box.
  - The loopback service validates Host/Origin, requires the
    `X-Loomwright: 1` header on API calls, and caps request bodies
    (64 MiB sync, 2 MiB Veritas, 64 KiB other API).
- Veritas auto-starts Ollama: on a connection failure the status/generate
  path looks for `ollama.exe` in `%LOCALAPPDATA%\Programs\Ollama` then
  PATH, spawns `ollama serve` detached with no console window (left
  running on exit), polls up to 15 s, and retries once. A 30 s cooldown
  prevents spawn pile-ups. Not-installed and did-not-come-up cases show
  plain messages. Logic in `src/veritas/autostart.rs`, unit-tested.
- CI (`.github/workflows/release.yml`) runs on pushes to `main` and `v*`
  tags: frontend tests (`node --test`), Rust tests (`cargo test`), both
  installer builds, and NSIS + MSI install/uninstall smoke tests. A release
  is published only for tags or manual dispatch — a plain `main` push
  builds and smoke-tests but does not release.

## Key files

| Path | Purpose |
|---|---|
| `loomwright-window/src/main.rs` | window, WebView2 host, caption theming, second-launch focus, start-up message boxes |
| `loomwright-window/src/server.rs` | loopback service, atomic save + backups + corrupt-file recovery, request validation, unit tests |
| `loomwright-window/src/veritas/mod.rs` | Veritas prompt guidance and Ollama calls |
| `loomwright-window/src/veritas/autostart.rs` | locate + spawn Ollama when installed but not running |
| `loomwright-window/web/app.js` | the writing desk (large single file; save-status UI lives near `setSaveStatus`) |
| `loomwright-window/web/desktop.js` | desktop wording patches for Settings/About |
| `installer/` | NSIS + WiX installer definitions |
| `tools/build-installers.ps1` | local build of binary + both installers |

## Known limits / next steps

- Binaries are unsigned, so SmartScreen warns on first run. `tools/sign.ps1`
  is ready for a real certificate; the Microsoft Store route used for
  BabyCam would also work.
- No licence is declared (all rights reserved), and there is no payment,
  licence-key, or auto-update wiring yet.
- Export is txt/html/md only; DOCX/EPUB export is the obvious finishing gap.
- `app.js`/`index.html` are monoliths. Extract modules opportunistically
  when touching an area; do not big-bang refactor.
- Other programs running as the same Windows user can still reach the
  loopback port. The header checks stop web pages, not local software.
- Version numbers live in several places (Cargo.toml, `APP_VERSION` in
  app.js, README links, workflow default tag). Bump them together when
  releasing; the MSI packs the display version into its build field (see
  README "Build").

## Testing notes

- Rust unit tests cover atomic write, backup rotation, corrupt-file
  quarantine/restore, demo purge, request validation, and body caps.
- Frontend tests cover chapter splitting and Veritas chat helpers only.
- Real-machine checks still matter: second-launch focus, save-failed
  retry, and importing a large structured document (tables) — CI cannot
  prove those.
