#![windows_subsystem = "windows"]

use comrak::{markdown_to_html, Options};
use std::{
    borrow::Cow,
    collections::{hash_map::RandomState, HashMap},
    env,
    ffi::c_void,
    fs::{self, File, OpenOptions},
    hash::{BuildHasher, Hasher},
    io::{Read, Write},
    mem::ManuallyDrop,
    os::windows::io::{FromRawHandle, RawHandle},
    path::{Component, Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tao::{
    dpi::{LogicalSize, PhysicalPosition, PhysicalSize},
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy},
    monitor::MonitorHandle,
    platform::windows::IconExtWindows,
    window::{Icon, Theme, UserAttentionType, Window, WindowBuilder},
};
use wry::{FileDropEvent, PageLoadEvent, WebViewBuilder};

#[link(name = "user32")]
extern "system" {
    fn AllowSetForegroundWindow(process_id: u32) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateNamedPipeW(
        name: *const u16,
        open_mode: u32,
        pipe_mode: u32,
        max_instances: u32,
        out_buffer: u32,
        in_buffer: u32,
        default_timeout: u32,
        security: *const c_void,
    ) -> *mut c_void;
    fn ConnectNamedPipe(pipe: *mut c_void, overlapped: *mut c_void) -> i32;
    fn DisconnectNamedPipe(pipe: *mut c_void) -> i32;
}

const SHELL: &str = include_str!("shell.html");
const MAX_FILE: u64 = 20 * 1024 * 1024;
const MAX_IMAGE: u64 = 15 * 1024 * 1024;
// Local images are served by the custom protocol "mdimg" straight from disk. On Windows, wry
// exposes it as http://mdimg.localhost/ (keep this in sync with `img-src` in shell.html).
const IMG_SCHEME: &str = "mdimg";
const IMG_BASE: &str = "http://mdimg.localhost/";
const ERROR_PIPE_BUSY: i32 = 231;
const ERROR_PIPE_CONNECTED: i32 = 535;
static DIALOG_OPEN: AtomicBool = AtomicBool::new(false);
// Bumped on every render; part of image URLs so a re-rendered tab never shows a stale image.
static IMG_GEN: AtomicU64 = AtomicU64::new(0);

enum Ev {
    PageLoaded,
    Ready,
    Open(String),
    Changed(String),
    Focus,
    Title(String),
    Quit,
}

// ---------- file change monitoring (polling modification time and size) ----------

type Stamp = (SystemTime, u64);

struct Watched {
    enabled: bool,
    emitted: Option<Stamp>, // state of the file that is already displayed
    seen: Option<Stamp>,    // state from the previous check (we wait until it settles)
}

type WatchMap = Arc<Mutex<HashMap<String, Watched>>>;

fn stamp_of(path: &str) -> Option<Stamp> {
    let m = fs::metadata(path).ok()?;
    Some((m.modified().ok()?, m.len()))
}

// Called right before a file is (re)loaded into a tab.
fn watch_register(watch: &WatchMap, path: &str) {
    let st = stamp_of(path);
    if let Ok(mut m) = watch.lock() {
        let w = m.entry(path.to_string()).or_insert(Watched {
            enabled: true,
            emitted: st,
            seen: st,
        });
        w.emitted = st;
        w.seen = st;
    }
}

fn start_watcher(watch: WatchMap, proxy: EventLoopProxy<Ev>) {
    thread::spawn(move || loop {
        thread::sleep(Duration::from_millis(500));
        let mut changed: Vec<String> = Vec::new();
        if let Ok(mut m) = watch.lock() {
            for (path, w) in m.iter_mut() {
                if !w.enabled {
                    continue;
                }
                // file temporarily missing (editor's atomic save): change nothing
                let Some(cur) = stamp_of(path) else { continue };
                if Some(cur) != w.emitted && Some(cur) == w.seen {
                    w.emitted = Some(cur);
                    changed.push(path.clone());
                }
                w.seen = Some(cur);
            }
        }
        for p in changed {
            let _ = proxy.send_event(Ev::Changed(p));
        }
    });
}

// ---------- IPC from JavaScript (handles both handler signature variants in wry) ----------

trait IpcBody {
    fn ipc_body(&self) -> String;
}
impl IpcBody for String {
    fn ipc_body(&self) -> String {
        self.clone()
    }
}
impl IpcBody for wry::http::Request<String> {
    fn ipc_body(&self) -> String {
        self.body().clone()
    }
}

fn handle_ipc(msg: &str, proxy: &EventLoopProxy<Ev>, watch: &WatchMap) {
    match msg {
        "ready" => {
            let _ = proxy.send_event(Ev::Ready);
        }
        "quit" => {
            let _ = proxy.send_event(Ev::Quit);
        }
        "open" => {
            if DIALOG_OPEN.swap(true, Ordering::SeqCst) {
                return;
            }
            let p = proxy.clone();
            thread::spawn(move || {
                let f = rfd::FileDialog::new()
                    .add_filter("Markdown", &["md", "markdown", "mdown", "mkd", "txt"])
                    .add_filter("All files", &["*"])
                    .pick_file();
                DIALOG_OPEN.store(false, Ordering::SeqCst);
                if let Some(f) = f {
                    let _ = p.send_event(Ev::Open(f.to_string_lossy().into_owned()));
                }
            });
        }
        m if m.starts_with("url:") => open_external(&m[4..]),
        // rel:<path of the current file>|<href> - link to another Markdown file
        m if m.starts_with("rel:") => {
            if let Some((from, href)) = m[4..].split_once('|') {
                if let Some(p) = resolve_link(from, href) {
                    let _ = proxy.send_event(Ev::Open(p));
                }
            }
        }
        m if m.starts_with("title:") => {
            let _ = proxy.send_event(Ev::Title(m[6..].to_string()));
        }
        // watch:1:<path> or watch:0:<path>
        m if m.starts_with("watch:") => {
            let rest = &m[6..];
            if let (Some(flag), Some(path)) = (rest.get(..1), rest.get(2..)) {
                if let Ok(mut w) = watch.lock() {
                    if let Some(e) = w.get_mut(path) {
                        e.enabled = flag == "1";
                    }
                }
            }
        }
        m if m.starts_with("unwatch:") => {
            if let Ok(mut w) = watch.lock() {
                w.remove(&m[8..]);
            }
        }
        _ => {}
    }
}

// Resolves a relative link from the document `from` to an existing Markdown file.
// Returns None for anything else (other file types, URL schemes, missing file).
fn resolve_link(from: &str, href: &str) -> Option<String> {
    let href = href.split(['#', '?']).next()?;
    if href.is_empty() || href.len() > 4096 {
        return None;
    }
    let decoded = pct_decode(href);
    // URL scheme (e.g. mailto:, file:) - a colon that is not part of a drive letter (C:\...)
    if decoded.find(':').map_or(false, |i| i > 1) {
        return None;
    }
    let base = Path::new(from).parent()?;
    let mut out = PathBuf::new();
    for c in base.join(&decoded).components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    if is_markdown(&out) && out.is_file() {
        Some(out.to_string_lossy().into_owned())
    } else {
        None
    }
}

fn open_external(url: &str) {
    let ok = (url.starts_with("http://") || url.starts_with("https://"))
        && url.len() < 4096
        && !url.chars().any(|c| c.is_control() || c.is_whitespace());
    if ok {
        let _ = Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", url])
            .spawn();
    }
}

// ---------- helpers ----------

fn data_dir() -> PathBuf {
    let base = env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let d = base.join("mdview");
    let _ = fs::create_dir_all(&d);
    d
}

fn random_hex() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut s = String::new();
    for i in 0..4u32 {
        let mut h = RandomState::new().build_hasher();
        h.write_u128(nanos);
        h.write_u32(i);
        s.push_str(&format!("{:016x}", h.finish()));
    }
    s
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn abs_path(arg: &str) -> String {
    std::path::absolute(arg)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| arg.to_string())
}

fn is_markdown(p: &Path) -> bool {
    matches!(
        p.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref(),
        Some("md" | "markdown" | "mdown" | "mkd" | "txt")
    )
}

fn render_md(text: &str) -> String {
    let mut o = Options::default();
    o.extension.table = true;
    o.extension.strikethrough = true;
    o.extension.tasklist = true;
    o.extension.autolink = true;
    o.extension.footnotes = true;
    // render.unsafe_ = false (default): raw HTML from the file is stripped
    markdown_to_html(text, &o)
}

// ---------- local images: served from disk by a custom protocol ----------

fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = std::str::from_utf8(&b[i + 1..i + 3]).ok();
            if let Some(v) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn pct_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn image_mime(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "svg" => "image/svg+xml",
        "avif" => "image/avif",
        _ => return None,
    })
}

// Turns a relative/absolute local image path from the document into an mdimg URL.
// The file itself is not read here; the protocol handler does that when the page asks for it.
fn local_image_url(url: &str, base: &Path, ver: u64) -> Option<String> {
    let lower = url.to_ascii_lowercase();
    if url.is_empty()
        || lower.starts_with("data:")
        || lower.starts_with("http:")
        || lower.starts_with("https:")
        || lower.starts_with("//")
    {
        return None;
    }
    let decoded = pct_decode(&url.replace("&amp;", "&"));
    let path = base.join(&decoded); // an absolute path replaces the base
    image_mime(&path)?;
    Some(format!("{}{}?v={}", IMG_BASE, pct_encode(&path.to_string_lossy()), ver))
}

fn rewrite_images(html: &str, base: &Path) -> String {
    const KEY: &str = "<img src=\"";
    let ver = IMG_GEN.fetch_add(1, Ordering::Relaxed);
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(i) = rest.find(KEY) {
        let start = i + KEY.len();
        out.push_str(&rest[..start]);
        let tail = &rest[start..];
        let Some(end) = tail.find('"') else {
            rest = tail;
            break;
        };
        let url = &tail[..end];
        match local_image_url(url, base, ver) {
            Some(u) => out.push_str(&u),
            None => out.push_str(url),
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

// Protocol handler: the URL path is the percent-encoded absolute path of the image file.
// Responses are marked no-store so the WebView never caches an image that changed on disk.
fn serve_image(req: wry::http::Request<Vec<u8>>) -> wry::http::Response<Cow<'static, [u8]>> {
    fn reply(code: u16, mime: &str, body: Cow<'static, [u8]>) -> wry::http::Response<Cow<'static, [u8]>> {
        wry::http::Response::builder()
            .status(code)
            .header("Content-Type", mime)
            .header("Cache-Control", "no-store")
            .header("Access-Control-Allow-Origin", "*")
            .body(body)
            .unwrap()
    }
    let not_found = || reply(404, "text/plain", Cow::Borrowed(&[]));

    let path = PathBuf::from(pct_decode(req.uri().path().trim_start_matches('/')));
    let Some(mime) = image_mime(&path) else { return not_found() };
    match fs::metadata(&path) {
        Ok(m) if m.is_file() && m.len() <= MAX_IMAGE => match fs::read(&path) {
            Ok(bytes) => reply(200, mime, Cow::Owned(bytes)),
            Err(_) => not_found(),
        },
        _ => not_found(),
    }
}

// func: "addTab" (new/activated tab) or "updateTab" (silent content refresh)
fn tab_script(path: &str, func: &str) -> String {
    let p = PathBuf::from(path);
    let base = p.parent().map(Path::to_path_buf).unwrap_or_default();
    let name = p
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string());
    let err = |e: String| format!("<p>Cannot open file: {}</p>", esc(&e));
    let html = match fs::metadata(&p) {
        Ok(m) if m.len() > MAX_FILE => "<p>The file is too large (20 MB limit).</p>".to_string(),
        Ok(_) => match fs::read(&p) {
            Ok(bytes) => {
                let text = String::from_utf8_lossy(&bytes);
                rewrite_images(&render_md(text.trim_start_matches('\u{feff}')), &base)
            }
            Err(e) => err(e.to_string()),
        },
        Err(e) => err(e.to_string()),
    };
    let tab = serde_json::json!({ "path": path, "name": name, "html": html });
    format!("{}({});", func, tab)
}

fn push_tab(webview: &wry::WebView, watch: &WatchMap, path: &str) {
    watch_register(watch, path);
    let _ = webview.evaluate_script(&tab_script(path, "addTab"));
}

fn bring_to_front(w: &Window) {
    w.set_visible(true);
    w.set_minimized(false);
    w.set_focus();
}

// ---------- single instance: named pipe ----------

fn pipe_name() -> String {
    let user: String = env::var("USERNAME")
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    format!(r"\\.\pipe\mdview-{}", user)
}

// Creates the first (and only) pipe instance. Returns None if it already exists.
fn create_pipe() -> Option<usize> {
    let name: Vec<u16> = pipe_name().encode_utf16().chain(std::iter::once(0)).collect();
    // PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE
    // PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS
    let h = unsafe {
        CreateNamedPipeW(name.as_ptr(), 0x0000_0001 | 0x0008_0000, 0x0000_0008, 1, 0, 65536, 0, std::ptr::null())
    };
    if h as isize == -1 {
        None
    } else {
        Some(h as usize)
    }
}

fn start_pipe_server(handle: usize, proxy: EventLoopProxy<Ev>) {
    thread::spawn(move || {
        let h = handle as *mut c_void;
        loop {
            let connected = unsafe { ConnectNamedPipe(h, std::ptr::null_mut()) } != 0
                || std::io::Error::last_os_error().raw_os_error() == Some(ERROR_PIPE_CONNECTED);
            if connected {
                let file = ManuallyDrop::new(unsafe { File::from_raw_handle(h as RawHandle) });
                let mut buf = Vec::new();
                let _ = (&*file).take(65536).read_to_end(&mut buf);
                let text = String::from_utf8_lossy(&buf).into_owned();
                let paths: Vec<&str> = text
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .take(64)
                    .collect();
                if paths.is_empty() {
                    let _ = proxy.send_event(Ev::Focus);
                } else {
                    for p in paths {
                        let _ = proxy.send_event(Ev::Open(p.to_string()));
                    }
                }
            }
            unsafe {
                DisconnectNamedPipe(h);
            }
        }
    });
}

// Passes paths to the running instance. false = none is running.
fn send_to_running(paths: &[String]) -> bool {
    let name = pipe_name();
    for _ in 0..20 {
        match OpenOptions::new().write(true).open(&name) {
            Ok(mut f) => {
                // allow the running window to come to the foreground
                unsafe {
                    AllowSetForegroundWindow(u32::MAX);
                }
                let mut msg = paths.join("\n");
                msg.push('\n');
                return f.write_all(msg.as_bytes()).is_ok();
            }
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                thread::sleep(Duration::from_millis(50));
            }
            Err(_) => return false,
        }
    }
    false
}

// ---------- remembering window state ----------

struct State {
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    maximized: bool,
    mon_name: String,
    mon_x: i32,
    mon_y: i32,
    mon_w: u32,
    mon_h: u32,
    mon_scale: f64,
}

fn load_state() -> Option<State> {
    let txt = fs::read_to_string(data_dir().join("window.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&txt).ok()?;
    let i = |k: &str| v.get(k).and_then(|x| x.as_i64());
    Some(State {
        x: i("x")? as i32,
        y: i("y")? as i32,
        w: i("w")? as u32,
        h: i("h")? as u32,
        maximized: v.get("maximized")?.as_bool()?,
        mon_name: v.get("mon_name")?.as_str()?.to_string(),
        mon_x: i("mon_x")? as i32,
        mon_y: i("mon_y")? as i32,
        mon_w: i("mon_w")? as u32,
        mon_h: i("mon_h")? as u32,
        mon_scale: v.get("mon_scale")?.as_f64()?,
    })
}

fn save_state(s: &State) {
    let v = serde_json::json!({
        "x": s.x, "y": s.y, "w": s.w, "h": s.h, "maximized": s.maximized,
        "mon_name": s.mon_name, "mon_x": s.mon_x, "mon_y": s.mon_y,
        "mon_w": s.mon_w, "mon_h": s.mon_h, "mon_scale": s.mon_scale,
    });
    let _ = fs::write(data_dir().join("window.json"), v.to_string());
}

fn same_res(m: &MonitorHandle, s: &State) -> bool {
    let sz = m.size();
    sz.width == s.mon_w && sz.height == s.mon_h && (m.scale_factor() - s.mon_scale).abs() < 0.01
}

// Monitor with the same resolution and scale: first the same one (by name), then the one at the
// same desktop position, finally any matching one (e.g. when only one monitor is left).
fn pick_monitor<'a>(mons: &'a [MonitorHandle], s: &State) -> Option<&'a MonitorHandle> {
    mons.iter()
        .find(|m| same_res(m, s) && m.name().as_deref() == Some(s.mon_name.as_str()))
        .or_else(|| {
            mons.iter().find(|m| {
                let p = m.position();
                same_res(m, s) && p.x == s.mon_x && p.y == s.mon_y
            })
        })
        .or_else(|| mons.iter().find(|m| same_res(m, s)))
}

fn restore_rect(
    mons: &[MonitorHandle],
    s: &State,
) -> Option<(PhysicalPosition<i32>, PhysicalSize<u32>)> {
    let m = pick_monitor(mons, s)?;
    let mp = m.position();
    let ms = m.size();
    let w = s.w.min(ms.width).max(300);
    let h = s.h.min(ms.height).max(200);
    // position relative to the monitor the window was saved on
    let rel_x = s.x - s.mon_x;
    let rel_y = s.y - s.mon_y;
    let min_x = mp.x - 16;
    let min_y = mp.y - 16;
    let max_x = (mp.x + ms.width as i32 - w as i32).max(min_x);
    let max_y = (mp.y + ms.height as i32 - h as i32).max(min_y);
    let x = (mp.x + rel_x).clamp(min_x, max_x);
    let y = (mp.y + rel_y).clamp(min_y, max_y);
    Some((PhysicalPosition::new(x, y), PhysicalSize::new(w, h)))
}

fn persist(window: &Window, pos: Option<PhysicalPosition<i32>>, size: PhysicalSize<u32>) {
    let (Some(pos), Some(m)) = (pos, window.current_monitor()) else { return };
    let ms = m.size();
    let mp = m.position();
    save_state(&State {
        x: pos.x,
        y: pos.y,
        w: size.width,
        h: size.height,
        maximized: window.is_maximized(),
        mon_name: m.name().unwrap_or_default(),
        mon_x: mp.x,
        mon_y: mp.y,
        mon_w: ms.width,
        mon_h: ms.height,
        mon_scale: m.scale_factor(),
    });
}

// ---------- main ----------

fn main() {
    std::panic::set_hook(Box::new(|info| {
        let _ = fs::write(env::temp_dir().join("mdview-error.log"), info.to_string());
    }));

    let args: Vec<String> = env::args().skip(1).map(|a| abs_path(&a)).collect();

    // Either pass the paths to the running instance, or become that instance ourselves.
    let mut pipe: Option<usize> = None;
    for _ in 0..30 {
        if send_to_running(&args) {
            return;
        }
        if let Some(h) = create_pipe() {
            pipe = Some(h);
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }

    let event_loop = EventLoopBuilder::<Ev>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    if let Some(h) = pipe {
        start_pipe_server(h, proxy.clone());
    }

    let watch: WatchMap = Arc::new(Mutex::new(HashMap::new()));
    start_watcher(watch.clone(), proxy.clone());

    let mons: Vec<MonitorHandle> = event_loop.available_monitors().collect();
    let saved = load_state();
    let rect = saved.as_ref().and_then(|s| restore_rect(&mons, s));

    let mut builder = WindowBuilder::new()
        .with_title("MD viewer")
        .with_visible(false) // shown once the content is rendered
        .with_window_icon(Icon::from_resource(1, None).ok());
    builder = match (&saved, rect) {
        (Some(s), Some((pos, size))) => builder
            .with_position(pos)
            .with_inner_size(size)
            .with_maximized(s.maximized),
        _ => builder.with_inner_size(LogicalSize::new(960.0, 800.0)),
    };
    let window = builder.build(&event_loop).unwrap();

    let bg = match window.theme() {
        Theme::Dark => (18, 18, 18, 255),
        _ => (255, 255, 255, 255),
    };
    let shell = SHELL.replace("%NONCE%", &random_hex());

    let ipc_proxy = proxy.clone();
    let ipc_watch = watch.clone();
    let load_proxy = proxy.clone();
    let drop_proxy = proxy.clone();
    let mut web_context = wry::WebContext::new(Some(env::temp_dir().join("mdview-webview2")));
    let webview = WebViewBuilder::new(&window)
        .with_web_context(&mut web_context)
        .with_background_color(bg)
        .with_html(shell)
        .with_custom_protocol(IMG_SCHEME.to_string(), serve_image)
        .with_ipc_handler(move |req| handle_ipc(&req.ipc_body(), &ipc_proxy, &ipc_watch))
        .with_on_page_load_handler(move |event, _url| {
            if let PageLoadEvent::Finished = event {
                let _ = load_proxy.send_event(Ev::PageLoaded);
            }
        })
        .with_file_drop_handler(move |event| {
            if let FileDropEvent::Dropped { paths, .. } = event {
                for p in paths {
                    if is_markdown(&p) {
                        let _ = drop_proxy.send_event(Ev::Open(p.to_string_lossy().into_owned()));
                    }
                }
            }
            true // block the WebView default behavior (navigating to the dropped file)
        })
        .with_navigation_handler(|url| {
            if url.starts_with("http://") || url.starts_with("https://") {
                open_external(&url);
                false
            } else {
                url.starts_with("about:") || url.starts_with("data:")
            }
        })
        .build()
        .unwrap();

    // safeguard: show the window after 1.5 s even if the "ready" signal never arrives
    let fallback = proxy.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(1500));
        let _ = fallback.send_event(Ev::Ready);
    });

    let mut pending = args;
    let mut loaded = false;
    let mut shown = false;
    let mut focused = false;
    let mut normal_pos = rect.map(|r| r.0).or_else(|| window.outer_position().ok());
    let mut normal_size = rect.map(|r| r.1).unwrap_or_else(|| window.inner_size());

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(Ev::PageLoaded) => {
                if !loaded {
                    loaded = true;
                    for p in pending.drain(..) {
                        push_tab(&webview, &watch, &p);
                    }
                    let _ = webview.evaluate_script("window.ipc.postMessage('ready');");
                }
            }
            Event::UserEvent(Ev::Ready) => {
                if !shown {
                    shown = true;
                    window.set_visible(true);
                    window.set_focus();
                }
            }
            Event::UserEvent(Ev::Open(p)) => {
                if loaded {
                    push_tab(&webview, &watch, &p);
                } else {
                    pending.push(p);
                }
                if shown {
                    bring_to_front(&window);
                }
            }
            Event::UserEvent(Ev::Changed(p)) => {
                if loaded {
                    // silent content refresh; the window is neither restored nor brought to the front
                    let _ = webview.evaluate_script(&tab_script(&p, "updateTab"));
                    if shown && !focused {
                        window.request_user_attention(Some(UserAttentionType::Informational));
                    }
                }
            }
            Event::UserEvent(Ev::Focus) => {
                if shown {
                    bring_to_front(&window);
                }
            }
            Event::UserEvent(Ev::Title(t)) => {
                if t.is_empty() {
                    window.set_title("MD viewer");
                } else {
                    window.set_title(&format!("{} - MD viewer", t));
                }
            }
            Event::UserEvent(Ev::Quit) => {
                persist(&window, normal_pos, normal_size);
                *control_flow = ControlFlow::Exit;
            }
            Event::WindowEvent { event: WindowEvent::Focused(f), .. } => {
                focused = f;
                if f {
                    window.request_user_attention(None);
                }
            }
            Event::WindowEvent { event: WindowEvent::Moved(pos), .. } => {
                if !window.is_maximized() && pos.x > -30000 && pos.y > -30000 {
                    normal_pos = Some(pos);
                }
            }
            Event::WindowEvent { event: WindowEvent::Resized(size), .. } => {
                if !window.is_maximized() && size.width > 0 && size.height > 0 {
                    normal_size = size;
                }
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                persist(&window, normal_pos, normal_size);
                *control_flow = ControlFlow::Exit;
            }
            _ => {}
        }
    });
}