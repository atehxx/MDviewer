#![windows_subsystem = "windows"]

use comrak::{markdown_to_html, Options};
use std::{env, fs, process::Command};
use tao::{
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoop},
    window::WindowBuilder,
};
use wry::WebViewBuilder;

const CSS: &str = r#"
:root{color-scheme:light dark}
body{font:16px/1.6 "Segoe UI",system-ui,sans-serif;max-width:860px;margin:0 auto;padding:24px 32px 64px}
body.hint{display:flex;align-items:center;justify-content:center;min-height:100vh;
  max-width:none;margin:0;padding:0;text-align:center;box-sizing:border-box}
h1,h2{border-bottom:1px solid #8885;padding-bottom:.3em}
code,pre{font-family:Consolas,monospace;font-size:.92em}
code{background:#8883;padding:.15em .35em;border-radius:4px}
pre{background:#8882;padding:14px;border-radius:6px;overflow-x:auto}
pre code{background:none;padding:0}
blockquote{margin:0;padding:0 1em;border-left:4px solid #8886;opacity:.85}
table{border-collapse:collapse}
th,td{border:1px solid #8886;padding:6px 12px}
img{max-width:100%}
a{color:#4493f8}
hr{border:0;border-top:1px solid #8886}
"#;

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn page(title: &str, body: &str, class: &str) -> String {
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; img-src data:">
<title>{}</title><style>{}</style></head><body class="{}">{}</body></html>"#,
        esc(title), CSS, class, body
    )
}

fn main() {
    let path = env::args().nth(1);

    let (title, html) = match &path {
        None => (
            "mdview".to_string(),
            page(
                "mdview",
                "<div>Uruchom aplikację ze ścieżką do pliku .md w argumencie.<br><br><code>mdview.exe plik.md</code></div>",
                "hint",
            ),
        ),
        Some(p) => {
            let body = match fs::read_to_string(p) {
                Ok(text) => {
                    let mut o = Options::default();
                    o.extension.table = true;
                    o.extension.strikethrough = true;
                    o.extension.tasklist = true;
                    o.extension.autolink = true;
                    o.extension.footnotes = true;
                    // render.unsafe_ = false (domyślnie): surowy HTML z pliku jest usuwany
                    markdown_to_html(&text, &o)
                }
                Err(e) => format!("<p>Nie można otworzyć pliku: {}</p>", esc(&e.to_string())),
            };
            (p.clone(), page(p, &body, ""))
        }
    };

    let event_loop = EventLoop::new();
    let window = WindowBuilder::new()
        .with_title(format!("{} - mdview", title))
        .with_inner_size(tao::dpi::LogicalSize::new(960.0, 800.0))
        .build(&event_loop)
        .unwrap();

    let _webview = WebViewBuilder::new(&window)
        .with_html(html)
        .with_navigation_handler(|url| {
            if url.starts_with("http://") || url.starts_with("https://") {
                // linki zewnętrzne: domyślna przeglądarka, bez shella
                let _ = Command::new("rundll32")
                    .args(["url.dll,FileProtocolHandler", &url])
                    .spawn();
                false
            } else {
                // pozwól tylko na wewnętrzne ładowanie strony startowej
                url.starts_with("about:") || url.starts_with("data:")
            }
        })
        .build()
        .unwrap();

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        if let Event::WindowEvent { event: WindowEvent::CloseRequested, .. } = event {
            *control_flow = ControlFlow::Exit;
        }
    });
}