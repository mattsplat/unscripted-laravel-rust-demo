//! `/docs`: the Markdown that ships in unscripted-ui's `docs/` folder (`unscripted_ui::docs()`),
//! so it's always the running version's. Its README is the front page, and its lists of links
//! are the sidebar.

use laravel::prelude::*;
use laravel::routing::Params;
use laravel::view::View;
use pulldown_cmark::{CowStr, Event, HeadingLevel, Options, Parser, Tag, TagEnd, html};
use serde::Serialize;

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Link {
    pub title: String,
    pub href: String,
    /// The page it's on, without any `#section`.
    pub page: String,
}

#[derive(Serialize, Debug)]
pub struct Section {
    pub title: String,
    pub links: Vec<Link>,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct Heading {
    pub id: String,
    pub title: String,
}

/// `/docs`: the introduction.
pub async fn index() -> laravel::Result<View> {
    show_page("README")
}

/// `/docs/{page}`.
pub async fn page(Params(page): Params<String>) -> laravel::Result<View> {
    show_page(&page)
}

fn show_page(page: &str) -> laravel::Result<View> {
    let markdown = source(page)
        .ok_or_else(|| laravel::abort_with(404, "There's no such page in the docs."))?;
    let nav = nav(source("README").unwrap_or_default());
    let rendered = render(markdown);

    // Previous and next, in the sidebar's order (each page once).
    let mut order = vec![Link {
        title: "Introduction".into(),
        href: "/docs".into(),
        page: "README".into(),
    }];
    for link in nav.iter().flat_map(|section| &section.links) {
        if !order.iter().any(|seen| seen.page == link.page) {
            order.push(Link {
                href: href_for(&link.page, ""),
                ..link.clone()
            });
        }
    }
    let at = order.iter().position(|link| link.page == page).unwrap_or(0);
    let previous = at.checked_sub(1).map(|i| order[i].clone());
    let next = order.get(at + 1).cloned();
    let crumb = nav
        .iter()
        .find(|section| section.links.iter().any(|link| link.page == page))
        .map(|section| section.title.clone());

    let (title, toc, here, page) = (
        rendered.title,
        rendered.toc,
        href_for(page, ""),
        page.to_owned(),
    );
    Ok(view(
        "docs",
        data! { title, page, here, nav, toc, crumb, previous, next },
    )
    .with_html("body", laravel::view::Html::raw(rendered.html)))
}

fn source(page: &str) -> Option<&'static str> {
    unscripted_ui::docs()
        .iter()
        .find(|(name, _)| *name == page)
        .map(|(_, markdown)| *markdown)
}

/// `quickstart` → `/docs/quickstart`, `README` → `/docs`.
fn href_for(page: &str, fragment: &str) -> String {
    let path = if page == "README" {
        "/docs".to_owned()
    } else {
        format!("/docs/{page}")
    };
    format!("{path}{fragment}")
}

/// `quickstart.md#install` → `/docs/quickstart#install`; other links are left alone.
fn local_link(url: &str) -> Option<String> {
    let (file, fragment) = url
        .split_once('#')
        .map_or((url, ""), |(file, fragment)| (file, fragment));
    let page = file.strip_suffix(".md")?;
    let ok = page == "README"
        || (!page.is_empty()
            && page
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'));
    ok.then(|| {
        href_for(
            page,
            &if fragment.is_empty() {
                String::new()
            } else {
                format!("#{fragment}")
            },
        )
    })
}

/// The README's `## Section` headings, each with its list of `- [Title](page.md)` links.
pub fn nav(readme: &str) -> Vec<Section> {
    readme
        .split("\n## ")
        .skip(1)
        .map(|chunk| {
            let mut lines = chunk.lines();
            let title = lines.next().unwrap_or_default().trim().to_owned();
            let links = lines
                .filter_map(|line| {
                    let rest = line.trim_start().strip_prefix("- [")?;
                    let (title, rest) = rest.split_once("](")?;
                    let (url, _) = rest.split_once(')')?;
                    let page = url.split('#').next()?.strip_suffix(".md")?.to_owned();
                    Some(Link {
                        title: title.replace('`', ""),
                        href: local_link(url)?,
                        page,
                    })
                })
                .collect();
            Section { title, links }
        })
        .collect()
}

pub struct Rendered {
    pub title: String,
    pub html: String,
    pub toc: Vec<Heading>,
}

/// Markdown to HTML. The first `# Heading` becomes the title (the layout shows it on its own);
/// `##` and `###` headings get ids, and the `##` ones are "On this page"; links to other pages
/// stay in the docs; raw HTML is shown as text.
pub fn render(markdown: &str) -> Rendered {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let events: Vec<Event> = Parser::new_ext(markdown, options).collect();
    let mut out = Vec::with_capacity(events.len());
    let mut title = String::from("Docs");
    let mut toc = Vec::new();
    let mut used: Vec<String> = Vec::new();
    let mut i = 0;
    while i < events.len() {
        match &events[i] {
            Event::Start(Tag::Heading {
                level,
                classes,
                attrs,
                ..
            }) => {
                let end = events[i..]
                    .iter()
                    .position(|e| matches!(e, Event::End(TagEnd::Heading(_))))
                    .map_or(events.len(), |n| i + n);
                let text: String = events[i + 1..end]
                    .iter()
                    .filter_map(|e| match e {
                        Event::Text(t) | Event::Code(t) => Some(t.as_ref()),
                        _ => None,
                    })
                    .collect();
                if *level == HeadingLevel::H1 && toc.is_empty() && title == "Docs" {
                    title = text;
                    i = end + 1;
                    continue;
                }
                let mut id = slug(&text);
                let base = id.clone();
                let mut n = 1;
                while used.contains(&id) {
                    n += 1;
                    id = format!("{base}-{n}");
                }
                used.push(id.clone());
                if *level == HeadingLevel::H2 {
                    toc.push(Heading {
                        id: id.clone(),
                        title: text,
                    });
                }
                out.push(Event::Start(Tag::Heading {
                    level: *level,
                    id: Some(CowStr::from(id)),
                    classes: classes.clone(),
                    attrs: attrs.clone(),
                }));
            }
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                title,
                id,
            }) => {
                let dest = local_link(dest_url).map_or_else(|| dest_url.clone(), CowStr::from);
                out.push(Event::Start(Tag::Link {
                    link_type: *link_type,
                    dest_url: dest,
                    title: title.clone(),
                    id: id.clone(),
                }));
            }
            Event::Html(raw) | Event::InlineHtml(raw) => out.push(Event::Text(raw.clone())),
            other => out.push(other.clone()),
        }
        i += 1;
    }
    let mut html = String::new();
    html::push_html(&mut html, out.into_iter());
    Rendered { title, html, toc }
}

/// `Server functions` → `server-functions`; `` `u-model` `` → `u-model`.
fn slug(text: &str) -> String {
    let mut slug = String::new();
    for c in text.trim().to_lowercase().chars() {
        if c.is_alphanumeric() {
            slug.push(c);
        } else if (c == ' ' || c == '-' || c == '_') && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    slug.trim_matches('-').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_get_ids_and_links_stay_in_the_docs() {
        let page = render(
            "# Actions\n\nIntro, see [forms](forms.md#validation) and [home](README.md).\n\n## Calling `u-on`\n\n### Modifiers\n\n## Calling `u-on`\n\n<script>x</script>\n",
        );
        assert_eq!(page.title, "Actions");
        assert!(!page.html.contains("<h1"));
        assert!(page.html.contains(r#"href="/docs/forms#validation""#));
        assert!(page.html.contains(r#"href="/docs""#));
        assert!(page.html.contains(r#"<h2 id="calling-u-on">"#));
        assert!(page.html.contains(r#"<h3 id="modifiers">"#));
        assert!(page.html.contains(r#"<h2 id="calling-u-on-2">"#));
        assert!(page.html.contains("&lt;script&gt;"));
        assert_eq!(page.toc.len(), 2);
    }

    #[test]
    fn the_readme_lists_the_sections_and_their_pages() {
        let nav = nav(source("README").unwrap());
        assert_eq!(nav[0].title, "Getting started");
        assert_eq!(
            nav[0].links[0],
            Link {
                title: "Quickstart".into(),
                href: "/docs/quickstart".into(),
                page: "quickstart".into()
            }
        );
        let reference = nav.last().unwrap();
        assert!(
            reference
                .links
                .iter()
                .all(|link| link.page == "reference" && link.href.starts_with("/docs/reference#"))
        );
    }

    /// Every page renders with a title, and every link to another page (and section) lands.
    #[test]
    fn every_link_between_pages_lands() {
        let pages: Vec<(&str, Rendered)> = unscripted_ui::docs()
            .iter()
            .map(|(name, markdown)| (*name, render(markdown)))
            .collect();
        let mut broken = Vec::new();
        for (name, page) in &pages {
            assert_ne!(page.title, "Docs", "{name}.md has no `# Title`");
            for href in page
                .html
                .split(r#"href="/docs"#)
                .skip(1)
                .map(|rest| rest.split('"').next().unwrap_or_default())
            {
                let (path, fragment) = href
                    .split_once('#')
                    .map_or((href, None), |(p, f)| (p, Some(f)));
                let target = path.strip_prefix('/').unwrap_or("README");
                let target = if target.is_empty() { "README" } else { target };
                match pages.iter().find(|(n, _)| *n == target) {
                    None => broken.push(format!("{name}.md → {href} (no such page)")),
                    Some((_, page)) => {
                        if let Some(fragment) = fragment
                            && !page.html.contains(&format!(r#"id="{fragment}""#))
                        {
                            broken.push(format!("{name}.md → {href} (no such section)"));
                        }
                    }
                }
            }
        }
        assert!(broken.is_empty(), "broken links:\n{}", broken.join("\n"));
    }
}
