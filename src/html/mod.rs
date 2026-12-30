//! Rich, ultra-lightweight HTML + basic CSS + table + image + form parser.
//! - `css.rs`: HTML entities, zero-copy attributes, inline CSS / stylesheets, JSON-LD and image extraction
//! - `mod.rs`: document AST and block-level HTML parser (stack-lowercased tags, capped DOM/style buffers)

mod css;

use std::collections::HashMap;

pub(crate) use css::decode;
use css::{
    CssProps, attr, attr_raw, collapse_ws_cow, decode_cow, extract_ld_json_texts,
    first_srcset_url, has_bool_attr, is_usable_img_url, parse_css_color, parse_inline_style,
    parse_stylesheet, pick_img_src,
};

const MAX_HTML_INPUT: usize = 2 * 1024 * 1024;
const MAX_HTML_BLOCKS: usize = 1600;
const MAX_SPANS_PER_BLOCK: usize = 256;
const MAX_TABLE_CELLS: usize = 32;
const MAX_FORMS: usize = 32;
const MAX_STYLE_BYTES: usize = 64 * 1024;
const MAX_LD_JSON_BYTES: usize = 32 * 1024;

#[derive(Clone, Debug, Default)]
pub struct Span {
    pub text: String,
    pub link: Option<String>,
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    pub underline: bool,
    pub color: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct TableCell {
    pub text: String,
    pub link: Option<String>,
    pub is_header: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlKind {
    TextInput,
    Password,
    Submit,
}

#[derive(Clone, Debug)]
pub struct FormDef {
    pub action: String,
    pub method: String,
    pub hidden: Vec<(String, String)>,
}

#[derive(Clone, Debug)]
pub enum Kind {
    Normal,
    Heading(u8),
    List { ordered: Option<usize>, depth: u8 },
    Blockquote,
    CodeBlock,
    HorizontalRule,
    Image {
        src: String,
        alt: String,
        width: Option<u32>,
        height: Option<u32>,
        link: Option<String>,
    },
    TableRow {
        cells: Vec<TableCell>,
        is_header: bool,
    },
    NavBar,
    FormControl {
        form_id: usize,
        kind: ControlKind,
        name: String,
        value: String,
        placeholder: String,
    },
}

impl Default for Kind {
    fn default() -> Self {
        Kind::Normal
    }
}

#[derive(Clone, Debug, Default)]
pub struct Block {
    pub spans: Vec<Span>,
    pub kind: Kind,
    pub bg: Option<u32>,
    pub centered: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Document {
    pub title: String,
    pub description: String,
    pub blocks: Vec<Block>,
    pub forms: Vec<FormDef>,
    pub results: Vec<crate::search::Hit>,
}

/// Small stack-allocated ASCII tag name (zero heap allocation per HTML tag).
#[derive(Clone, Copy)]
struct StackTag {
    buf: [u8; 24],
    len: u8,
}

impl StackTag {
    #[inline]
    fn from_raw(s: &str) -> Self {
        let mut buf = [0u8; 24];
        let n = s.len().min(24);
        for (i, &b) in s.as_bytes()[..n].iter().enumerate() {
            buf[i] = b.to_ascii_lowercase();
        }
        Self { buf, len: n as u8 }
    }

    #[inline]
    fn as_str(&self) -> &str {
        std::str::from_utf8(&self.buf[..self.len as usize]).unwrap_or("")
    }

    #[inline]
    fn eq_tag(&self, other: &StackTag) -> bool {
        self.len == other.len && self.buf[..self.len as usize] == other.buf[..other.len as usize]
    }
}

fn has_close_tag_ahead(hay: &[u8], tag: &str) -> bool {
    let tb = tag.as_bytes();
    let mut i = 0usize;
    while i + 2 + tb.len() <= hay.len() {
        let Some(rel) = hay[i..].iter().position(|&b| b == b'<') else {
            return false;
        };
        let lt = i + rel;
        if lt + 1 >= hay.len() || hay[lt + 1] != b'/' {
            i = lt + 1;
            continue;
        }
        let mut p = lt + 2;
        while p < hay.len() && hay[p].is_ascii_whitespace() {
            p += 1;
        }
        if p + tb.len() <= hay.len()
            && hay[p..p + tb.len()]
                .iter()
                .zip(tb)
                .all(|(a, b)| a.to_ascii_lowercase() == b.to_ascii_lowercase())
        {
            let after = p + tb.len();
            if after >= hay.len()
                || hay[after] == b'>'
                || hay[after].is_ascii_whitespace()
                || hay[after] == b'/'
            {
                return true;
            }
        }
        i = lt + 2;
    }
    false
}

pub fn parse(html_in: &str) -> Document {
    let html = if html_in.len() > MAX_HTML_INPUT {
        let mut end = MAX_HTML_INPUT;
        while end > 0 && !html_in.is_char_boundary(end) {
            end -= 1;
        }
        &html_in[..end]
    } else {
        html_in
    };

    let mut doc = Document::default();
    let mut links: Vec<Option<String>> = Vec::new();
    let mut bold_depth = 0usize;
    let mut italic_depth = 0usize;
    let mut code_depth = 0usize;
    let mut underline_depth = 0usize;
    let mut pre_depth = 0usize;
    let mut nav_depth = 0usize;
    let mut quote_depth = 0usize;
    let mut hidden_root: Option<(StackTag, usize)> = None;
    let mut picture_depth = 0usize;
    let mut picture_src: Option<String> = None;
    let mut og_title = String::new();
    let mut og_desc = String::new();
    let mut og_image = String::new();
    let mut ld_json_mode = false;
    let mut ld_json_buf = String::new();
    let mut ld_json_bufs: Vec<String> = Vec::new();
    let mut list_stack: Vec<Option<usize>> = Vec::new();
    let mut color_stack: Vec<Option<u32>> = Vec::new();
    let mut class_rules: HashMap<String, CssProps> = HashMap::new();

    let mut in_table_row = false;
    let mut row_cells: Vec<TableCell> = Vec::new();
    let mut row_has_header = false;
    let mut in_cell = false;
    let mut cell_is_header = false;
    let mut cell_text = String::new();
    let mut cell_link: Option<String> = None;

    let mut active_form: Option<usize> = None;
    let mut in_button = false;
    let mut button_text = String::new();
    let mut button_name = String::new();

    let mut title_mode = false;
    let mut style_mode = false;
    let mut style_buf = String::new();
    let mut skip: Option<StackTag> = None;
    let mut current: Block = Block::default();

    let flush = |doc: &mut Document, current: &mut Block| {
        let has_content = !current.spans.is_empty()
            || matches!(
                current.kind,
                Kind::HorizontalRule
                    | Kind::Image { .. }
                    | Kind::TableRow { .. }
                    | Kind::FormControl { .. }
            );
        if has_content && doc.blocks.len() < MAX_HTML_BLOCKS {
            let take = std::mem::take(current);
            doc.blocks.push(take);
        } else {
            current.spans.clear();
        }
    };

    let bytes = html.as_bytes();
    let mut i = 0;
    let mut text_start = 0;

    while i < bytes.len() {
        if bytes[i] == b'<' {
            if text_start < i {
                let raw_chunk = &html[text_start..i];
                if ld_json_mode {
                    let rem = MAX_LD_JSON_BYTES.saturating_sub(ld_json_buf.len());
                    if rem > 0 {
                        let mut take = raw_chunk.len().min(rem);
                        while take > 0 && !raw_chunk.is_char_boundary(take) {
                            take -= 1;
                        }
                        ld_json_buf.push_str(&raw_chunk[..take]);
                    }
                } else if style_mode {
                    let rem = MAX_STYLE_BYTES.saturating_sub(style_buf.len());
                    if rem > 0 {
                        let mut take = raw_chunk.len().min(rem);
                        while take > 0 && !raw_chunk.is_char_boundary(take) {
                            take -= 1;
                        }
                        style_buf.push_str(&raw_chunk[..take]);
                    }
                } else if title_mode {
                    let t = decode_cow(raw_chunk);
                    let c = collapse_ws_cow(&t, false);
                    if doc.title.len() < 256 {
                        doc.title.push_str(&c);
                    }
                } else if skip.is_none() && hidden_root.is_none() {
                    let decoded = decode_cow(raw_chunk);
                    if in_button {
                        button_text.push_str(&collapse_ws_cow(&decoded, false));
                    } else if in_cell {
                        let c = collapse_ws_cow(&decoded, false);
                        let ct = c.trim();
                        if !ct.is_empty() {
                            if !cell_text.is_empty() {
                                cell_text.push(' ');
                            }
                            if cell_text.len() < 1024 {
                                cell_text.push_str(ct);
                            }
                            if cell_link.is_none() {
                                cell_link = links.last().cloned().flatten();
                            }
                        }
                    } else if current.spans.len() < MAX_SPANS_PER_BLOCK {
                        let txt = collapse_ws_cow(&decoded, pre_depth > 0);
                        let keep = if pre_depth > 0 {
                            !txt.is_empty()
                        } else {
                            !txt.trim().is_empty()
                        };
                        if keep {
                            let cur_link = links.last().cloned().flatten();
                            let cur_clr = color_stack.iter().rev().find_map(|c| *c);
                            if pre_depth > 0 {
                                current.kind = Kind::CodeBlock;
                            } else if nav_depth > 0 && matches!(current.kind, Kind::Normal) {
                                current.kind = Kind::NavBar;
                            } else if quote_depth > 0 && matches!(current.kind, Kind::Normal) {
                                current.kind = Kind::Blockquote;
                            }
                            current.spans.push(Span {
                                text: txt.into_owned(),
                                link: cur_link,
                                bold: bold_depth > 0,
                                italic: italic_depth > 0 || quote_depth > 0,
                                code: code_depth > 0 || pre_depth > 0,
                                underline: underline_depth > 0,
                                color: cur_clr,
                            });
                        }
                    }
                }
            }

            // Comments: unclosed comment consumes to EOF (HTML5-safe)
            if bytes[i..].starts_with(b"<!--") {
                if let Some(end) = html[i + 4..].find("-->") {
                    i += 4 + end + 3;
                    text_start = i;
                    continue;
                }
                text_start = bytes.len();
                break;
            }

            let Some(rel_end) = bytes[i..].iter().position(|&b| b == b'>') else {
                text_start = bytes.len();
                break;
            };
            let tag_raw = &html[i + 1..i + rel_end];
            let trimmed = tag_raw.trim();
            let is_close = trimmed.starts_with('/');
            let self_closing = trimmed.ends_with('/');
            let name_src = trimmed.trim_start_matches('/');
            let name_end = name_src
                .bytes()
                .position(|b| b.is_ascii_whitespace() || b == b'/')
                .unwrap_or(name_src.len());
            let tag = StackTag::from_raw(&name_src[..name_end]);
            let name = tag.as_str();

            if ld_json_mode {
                if is_close && name == "script" {
                    ld_json_mode = false;
                    if !ld_json_buf.trim().is_empty() && ld_json_bufs.len() < 6 {
                        ld_json_bufs.push(std::mem::take(&mut ld_json_buf));
                    } else {
                        ld_json_buf.clear();
                    }
                }
                i += rel_end + 1;
                text_start = i;
                continue;
            }

            if style_mode {
                if is_close && name == "style" {
                    parse_stylesheet(&style_buf, &mut class_rules);
                    style_buf.clear();
                    style_mode = false;
                }
                i += rel_end + 1;
                text_start = i;
                continue;
            }

            if let Some(sk) = skip {
                if is_close && tag.eq_tag(&sk) {
                    skip = None;
                }
                i += rel_end + 1;
                text_start = i;
                continue;
            }

            if title_mode {
                if is_close && name == "title" {
                    doc.title = doc.title.trim().to_string();
                    title_mode = false;
                }
                i += rel_end + 1;
                text_start = i;
                continue;
            }

            if let Some((htag, ref mut depth)) = hidden_root {
                if is_close && tag.eq_tag(&htag) {
                    *depth = depth.saturating_sub(1);
                    if *depth == 0 {
                        hidden_root = None;
                    }
                } else if !is_close && !self_closing && !is_void_tag(name) && tag.eq_tag(&htag) {
                    *depth += 1;
                }
                i += rel_end + 1;
                text_start = i;
                continue;
            }

            let mut elem_css = CssProps::default();
            if !is_close && tag_raw.as_bytes().contains(&b'=') {
                if let Some(style_raw) = attr_raw(tag_raw, "style") {
                    let dec = decode_cow(style_raw);
                    elem_css = parse_inline_style(&dec);
                }
                if !class_rules.is_empty() {
                    if let Some(cls_raw) = attr_raw(tag_raw, "class") {
                        for cls in cls_raw.split_whitespace() {
                            let low_cls = cls.to_ascii_lowercase();
                            if let Some(r) = class_rules.get(&low_cls) {
                                if r.hidden {
                                    elem_css.hidden = true;
                                }
                                if elem_css.color.is_none() {
                                    elem_css.color = r.color;
                                }
                                if r.bold {
                                    elem_css.bold = true;
                                }
                            }
                        }
                    }
                }
            }
            if !is_close
                && (elem_css.hidden || has_bool_attr(tag_raw, "hidden"))
                && !is_void_tag(name)
                && !self_closing
            {
                hidden_root = Some((tag, 1));
                i += rel_end + 1;
                text_start = i;
                continue;
            }

            if !is_close {
                match name {
                    "title" => title_mode = true,
                    "style" => {
                        style_mode = true;
                        style_buf.clear();
                    }
                    "script" => {
                        if !self_closing {
                            let is_ld = attr_raw(tag_raw, "type").is_some_and(|t| {
                                t.as_bytes()
                                    .windows(7)
                                    .any(|w| w.eq_ignore_ascii_case(b"ld+json"))
                            });
                            if is_ld {
                                ld_json_mode = true;
                                ld_json_buf.clear();
                            } else if has_close_tag_ahead(&bytes[i + rel_end + 1..], "script") {
                                skip = Some(tag);
                            } else {
                                text_start = bytes.len();
                                break;
                            }
                        }
                    }
                    "svg" | "iframe" | "template" => {
                        if !self_closing && has_close_tag_ahead(&bytes[i + rel_end + 1..], name) {
                            skip = Some(tag);
                        }
                    }
                    "meta" => {
                        let mname = attr_raw(tag_raw, "name").unwrap_or("");
                        let mprop = attr_raw(tag_raw, "property").unwrap_or("");
                        if let Some(c) = attr(tag_raw, "content") {
                            if mname.eq_ignore_ascii_case("description") && doc.description.is_empty()
                            {
                                doc.description = c;
                            } else if mprop.eq_ignore_ascii_case("og:title") && og_title.is_empty()
                            {
                                og_title = c;
                            } else if (mprop.eq_ignore_ascii_case("og:description")
                                || mname.eq_ignore_ascii_case("twitter:description"))
                                && og_desc.is_empty()
                            {
                                og_desc = c;
                            } else if mprop.eq_ignore_ascii_case("og:image")
                                && og_image.is_empty()
                                && (c.starts_with("http://") || c.starts_with("https://"))
                            {
                                og_image = c;
                            }
                        }
                    }
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                        flush(&mut doc, &mut current);
                        let lvl = name.as_bytes()[1] - b'0';
                        current.kind = Kind::Heading(lvl);
                        current.centered = elem_css.centered;
                        current.bg = elem_css.bg;
                    }
                    "p" | "div" | "section" | "article" | "main" | "footer" | "header" | "dl"
                    | "dd" | "details" | "figure" | "aside" | "address" => {
                        if nav_depth == 0 && !in_cell {
                            flush(&mut doc, &mut current);
                            current.kind = if quote_depth > 0 {
                                Kind::Blockquote
                            } else {
                                Kind::Normal
                            };
                            current.centered = elem_css.centered;
                            current.bg = elem_css.bg;
                        }
                    }
                    "dt" | "summary" | "caption" => {
                        if nav_depth == 0 && !in_cell {
                            flush(&mut doc, &mut current);
                            bold_depth += 1;
                        }
                    }
                    "figcaption" => {
                        if nav_depth == 0 && !in_cell {
                            flush(&mut doc, &mut current);
                            italic_depth += 1;
                        }
                    }
                    "picture" => {
                        if !self_closing {
                            picture_depth += 1;
                            picture_src = None;
                        }
                    }
                    "source" => {
                        if picture_depth > 0 && picture_src.is_none() {
                            if let Some(u) = attr(tag_raw, "srcset")
                                .and_then(|s| first_srcset_url(&s))
                                .or_else(|| attr(tag_raw, "src"))
                            {
                                if is_usable_img_url(&u) {
                                    picture_src = Some(u);
                                }
                            }
                        }
                    }
                    "nav" => {
                        flush(&mut doc, &mut current);
                        nav_depth += 1;
                        current.kind = Kind::NavBar;
                    }
                    "blockquote" => {
                        flush(&mut doc, &mut current);
                        quote_depth += 1;
                        current.kind = Kind::Blockquote;
                    }
                    "pre" => {
                        flush(&mut doc, &mut current);
                        pre_depth += 1;
                        current.kind = Kind::CodeBlock;
                    }
                    "ul" => {
                        if nav_depth == 0 {
                            flush(&mut doc, &mut current);
                            list_stack.push(None);
                        }
                    }
                    "ol" => {
                        if nav_depth == 0 {
                            flush(&mut doc, &mut current);
                            list_stack.push(Some(0));
                        }
                    }
                    "li" => {
                        if nav_depth > 0 {
                            if !current.spans.is_empty()
                                && current.spans.len() < MAX_SPANS_PER_BLOCK
                            {
                                current.spans.push(Span {
                                    text: " · ".into(),
                                    ..Default::default()
                                });
                            }
                        } else if !in_cell {
                            flush(&mut doc, &mut current);
                            let ordered = match list_stack.last_mut() {
                                Some(Some(n)) => {
                                    *n += 1;
                                    Some(*n)
                                }
                                _ => None,
                            };
                            current.kind = Kind::List {
                                ordered,
                                depth: list_stack.len().min(4) as u8,
                            };
                        }
                    }
                    "br" => {
                        if !in_cell {
                            if pre_depth > 0 {
                                if current.spans.len() < MAX_SPANS_PER_BLOCK {
                                    current.spans.push(Span {
                                        text: "\n".into(),
                                        code: true,
                                        ..Default::default()
                                    });
                                }
                            } else {
                                flush(&mut doc, &mut current);
                            }
                        }
                    }
                    "hr" => {
                        flush(&mut doc, &mut current);
                        current.kind = Kind::HorizontalRule;
                        flush(&mut doc, &mut current);
                    }
                    "a" => {
                        let href = attr(tag_raw, "href").filter(|h| !h.trim().is_empty());
                        links.push(href);
                    }
                    "b" | "strong" => bold_depth += 1,
                    "i" | "em" => italic_depth += 1,
                    "code" | "kbd" | "samp" | "tt" => code_depth += 1,
                    "u" => underline_depth += 1,
                    "span" | "font" => {
                        if elem_css.bold {
                            bold_depth += 1;
                        }
                        let c = elem_css
                            .color
                            .or_else(|| attr_raw(tag_raw, "color").and_then(parse_css_color));
                        color_stack.push(c);
                    }
                    "img" => {
                        let src = pick_img_src(tag_raw, picture_src.as_deref());
                        let alt = attr(tag_raw, "alt").unwrap_or_default();
                        let w = attr_raw(tag_raw, "width").and_then(|v| {
                            v.trim_end_matches("px").parse::<u32>().ok()
                        });
                        let h = attr_raw(tag_raw, "height").and_then(|v| {
                            v.trim_end_matches("px").parse::<u32>().ok()
                        });
                        let is_tracker = w.is_some_and(|x| x <= 2) || h.is_some_and(|y| y <= 2);
                        if !src.is_empty() && !is_tracker && !in_cell {
                            flush(&mut doc, &mut current);
                            current.kind = Kind::Image {
                                src,
                                alt,
                                width: w,
                                height: h,
                                link: links.last().cloned().flatten(),
                            };
                            flush(&mut doc, &mut current);
                        } else if !alt.is_empty() && in_cell && cell_text.len() < 1024 {
                            cell_text.push_str(&alt);
                        }
                    }
                    "tr" => {
                        flush(&mut doc, &mut current);
                        in_table_row = true;
                        row_cells.clear();
                        row_has_header = false;
                    }
                    "td" | "th" => {
                        if in_table_row && row_cells.len() < MAX_TABLE_CELLS {
                            in_cell = true;
                            cell_is_header = name == "th";
                            if cell_is_header {
                                row_has_header = true;
                            }
                            cell_text.clear();
                            cell_link = None;
                        }
                    }
                    "form" => {
                        if doc.forms.len() < MAX_FORMS {
                            let action = attr(tag_raw, "action").unwrap_or_default();
                            let method = attr_raw(tag_raw, "method")
                                .unwrap_or("GET")
                                .to_ascii_uppercase();
                            let id = doc.forms.len();
                            doc.forms.push(FormDef {
                                action,
                                method,
                                hidden: Vec::new(),
                            });
                            active_form = Some(id);
                        }
                    }
                    "input" => {
                        let itype = attr_raw(tag_raw, "type").unwrap_or("text");
                        let iname = attr(tag_raw, "name").unwrap_or_default();
                        let ival = attr(tag_raw, "value").unwrap_or_default();
                        let placeholder = attr(tag_raw, "placeholder")
                            .or_else(|| attr(tag_raw, "aria-label"))
                            .unwrap_or_default();
                        let is_text_like = itype.eq_ignore_ascii_case("text")
                            || itype.eq_ignore_ascii_case("search")
                            || itype.eq_ignore_ascii_case("email")
                            || itype.eq_ignore_ascii_case("url")
                            || itype.eq_ignore_ascii_case("tel")
                            || itype.eq_ignore_ascii_case("number")
                            || itype.eq_ignore_ascii_case("password");
                        let is_submit_like = itype.eq_ignore_ascii_case("submit")
                            || itype.eq_ignore_ascii_case("button");
                        let fid = match active_form {
                            Some(id) => id,
                            None if (is_text_like || itype.eq_ignore_ascii_case("submit"))
                                && doc.forms.len() < MAX_FORMS =>
                            {
                                let id = doc.forms.len();
                                doc.forms.push(FormDef {
                                    action: String::new(),
                                    method: "GET".into(),
                                    hidden: Vec::new(),
                                });
                                id
                            }
                            None => {
                                i += rel_end + 1;
                                text_start = i;
                                continue;
                            }
                        };
                        if itype.eq_ignore_ascii_case("hidden") {
                            if !iname.is_empty() {
                                if let Some(f) = doc.forms.get_mut(fid) {
                                    if f.hidden.len() < 32 {
                                        f.hidden.push((iname, ival));
                                    }
                                }
                            }
                        } else if is_submit_like {
                            flush(&mut doc, &mut current);
                            current.kind = Kind::FormControl {
                                form_id: fid,
                                kind: ControlKind::Submit,
                                name: iname,
                                value: if ival.is_empty() {
                                    "Submit".into()
                                } else {
                                    ival
                                },
                                placeholder: String::new(),
                            };
                            flush(&mut doc, &mut current);
                        } else if is_text_like {
                            flush(&mut doc, &mut current);
                            current.kind = Kind::FormControl {
                                form_id: fid,
                                kind: if itype.eq_ignore_ascii_case("password") {
                                    ControlKind::Password
                                } else {
                                    ControlKind::TextInput
                                },
                                name: iname,
                                value: ival,
                                placeholder,
                            };
                            flush(&mut doc, &mut current);
                        }
                    }
                    "textarea" => {
                        if let Some(fid) = active_form {
                            let tname = attr(tag_raw, "name").unwrap_or_default();
                            let placeholder = attr(tag_raw, "placeholder")
                                .or_else(|| attr(tag_raw, "aria-label"))
                                .unwrap_or_default();
                            flush(&mut doc, &mut current);
                            current.kind = Kind::FormControl {
                                form_id: fid,
                                kind: ControlKind::TextInput,
                                name: tname,
                                value: String::new(),
                                placeholder,
                            };
                            flush(&mut doc, &mut current);
                        }
                    }
                    "button" => {
                        let btype = attr_raw(tag_raw, "type").unwrap_or("submit");
                        if btype.eq_ignore_ascii_case("submit") && active_form.is_some() {
                            in_button = true;
                            button_text.clear();
                            button_name = attr(tag_raw, "name").unwrap_or_default();
                        } else if !self_closing
                            && links.last().and_then(|l| l.as_ref()).is_none()
                            && has_close_tag_ahead(
                                &bytes[i + rel_end + 1..bytes.len().min(i + rel_end + 1 + 4096)],
                                "button",
                            )
                        {
                            // Guarded: an unclosed `<button>` will never swallow the rest of the page.
                            skip = Some(tag);
                        }
                    }
                    _ => {}
                }
            } else {
                match name {
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "p" | "div" | "section"
                    | "article" | "main" | "header" | "footer" | "dl" | "dd" | "details"
                    | "figure" | "aside" | "address" => {
                        if nav_depth == 0 && !in_cell {
                            flush(&mut doc, &mut current);
                        }
                    }
                    "dt" | "summary" | "caption" => {
                        bold_depth = bold_depth.saturating_sub(1);
                        if nav_depth == 0 && !in_cell {
                            flush(&mut doc, &mut current);
                        }
                    }
                    "figcaption" => {
                        italic_depth = italic_depth.saturating_sub(1);
                        if nav_depth == 0 && !in_cell {
                            flush(&mut doc, &mut current);
                        }
                    }
                    "picture" => {
                        picture_depth = picture_depth.saturating_sub(1);
                        if picture_depth == 0 {
                            picture_src = None;
                        }
                    }
                    "nav" => {
                        nav_depth = nav_depth.saturating_sub(1);
                        flush(&mut doc, &mut current);
                    }
                    "blockquote" => {
                        quote_depth = quote_depth.saturating_sub(1);
                        flush(&mut doc, &mut current);
                    }
                    "pre" => {
                        pre_depth = pre_depth.saturating_sub(1);
                        flush(&mut doc, &mut current);
                    }
                    "ul" | "ol" => {
                        if nav_depth == 0 {
                            flush(&mut doc, &mut current);
                            list_stack.pop();
                        }
                    }
                    "li" => {
                        if nav_depth == 0 && !in_cell {
                            flush(&mut doc, &mut current);
                        }
                    }
                    "a" => {
                        links.pop();
                    }
                    "b" | "strong" => bold_depth = bold_depth.saturating_sub(1),
                    "i" | "em" => italic_depth = italic_depth.saturating_sub(1),
                    "code" | "kbd" | "samp" | "tt" => code_depth = code_depth.saturating_sub(1),
                    "u" => underline_depth = underline_depth.saturating_sub(1),
                    "span" | "font" => {
                        color_stack.pop();
                    }
                    "td" | "th" => {
                        if in_cell {
                            row_cells.push(TableCell {
                                text: cell_text.trim().to_string(),
                                link: cell_link.take(),
                                is_header: cell_is_header,
                            });
                            cell_text.clear();
                            in_cell = false;
                        }
                    }
                    "tr" => {
                        if in_table_row {
                            if in_cell {
                                row_cells.push(TableCell {
                                    text: cell_text.trim().to_string(),
                                    link: cell_link.take(),
                                    is_header: cell_is_header,
                                });
                                cell_text.clear();
                                in_cell = false;
                            }
                            if row_cells.iter().any(|c| !c.text.is_empty()) {
                                flush(&mut doc, &mut current);
                                current.kind = Kind::TableRow {
                                    cells: std::mem::take(&mut row_cells),
                                    is_header: row_has_header,
                                };
                                flush(&mut doc, &mut current);
                            }
                            in_table_row = false;
                        }
                    }
                    "button" => {
                        if in_button {
                            in_button = false;
                            if let Some(fid) = active_form {
                                let label = button_text.trim().to_string();
                                flush(&mut doc, &mut current);
                                current.kind = Kind::FormControl {
                                    form_id: fid,
                                    kind: ControlKind::Submit,
                                    name: std::mem::take(&mut button_name),
                                    value: if label.is_empty() {
                                        "Submit".into()
                                    } else {
                                        label
                                    },
                                    placeholder: String::new(),
                                };
                                flush(&mut doc, &mut current);
                            }
                            button_text.clear();
                        }
                    }
                    "form" => {
                        active_form = None;
                    }
                    _ => {}
                }
            }

            i += rel_end + 1;
            text_start = i;
            continue;
        }
        i += 1;
    }

    if text_start < bytes.len()
        && !title_mode
        && !style_mode
        && !ld_json_mode
        && skip.is_none()
        && hidden_root.is_none()
    {
        let dec = decode_cow(&html[text_start..]);
        let txt = collapse_ws_cow(&dec, pre_depth > 0);
        if !txt.trim().is_empty() && current.spans.len() < MAX_SPANS_PER_BLOCK {
            current.spans.push(Span {
                text: txt.into_owned(),
                link: links.last().cloned().flatten(),
                ..Default::default()
            });
        }
    }
    flush(&mut doc, &mut current);

    if doc.title.is_empty() && !og_title.is_empty() {
        doc.title = og_title.clone();
    }
    if doc.description.is_empty() && !og_desc.is_empty() {
        doc.description = og_desc.clone();
    }
    let visible_chars: usize = doc
        .blocks
        .iter()
        .flat_map(|b| b.spans.iter())
        .map(|s| s.text.chars().count())
        .sum();
    if visible_chars < 140 {
        let has_heading = doc.blocks.iter().any(|b| matches!(b.kind, Kind::Heading(_)));
        let has_image = doc.blocks.iter().any(|b| matches!(b.kind, Kind::Image { .. }));
        if !has_heading && !og_title.is_empty() {
            doc.blocks.push(Block {
                kind: Kind::Heading(1),
                spans: vec![Span {
                    text: og_title,
                    ..Default::default()
                }],
                ..Default::default()
            });
        }
        if !has_image && !og_image.is_empty() {
            doc.blocks.push(Block {
                kind: Kind::Image {
                    src: og_image,
                    alt: doc.title.clone(),
                    width: None,
                    height: None,
                    link: None,
                },
                ..Default::default()
            });
        }
        let mut pushed_len = 0usize;
        let ld_texts = extract_ld_json_texts(&ld_json_bufs);
        for t in ld_texts {
            if pushed_len >= 4000 {
                break;
            }
            pushed_len += t.chars().count();
            doc.blocks.push(Block {
                spans: vec![Span {
                    text: t,
                    ..Default::default()
                }],
                ..Default::default()
            });
        }
        if pushed_len == 0 && !doc.description.is_empty() {
            doc.blocks.push(Block {
                spans: vec![Span {
                    text: doc.description.clone(),
                    ..Default::default()
                }],
                ..Default::default()
            });
        }
        doc.blocks.push(Block {
            spans: vec![Span {
                text: "This page requires JavaScript — Open in Full (Pro) mode".into(),
                link: Some("action:switch_to_pro".into()),
                bold: true,
                ..Default::default()
            }],
            ..Default::default()
        });
    }
    doc
}

fn is_void_tag(name: &str) -> bool {
    matches!(
        name,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_rich_elements() {
        let raw = r#"
        <html>
          <head>
            <title>Test &mdash; Page</title>
            <style>.hidden { display: none; }</style>
          </head>
          <body>
            <div class="hidden">Must not be shown!</div>
            <h1>Main Heading</h1>
            <p>This is <b>bold</b> and <a href="https://example.com">a link</a>.</p>
            <img src="https://example.com/logo.png" alt="Logo" width="200" height="80">
            <table>
              <tr><th>Name</th><th>Value</th></tr>
              <tr><td>RAM</td><td>6 MB</td></tr>
            </table>
            <form action="/search" method="GET">
              <input type="search" name="q" placeholder="Search...">
              <button type="submit">Go</button>
            </form>
          </body>
        </html>"#;
        let doc = parse(raw);
        assert_eq!(doc.title, "Test — Page");
        let all_text: String = doc
            .blocks
            .iter()
            .flat_map(|b| b.spans.iter().map(|s| s.text.as_str()))
            .collect();
        assert!(!all_text.contains("Must not be shown"));
        assert!(doc.blocks.iter().any(|b| matches!(b.kind, Kind::Heading(1))));
        assert!(doc.blocks.iter().any(|b| matches!(b.kind, Kind::Image { .. })));
        assert!(doc
            .blocks
            .iter()
            .any(|b| matches!(b.kind, Kind::TableRow { .. })));
        assert_eq!(doc.forms.len(), 1);
        assert!(doc
            .blocks
            .iter()
            .any(|b| matches!(b.kind, Kind::FormControl { kind: ControlKind::TextInput, .. })));
        assert!(doc
            .blocks
            .iter()
            .any(|b| matches!(b.kind, Kind::FormControl { kind: ControlKind::Submit, .. })));
    }

    #[test]
    fn html_entities_decode() {
        assert_eq!(
            decode("Clean &ldquo;world&rdquo; &copy; 2026 &mdash; &eacute;"),
            "Clean “world” © 2026 — é"
        );
    }

    #[test]
    fn media_query_and_unclosed_comment_and_button() {
        let raw = r#"
        <html><head><style>
          /* comment */
          @media print { .main { display: none; } }
          .ghost { display: none; }
        </style></head>
        <body>
          <div hidden><p>Unclosed hidden paragraph</div>
          <div class="ghost">Truly hidden</div>
          <div class="main">Visible article after @media</div>
          <button type="button">Unclosed button
          <p>Still visible after unclosed button</p>
          <picture>
            <source srcset="https://example.com/hero.webp 2x, https://example.com/hero1.jpg 1x">
            <img src="data:image/gif;base64,R0lGODlhAQABAIAAAP///wAAACH5BAEAAAAALAAAAAABAAEAAAICRAEAOw==" data-src="https://example.com/photo.jpg" alt="Photo">
          </picture>
          <!-- secret unclosed comment"#;
        let doc = parse(raw);
        let text: String = doc
            .blocks
            .iter()
            .flat_map(|b| b.spans.iter().map(|s| s.text.as_str()))
            .collect::<Vec<_>>()
            .join(" ");
        assert!(text.contains("Visible article"));
        assert!(text.contains("Still visible after unclosed button"));
        assert!(!text.contains("Unclosed hidden"));
        assert!(!text.contains("Truly hidden"));
        assert!(!text.contains("secret unclosed comment"));
        assert!(doc.blocks.iter().any(|b| matches!(
            &b.kind,
            Kind::Image { src, .. } if src == "https://example.com/photo.jpg"
        )));
    }

    #[test]
    fn spa_opengraph_and_jsonld_fallback() {
        let raw = r#"
        <html><head>
          <meta property="og:title" content="Headline Title">
          <meta property="og:description" content="Detailed summary for the article.">
          <meta property="og:image" content="https://example.com/cover.jpg">
          <script type="application/ld+json">
            {"@context":"https://schema.org","headline":"JSON-LD Headline","articleBody":"Long article body on this page."}
          </script>
        </head><body><div id="root"></div></body></html>"#;
        let doc = parse(raw);
        assert_eq!(doc.title, "Headline Title");
        let text: String = doc
            .blocks
            .iter()
            .flat_map(|b| b.spans.iter().map(|s| s.text.as_str()))
            .collect::<Vec<_>>()
            .join(" ");
        assert!(text.contains("JSON-LD Headline"));
        assert!(text.contains("Long article body"));
        assert!(doc.blocks.iter().any(|b| {
            b.spans
                .iter()
                .any(|s| s.link.as_deref() == Some("action:switch_to_pro"))
        }));
    }
}
