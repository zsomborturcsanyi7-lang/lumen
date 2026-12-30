//! Rich, ultra-lightweight HTML + basic CSS + table + image + form parser.
//! - `css.rs`: HTML entities, quote-aware attributes, CSS colors/styles, srcset selector, JSON-LD
//! - `mod.rs`: document AST and block-level HTML parser (O(N) worst-case, strict byte/stack caps)

mod css;

use std::collections::HashMap;

pub use css::ensure_contrast;
pub(crate) use css::{attr_raw, decode, decode_cow};
use css::{
    CssProps, attr, best_srcset_url, collapse_ws_cow, extract_ld_json_texts, has_bool_attr,
    is_usable_img_url, parse_css_color, parse_inline_style, parse_stylesheet, pick_img_src,
};

const MAX_HTML_INPUT: usize = 2 * 1024 * 1024;
const MAX_HTML_BLOCKS: usize = 1600;
const MAX_SPANS_PER_BLOCK: usize = 256;
const MAX_TABLE_CELLS: usize = 32;
const MAX_FORMS: usize = 32;
const MAX_STYLE_BYTES: usize = 64 * 1024;
const MAX_LD_JSON_BYTES: usize = 32 * 1024;
const MAX_DOC_TEXT_BYTES: usize = 768 * 1024;
const MAX_STACK_DEPTH: usize = 64;
const MAX_TITLE_BYTES: usize = 256;
const MAX_CELL_BYTES: usize = 1024;
const MAX_BUTTON_BYTES: usize = 256;
const MAX_META_BYTES: usize = 512;
const MAX_ATTR_URL_BYTES: usize = 2048;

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

#[inline]
fn append_capped(dst: &mut String, src: &str, max_bytes: usize) -> usize {
    let rem = max_bytes.saturating_sub(dst.len());
    if rem == 0 || src.is_empty() {
        return 0;
    }
    let mut take = src.len().min(rem);
    while take > 0 && !src.is_char_boundary(take) {
        take -= 1;
    }
    if take > 0 {
        dst.push_str(&src[..take]);
    }
    take
}

#[inline]
fn take_capped_str(src: &str, max_bytes: usize) -> String {
    let mut out = String::new();
    append_capped(&mut out, src, max_bytes);
    out
}

#[inline]
fn starts_with_ci_bytes(hay: &[u8], prefix: &[u8]) -> bool {
    hay.len() >= prefix.len()
        && hay[..prefix.len()]
            .iter()
            .zip(prefix)
            .all(|(a, b)| a.to_ascii_lowercase() == b.to_ascii_lowercase())
}

/// Filters dangerous schemes and control characters out of parsed HTML `href` values.
fn sanitize_parsed_href(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.is_empty() || t.len() > MAX_ATTR_URL_BYTES {
        return None;
    }
    if t.bytes().any(|b| b < 0x20 || b == 0x7F) {
        return None;
    }
    let tb = t.as_bytes();
    if starts_with_ci_bytes(tb, b"javascript:")
        || starts_with_ci_bytes(tb, b"vbscript:")
        || starts_with_ci_bytes(tb, b"data:")
        || starts_with_ci_bytes(tb, b"action:")
        || starts_with_ci_bytes(tb, b"lumen:")
        || starts_with_ci_bytes(tb, b"file:")
    {
        return None;
    }
    Some(t.to_string())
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

/// Checks if `bytes[i..]` starts with a matching closing tag `</tag...>` and returns its byte length.
fn match_close_tag_at(bytes: &[u8], i: usize, tag: &str) -> Option<usize> {
    if bytes.get(i) != Some(&b'<') || bytes.get(i + 1) != Some(&b'/') {
        return None;
    }
    let mut p = i + 2;
    while p < bytes.len() && bytes[p].is_ascii_whitespace() {
        p += 1;
    }
    let tb = tag.as_bytes();
    if p + tb.len() > bytes.len()
        || !bytes[p..p + tb.len()]
            .iter()
            .zip(tb)
            .all(|(a, b)| a.to_ascii_lowercase() == b.to_ascii_lowercase())
    {
        return None;
    }
    let after = p + tb.len();
    if after < bytes.len()
        && bytes[after] != b'>'
        && !bytes[after].is_ascii_whitespace()
        && bytes[after] != b'/'
    {
        return None;
    }
    let end = bytes[after..].iter().position(|&b| b == b'>')?;
    Some(after + end + 1 - i)
}

#[inline]
fn lookup_class_rule<'a>(
    class_rules: &'a HashMap<String, CssProps>,
    cls: &str,
    buf: &mut [u8; 64],
) -> Option<&'a CssProps> {
    if cls.len() <= 64 {
        for (i, &b) in cls.as_bytes().iter().enumerate() {
            buf[i] = b.to_ascii_lowercase();
        }
        let key = std::str::from_utf8(&buf[..cls.len()]).ok()?;
        class_rules.get(key)
    } else {
        class_rules.get(&cls.to_ascii_lowercase())
    }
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
    let mut doc_text_bytes = 0usize;
    let mut links: Vec<Option<String>> = Vec::new();
    let mut bold_depth = 0usize;
    let mut italic_depth = 0usize;
    let mut code_depth = 0usize;
    let mut underline_depth = 0usize;
    let mut pre_depth = 0usize;
    let mut nav_depth = 0usize;
    let mut quote_depth = 0usize;
    let mut dt_bold_active = false;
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
    // (inherited effective color, added_bold, added_italic, added_underline) for O(1) color & leak-free pop.
    let mut span_stack: Vec<(Option<u32>, bool, bool, bool)> = Vec::new();
    let mut block_color: Option<u32> = None;
    let mut class_rules: HashMap<String, CssProps> = HashMap::new();
    let mut cls_buf = [0u8; 64];

    // Cached absence flags guarantee strict O(N) scanning for unclosed skip tags.
    let mut no_close_svg = false;
    let mut no_close_iframe = false;
    let mut no_close_template = false;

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

    let flush = |doc: &mut Document, current: &mut Block, block_color: &mut Option<u32>| {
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
            current.bg = None;
            current.centered = false;
        }
        *block_color = None;
    };

    let push_cell = |row_cells: &mut Vec<TableCell>,
                     cell_text: &mut String,
                     cell_link: &mut Option<String>,
                     cell_is_header: bool| {
        if row_cells.len() < MAX_TABLE_CELLS {
            row_cells.push(TableCell {
                text: cell_text.trim().to_string(),
                link: cell_link.take(),
                is_header: cell_is_header,
            });
        } else {
            cell_link.take();
        }
        cell_text.clear();
    };

    let flush_row = |doc: &mut Document,
                     current: &mut Block,
                     block_color: &mut Option<u32>,
                     row_cells: &mut Vec<TableCell>,
                     row_has_header: bool| {
        if row_cells.iter().any(|c| !c.text.is_empty()) {
            flush(doc, current, block_color);
            current.kind = Kind::TableRow {
                cells: std::mem::take(row_cells),
                is_header: row_has_header,
            };
            flush(doc, current, block_color);
        } else {
            row_cells.clear();
        }
    };

    let bytes = html.as_bytes();
    let mut i = 0;
    let mut text_start = 0;

    while i < bytes.len() {
        if bytes[i] == b'<' {
            // Raw-text and skip modes MUST run before HTML comment handling so literal `<!--`
            // inside <script>/<style>/<title>/ld+json cannot swallow the rest of the page.
            if ld_json_mode {
                let Some(clen) = match_close_tag_at(bytes, i, "script") else {
                    i += 1;
                    continue;
                };
                if text_start < i {
                    append_capped(&mut ld_json_buf, &html[text_start..i], MAX_LD_JSON_BYTES);
                }
                ld_json_mode = false;
                if !ld_json_buf.trim().is_empty() && ld_json_bufs.len() < 6 {
                    ld_json_bufs.push(std::mem::take(&mut ld_json_buf));
                } else {
                    ld_json_buf.clear();
                }
                i += clen;
                text_start = i;
                continue;
            }

            if style_mode {
                let Some(clen) = match_close_tag_at(bytes, i, "style") else {
                    i += 1;
                    continue;
                };
                if text_start < i {
                    append_capped(&mut style_buf, &html[text_start..i], MAX_STYLE_BYTES);
                }
                parse_stylesheet(&style_buf, &mut class_rules);
                style_buf.clear();
                style_mode = false;
                i += clen;
                text_start = i;
                continue;
            }

            if title_mode {
                let Some(clen) = match_close_tag_at(bytes, i, "title") else {
                    i += 1;
                    continue;
                };
                if text_start < i && doc.title.len() < MAX_TITLE_BYTES {
                    let t = decode_cow(&html[text_start..i]);
                    let c = collapse_ws_cow(&t, false);
                    append_capped(&mut doc.title, &c, MAX_TITLE_BYTES);
                }
                doc.title = doc.title.trim().to_string();
                title_mode = false;
                i += clen;
                text_start = i;
                continue;
            }

            if let Some(sk) = skip {
                let Some(clen) = match_close_tag_at(bytes, i, sk.as_str()) else {
                    i += 1;
                    continue;
                };
                skip = None;
                i += clen;
                text_start = i;
                continue;
            }

            if text_start < i && hidden_root.is_none() && doc_text_bytes < MAX_DOC_TEXT_BYTES {
                let raw_chunk = &html[text_start..i];
                let decoded = decode_cow(raw_chunk);
                if in_button {
                    let c = collapse_ws_cow(&decoded, false);
                    doc_text_bytes += append_capped(&mut button_text, &c, MAX_BUTTON_BYTES);
                } else if in_cell {
                    let c = collapse_ws_cow(&decoded, false);
                    let ct = c.trim();
                    if !ct.is_empty() {
                        if !cell_text.is_empty() && cell_text.len() < MAX_CELL_BYTES {
                            cell_text.push(' ');
                            doc_text_bytes += 1;
                        }
                        doc_text_bytes += append_capped(&mut cell_text, ct, MAX_CELL_BYTES);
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
                        let rem = MAX_DOC_TEXT_BYTES.saturating_sub(doc_text_bytes);
                        let owned = take_capped_str(&txt, rem);
                        if !owned.is_empty() {
                            doc_text_bytes += owned.len();
                            let cur_link = links.last().cloned().flatten();
                            let cur_clr = span_stack.last().and_then(|s| s.0).or(block_color);
                            if pre_depth > 0 {
                                current.kind = Kind::CodeBlock;
                            } else if nav_depth > 0 && matches!(current.kind, Kind::Normal) {
                                current.kind = Kind::NavBar;
                            } else if quote_depth > 0 && matches!(current.kind, Kind::Normal) {
                                current.kind = Kind::Blockquote;
                            }
                            current.spans.push(Span {
                                text: owned,
                                link: cur_link,
                                bold: bold_depth > 0 || dt_bold_active,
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

            if let Some((htag, ref mut depth)) = hidden_root {
                if is_close && tag.eq_tag(&htag) {
                    *depth = depth.saturating_sub(1);
                    if *depth == 0 {
                        hidden_root = None;
                    }
                } else if !is_close && !self_closing && !is_void_tag(name) && tag.eq_tag(&htag) {
                    *depth = depth.saturating_add(1);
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
                            if let Some(r) = lookup_class_rule(&class_rules, cls, &mut cls_buf) {
                                elem_css.merge_fallback(r);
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
                    "svg" => {
                        if !self_closing && !no_close_svg {
                            if has_close_tag_ahead(&bytes[i + rel_end + 1..], "svg") {
                                skip = Some(tag);
                            } else {
                                no_close_svg = true;
                            }
                        }
                    }
                    "iframe" => {
                        if !self_closing && !no_close_iframe {
                            if has_close_tag_ahead(&bytes[i + rel_end + 1..], "iframe") {
                                skip = Some(tag);
                            } else {
                                no_close_iframe = true;
                            }
                        }
                    }
                    "template" => {
                        if !self_closing && !no_close_template {
                            if has_close_tag_ahead(&bytes[i + rel_end + 1..], "template") {
                                skip = Some(tag);
                            } else {
                                no_close_template = true;
                            }
                        }
                    }
                    "meta" => {
                        let mname = attr_raw(tag_raw, "name").unwrap_or("");
                        let mprop = attr_raw(tag_raw, "property").unwrap_or("");
                        if let Some(c) = attr(tag_raw, "content") {
                            if mname.eq_ignore_ascii_case("description")
                                && doc.description.is_empty()
                            {
                                doc.description = take_capped_str(&c, MAX_META_BYTES);
                            } else if mprop.eq_ignore_ascii_case("og:title") && og_title.is_empty()
                            {
                                og_title = take_capped_str(&c, MAX_META_BYTES);
                            } else if (mprop.eq_ignore_ascii_case("og:description")
                                || mname.eq_ignore_ascii_case("twitter:description"))
                                && og_desc.is_empty()
                            {
                                og_desc = take_capped_str(&c, MAX_META_BYTES);
                            } else if mprop.eq_ignore_ascii_case("og:image")
                                && og_image.is_empty()
                                && (starts_with_ci_bytes(c.as_bytes(), b"http://")
                                    || starts_with_ci_bytes(c.as_bytes(), b"https://"))
                                && is_usable_img_url(&c)
                            {
                                og_image = take_capped_str(&c, MAX_ATTR_URL_BYTES);
                            }
                        }
                    }
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                        flush(&mut doc, &mut current, &mut block_color);
                        let lvl = name.as_bytes()[1] - b'0';
                        current.kind = Kind::Heading(lvl);
                        current.centered = elem_css.centered;
                        current.bg = elem_css.bg;
                        block_color = elem_css.color;
                    }
                    "p" | "div" | "section" | "article" | "main" | "footer" | "header" | "dl"
                    | "dd" | "details" | "figure" | "aside" | "address" | "table" | "thead"
                    | "tbody" | "tfoot" => {
                        if name == "dd" {
                            dt_bold_active = false;
                        }
                        if nav_depth == 0 && !in_cell {
                            flush(&mut doc, &mut current, &mut block_color);
                            current.kind = if quote_depth > 0 {
                                Kind::Blockquote
                            } else {
                                Kind::Normal
                            };
                            current.centered = elem_css.centered;
                            current.bg = elem_css.bg;
                            block_color = elem_css.color;
                        }
                    }
                    "dt" | "summary" | "caption" => {
                        if nav_depth == 0 && !in_cell {
                            flush(&mut doc, &mut current, &mut block_color);
                            if name == "dt" {
                                dt_bold_active = true;
                            } else {
                                bold_depth = bold_depth.saturating_add(1);
                            }
                        }
                    }
                    "figcaption" => {
                        if nav_depth == 0 && !in_cell {
                            flush(&mut doc, &mut current, &mut block_color);
                            italic_depth = italic_depth.saturating_add(1);
                        }
                    }
                    "picture" => {
                        if !self_closing && picture_depth < MAX_STACK_DEPTH {
                            picture_depth += 1;
                            picture_src = None;
                        }
                    }
                    "source" => {
                        if picture_depth > 0 && picture_src.is_none() {
                            let cand = attr_raw(tag_raw, "srcset")
                                .and_then(|s| best_srcset_url(&decode_cow(s)))
                                .or_else(|| {
                                    attr_raw(tag_raw, "src").and_then(|s| {
                                        let dec = decode_cow(s);
                                        let t = dec.trim();
                                        if is_usable_img_url(t) {
                                            Some(t.to_string())
                                        } else {
                                            None
                                        }
                                    })
                                });
                            if let Some(u) = cand {
                                picture_src = Some(u);
                            }
                        }
                    }
                    "nav" => {
                        flush(&mut doc, &mut current, &mut block_color);
                        nav_depth = nav_depth.saturating_add(1).min(MAX_STACK_DEPTH);
                        current.kind = Kind::NavBar;
                    }
                    "blockquote" => {
                        flush(&mut doc, &mut current, &mut block_color);
                        quote_depth = quote_depth.saturating_add(1).min(MAX_STACK_DEPTH);
                        current.kind = Kind::Blockquote;
                        current.bg = elem_css.bg;
                        block_color = elem_css.color;
                    }
                    "pre" => {
                        flush(&mut doc, &mut current, &mut block_color);
                        pre_depth = pre_depth.saturating_add(1).min(MAX_STACK_DEPTH);
                        current.kind = Kind::CodeBlock;
                    }
                    "ul" => {
                        if nav_depth == 0 && list_stack.len() < MAX_STACK_DEPTH {
                            flush(&mut doc, &mut current, &mut block_color);
                            list_stack.push(None);
                        }
                    }
                    "ol" => {
                        if nav_depth == 0 && list_stack.len() < MAX_STACK_DEPTH {
                            flush(&mut doc, &mut current, &mut block_color);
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
                            flush(&mut doc, &mut current, &mut block_color);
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
                            block_color = elem_css.color;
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
                                flush(&mut doc, &mut current, &mut block_color);
                            }
                        }
                    }
                    "hr" => {
                        flush(&mut doc, &mut current, &mut block_color);
                        current.kind = Kind::HorizontalRule;
                        flush(&mut doc, &mut current, &mut block_color);
                    }
                    "a" => {
                        if links.len() < MAX_STACK_DEPTH {
                            let href = attr(tag_raw, "href").and_then(|h| sanitize_parsed_href(&h));
                            links.push(href);
                        }
                    }
                    "b" | "strong" => bold_depth = bold_depth.saturating_add(1).min(MAX_STACK_DEPTH),
                    "i" | "em" => italic_depth = italic_depth.saturating_add(1).min(MAX_STACK_DEPTH),
                    "code" | "kbd" | "samp" | "tt" => {
                        code_depth = code_depth.saturating_add(1).min(MAX_STACK_DEPTH);
                    }
                    "u" => underline_depth = underline_depth.saturating_add(1).min(MAX_STACK_DEPTH),
                    "span" | "font" => {
                        if span_stack.len() < MAX_STACK_DEPTH {
                            let added_b = elem_css.bold;
                            let added_i = elem_css.italic;
                            let added_u = elem_css.underline;
                            if added_b {
                                bold_depth = bold_depth.saturating_add(1).min(MAX_STACK_DEPTH);
                            }
                            if added_i {
                                italic_depth = italic_depth.saturating_add(1).min(MAX_STACK_DEPTH);
                            }
                            if added_u {
                                underline_depth =
                                    underline_depth.saturating_add(1).min(MAX_STACK_DEPTH);
                            }
                            let c = elem_css
                                .color
                                .or_else(|| attr_raw(tag_raw, "color").and_then(parse_css_color))
                                .or_else(|| span_stack.last().and_then(|s| s.0));
                            span_stack.push((c, added_b, added_i, added_u));
                        }
                    }
                    "img" => {
                        let src = pick_img_src(tag_raw, picture_src.as_deref());
                        let alt = attr(tag_raw, "alt")
                            .map(|a| take_capped_str(&a, MAX_META_BYTES))
                            .unwrap_or_default();
                        let w = attr_raw(tag_raw, "width")
                            .and_then(|v| v.trim_end_matches("px").parse::<u32>().ok());
                        let h = attr_raw(tag_raw, "height")
                            .and_then(|v| v.trim_end_matches("px").parse::<u32>().ok());
                        let is_tracker = w.is_some_and(|x| x <= 2) || h.is_some_and(|y| y <= 2);
                        if !src.is_empty() && !is_tracker && !in_cell {
                            flush(&mut doc, &mut current, &mut block_color);
                            current.kind = Kind::Image {
                                src,
                                alt,
                                width: w,
                                height: h,
                                link: links.last().cloned().flatten(),
                            };
                            flush(&mut doc, &mut current, &mut block_color);
                        } else if !alt.is_empty() && in_cell {
                            doc_text_bytes += append_capped(&mut cell_text, &alt, MAX_CELL_BYTES);
                        }
                    }
                    "tr" => {
                        // Implicitly close any unclosed previous cell/row so content is not dropped.
                        if in_cell {
                            push_cell(&mut row_cells, &mut cell_text, &mut cell_link, cell_is_header);
                            in_cell = false;
                        }
                        if in_table_row {
                            flush_row(
                                &mut doc,
                                &mut current,
                                &mut block_color,
                                &mut row_cells,
                                row_has_header,
                            );
                        }
                        flush(&mut doc, &mut current, &mut block_color);
                        in_table_row = true;
                        row_cells.clear();
                        row_has_header = false;
                    }
                    "td" | "th" => {
                        if in_cell {
                            push_cell(&mut row_cells, &mut cell_text, &mut cell_link, cell_is_header);
                            in_cell = false;
                        }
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
                            let action = attr(tag_raw, "action")
                                .map(|a| take_capped_str(&a, MAX_ATTR_URL_BYTES))
                                .unwrap_or_default();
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
                        let iname = attr(tag_raw, "name")
                            .map(|s| take_capped_str(&s, MAX_META_BYTES))
                            .unwrap_or_default();
                        let ival = attr(tag_raw, "value")
                            .map(|s| take_capped_str(&s, MAX_META_BYTES))
                            .unwrap_or_default();
                        let placeholder = attr(tag_raw, "placeholder")
                            .or_else(|| attr(tag_raw, "aria-label"))
                            .map(|s| take_capped_str(&s, MAX_META_BYTES))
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
                            flush(&mut doc, &mut current, &mut block_color);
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
                            flush(&mut doc, &mut current, &mut block_color);
                        } else if is_text_like {
                            flush(&mut doc, &mut current, &mut block_color);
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
                            flush(&mut doc, &mut current, &mut block_color);
                        }
                    }
                    "textarea" => {
                        if let Some(fid) = active_form {
                            let tname = attr(tag_raw, "name")
                                .map(|s| take_capped_str(&s, MAX_META_BYTES))
                                .unwrap_or_default();
                            let placeholder = attr(tag_raw, "placeholder")
                                .or_else(|| attr(tag_raw, "aria-label"))
                                .map(|s| take_capped_str(&s, MAX_META_BYTES))
                                .unwrap_or_default();
                            flush(&mut doc, &mut current, &mut block_color);
                            current.kind = Kind::FormControl {
                                form_id: fid,
                                kind: ControlKind::TextInput,
                                name: tname,
                                value: String::new(),
                                placeholder,
                            };
                            flush(&mut doc, &mut current, &mut block_color);
                        }
                    }
                    "button" => {
                        let btype = attr_raw(tag_raw, "type").unwrap_or("submit");
                        if btype.eq_ignore_ascii_case("submit") && active_form.is_some() {
                            in_button = true;
                            button_text.clear();
                            button_name = attr(tag_raw, "name")
                                .map(|s| take_capped_str(&s, MAX_META_BYTES))
                                .unwrap_or_default();
                        } else if !self_closing
                            && links.last().and_then(|l| l.as_ref()).is_none()
                            && has_close_tag_ahead(
                                &bytes[i + rel_end + 1..bytes.len().min(i + rel_end + 1 + 4096)],
                                "button",
                            )
                        {
                            skip = Some(tag);
                        }
                    }
                    _ => {}
                }
            } else {
                match name {
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "p" | "div" | "section"
                    | "article" | "main" | "header" | "footer" | "dl" | "dd" | "details"
                    | "figure" | "aside" | "address" | "table" | "thead" | "tbody" | "tfoot" => {
                        if name == "dl" {
                            dt_bold_active = false;
                        }
                        if name == "table" && in_table_row {
                            if in_cell {
                                push_cell(
                                    &mut row_cells,
                                    &mut cell_text,
                                    &mut cell_link,
                                    cell_is_header,
                                );
                                in_cell = false;
                            }
                            flush_row(
                                &mut doc,
                                &mut current,
                                &mut block_color,
                                &mut row_cells,
                                row_has_header,
                            );
                            in_table_row = false;
                        }
                        if nav_depth == 0 && !in_cell {
                            flush(&mut doc, &mut current, &mut block_color);
                        }
                    }
                    "dt" | "summary" | "caption" => {
                        if name == "dt" {
                            dt_bold_active = false;
                        } else {
                            bold_depth = bold_depth.saturating_sub(1);
                        }
                        if nav_depth == 0 && !in_cell {
                            flush(&mut doc, &mut current, &mut block_color);
                        }
                    }
                    "figcaption" => {
                        italic_depth = italic_depth.saturating_sub(1);
                        if nav_depth == 0 && !in_cell {
                            flush(&mut doc, &mut current, &mut block_color);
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
                        flush(&mut doc, &mut current, &mut block_color);
                    }
                    "blockquote" => {
                        quote_depth = quote_depth.saturating_sub(1);
                        flush(&mut doc, &mut current, &mut block_color);
                    }
                    "pre" => {
                        pre_depth = pre_depth.saturating_sub(1);
                        flush(&mut doc, &mut current, &mut block_color);
                    }
                    "ul" | "ol" => {
                        if nav_depth == 0 {
                            flush(&mut doc, &mut current, &mut block_color);
                            list_stack.pop();
                        }
                    }
                    "li" => {
                        if nav_depth == 0 && !in_cell {
                            flush(&mut doc, &mut current, &mut block_color);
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
                        if let Some((_, added_b, added_i, added_u)) = span_stack.pop() {
                            if added_b {
                                bold_depth = bold_depth.saturating_sub(1);
                            }
                            if added_i {
                                italic_depth = italic_depth.saturating_sub(1);
                            }
                            if added_u {
                                underline_depth = underline_depth.saturating_sub(1);
                            }
                        }
                    }
                    "td" | "th" => {
                        if in_cell {
                            push_cell(
                                &mut row_cells,
                                &mut cell_text,
                                &mut cell_link,
                                cell_is_header,
                            );
                            in_cell = false;
                        }
                    }
                    "tr" => {
                        if in_table_row {
                            if in_cell {
                                push_cell(
                                    &mut row_cells,
                                    &mut cell_text,
                                    &mut cell_link,
                                    cell_is_header,
                                );
                                in_cell = false;
                            }
                            flush_row(
                                &mut doc,
                                &mut current,
                                &mut block_color,
                                &mut row_cells,
                                row_has_header,
                            );
                            in_table_row = false;
                        }
                    }
                    "button" => {
                        if in_button {
                            in_button = false;
                            if let Some(fid) = active_form {
                                let label = button_text.trim().to_string();
                                flush(&mut doc, &mut current, &mut block_color);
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
                                flush(&mut doc, &mut current, &mut block_color);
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

    if in_table_row {
        if in_cell {
            push_cell(&mut row_cells, &mut cell_text, &mut cell_link, cell_is_header);
        }
        flush_row(
            &mut doc,
            &mut current,
            &mut block_color,
            &mut row_cells,
            row_has_header,
        );
    }

    if text_start < bytes.len()
        && !title_mode
        && !style_mode
        && !ld_json_mode
        && skip.is_none()
        && hidden_root.is_none()
        && doc_text_bytes < MAX_DOC_TEXT_BYTES
    {
        let dec = decode_cow(&html[text_start..]);
        let txt = collapse_ws_cow(&dec, pre_depth > 0);
        if !txt.trim().is_empty() && current.spans.len() < MAX_SPANS_PER_BLOCK {
            let rem = MAX_DOC_TEXT_BYTES.saturating_sub(doc_text_bytes);
            let owned = take_capped_str(&txt, rem);
            if !owned.is_empty() {
                current.spans.push(Span {
                    text: owned,
                    link: links.last().cloned().flatten(),
                    ..Default::default()
                });
            }
        }
    }
    flush(&mut doc, &mut current, &mut block_color);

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
            decode("Clean &ldquo;world&rdquo; &copy; 2026 &mdash; &eacute; &#151; &#0; a&#x202E;b &shy;c &le;"),
            "Clean “world” © 2026 — é — \u{FFFD} ab c ≤"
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

    #[test]
    fn hostile_utf8_attrs_bold_leak_comments_and_hrefs() {
        // Multibyte UTF-8 at exact old panic offsets must never panic.
        assert_eq!(css::parse_css_color("aa€)"), None);
        assert_eq!(css::parse_css_color("éééééé"), None);
        assert!(is_usable_img_url("x€€"));
        assert!(!is_usable_img_url("https://example.com/a.webp"));
        assert!(!is_usable_img_url("https://example.com/a.avif"));
        assert_eq!(
            best_srcset_url("https://e.com/big.jpg 2000w, https://e.com/opt.webp 700w, https://e.com/good.jpg 720w"),
            Some("https://e.com/good.jpg".into())
        );

        let raw = r#"
        <html>
          <head><script>var s = "<!-- not an html comment";</script></head>
          <body>
            <div title="Show hidden menu">Not hidden!</div>
            <a title="href=https://evil.example" href="https://real.example">Link</a>
            <a href="javascript:alert(1)">BadJS</a>
            <a href="action:clear_all_site_data">BadAct</a>
            <p><span style="font-weight:bold">Bolded</span> Normal</p>
            <table>
              <tr><td>A<td>B
              <tr><td>C<td>D
            </table>
          </body>
        </html>"#;
        let doc = parse(raw);
        let spans: Vec<&Span> = doc.blocks.iter().flat_map(|b| b.spans.iter()).collect();
        assert!(spans.iter().any(|s| s.text.contains("Not hidden!")));
        assert!(spans.iter().any(|s| s.link.as_deref() == Some("https://real.example")));
        assert!(!spans.iter().any(|s| s.link.as_deref() == Some("https://evil.example")));
        assert!(!spans.iter().any(|s| s.link.as_deref() == Some("javascript:alert(1)")));
        assert!(!spans.iter().any(|s| s.link.as_deref() == Some("action:clear_all_site_data")));
        let normal = spans.iter().find(|s| s.text.contains("Normal")).unwrap();
        assert!(!normal.bold, "bold leaked past </span>");
        let rows: Vec<_> = doc
            .blocks
            .iter()
            .filter_map(|b| match &b.kind {
                Kind::TableRow { cells, .. } => Some(cells),
                _ => None,
            })
            .collect();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].len(), 2);
        assert_eq!(rows[1].len(), 2);

        // Contrast helper keeps dark-on-dark readable.
        let adj = ensure_contrast(crate::theme::rgb(10, 10, 10), crate::theme::rgb(20, 22, 27));
        assert!((adj & 0xFF) > 120);
    }

    #[test]
    fn unclosed_svg_and_deep_nesting_stay_linear_and_capped() {
        let mut svg_spam = String::new();
        for _ in 0..20_000 {
            svg_spam.push_str("<svg>");
        }
        let start = std::time::Instant::now();
        let _ = parse(&svg_spam);
        assert!(start.elapsed().as_millis() < 500);

        let nested = format!("{}hi{}", "<a href=\"https://ok.test\">".repeat(10_000), "</a>".repeat(10_000));
        let start2 = std::time::Instant::now();
        let doc = parse(&nested);
        assert!(start2.elapsed().as_millis() < 500);
        assert!(!doc.blocks.is_empty());
    }
}
