use super::{dialog, theme, tr, Kind, Shell};
use gpui::{
    div, prelude::*, rgb, ClipboardItem, Context, Div, FontWeight, HighlightStyle, StyledText,
};
use std::{ops::Range, sync::LazyLock};
use two_face::{
    re_exports::syntect::{
        easy::HighlightLines, highlighting::Theme, parsing::SyntaxSet, util::LinesWithEndings,
    },
    syntax,
};

pub(super) type Marks = Vec<(Range<usize>, HighlightStyle)>;

pub(super) fn marks(text: &str, pattern: &regex::Regex) -> Marks {
    let style = HighlightStyle {
        background_color: Some(rgb(theme::ACCENT).into()),
        color: Some(rgb(theme::BACKGROUND).into()),
        ..Default::default()
    };
    pattern
        .find_iter(text)
        .take(512)
        .map(|m| (m.range(), style))
        .collect()
}

pub(super) fn marked(text: &str, pattern: Option<&regex::Regex>) -> StyledText {
    StyledText::new(text.to_owned())
        .with_highlights(pattern.map(|p| marks(text, p)).unwrap_or_default())
}

pub(super) fn mark_answer(blocks: &mut [Block], pattern: &regex::Regex) {
    for block in blocks {
        let matches = marks(&block.text, pattern);
        if !matches.is_empty() {
            block.styles =
                gpui::combine_highlights(std::mem::take(&mut block.styles), matches.clone())
                    .map(|(range, style)| {
                        let index = matches.partition_point(|(r, _)| r.end <= range.start);
                        let style = match matches.get(index) {
                            Some((r, mark)) if r.contains(&range.start) => style.highlight(*mark),
                            _ => style,
                        };
                        (range, style)
                    })
                    .collect();
        }
    }
}

pub(super) struct Block {
    text: String,
    language: Option<String>,
    heading: bool,
    styles: Marks,
}

fn inline(line: &str, text: &mut String, styles: &mut Vec<(Range<usize>, HighlightStyle)>) {
    static MARKS: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"`([^`\n]+)`|\*\*([^*\n]+)\*\*").unwrap());
    let mut end = 0;
    for m in MARKS.captures_iter(line) {
        let span = m.get(0).unwrap();
        text.push_str(&line[end..span.start()]);
        let start = text.len();
        let style = if let Some(code) = m.get(1) {
            text.push_str(code.as_str());
            HighlightStyle {
                color: Some(rgb(theme::ACCENT).into()),
                background_color: Some(rgb(theme::INPUT).into()),
                ..Default::default()
            }
        } else {
            text.push_str(&m[2]);
            HighlightStyle {
                font_weight: Some(FontWeight::BOLD),
                ..Default::default()
            }
        };
        styles.push((start..text.len(), style));
        end = span.end();
    }
    text.push_str(&line[end..]);
}

fn highlight(text: &str, lang: &str) -> Vec<(Range<usize>, HighlightStyle)> {
    if lang.is_empty() || text.len() > 64 * 1024 || text.lines().any(|l| l.len() > 4096) {
        return Vec::new();
    }
    static SYNTAX: LazyLock<SyntaxSet> = LazyLock::new(syntax::extra_newlines);
    static THEME: LazyLock<Theme> = LazyLock::new(|| {
        two_face::theme::extra()
            .get(two_face::theme::EmbeddedThemeName::TwoDark)
            .clone()
    });
    let token = match lang {
        "shell" | "bash" | "zsh" => "sh",
        "edit_file" => "json",
        other => other,
    };
    let Some(syntax) = SYNTAX.find_syntax_by_token(token) else {
        return Vec::new();
    };
    let mut high = HighlightLines::new(syntax, &THEME);
    let mut styles = Vec::new();
    let mut offset = 0;
    for line in LinesWithEndings::from(text) {
        let Ok(parts) = high.highlight_line(line, &SYNTAX) else {
            return Vec::new();
        };
        for (style, part) in parts {
            let end = offset + part.len();
            let c = style.foreground;
            let color = u32::from_be_bytes([0, c.r, c.g, c.b]);
            styles.push((
                offset..end,
                HighlightStyle {
                    color: Some(rgb(color).into()),
                    ..Default::default()
                },
            ));
            offset = end;
        }
    }
    styles
}

pub(super) fn parse(answer: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut lines = answer.split_inclusive('\n').peekable();
    while let Some(line) = lines.next() {
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(tag) = trimmed.strip_prefix("```") {
            let lang = tag
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            let mut text = String::new();
            for next in lines.by_ref() {
                if next.trim_end() == "```" {
                    break;
                }
                text.push_str(next);
            }
            if text.ends_with('\n') {
                text.pop();
                if text.ends_with('\r') {
                    text.pop();
                }
            }
            blocks.push(Block {
                styles: highlight(&text, &lang),
                text,
                language: Some(lang),
                heading: false,
            });
        } else {
            let title = trimmed.trim_start_matches('#');
            let heading = title.len() < trimmed.len() && title.starts_with(' ');
            let mut text = String::new();
            let mut styles = Vec::new();
            if heading {
                inline(title.trim_start(), &mut text, &mut styles);
            } else {
                let mut current = trimmed;
                loop {
                    if let Some(item) = current
                        .strip_prefix("- ")
                        .or_else(|| current.strip_prefix("* "))
                    {
                        text.push_str("• ");
                        inline(item, &mut text, &mut styles);
                    } else {
                        inline(current, &mut text, &mut styles);
                    }
                    if !lines.peek().is_some_and(|l| {
                        !l.trim().is_empty() && !l.starts_with("```") && !l.starts_with('#')
                    }) {
                        break;
                    }
                    text.push('\n');
                    current = lines.next().unwrap().trim_end();
                }
            }
            blocks.push(Block {
                text,
                styles,
                heading,
                language: None,
            });
        }
        if blocks.len() == 256 {
            let text = lines.collect::<String>();
            if !text.is_empty() {
                blocks.push(Block {
                    text,
                    styles: vec![],
                    heading: false,
                    language: None,
                });
            }
            break;
        }
    }
    blocks
}

pub(super) fn render(blocks: &[Block], id: uuid::Uuid, chrome: theme::Chrome, cx: &Context<Shell>) -> Div {
    let mut body = div().flex().flex_col().gap_2().min_w_0();
    for (index, block) in blocks.iter().enumerate() {
        let text = StyledText::new(block.text.clone()).with_highlights(block.styles.clone());
        if let Some(lang) = &block.language {
            let code = block.text.clone();
            body = body.child(
                div()
                    .flex_none()
                    .rounded_md()
                    .p_2()
                    .bg(rgb(chrome.input))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .text_color(rgb(theme::TEXT_MUTED))
                                    .child(lang.clone()),
                            )
                            .child(
                                dialog::button(
                                    &format!("copy-code-{id}-{index}"),
                                    tr("Copy code"),
                                    Kind::Text,
                                    false,
                                )
                                .on_click(cx.listener(
                                    move |_, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            code.clone(),
                                        ))
                                    },
                                )),
                            ),
                    )
                    .child(div().font_family("Menlo").text_xs().child(text)),
            );
        } else {
            body = body.child(
                div()
                    .flex_none()
                    .when(block.heading, |d| {
                        d.font_weight(FontWeight::BOLD).text_base()
                    })
                    .child(text),
            );
        }
    }
    body
}
