//! Markdown for assistant messages, drawn with the theme's markdown colors.

use super::select::TextSelection;
use super::theme;
use gpui::{
    AnyElement, FontStyle, FontWeight, HighlightStyle, Hsla, IntoElement, ParentElement,
    StrikethroughStyle, Styled, div, px,
};
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use std::ops::Range;
use std::path::Path;

#[derive(Clone, Debug)]
pub(super) struct Link {
    range: Range<usize>,
    target: String,
}

#[derive(Clone, Debug)]
pub enum Block {
    Text {
        text: String,
        highlights: Vec<(Range<usize>, HighlightStyle)>,
        links: Vec<Link>,
        heading: Option<HeadingLevel>,
        quote: bool,
        indent: usize,
        prefix: Option<String>,
    },
    Code {
        text: String,
        spans: Vec<(Range<usize>, crate::highlight::Kind)>,
    },
    Rule,
}

#[derive(Default)]
struct Inline {
    text: String,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    links: Vec<Link>,
}

impl Inline {
    fn push(&mut self, text: &str, style: Option<HighlightStyle>) {
        let start = self.text.len();
        self.text.push_str(text);
        if let Some(style) = style
            && !text.is_empty()
        {
            self.highlights.push((start..self.text.len(), style));
        }
    }
}

pub fn parse(source: &str) -> Vec<Block> {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut blocks = Vec::new();
    let mut inline = Inline::default();
    let mut bold = 0;
    let mut italic = 0;
    let mut strike = 0;
    let mut link = None;
    let mut heading: Option<HeadingLevel> = None;
    let mut quote = 0;
    let mut lists: Vec<Option<u64>> = Vec::new();
    let mut pending_prefix: Option<String> = None;
    let mut code: Option<String> = None;
    let mut lang = String::new();

    let style = |bold: i32, italic: i32, strike: i32, linked: bool| -> Option<HighlightStyle> {
        if bold == 0 && italic == 0 && strike == 0 && !linked {
            return None;
        }
        let mut s = HighlightStyle::default();
        if bold > 0 {
            s.font_weight = Some(FontWeight::BOLD);
            s.color = Some(theme::md_strong());
        }
        if italic > 0 {
            s.font_style = Some(FontStyle::Italic);
            s.color = Some(theme::md_emphasis());
        }
        if strike > 0 {
            s.strikethrough = Some(StrikethroughStyle {
                thickness: px(1.),
                color: None,
            });
        }
        if linked {
            s.color = Some(theme::md_link());
            s.underline = Some(gpui::UnderlineStyle {
                thickness: px(1.),
                ..Default::default()
            });
        }
        Some(s)
    };

    macro_rules! flush {
        () => {{
            let taken = std::mem::take(&mut inline);
            if !taken.text.trim().is_empty() || pending_prefix.is_some() {
                blocks.push(Block::Text {
                    text: taken.text.trim_end().to_owned(),
                    highlights: taken.highlights,
                    links: taken.links,
                    heading,
                    quote: quote > 0,
                    indent: lists.len().saturating_sub(1),
                    prefix: pending_prefix.take(),
                });
            }
        }};
    }

    for event in Parser::new_ext(source, options) {
        if let Some(buffer) = code.as_mut() {
            match event {
                Event::Text(text) => buffer.push_str(&text),
                Event::End(TagEnd::CodeBlock) => {
                    let text = code.take().unwrap().trim_end_matches('\n').to_owned();
                    let spans = crate::highlight::highlight(&lang, &text);
                    blocks.push(Block::Code { text, spans });
                }
                _ => {}
            }
            continue;
        }
        match event {
            Event::Start(tag) => match tag {
                Tag::Heading { level, .. } => {
                    flush!();
                    heading = Some(level);
                }
                Tag::BlockQuote(_) => {
                    flush!();
                    quote += 1;
                }
                Tag::CodeBlock(kind) => {
                    flush!();
                    lang = match kind {
                        CodeBlockKind::Fenced(info) => info.to_string(),
                        CodeBlockKind::Indented => String::new(),
                    };
                    code = Some(String::new());
                }
                Tag::List(start) => {
                    flush!();
                    lists.push(start);
                }
                Tag::Item => {
                    flush!();
                    let marker = match lists.last_mut() {
                        Some(Some(n)) => {
                            let marker = format!("{n}.");
                            *n += 1;
                            marker
                        }
                        _ => "•".to_owned(),
                    };
                    pending_prefix = Some(marker);
                }
                Tag::Emphasis => italic += 1,
                Tag::Strong => bold += 1,
                Tag::Strikethrough => strike += 1,
                Tag::Link { dest_url, .. } => {
                    link = Some((inline.text.len(), dest_url.into_string()));
                }
                Tag::TableCell => {}
                _ => {}
            },
            Event::End(tag) => match tag {
                TagEnd::Paragraph => flush!(),
                TagEnd::Heading(_) => {
                    flush!();
                    heading = None;
                }
                TagEnd::BlockQuote(_) => {
                    flush!();
                    quote -= 1;
                }
                TagEnd::List(_) => {
                    flush!();
                    lists.pop();
                }
                TagEnd::Item => flush!(),
                TagEnd::Emphasis => italic -= 1,
                TagEnd::Strong => bold -= 1,
                TagEnd::Strikethrough => strike -= 1,
                TagEnd::Link => {
                    if let Some((start, target)) = link.take()
                        && start < inline.text.len()
                    {
                        inline.links.push(Link {
                            range: start..inline.text.len(),
                            target,
                        });
                    }
                }
                TagEnd::TableCell => inline.push(
                    "  │  ",
                    Some(HighlightStyle {
                        color: Some(theme::muted()),
                        ..Default::default()
                    }),
                ),
                TagEnd::TableHead | TagEnd::TableRow => {
                    let trimmed = inline.text.trim_end_matches("  │  ").len();
                    inline.text.truncate(trimmed);
                    inline.highlights.retain(|(r, _)| r.end <= trimmed);
                    flush!();
                }
                _ => {}
            },
            Event::Text(text) => inline.push(&text, style(bold, italic, strike, link.is_some())),
            Event::Code(text) => inline.push(
                &text,
                Some(HighlightStyle {
                    color: Some(if link.is_some() {
                        theme::md_link()
                    } else {
                        theme::md_code()
                    }),
                    ..style(0, 0, 0, link.is_some()).unwrap_or_default()
                }),
            ),
            Event::Html(text) | Event::InlineHtml(text) => inline.push(&text, None),
            Event::SoftBreak => inline.push(" ", None),
            Event::HardBreak => inline.push("\n", None),
            Event::Rule => {
                flush!();
                blocks.push(Block::Rule);
            }
            Event::TaskListMarker(done) => {
                pending_prefix = Some(if done { "[✓]".into() } else { "[ ]".into() });
            }
            _ => {}
        }
    }
    if let Some(text) = code.take() {
        // An unterminated fence while streaming.
        let spans = crate::highlight::highlight(&lang, &text);
        blocks.push(Block::Code { text, spans });
    }
    flush!();
    blocks
}

/// `at` is the transcript entry's number: its blocks take the selection keys under it.
pub fn render(
    blocks: &[Block],
    color: Hsla,
    selection: &TextSelection,
    at: usize,
    cwd: Option<&Path>,
) -> AnyElement {
    let mut column = div().flex().flex_col().gap(px(8.)).min_w_0();
    for (n, block) in blocks.iter().enumerate() {
        column = column.child(match block {
            Block::Text {
                text,
                highlights,
                links,
                heading,
                quote,
                indent,
                prefix,
            } => {
                // List items sit on consecutive lines when copied; paragraphs keep a blank one.
                let (gap, lead) = match prefix {
                    Some(prefix) => ("\n", format!("{}{prefix} ", "  ".repeat(*indent))),
                    None => ("\n\n", String::new()),
                };
                let styled = selection
                    .piece(
                        (at, n),
                        text.clone(),
                        |styled| styled.with_highlights(highlights.clone()),
                        gap,
                        lead,
                    )
                    .with_links(
                        links
                            .iter()
                            .filter_map(|link| {
                                link_url(&link.target, cwd).map(|url| (link.range.clone(), url))
                            })
                            .collect(),
                    );
                let mut row = div()
                    .flex()
                    .flex_row()
                    .min_w_0()
                    .pl(px(*indent as f32 * 20.));
                if let Some(prefix) = prefix {
                    row = row.child(
                        div()
                            .flex_none()
                            .min_w(px(22.))
                            .pr(px(6.))
                            .text_color(theme::md_list())
                            .child(prefix.clone()),
                    );
                }
                let mut body = div().flex_1().min_w_0().text_color(color);
                if heading.is_some() {
                    body = body
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme::md_heading());
                }
                if *quote {
                    body = body
                        .border_l_2()
                        .border_color(theme::border())
                        .pl(px(10.))
                        .text_color(theme::md_emphasis());
                }
                row.child(body.child(styled)).into_any_element()
            }
            Block::Code { text, spans } => div()
                .bg(theme::raised())
                .rounded(px(4.))
                .px(px(12.))
                .py(px(8.))
                .text_color(theme::md_text())
                .overflow_hidden()
                .child(selection.piece(
                    (at, n),
                    text.clone(),
                    |styled| {
                        styled.with_highlights(
                            spans
                                .iter()
                                .map(|(range, kind)| (range.clone(), code_style(*kind)))
                                .collect::<Vec<_>>(),
                        )
                    },
                    "\n\n",
                    "",
                ))
                .into_any_element(),
            Block::Rule => div().h(px(1.)).bg(theme::border()).into_any_element(),
        });
    }
    column.into_any_element()
}

/// Open ordinary web URLs and local paths, not arbitrary OS protocol handlers.
fn link_url(target: &str, cwd: Option<&Path>) -> Option<String> {
    use reqwest::Url;
    if let Ok(url) = Url::parse(target) {
        match url.scheme() {
            "https" | "http" => return Some(url.into()),
            "file" if url.host_str().is_none() => {
                return Url::from_file_path(url.to_file_path().ok()?)
                    .ok()
                    .map(Into::into);
            }
            _ if !Path::new(target).is_absolute() => return None,
            _ => {}
        }
    }
    if target.is_empty() || target.starts_with(['#', '?']) || target.starts_with("//") {
        return None;
    }
    // A system opener can open a file, but cannot portably jump to a line.
    let path = target.split('#').next()?;
    let url = if Path::new(path).is_absolute() {
        #[cfg(windows)]
        let path = format!("/{}", path.replace('\\', "/"));
        Url::parse(&format!("file://{path}")).ok()?
    } else {
        Url::from_directory_path(cwd?).ok()?.join(path).ok()?
    };
    Some(Url::from_file_path(url.to_file_path().ok()?).ok()?.into())
}

fn code_style(kind: crate::highlight::Kind) -> HighlightStyle {
    use crate::highlight::Kind;
    let (color, italic) = match kind {
        Kind::Keyword => (theme::primary(), false),
        Kind::String => (theme::md_code(), false),
        Kind::Comment => (theme::muted(), true),
        Kind::Function => (theme::secondary(), false),
        Kind::Type => (theme::md_strong(), false),
        Kind::Constant => (theme::warning(), false),
    };
    HighlightStyle {
        color: Some(color),
        font_style: italic.then_some(FontStyle::Italic),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_link_ranges_cover_their_labels() {
        let blocks = parse(
            "🐈 [Try the **center-cube** `demo`](examples/scene-plugin/README.md#run) and <https://example.org>.",
        );
        let [Block::Text { text, links, .. }] = &blocks[..] else {
            panic!("expected one paragraph");
        };
        let labels: Vec<_> = links
            .iter()
            .map(|link| (&text[link.range.clone()], link.target.as_str()))
            .collect();
        assert_eq!(
            labels,
            [
                (
                    "Try the center-cube demo",
                    "examples/scene-plugin/README.md#run"
                ),
                ("https://example.org", "https://example.org"),
            ]
        );
    }

    #[test]
    fn markdown_links_resolve_web_urls_and_local_paths() {
        let cwd = std::env::temp_dir();
        let readme = cwd.join("examples/scene plugin/README.md");
        let file = reqwest::Url::from_file_path(&readme).unwrap().to_string();
        assert_eq!(
            link_url("examples/scene%20plugin/README.md#run", Some(&cwd)),
            Some(file.clone())
        );
        assert_eq!(link_url(readme.to_str().unwrap(), None), Some(file.clone()));
        assert_eq!(link_url(&file, None), Some(file));
        assert_eq!(
            link_url("https://example.org/a#b", None).as_deref(),
            Some("https://example.org/a#b")
        );
        for target in [
            "",
            "#anchor",
            "javascript:alert(1)",
            "data:text/plain,x",
            "vscode:foo",
            "//example.org/a",
            "file://example.org/a",
        ] {
            assert_eq!(link_url(target, Some(&cwd)), None, "{target}");
        }
    }
}
