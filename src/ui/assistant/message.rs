use super::{icon_button, theme, Shell};
use crate::ui::appearance::rgb;
use gpui::{
    div, prelude::*, px, ClipboardItem, Context, Div, FontStyle, FontWeight, HighlightStyle, SharedString,
    StyledText,
};
use pulldown_cmark::{Alignment, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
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

#[derive(Default)]
pub(super) struct Formatted {
    text: String,
    styles: Marks,
}

impl Formatted {
    fn push(&mut self, value: &str, style: HighlightStyle) {
        let start = self.text.len();
        self.text.push_str(value);
        if !value.is_empty() && style != HighlightStyle::default() {
            self.styles.push((start..self.text.len(), style));
        }
    }

    fn styled(&self) -> StyledText {
        StyledText::new(self.text.clone()).with_highlights(self.styles.clone())
    }

    fn mark(&mut self, pattern: &regex::Regex) {
        let matches = marks(&self.text, pattern);
        if !matches.is_empty() {
            self.styles = gpui::combine_highlights(std::mem::take(&mut self.styles), matches.clone())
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

pub(super) enum Block {
    Text { content: Formatted, heading: bool, quoted: bool },
    Code { language: String, content: Formatted },
    Table { columns: Vec<Alignment>, cells: Vec<Formatted> },
    Rule,
}

impl Block {
    fn plain(text: &str) -> Self {
        Self::Text {
            content: Formatted { text: text.to_owned(), styles: vec![] },
            heading: false,
            quoted: false,
        }
    }
}

pub(super) fn mark_answer(blocks: &mut [Block], pattern: &regex::Regex) {
    for block in blocks {
        match block {
            Block::Text { content, .. } | Block::Code { content, .. } => content.mark(pattern),
            Block::Table { cells, .. } => {
                for cell in cells {
                    cell.mark(pattern);
                }
            }
            Block::Rule => {}
        }
    }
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
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut blocks = Vec::new();
    let mut content = Formatted::default();
    let mut styles: Vec<HighlightStyle> = Vec::new();
    let mut links = Vec::new();
    let mut url_budget = answer.len();
    let mut lists = Vec::new();
    let mut quotes = 0;
    let mut columns = Vec::new();
    let mut cells = Vec::new();
    let mut remaining_cells = 4096;
    let mut language = String::new();
    let mut table_start = 0;
    let mut item_prefix = String::new();

    for (event, source) in Parser::new_ext(answer, options).into_offset_iter() {
        if matches!(
            event,
            Event::Start(
                Tag::List(_)
                    | Tag::Table(_)
                    | Tag::CodeBlock(_)
                    | Tag::BlockQuote(_)
                    | Tag::Heading { .. }
                    | Tag::HtmlBlock
            ) | Event::Rule
        ) {
            item_prefix.clear();
            if !content.text.is_empty() {
                blocks.push(Block::Text {
                    content: std::mem::take(&mut content),
                    heading: false,
                    quoted: quotes > 0,
                });
            }
        }
        if blocks.len() >= 256 && !matches!(event, Event::End(_)) {
            blocks.push(Block::plain(&answer[source.start..]));
            break;
        }
        if !item_prefix.is_empty()
            && matches!(
                event,
                Event::Text(_)
                    | Event::Code(_)
                    | Event::InlineHtml(_)
                    | Event::Start(Tag::Link { .. } | Tag::Image { .. })
            )
        {
            content.text.push_str(&item_prefix);
            item_prefix.clear();
        }
        let style = styles.last().copied().unwrap_or_default();
        match event {
            Event::Start(Tag::Strong) => {
                styles.push(HighlightStyle { font_weight: Some(FontWeight::BOLD), ..style })
            }
            Event::Start(Tag::Emphasis) => {
                styles.push(HighlightStyle { font_style: Some(FontStyle::Italic), ..style })
            }
            Event::Start(Tag::Strikethrough) => styles.push(HighlightStyle {
                strikethrough: Some(gpui::StrikethroughStyle { thickness: px(1.), color: None }),
                ..style
            }),
            Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) => {
                links.push((content.text.len(), dest_url));
                styles.push(HighlightStyle { color: Some(rgb(theme::ACCENT).into()), ..style });
            }
            Event::End(TagEnd::Link | TagEnd::Image) => {
                if let Some((start, url)) = links.pop() {
                    if !url.is_empty() && &content.text[start..] != url.as_ref() && url.len() <= url_budget {
                        url_budget -= url.len();
                        content.push(&format!(" ({url})"), style);
                    }
                }
                styles.pop();
            }
            Event::End(TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough) => {
                styles.pop();
            }
            Event::Code(code) => content.push(
                &code,
                HighlightStyle {
                    color: Some(rgb(theme::ACCENT).into()),
                    background_color: Some(rgb(theme::INPUT).into()),
                    ..style
                },
            ),
            Event::Text(text) | Event::Html(text) => content.push(&text, style),
            Event::InlineHtml(tag) => {
                if matches!(tag.to_ascii_lowercase().as_str(), "<br>" | "<br/>" | "<br />") {
                    content.text.push('\n');
                } else {
                    content.push(&tag, style);
                }
            }
            Event::SoftBreak | Event::HardBreak => content.text.push('\n'),
            Event::Start(Tag::List(number)) => lists.push(number),
            Event::End(TagEnd::List(_)) => {
                lists.pop();
            }
            Event::Start(Tag::Item) => {
                item_prefix = "    ".repeat(lists.len().saturating_sub(1).min(8));
                if let Some(Some(n)) = lists.last_mut() {
                    item_prefix.push_str(&format!("{n}. "));
                    *n += 1;
                } else {
                    item_prefix.push_str("• ");
                }
            }
            Event::TaskListMarker(checked) => {
                item_prefix = "    ".repeat(lists.len().saturating_sub(1).min(8));
                item_prefix.push_str(if checked { "☑ " } else { "☐ " });
            }
            Event::Start(Tag::BlockQuote(_)) => quotes += 1,
            Event::End(TagEnd::BlockQuote(_)) => quotes -= 1,
            Event::Start(Tag::CodeBlock(kind)) => {
                language = match kind {
                    CodeBlockKind::Fenced(info) => {
                        info.split_whitespace().next().unwrap_or_default().to_ascii_lowercase()
                    }
                    CodeBlockKind::Indented => String::new(),
                };
            }
            Event::End(TagEnd::CodeBlock) => {
                if content.text.ends_with('\n') {
                    content.text.pop();
                }
                content.styles = highlight(&content.text, &language);
                blocks.push(Block::Code {
                    language: std::mem::take(&mut language),
                    content: std::mem::take(&mut content),
                });
            }
            Event::Start(Tag::Table(align)) => {
                table_start = source.start;
                columns = align;
            }
            Event::End(TagEnd::TableCell) => {
                if remaining_cells == 0 {
                    blocks.push(Block::plain(&answer[table_start..]));
                    break;
                }
                remaining_cells -= 1;
                cells.push(std::mem::take(&mut content));
            }
            Event::End(TagEnd::Table) => {
                blocks.push(Block::Table {
                    columns: std::mem::take(&mut columns),
                    cells: std::mem::take(&mut cells),
                });
            }
            Event::Rule => blocks.push(Block::Rule),
            Event::End(end @ (TagEnd::Paragraph | TagEnd::Item | TagEnd::Heading(_) | TagEnd::HtmlBlock)) => {
                item_prefix.clear();
                if !content.text.is_empty() {
                    blocks.push(Block::Text {
                        content: std::mem::take(&mut content),
                        heading: matches!(end, TagEnd::Heading(_)),
                        quoted: quotes > 0,
                    });
                }
            }
            _ => continue,
        }
    }
    blocks
}

fn table(columns: &[Alignment], cells: &[Formatted], chrome: theme::Chrome) -> Div {
    let border = rgb(theme::SURFACE_ACTIVE);
    let mut grid = div()
        .min_w(px(112. * columns.len() as f32))
        .flex()
        .flex_col()
        .rounded_md()
        .border_1()
        .border_color(border)
        .overflow_hidden();
    for (row, cells) in cells.chunks(columns.len()).enumerate() {
        let mut line = div()
            .flex()
            .flex_none()
            .when(row == 0, |d| d.bg(rgb(chrome.input)).font_weight(FontWeight::BOLD))
            .when(row > 0, |d| d.border_t_1().border_color(border));
        for (i, cell) in cells.iter().enumerate() {
            line = line.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px_2()
                    .py_1()
                    .when(i > 0, |d| d.border_l_1().border_color(border))
                    .when(columns[i] == Alignment::Center, |d| d.text_center())
                    .when(columns[i] == Alignment::Right, |d| d.text_right())
                    .child(cell.styled()),
            );
        }
        grid = grid.child(line);
    }
    grid
}

fn copy_button(
    turn: uuid::Uuid,
    block: Option<usize>,
    chat: &super::Chat,
    cx: &Context<Shell>,
) -> gpui::Stateful<Div> {
    let (id, label) = match block {
        Some(i) => (format!("copy-code-{turn}-{i}"), "Copy code"),
        None => (format!("copy-answer-{turn}"), "Copy answer"),
    };
    let copied = chat.copied.as_ref().is_some_and(|(active, _)| *active == id);
    icon_button(&id, if copied { "check" } else { "copy" }, if copied { "Copied!" } else { label })
        .on_click(cx.listener(move |shell, _, _, cx| {
            let Some(view) = shell.assistant_view(cx) else { return };
            let chat = &view.read(cx).assistant.chat;
            let Some(exchange) = chat.history.iter().rev().find(|e| e.turn.id == turn) else { return };
            let text = if let Some(i) = block {
                let Some(Block::Code { content, .. }) = exchange.blocks.get(i) else { return };
                &content.text
            } else {
                &exchange.turn.answer
            };
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
            let target = view.downgrade();
            let number = chat.number;
            let task = cx.spawn(async move |this, cx| {
                gpui::Timer::after(std::time::Duration::from_millis(1300)).await;
                let _ = this.update(cx, |_, cx| {
                    let _ = target.update(cx, |v, _| {
                        let a = &mut v.assistant;
                        if let Some(chat) = std::iter::once(&mut a.chat).chain(&mut a.others)
                            .find(|chat| chat.number == number)
                        {
                            if let Some((_, task)) = chat.copied.take() {
                                task.detach();
                            }
                        }
                    });
                    cx.notify();
                });
            });
            view.update(cx, |v, _| v.assistant.chat.copied = Some((id.clone(), task)));
            cx.notify();
        }))
}

pub(super) fn render(
    blocks: &[Block],
    id: uuid::Uuid,
    chrome: theme::Chrome,
    checklist: Option<Div>,
    chat: &super::Chat,
    cx: &Context<Shell>,
) -> Div {
    let mut body = div().flex().flex_col().min_w_0().gap_3().whitespace_normal()
        .line_height(px(22.));
    let proposals = if checklist.is_some() { chat.commands.current() } else { &[] };
    for (index, block) in blocks.iter().enumerate() {
        if !proposals.is_empty() {
            match block {
                Block::Code { language, content } if language == "sh"
                    && proposals.iter().any(|cmd| cmd.command == content.text) => continue,
                Block::Text { content, .. } if content.text.trim().strip_prefix("Purpose: ")
                    .and_then(|text| text.split_once("\nRisk: "))
                    .is_some_and(|(purpose, risk)| proposals.iter().any(|cmd| cmd.purpose == purpose && cmd.risk == risk)) => continue,
                _ => {}
            }
        }
        let row = div().min_w_0().flex_none();
        body = match block {
            Block::Text { content, heading, quoted } => body.child(
                row.when(*heading, |d| d.font_weight(FontWeight::BOLD).text_size(px(16.)).line_height(px(24.)))
                    .when(*quoted, |d| {
                        d.pl_3()
                            .border_l_2()
                            .border_color(rgb(theme::ACCENT))
                            .text_color(rgb(theme::TEXT_MUTED))
                    })
                    .child(content.styled()),
            ),
            Block::Rule => body.child(row.h(px(1.)).bg(rgb(theme::SURFACE_ACTIVE))),
            Block::Table { columns, cells } => body.child(
                row.id(SharedString::from(format!("table-{id}-{index}")))
                    .flex()
                    .flex_col()
                    .overflow_x_scroll()
                    .child(table(columns, cells, chrome)),
            ),
            Block::Code { language, content } => {
                body.child(
                    row.rounded(px(14.))
                        .pb_2().border_1().border_color(rgb(chrome.input)).overflow_hidden()
                        .bg(rgb(chrome.tab))
                        .child(
                            div()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .justify_between().pl_3().pr_1().h(px(36.)).bg(rgb(chrome.input))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_xs()
                                        .text_color(rgb(theme::TEXT_MUTED))
                                        .child(language.clone()),
                                )
                                .child(copy_button(id, Some(index), chat, cx)),
                        )
                        .child(div().px_3().pt_2().font_family("Menlo").text_size(px(13.)).line_height(px(20.)).child(content.styled())),
                )
            }
        };
    }
    body.children(checklist).child(div().flex().child(copy_button(id, None, chat, cx)))
}
