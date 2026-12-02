//! Markdown editor: a live preview identical, byte for byte, to the server's render.
//!
//! `render` is one Rust function, compiled into both builds. In the browser, the `updated` hook
//! runs it on every keystroke, so the preview needs no server and works offline. On the server,
//! `publish` runs the same function on the same source and keeps the page; the component then
//! compares the server's HTML with its own preview and says whether they match.

use pulldown_cmark::{CowStr, Event, Options, Parser, Tag, TagEnd, html};
use serde::{Deserialize, Serialize};
use unscripted_ui::{Component, ServerError, actions, server};

const SAMPLE: &str = r#"# Hello, Markdown

This preview is rendered **in your browser** by Rust compiled to WebAssembly, with the *same*
function the server uses when you publish. ~~Two renderers~~ One renderer.

## Things it does

- [x] Tables, task lists and ~~strikethrough~~
- [x] Footnotes[^1]
- [ ] Raw HTML: shown as text, so <script>alert(1)</script> can't run
- [ ] `javascript:` links: [dropped](javascript:alert(1)), their text kept

| Where     | Renders with        | Needs the network |
|-----------|---------------------|:-----------------:|
| Preview   | `render()` in wasm  | no                |
| Published | `render()` natively | yes, once         |

```rust
pub fn render(markdown: &str) -> String
```

> Go offline and keep typing: the preview doesn't notice.

[^1]: Rendered by pulldown-cmark, on both sides.
"#;

/// Markdown to HTML, in the browser and on the server alike. Raw HTML comes out as escaped text,
/// and links and images whose address has a scheme other than http, https or mailto are dropped
/// (their text is kept), so the result is safe to output with `|safe`.
pub fn render(markdown: &str) -> String {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS;
    // For each open link or image: whether its tags were dropped. Images can sit inside links.
    let mut dropped: Vec<bool> = Vec::new();
    let events = Parser::new_ext(markdown, options).filter_map(|event| match event {
        Event::Html(text) | Event::InlineHtml(text) => Some(Event::Text(text)),
        // Footnote labels become element ids: prefixed, they can't take the page's own.
        Event::FootnoteReference(label) => {
            Some(Event::FootnoteReference(format!("fn-{label}").into()))
        }
        Event::Start(Tag::FootnoteDefinition(label)) => Some(Event::Start(
            Tag::FootnoteDefinition(format!("fn-{label}").into()),
        )),
        Event::Start(Tag::Link { ref dest_url, .. })
        | Event::Start(Tag::Image { ref dest_url, .. }) => {
            let drop = !safe_url(dest_url);
            dropped.push(drop);
            if drop { None } else { Some(event) }
        }
        Event::End(TagEnd::Link) | Event::End(TagEnd::Image) => {
            if dropped.pop().unwrap_or(false) {
                None
            } else {
                Some(event)
            }
        }
        other => Some(other),
    });
    let mut out = String::with_capacity(markdown.len() * 3 / 2);
    html::push_html(&mut out, events);
    out
}

/// A relative address, an anchor, or http, https or mailto.
fn safe_url(url: &CowStr) -> bool {
    // Browsers ignore tabs, newlines and leading spaces or control characters in a scheme.
    let cleaned: String = url
        .chars()
        .filter(|c| !c.is_whitespace() && !c.is_control())
        .collect::<String>()
        .to_ascii_lowercase();
    match cleaned.find([':', '/', '?', '#']) {
        Some(at) if cleaned.as_bytes()[at] == b':' => {
            matches!(&cleaned[..at], "http" | "https" | "mailto")
        }
        _ => true,
    }
}

/// FNV-1a, 64 bits: a fingerprint both sides compute the same way, with no extra crate.
pub fn fingerprint(text: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in text.bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

/// How long a render took, readably.
fn took(micros: u128) -> String {
    if micros < 1000 {
        format!("{micros} µs")
    } else {
        format!("{:.1} ms", micros as f64 / 1000.0)
    }
}

/// Where two renders first differ, for when they don't match.
fn difference(ours: &str, theirs: &str) -> String {
    let at = ours
        .bytes()
        .zip(theirs.bytes())
        .position(|(a, b)| a != b)
        .unwrap_or(ours.len().min(theirs.len()));
    let near = |s: &str| {
        s.get(at..)
            .unwrap_or("")
            .chars()
            .take(40)
            .collect::<String>()
    };
    format!(
        "Server render differs at byte {at}: the preview has {} bytes, the server {}. Preview: “{}” · server: “{}”",
        ours.len(),
        theirs.len(),
        near(ours),
        near(theirs)
    )
}

/// A published page, as listed.
#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Listed {
    pub id: u64,
    pub title: String,
    pub bytes: usize,
    pub hash: String,
}

/// A published page, whole: the server's render of its source.
#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Page {
    pub id: u64,
    pub title: String,
    pub source: String,
    pub html: String,
    pub bytes: usize,
    pub hash: String,
}

#[derive(Serialize, Deserialize, Default, Component)]
#[component(template = "templates/markdown.html", layout = "demos.markdown")]
pub struct Markdown {
    pub source: String,
    /// `render(source)`, as of the last change: HTML we made, output with `|safe`.
    preview: String,
    preview_bytes: usize,
    preview_hash: String,
    render_time: String,
    /// Where the preview was last rendered: the server for the first page, then this browser.
    rendered_by: String,
    /// What the last publish found: a match, a difference, or a problem.
    verdict: Option<String>,
    matched: bool,
    notice: Option<String>,
    pages: Vec<Listed>,
    /// The published page shown, from the query string: 0 for none.
    #[url]
    pub page: u64,
    viewing: Option<Page>,
    /// Whether this browser's render of the viewed page's source matches the server's HTML.
    viewing_check: Option<String>,
    viewing_ok: bool,
}

#[actions]
impl Markdown {
    /// On the server: the sample, its preview, the published pages, and `?page=` if given.
    async fn mount(&mut self) {
        self.source = SAMPLE.to_owned();
        self.rerender();
        self.pages = server::listed();
        if self.page != 0 {
            match server::page(self.page) {
                Some(page) => self.show(page),
                None => {
                    self.notice = Some(format!("There's no published page {}.", self.page));
                    self.page = 0;
                }
            }
        }
    }

    /// In the browser, as you type: the same `render` the server uses, no request.
    fn updated(&mut self, field: &str) {
        if field == "source" {
            self.rerender();
            self.verdict = None;
        }
    }

    pub async fn publish(&mut self) {
        match publish(self.source.clone()).await {
            Ok(page) => {
                if page.html == self.preview {
                    self.matched = true;
                    self.verdict = Some(format!(
                        "Server render matches ✓ ({} bytes, fnv-1a {})",
                        page.html.len(),
                        page.hash
                    ));
                } else {
                    self.matched = false;
                    self.verdict = Some(difference(&self.preview, &page.html));
                }
                self.notice = Some(format!("Published as page {}.", page.id));
                self.reload_list().await;
            }
            Err(error) if error.is_offline() => {
                self.matched = false;
                self.verdict = None;
                self.notice = Some("You're offline: your draft is kept and the preview still works. Publish when you're back.".into());
            }
            Err(error) => {
                self.matched = false;
                self.verdict = None;
                self.notice = Some(error.message);
            }
        }
    }

    pub async fn view(&mut self, id: u64) {
        match published(id).await {
            Ok(page) => {
                self.page = id;
                self.notice = None;
                self.show(page);
            }
            Err(error) if error.is_offline() => {
                self.notice = Some("You're offline: published pages come from the server.".into())
            }
            Err(error) => self.notice = Some(error.message),
        }
    }

    pub fn close(&mut self) {
        self.page = 0;
        self.viewing = None;
        self.viewing_check = None;
    }

    /// Copies the viewed page's source into the editor.
    pub fn edit_copy(&mut self) {
        if let Some(page) = self.viewing.take() {
            self.source = page.source;
            self.rerender();
            self.verdict = None;
        }
        self.close();
    }

    pub fn reset(&mut self) {
        self.source = SAMPLE.to_owned();
        self.rerender();
        self.verdict = None;
    }

    /// Another page published: list it.
    #[on(changed = "markdown.pages")]
    pub async fn reload(&mut self) {
        self.reload_list().await;
    }

    #[on("offline")]
    pub fn offline(&mut self) {
        self.notice = Some("Offline. Keep writing: the preview renders here.".into());
    }

    #[on("online")]
    pub async fn online(&mut self) {
        self.notice = Some("Back online.".into());
        self.reload_list().await;
    }
}

impl Markdown {
    fn rerender(&mut self) {
        let started = std::time::Instant::now();
        self.preview = render(&self.source);
        self.render_time = took(started.elapsed().as_micros());
        self.rendered_by = if cfg!(target_arch = "wasm32") {
            "in this browser"
        } else {
            "on the server, for the first page"
        }
        .into();
        self.preview_bytes = self.preview.len();
        self.preview_hash = fingerprint(&self.preview);
    }

    /// Shows a published page, and checks it against this side's render of its source.
    fn show(&mut self, page: Page) {
        let ours = render(&page.source);
        self.viewing_ok = ours == page.html;
        self.viewing_check = Some(if self.viewing_ok {
            let side = if cfg!(target_arch = "wasm32") {
                "This browser"
            } else {
                "The server's page render"
            };
            format!(
                "{side} renders its source to the same {} bytes ✓",
                ours.len()
            )
        } else {
            difference(&ours, &page.html)
        });
        self.viewing = Some(page);
    }

    async fn reload_list(&mut self) {
        if let Ok(pages) = pages().await {
            self.pages = pages;
        }
    }
}

/// Renders the source with the same `render` and keeps the page.
#[server]
pub async fn publish(source: String) -> Result<Page, ServerError> {
    if source.trim().is_empty() {
        return Err(ServerError::invalid("source", "Write something first."));
    }
    if source.len() > server::MAX_SOURCE {
        return Err(ServerError::invalid("source", "Keep it under 100 KB."));
    }
    let html = render(&source);
    let page = server::keep(server::title_of(&source), source, html);
    unscripted_ui::changed_to_others("markdown.pages");
    Ok(page)
}

#[server]
pub async fn published(id: u64) -> Result<Page, ServerError> {
    server::page(id)
        .ok_or_else(|| ServerError::new(404, format!("There's no published page {id}.")))
}

#[server]
pub async fn pages() -> Result<Vec<Listed>, ServerError> {
    Ok(server::listed())
}

/// The published pages, in memory. The browser build never sees this.
#[cfg(not(target_arch = "wasm32"))]
mod server {
    use std::sync::{LazyLock, Mutex};

    use super::{Listed, Page, fingerprint};

    /// Larger sources aren't published.
    pub const MAX_SOURCE: usize = 100_000;
    /// Published pages kept in memory, newest first.
    const MAX_PAGES: usize = 50;

    static PAGES: LazyLock<Mutex<(u64, Vec<Page>)>> = LazyLock::new(|| Mutex::new((0, Vec::new())));

    pub fn keep(title: String, source: String, html: String) -> Page {
        let mut pages = PAGES.lock().unwrap();
        pages.0 += 1;
        let page = Page {
            id: pages.0,
            title,
            bytes: html.len(),
            hash: fingerprint(&html),
            source,
            html,
        };
        pages.1.insert(0, page.clone());
        pages.1.truncate(MAX_PAGES);
        page
    }

    /// The first heading's text, or the first line's.
    pub fn title_of(source: &str) -> String {
        let line = source
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("");
        let title = line.trim_start_matches('#').trim();
        if title.is_empty() {
            "Untitled".into()
        } else {
            title.chars().take(60).collect()
        }
    }

    pub fn page(id: u64) -> Option<Page> {
        PAGES.lock().unwrap().1.iter().find(|p| p.id == id).cloned()
    }

    pub fn listed() -> Vec<Listed> {
        PAGES
            .lock()
            .unwrap()
            .1
            .iter()
            .map(|p| Listed {
                id: p.id,
                title: p.title.clone(),
                bytes: p.html.len(),
                hash: p.hash.clone(),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_html_is_escaped() {
        let out = render("<script>alert(1)</script>\n\nHi <img src=x onerror=alert(1)> there");
        assert!(!out.contains("<script"), "{out}");
        assert!(!out.contains("<img"), "{out}");
        assert!(out.contains("&lt;script&gt;"), "{out}");
    }

    #[test]
    fn javascript_links_are_dropped_and_text_kept() {
        for url in [
            "javascript:alert(1)",
            "JavaScript:alert(1)",
            "java\tscript:alert(1)",
            "data:text/html,x",
            "vbscript:x",
        ] {
            let out = render(&format!("[click]({url}) and ![pic]({url})"));
            assert!(!out.contains("<a"), "{url}: {out}");
            assert!(!out.contains("<img"), "{url}: {out}");
            assert!(out.contains("click") && out.contains("pic"), "{url}: {out}");
        }
        let out = render("<javascript:alert(1)>");
        assert!(!out.contains("href"), "{out}");
    }

    #[test]
    fn ordinary_links_stay() {
        let out = render(
            "[a](https://example.com) [b](/docs?x=1) [c](#top) [d](mailto:a@b.c) [e](page:2)",
        );
        assert!(out.contains(r#"href="https://example.com""#), "{out}");
        assert!(out.contains(r#"href="/docs?x=1""#), "{out}");
        assert!(out.contains(r##"href="#top""##), "{out}");
        assert!(out.contains(r#"href="mailto:a@b.c""#), "{out}");
        assert!(!out.contains("page:2"), "{out}");
    }

    #[test]
    fn image_inside_a_dropped_link() {
        let out = render("[![alt](https://x/y.png)](javascript:alert(1))");
        assert!(!out.contains("<a"), "{out}");
        assert!(out.contains(r#"<img src="https://x/y.png""#), "{out}");
    }

    #[test]
    fn sample_uses_the_features() {
        let out = render(SAMPLE);
        for needle in [
            "<table>",
            "<del>",
            r#"type="checkbox""#,
            "footnote-definition",
            "<pre><code class=\"language-rust\">",
        ] {
            assert!(out.contains(needle), "{needle}: {out}");
        }
        assert!(!out.contains("<script"));
        assert!(!out.contains("href=\"javascript"));
    }

    #[test]
    fn footnote_ids_are_prefixed() {
        let out = render("See[^md-editor].\n\n[^md-editor]: Note.");
        assert!(
            out.contains(r#"id="fn-md-editor""#) && out.contains(r##"href="#fn-md-editor""##),
            "{out}"
        );
        assert!(!out.contains(r#"id="md-editor""#), "{out}");
    }

    #[test]
    fn titles_and_fingerprints() {
        assert_eq!(server::title_of("\n# Hello\nbody"), "Hello");
        assert_eq!(server::title_of(""), "Untitled");
        assert_eq!(fingerprint(""), "cbf29ce484222325");
        assert_ne!(fingerprint("a"), fingerprint("b"));
    }
}
