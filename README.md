# MD viewer

A small, fast, **read-only Markdown viewer for Windows**. It opens `.md` files in tabs, renders them with a clean GitHub-like style (light/dark follows the system theme), refreshes automatically when a file changes on disk, and keeps a single window no matter how many times you launch it.

Built with Rust: [`wry`](https://github.com/tauri-apps/wry) (WebView2) + [`tao`](https://github.com/tauri-apps/tao) (window) + [`comrak`](https://github.com/kivikakk/comrak) (Markdown → HTML). One self-contained `.exe`, no installer, no runtime other than WebView2.

---

## Features

- **Tabs** – one tab per file, scroll position remembered per tab, middle-click or `×` closes a tab, mouse wheel scrolls the tab bar.
- **Single instance** – launching `mdview.exe other.md` while it is already running opens the file as a new tab in the existing window and brings it to the front.
- **Live reload** – every tab has a checkbox (on by default). When the file changes on disk the content is refreshed silently (scroll position kept); if the window is not focused, its taskbar button flashes.
- **Open files** by command-line argument, `Ctrl+O` dialog, drag & drop onto the window, or "Open with" / default-app association.
- **Navigation between documents** – a relative link to another Markdown file (e.g. a table of contents like `demo/README.md`) opens that file in a **new tab** (or switches to it if already open).
- **Links** – `http(s)` links open in the default browser; `#anchor` links scroll inside the document.
- **Local images** (`png`, `jpg`, `gif`, `webp`, `bmp`, `ico`, `svg`, `avif`) referenced with relative or absolute paths are loaded straight from disk (nothing is copied or embedded); remote `https` images are allowed too.
- **Code blocks** get a copy-to-clipboard icon button (top-right, appears on hover), like in VS Code.
- **Printing** (`Ctrl+P`) prints the whole document of the active tab (multi-page, no tab bar, always light theme).
- **Window state** – position, size, maximized state and monitor are remembered and restored only when a monitor with the same resolution and scale exists.
- **Markdown flavour** – CommonMark plus tables, strikethrough, task lists, autolinks and footnotes. Raw HTML inside Markdown is **stripped** (safe by default).

### Keyboard shortcuts

| Shortcut | Action |
| --- | --- |
| `Ctrl+O` | Open file dialog |
| `Ctrl+W` | Close the active tab (never quits the app) |
| `Ctrl+F4` | Close the active tab; closing the last tab (or when no tab is open) quits the app |
| `Ctrl+Q` | Quit |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Next / previous tab |
| `Ctrl+P` | Print (WebView2 built-in dialog, print stylesheet in `shell.html`) |
| `Esc` | Close the menu |

Closing the **last** tab with the mouse (`×` or middle-click) also quits the app.

---

## Usage

```text
mdview.exe                       # empty window with a hint
mdview.exe README.md             # open one file
mdview.exe a.md b.md c.md        # open several files (one tab each, max 64 per call)
```

To make it the default viewer: right-click a `.md` file → *Open with* → *Choose another app* → select `mdview.exe` → *Always*.

Limits: Markdown file ≤ 20 MB, single local image ≤ 15 MB (no total limit for images). Files are read as UTF-8 (lossy), a BOM is stripped.

A demo set lives in [`demo/`](demo) – open `demo/README.md` and click through the table of contents to test links, images, tables, code, a long document and Unicode.

---

## Building

Requirements:

- Windows 10/11 (the app is Windows-only: named pipes, WebView2, Win32 FFI)
- Rust stable **1.79+** (`std::path::absolute` is used) with the MSVC toolchain
- Windows SDK / MSVC build tools (`rc.exe`, needed by `winresource` to embed the icon)
- [WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/) (preinstalled on Windows 11)

```powershell
cargo build --release
# result: target\release\mdview.exe
```

The release profile is tuned for size (`opt-level = "s"`, LTO, `strip`, `panic = "abort"`, one codegen unit). The icon `assets/icon.ico` is embedded by `build.rs` as resource id `1` and loaded at runtime with `Icon::from_resource(1, None)`.

There are no automated tests. After a change, build and click through `demo/`.

---

## Project layout

```text
.
├── Cargo.toml          # dependencies and release profile
├── build.rs            # embeds assets/icon.ico (winresource)
├── assets/             # icon.ico (exe icon), app.png
├── src/
│   ├── main.rs         # native side: window, IPC, file watcher, Markdown rendering, single instance
│   └── shell.html      # UI: tab bar, menu, shortcuts, link handling, print CSS (embedded via include_str!)
└── demo/               # Markdown test pack (README.md is the table of contents)
```

> `src/main.rs`, `src/shell.html`, `Cargo.toml` and `build.rs` use **CRLF** line endings. Keep them when editing.

---

## How it works

### Overview

```text
 mdview.exe ──► [named pipe \\.\pipe\mdview-<USERNAME>]  (single instance)
      │
      ▼
 Rust (main.rs)                                   WebView2 (shell.html)
 ┌───────────────────────────┐   evaluate_script  ┌──────────────────────────┐
 │ read file → comrak → HTML │ ─────────────────► │ addTab({path,name,html}) │
 │ serves local images       │                    │ updateTab({...})         │
 │ file watcher (500 ms)     │ ◄───────────────── │ window.ipc.postMessage   │
 │ window state, dialogs     │      IPC strings   │ tabs, menu, shortcuts    │
 └───────────────────────────┘                    └──────────────────────────┘
```

The whole UI is **one static HTML page** (`shell.html`) loaded with `with_html`. Rust renders each Markdown file to an HTML string and pushes it into the page as JSON. The page keeps the tab list in JavaScript (`tabs[]`, `active`).

### Rust → JavaScript

`tab_script(path, func)` builds `addTab({...});` or `updateTab({...});` with `serde_json` (so the HTML and path are safely escaped) and runs it via `webview.evaluate_script`.

- `addTab` – adds a tab or refreshes an already open one, and activates it.
- `updateTab` – silent refresh of an existing tab (used by the file watcher), keeps scroll, does not switch tabs.

### JavaScript → Rust (IPC)

`window.ipc.postMessage(string)`, handled by `handle_ipc` in `main.rs`:

| Message | Meaning |
| --- | --- |
| `ready` | page finished initial render, show the window |
| `quit` | persist window state and exit |
| `open` | show the native file dialog (guarded by `DIALOG_OPEN`) |
| `url:<http(s) url>` | open in the default browser (validated in `open_external`) |
| `title:<path>` | set the window title to `<path> - MD viewer` (empty = just `MD viewer`) |
| `watch:1:<path>` / `watch:0:<path>` | enable/disable live reload for a tab |
| `unwatch:<path>` | stop watching (tab closed) |
| `rel:<current file path>\|<href>` | relative link clicked; `resolve_link` resolves it and, if it is an existing Markdown file, sends `Ev::Open` → new tab |

Native events go through an `Ev` enum on the `tao` event loop proxy: `PageLoaded`, `Ready`, `Open`, `Changed`, `Focus`, `Title`, `Quit`.

### Markdown → HTML

`render_md` (comrak, `default-features = false`) with table, strikethrough, tasklist, autolink and footnotes enabled and `unsafe_` left **off**. Afterwards `rewrite_images` points every local `<img src="…">` at the custom protocol: the path is resolved against the document's folder and put, percent-encoded, into a URL like `http://mdimg.localhost/<encoded absolute path>?v=<n>` (extensions are whitelisted). Nothing is read at render time.

### Local images (custom protocol)

The `mdimg` protocol is registered with `with_custom_protocol` (`serve_image` in `main.rs`). When the page loads an `<img>`, the handler decodes the path from the URL, checks the extension and the size (≤ 15 MB), reads the file from its original location and returns the bytes with the right `Content-Type`; anything else is a `404` (the browser shows a broken image). No copies are made and no state is kept in Rust.

Responses carry `Cache-Control: no-store`, and the `?v=<n>` counter changes on every render, so a changed image is never served from the WebView's cache. A change to an image file alone does not trigger a reload (only the `.md` file is watched); re-saving the `.md` or reopening the file refreshes it.

> Heading anchors: comrak's `header_ids` extension is **not** enabled, so headings have no `id`s and `#heading` links do not scroll yet (footnote anchors do work).

### Live reload

A background thread polls `(modified time, size)` of every watched file each 500 ms. A change is emitted only after it was seen **twice in a row** (the editor finished writing). A temporarily missing file (atomic save) is ignored. The window is never restored or raised by a refresh, only flashed in the taskbar when unfocused.

### Single instance

The first process creates a named pipe with `FILE_FLAG_FIRST_PIPE_INSTANCE`. Later processes write their (absolute) paths, one per line, to the pipe and exit. An empty message means "just focus the window". The server thread turns each line into `Ev::Open`.

### Security model

- CSP in `shell.html`: `default-src 'none'; style-src 'unsafe-inline'; img-src data: https: http://mdimg.localhost; script-src 'nonce-…'` – the nonce is a fresh random value per launch (`%NONCE%` placeholder replaced in `main.rs`).
- Document HTML comes from comrak without raw HTML, so it cannot inject scripts.
- The WebView navigation handler only allows `about:` / `data:`; `http(s)` is routed to the browser, everything else is blocked. File drops are intercepted (`FileDropEvent`), never navigated to.
- Anything coming from JavaScript (paths, URLs) is treated as untrusted and validated in Rust. The image protocol only serves files with image extensions.

### Files written by the app

- `%LOCALAPPDATA%\mdview\window.json` – saved window geometry.
- `%TEMP%\mdview-error.log` – last panic message (the exe has no console: `windows_subsystem = "windows"`).

---

## Notes for AI assistants working on this repo

This section is the project's "memory". Read it before changing anything.

### Context and history

- The owner is a Polish speaker. **Talk to them in Polish**, but everything inside the repo is **English**: the app UI (menu, tooltips, hints, error messages), code comments and this README. The app name is "MD viewer".
- The app was built iteratively through chat. Requirements that were explicitly requested so far:
  1. `Ctrl+F4` works independently of `Ctrl+W`: it closes the active tab, and quits the app when it is the last tab or there are no tabs. It is **not** listed in the menu; the menu shows only `Ctrl+W`.
  2. `Ctrl+W` closes the tab and **never** quits the app.
  3. Clicking a relative link to another `.md` file (e.g. the contents list in `demo/README.md`) opens it in a **new tab**.
  4. Printing used to output a single page that included the tab bar (the body is `overflow:hidden` with a fixed height). It is fixed with an `@media print` stylesheet; do not remove the feature.
  5. Code blocks need a copy button in the top-right corner shown on hover, using **icons only** (copy icon, then a check mark after success) like VS Code – no text labels.
  6. All code comments **and the whole app UI** in English (the UI was Polish at first and was translated on request).
  7. The window title is "MD viewer", not "mdview".
- **Do not rename** the internal identifiers `mdview` (data folder `%LOCALAPPDATA%\mdview`, pipe name `mdview-<USERNAME>`, `mdview-error.log`, crate name). Renaming would reset the saved window state and break single-instance behaviour between old and new versions.
- Known gaps / ideas, not requested yet: heading `id`s for `#anchor` links, scrolling to the fragment in `file.md#section` links, search in page, syntax highlighting, table of contents panel, reordering tabs by drag.

### Working rules

- **Delivery format preferred by the owner:** do **not** return the whole project as a zip. Return only the files that actually changed, ready to drop into place (as files, not diffs), and say which path each one goes to.
- The assistant's sandbox is usually Linux without a Rust toolchain, and the app is Windows-only, so changes are typically **not compiled or run** by the assistant. Be careful with Rust syntax and types, and tell the owner clearly that the code is untested.
- Preserve **CRLF** line endings when editing files (edit with LF internally and convert back, or use a tool that keeps `\r\n`).
- Keep `main.rs` and `shell.html` in sync: a new IPC message needs a branch in `handle_ipc` **and** a `post(...)` in the page; a new Rust → JS call needs a global function on `window` in `shell.html`.
- Always build JavaScript snippets sent from Rust with `serde_json` (never by string concatenation of untrusted data).
- Keep the CSP strict. Only inline `<script>` with the nonce and inline styles are allowed; no external resources, no `eval`.
- Prefer small, dependency-free solutions (the binary is intentionally tiny). Think twice before adding a crate.
- Visual style: all colours come from CSS variables (`--bar`, `--act`, `--fg`, `--hov`) with a `prefers-color-scheme: dark` override; new UI must work in both themes and be hidden in print if it is interactive chrome.

### Quick map for common tasks

| Task | Where |
| --- | --- |
| New keyboard shortcut | `keydown` handler at the bottom of `shell.html` (+ menu label in the `#menu` markup) |
| Change window title / app name | `with_title` and the `Ev::Title` branch in `main.rs`, `<title>` in `shell.html` |
| Change Markdown features | `render_md` in `main.rs` (comrak `Options`) |
| Change document styling | `#doc …` rules in the `<style>` block of `shell.html` |
| Change print output | `@media print` block in `shell.html` |
| Image handling (paths, size limit, protocol) | `local_image_url`, `rewrite_images`, `serve_image`, `IMG_BASE` in `main.rs`; keep the host in `img-src` of `shell.html` in sync |
| New file type accepted for opening | `is_markdown` and the dialog filters in `handle_ipc` (`main.rs`) |
| Link handling | click handler on `docEl` in `shell.html` and `resolve_link` in `main.rs` |
| Live-reload behaviour | `Watched`, `start_watcher`, `Ev::Changed` in `main.rs` |
| Window state persistence | `State`, `load_state`, `save_state`, `restore_rect`, `persist` in `main.rs` |
