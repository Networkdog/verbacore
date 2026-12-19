use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MdBlock {
    Heading {
        level: u8,
        spans: Vec<MdSpan>,
    },
    Paragraph {
        spans: Vec<MdSpan>,
    },
    BlockQuote {
        blocks: Vec<MdBlock>,
    },
    CodeBlock {
        lang: String,
        code: String,
    },
    List {
        ordered: bool,
        start: u64,
        items: Vec<Vec<MdSpan>>,
    },
    Table {
        headers: Vec<Vec<MdSpan>>,
        rows: Vec<Vec<Vec<MdSpan>>>,
    },
    Rule,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MdSpan {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
}

pub fn normalize_markdown(markdown: &str) -> String {
    if markdown.is_empty() {
        return String::new();
    }
    let mut top_blocks = 0usize;
    let mut depth = 0usize;
    let mut single_fence_info: Option<String> = None;
    let mut single_fence_body = String::new();
    let mut in_single_fence = false;

    for event in Parser::new_ext(markdown, Options::all()) {
        match event {
            Event::Start(tag) => {
                if depth == 0 {
                    top_blocks += 1;
                    if top_blocks == 1 {
                        if let Tag::CodeBlock(CodeBlockKind::Fenced(info)) = &tag {
                            let label = info.split_whitespace().next().unwrap_or("");
                            if label.is_empty()
                                || label.eq_ignore_ascii_case("markdown")
                                || label.eq_ignore_ascii_case("md")
                            {
                                single_fence_info = Some(label.to_string());
                                in_single_fence = true;
                            }
                        }
                    } else {
                        single_fence_info = None;
                        in_single_fence = false;
                    }
                }
                depth += 1;
            }
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    in_single_fence = false;
                }
            }
            Event::Rule if depth == 0 => {
                top_blocks += 1;
                single_fence_info = None;
            }
            Event::Text(t) if in_single_fence && depth == 1 => {
                single_fence_body.push_str(&t);
            }
            _ => {}
        }
        if top_blocks > 1 {
            return markdown.to_string();
        }
    }

    if top_blocks == 1 && single_fence_info.is_some() {
        single_fence_body
    } else {
        markdown.to_string()
    }
}

pub fn strip_echoed_title<'a>(markdown: &'a str, input_word: Option<&str>) -> &'a str {
    let Some(word) = input_word else {
        return markdown;
    };
    if markdown.is_empty() || word.trim().is_empty() {
        return markdown;
    }
    let target_word = normalize_for_title_match(word);
    if target_word.is_empty() {
        return markdown;
    }

    let mut line_start = 0usize;
    while line_start < markdown.len() {
        let line_end = markdown[line_start..]
            .find('\n')
            .map(|rel| line_start + rel)
            .unwrap_or(markdown.len());
        let line = &markdown[line_start..line_end];

        if line.trim().is_empty() {
            line_start = (line_end + 1).min(markdown.len());
            if line_end == markdown.len() {
                break;
            }
            continue;
        }

        let normalized_line = normalize_for_title_match(line);
        let is_heading = line.trim_start().starts_with('#');
        let echoes_word = !normalized_line.is_empty()
            && (normalized_line == target_word
                || (is_heading && target_word.starts_with(&normalized_line)));

        if !echoes_word {
            return markdown;
        }

        let mut rest = if line_end < markdown.len() {
            line_end + 1
        } else {
            markdown.len()
        };
        let bytes = markdown.as_bytes();
        while rest < bytes.len() && (bytes[rest] == b'\n' || bytes[rest] == b'\r') {
            rest += 1;
        }
        return &markdown[rest..];
    }

    markdown
}

fn normalize_for_title_match(text: &str) -> String {
    let filtered: Vec<char> = text
        .chars()
        .filter(|ch| !matches!(ch, '#' | '*' | '_' | '`' | '~') && !ch.is_whitespace())
        .flat_map(|ch| ch.to_lowercase())
        .collect();

    let is_trim_punct = |c: char| {
        matches!(
            c,
            '.' | ','
                | ':'
                | ';'
                | '!'
                | '?'
                | '"'
                | '\''
                | '“'
                | '”'
                | '('
                | ')'
                | '['
                | ']'
                | '-'
        )
    };

    let mut start = 0usize;
    let mut end = filtered.len();
    while start < end && is_trim_punct(filtered[start]) {
        start += 1;
    }
    while end > start && is_trim_punct(filtered[end - 1]) {
        end -= 1;
    }
    filtered[start..end].iter().collect()
}

pub fn parse_markdown_blocks(markdown: &str) -> Vec<MdBlock> {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);

    let mut root_blocks: Vec<MdBlock> = Vec::new();
    let mut quote_stack: Vec<Vec<MdBlock>> = Vec::new();

    let mut current_spans: Vec<MdSpan> = Vec::new();
    let mut heading_level: Option<u8> = None;
    let mut in_paragraph = false;
    let mut in_code_block: Option<String> = None;
    let mut code_buf = String::new();

    let mut list_ordered: Option<(bool, u64)> = None;
    let mut list_items: Vec<Vec<MdSpan>> = Vec::new();
    let mut in_item = false;

    let mut in_table = false;
    let mut in_table_head = false;
    let mut table_headers: Vec<Vec<MdSpan>> = Vec::new();
    let mut table_rows: Vec<Vec<Vec<MdSpan>>> = Vec::new();
    let mut current_row: Vec<Vec<MdSpan>> = Vec::new();

    let mut bold_depth = 0usize;
    let mut italic_depth = 0usize;

    let push_block =
        |block: MdBlock, quote_stack: &mut Vec<Vec<MdBlock>>, root_blocks: &mut Vec<MdBlock>| {
            if let Some(top) = quote_stack.last_mut() {
                top.push(block);
            } else {
                root_blocks.push(block);
            }
        };

    for event in Parser::new_ext(markdown, opts) {
        match event {
            Event::Start(tag) => match tag {
                Tag::Heading { level, .. } => {
                    heading_level = Some(match level {
                        HeadingLevel::H1 => 1,
                        HeadingLevel::H2 => 2,
                        HeadingLevel::H3 => 3,
                        _ => 4,
                    });
                    current_spans.clear();
                }
                Tag::Paragraph => {
                    in_paragraph = true;
                    if !in_item {
                        current_spans.clear();
                    } else if !current_spans.is_empty() {
                        current_spans.push(MdSpan {
                            text: "\n".to_string(),
                            bold: false,
                            italic: false,
                            code: false,
                        });
                    }
                }
                Tag::BlockQuote(_) => {
                    quote_stack.push(Vec::new());
                }
                Tag::CodeBlock(kind) => {
                    let lang = match kind {
                        CodeBlockKind::Fenced(info) => {
                            info.split_whitespace().next().unwrap_or("").to_string()
                        }
                        CodeBlockKind::Indented => String::new(),
                    };
                    in_code_block = Some(lang);
                    code_buf.clear();
                }
                Tag::List(start) => {
                    if list_ordered.is_none() {
                        list_ordered = Some((start.is_some(), start.unwrap_or(1)));
                        list_items.clear();
                    }
                }
                Tag::Item => {
                    in_item = true;
                    current_spans.clear();
                }
                Tag::Strong => bold_depth += 1,
                Tag::Emphasis => italic_depth += 1,
                Tag::Table(_) => {
                    in_table = true;
                    table_headers.clear();
                    table_rows.clear();
                }
                Tag::TableHead => {
                    in_table_head = true;
                    current_row.clear();
                }
                Tag::TableRow => {
                    current_row.clear();
                }
                Tag::TableCell => {
                    current_spans.clear();
                }
                _ => {}
            },
            Event::End(tag_end) => match tag_end {
                TagEnd::Heading(_) => {
                    if let Some(level) = heading_level.take() {
                        let spans = std::mem::take(&mut current_spans);
                        push_block(
                            MdBlock::Heading { level, spans },
                            &mut quote_stack,
                            &mut root_blocks,
                        );
                    }
                }
                TagEnd::Paragraph => {
                    in_paragraph = false;
                    if !in_item {
                        let spans = std::mem::take(&mut current_spans);
                        if !spans.is_empty() {
                            push_block(
                                MdBlock::Paragraph { spans },
                                &mut quote_stack,
                                &mut root_blocks,
                            );
                        }
                    }
                }
                TagEnd::BlockQuote(_) => {
                    if let Some(blocks) = quote_stack.pop() {
                        push_block(
                            MdBlock::BlockQuote { blocks },
                            &mut quote_stack,
                            &mut root_blocks,
                        );
                    }
                }
                TagEnd::CodeBlock => {
                    if let Some(lang) = in_code_block.take() {
                        let code = code_buf.trim_end_matches(['\r', '\n']).to_string();
                        code_buf.clear();
                        push_block(
                            MdBlock::CodeBlock { lang, code },
                            &mut quote_stack,
                            &mut root_blocks,
                        );
                    }
                }
                TagEnd::Item => {
                    in_item = false;
                    let spans = std::mem::take(&mut current_spans);
                    if !spans.is_empty() {
                        list_items.push(spans);
                    }
                }
                TagEnd::List(_) => {
                    if !in_item {
                        if let Some((ordered, start)) = list_ordered.take() {
                            let items = std::mem::take(&mut list_items);
                            if !items.is_empty() {
                                push_block(
                                    MdBlock::List {
                                        ordered,
                                        start,
                                        items,
                                    },
                                    &mut quote_stack,
                                    &mut root_blocks,
                                );
                            }
                        }
                    }
                }
                TagEnd::Strong => bold_depth = bold_depth.saturating_sub(1),
                TagEnd::Emphasis => italic_depth = italic_depth.saturating_sub(1),
                TagEnd::TableCell => {
                    current_row.push(std::mem::take(&mut current_spans));
                }
                TagEnd::TableHead => {
                    in_table_head = false;
                    table_headers = std::mem::take(&mut current_row);
                }
                TagEnd::TableRow => {
                    if !in_table_head {
                        table_rows.push(std::mem::take(&mut current_row));
                    }
                }
                TagEnd::Table => {
                    in_table = false;
                    push_block(
                        MdBlock::Table {
                            headers: std::mem::take(&mut table_headers),
                            rows: std::mem::take(&mut table_rows),
                        },
                        &mut quote_stack,
                        &mut root_blocks,
                    );
                }
                _ => {}
            },
            Event::Text(text) => {
                if in_code_block.is_some() {
                    code_buf.push_str(&text);
                } else {
                    append_span(
                        &mut current_spans,
                        &text,
                        bold_depth > 0,
                        italic_depth > 0,
                        false,
                    );
                }
            }
            Event::Code(code) => {
                append_span(
                    &mut current_spans,
                    &code,
                    bold_depth > 0,
                    italic_depth > 0,
                    true,
                );
            }
            Event::SoftBreak => {
                if in_code_block.is_some() {
                    code_buf.push('\n');
                } else if in_paragraph || in_item || heading_level.is_some() || in_table {
                    append_span(
                        &mut current_spans,
                        " ",
                        bold_depth > 0,
                        italic_depth > 0,
                        false,
                    );
                }
            }
            Event::HardBreak => {
                if in_code_block.is_some() {
                    code_buf.push('\n');
                } else {
                    append_span(&mut current_spans, "\n", false, false, false);
                }
            }
            Event::Rule => {
                push_block(MdBlock::Rule, &mut quote_stack, &mut root_blocks);
            }
            _ => {}
        }
    }

    root_blocks
}

fn append_span(spans: &mut Vec<MdSpan>, text: &str, bold: bool, italic: bool, code: bool) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut() {
        if last.bold == bold && last.italic == italic && last.code == code {
            last.text.push_str(text);
            return;
        }
    }
    spans.push(MdSpan {
        text: text.to_string(),
        bold,
        italic,
        code,
    });
}

pub fn blocks_to_plain_text(blocks: &[MdBlock]) -> String {
    let mut out = String::new();
    for (idx, block) in blocks.iter().enumerate() {
        if idx > 0 && !out.ends_with("\n\n") {
            out.push('\n');
            if !out.ends_with("\n\n") {
                out.push('\n');
            }
        }
        match block {
            MdBlock::Heading { spans, .. } | MdBlock::Paragraph { spans } => {
                for s in spans {
                    out.push_str(&s.text);
                }
            }
            MdBlock::BlockQuote { blocks: inner } => {
                out.push_str(&blocks_to_plain_text(inner));
            }
            MdBlock::CodeBlock { code, .. } => {
                out.push_str(code);
            }
            MdBlock::List {
                ordered,
                start,
                items,
            } => {
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push('\n');
                    }
                    if *ordered {
                        out.push_str(&format!("{}. ", *start + i as u64));
                    } else {
                        out.push_str("• ");
                    }
                    for s in item {
                        out.push_str(&s.text);
                    }
                }
            }
            MdBlock::Table { headers, rows } => {
                if !headers.is_empty() {
                    let row_str: Vec<String> = headers
                        .iter()
                        .map(|cell| cell.iter().map(|s| s.text.as_str()).collect::<String>())
                        .collect();
                    out.push_str(&row_str.join("\t"));
                }
                for row in rows {
                    if !out.ends_with('\n') && !out.is_empty() {
                        out.push('\n');
                    }
                    let row_str: Vec<String> = row
                        .iter()
                        .map(|cell| cell.iter().map(|s| s.text.as_str()).collect::<String>())
                        .collect();
                    out.push_str(&row_str.join("\t"));
                }
            }
            MdBlock::Rule => {
                out.push_str("---");
            }
        }
    }
    out.trim().to_string()
}
