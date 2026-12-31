//! **Experimental** HTML-subset frontend (feature `html`): parses markup into a
//! small tree and renders it through [`Ui`] widgets into the same arena as the
//! Rust frontend. Quarantined from default features while desktop and embedded
//! targets stabilize.
//!
//! Supported: div/span/p/section/main/header/footer/ul/li/label/body/html
//! containers, button, input (text + checkbox), img, h1–h6, br, hr, text
//! with entities, and inline `style` for width, height, background,
//! color, flex-direction, gap, padding, margin, font-size. `<style>`
//! blocks (and `<link rel="stylesheet">` via an app-supplied loader on
//! [`HtmlState`]) add rules with tag/class/id/universal simple selectors,
//! compound selectors, descendant, child and sibling combinators,
//! `(ids, classes, tags)` specificity cascade into inline precedence,
//! inherited color/font-size, and viewport width media queries.
//! Unknown tags render as transparent containers over their children.

use crate::ui::Ui;
use crate::widget::Button;
use irui_core::core::{Color, Direction, Edges, FastMap, Style, TextAlign};
use std::fmt::Write as _;

/// One parsed HTML node.
#[derive(Debug, Clone, PartialEq)]
pub enum HtmlNode {
    /// An element with its children.
    Element(Element),
    /// A text node, with entities decoded.
    Text(String),
}

/// An HTML element: lowercased tag, attributes in source order, children.
#[derive(Debug, Clone, PartialEq)]
pub struct Element {
    /// Tag name, lowercased.
    pub tag: String,
    /// Attributes as `(name, value)`, in source order.
    pub attrs: Vec<(String, String)>,
    /// Child nodes.
    pub children: Vec<HtmlNode>,
}
impl Element {
    /// The value of attribute `name`, if present.
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
    /// Descendant text joined with single spaces (button/heading labels).
    pub fn text_content(&self) -> String {
        fn collect(node: &HtmlNode, out: &mut Vec<String>) {
            match node {
                HtmlNode::Text(t) => out.push(t.clone()),
                HtmlNode::Element(el) => el.children.iter().for_each(|c| collect(c, out)),
            }
        }
        let mut parts = Vec::new();
        self.children.iter().for_each(|c| collect(c, &mut parts));
        parts.join(" ")
    }
}

const VOID_TAGS: [&str; 6] = ["input", "img", "br", "hr", "meta", "link"];

struct Scanner<'a> {
    src: &'a str,
    pos: usize,
}
impl<'a> Scanner<'a> {
    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }
    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }
    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += c.len_utf8();
        Some(c)
    }
    fn eat(&mut self, p: &str) -> bool {
        self.rest()
            .starts_with(p)
            .then(|| self.pos += p.len())
            .is_some()
    }
    fn skip_ws(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.bump();
        }
    }
    fn take_while(&mut self, keep: impl Fn(char) -> bool) -> &'a str {
        let s = self.pos;
        while self.peek().is_some_and(&keep) {
            self.bump();
        }
        &self.src[s..self.pos]
    }
    fn take_tag_name(&mut self) -> String {
        self.take_while(|c| c.is_ascii_alphanumeric() || c == '-')
            .to_ascii_lowercase()
    }
}

fn decode_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    let (mut out, mut parts) = (String::with_capacity(text.len()), text.split('&'));
    out.push_str(parts.next().unwrap_or_default());
    for part in parts {
        if let Some((e, tail)) = part.split_once(';') {
            let ch = match e {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => e
                    .strip_prefix("#x")
                    .and_then(|h| u32::from_str_radix(h, 16).ok())
                    .or_else(|| e.strip_prefix('#').and_then(|d| d.parse().ok()))
                    .and_then(char::from_u32),
            };
            if let Some(c) = ch {
                out.push(c);
                out.push_str(tail);
                continue;
            }
        }
        out.push('&');
        out.push_str(part);
    }
    out
}

/// Why [`parse`] rejected its input, and the byte offset where it stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlError {
    message: String,
    offset: usize,
}

impl HtmlError {
    fn new(offset: usize, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            offset,
        }
    }

    /// Byte offset into the input where parsing stopped.
    pub fn offset(&self) -> usize {
        self.offset
    }

    /// What was wrong, without the offset, such as `unclosed <div>`.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl std::fmt::Display for HtmlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} at byte {}", self.message, self.offset)
    }
}

impl std::error::Error for HtmlError {}

/// Deepest element nesting [`parse`] accepts: rendering walks the tree
/// recursively, so unbounded input would overflow the stack.
pub const MAX_DEPTH: usize = 256;

/// Parse HTML (subset above) into nodes. Whitespace-only text between
/// elements is dropped; other text is trimmed. Mismatched or unclosed
/// tags, and elements nested deeper than [`MAX_DEPTH`], are errors naming
/// the byte offset.
pub fn parse(html: &str) -> Result<Vec<HtmlNode>, HtmlError> {
    let mut scan = Scanner { src: html, pos: 0 };
    let mut stack = vec![Element {
        tag: String::new(),
        attrs: Vec::new(),
        children: Vec::new(),
    }];
    let push_child = |stack: &mut [Element], node: HtmlNode| {
        stack.last_mut().unwrap().children.push(node);
    };
    while scan.peek().is_some() {
        if scan.eat("<!--") {
            let end = scan
                .rest()
                .find("-->")
                .ok_or_else(|| HtmlError::new(scan.pos, "unterminated comment"))?;
            scan.pos += end + 3;
        } else if scan.rest().starts_with("<!") || scan.rest().starts_with("<?") {
            let end = scan
                .rest()
                .find('>')
                .ok_or_else(|| HtmlError::new(scan.pos, "unterminated markup"))?;
            scan.pos += end + 1;
        } else if scan.eat("</") {
            let name = scan.take_tag_name();
            scan.skip_ws();
            if !scan.eat(">") {
                return Err(HtmlError::new(
                    scan.pos,
                    format!("malformed closing tag </{name}>"),
                ));
            }
            if stack.len() <= 1 {
                return Err(HtmlError::new(
                    scan.pos,
                    format!("closing </{name}> with no open element"),
                ));
            }
            let open = stack.pop().unwrap();
            if open.tag != name {
                return Err(HtmlError::new(
                    scan.pos,
                    format!("mismatched closing </{name}> for <{}>", open.tag),
                ));
            }
            push_child(&mut stack, HtmlNode::Element(open));
        } else if scan.eat("<") {
            let name = scan.take_tag_name();
            if name.is_empty() {
                return Err(HtmlError::new(scan.pos, "malformed tag"));
            }
            let (mut attrs, mut self_closing) = (Vec::new(), false);
            loop {
                scan.skip_ws();
                if scan.eat(">") {
                    break;
                }
                if scan.eat("/>") {
                    self_closing = true;
                    break;
                }
                if scan.peek().is_none() {
                    return Err(HtmlError::new(scan.pos, format!("unterminated <{name}>")));
                }
                let key = scan
                    .take_while(|c| !c.is_whitespace() && !matches!(c, '=' | '>' | '/'))
                    .to_ascii_lowercase();
                if key.is_empty() {
                    return Err(HtmlError::new(
                        scan.pos,
                        format!("malformed attribute in <{name}>"),
                    ));
                }
                scan.skip_ws();
                let val = if scan.eat("=") {
                    scan.skip_ws();
                    match scan.peek() {
                        Some(q @ ('"' | '\'')) => {
                            scan.bump();
                            let start = scan.pos;
                            let end = scan.rest().find(q).ok_or_else(|| {
                                HtmlError::new(start, format!("unterminated attribute in <{name}>"))
                            })?;
                            scan.pos += end + 1;
                            decode_entities(&scan.src[start..start + end])
                        }
                        _ => decode_entities(scan.take_while(|c| !c.is_whitespace() && c != '>')),
                    }
                } else {
                    String::new()
                };
                attrs.push((key, val));
            }
            let mut el = Element {
                tag: name.clone(),
                attrs,
                children: Vec::new(),
            };
            if self_closing || VOID_TAGS.contains(&name.as_str()) {
                push_child(&mut stack, HtmlNode::Element(el));
            } else {
                if name == "style" {
                    let rest = scan.rest();
                    let end = rest
                        .match_indices('<')
                        .map(|(i, _)| i)
                        .find(|&i| {
                            let c = &rest[i..];
                            c.get(..7)
                                .is_some_and(|t| t.eq_ignore_ascii_case("</style"))
                                && c[7..].starts_with(|ch: char| ch == '>' || ch.is_whitespace())
                        })
                        .ok_or_else(|| HtmlError::new(html.len(), "unclosed <style>"))?;
                    let css = rest[..end].trim();
                    if !css.is_empty() {
                        el.children.push(HtmlNode::Text(css.to_owned()));
                    }
                    scan.pos += end;
                }
                if stack.len() > MAX_DEPTH {
                    return Err(HtmlError::new(
                        scan.pos,
                        format!("elements nested deeper than {MAX_DEPTH}"),
                    ));
                }
                stack.push(el);
            }
        } else {
            let text = decode_entities(scan.take_while(|c| c != '<'));
            if !text.trim().is_empty() {
                push_child(&mut stack, HtmlNode::Text(text.trim().to_owned()));
            }
        }
    }
    if stack.len() > 1 {
        let tag = &stack.last().unwrap().tag;
        return Err(HtmlError::new(html.len(), format!("unclosed <{tag}>")));
    }
    Ok(stack.pop().unwrap().children)
}

fn parse_length(v: &str) -> Option<f32> {
    let t = v.trim();
    t.strip_suffix("px")
        .unwrap_or(t)
        .trim()
        .parse()
        .ok()
        .filter(|n: &f32| n.is_finite())
}

fn parse_color(v: &str) -> Option<Color> {
    let v = v.trim().to_ascii_lowercase();
    let named = match v.as_str() {
        "black" => Some(0x000000),
        "white" => Some(0xffffff),
        "red" => Some(0xff0000),
        "green" => Some(0x008000),
        "blue" => Some(0x0000ff),
        "gray" | "grey" => Some(0x808080),
        _ => None,
    };
    if let Some(rgb) = named {
        return Some(Color::from_hex(rgb));
    }
    let hex = v.strip_prefix('#')?;
    if hex.len() == 3 {
        let mut rgb = 0u32;
        for ch in hex.chars() {
            rgb = (rgb << 8) | (ch.to_digit(16)? * 17);
        }
        return Some(Color::from_hex(rgb));
    }
    (hex.len() == 6)
        .then(|| u32::from_str_radix(hex, 16).ok().map(Color::from_hex))
        .flatten()
}

/// One simple selector from a stylesheet: tag name, `.class`, `#id`, `*`.
#[derive(Debug, Clone, PartialEq)]
enum SimpleSelector {
    Tag(String),
    Class(String),
    Id(String),
    Universal,
}
#[derive(Debug, Clone, Copy, PartialEq)]
enum Combinator {
    /// First part of a complex selector (no leftward constraint).
    Root,
    Descendant,
    Child,
    AdjacentSibling,
    GeneralSibling,
}
/// A complex selector: parts left-to-right, each (combinator-to-left,
/// compound) where a compound is one or more simple selectors that must
/// ALL match the same element (`div.hot`, `.a.b`, `#id.class`).
#[derive(Debug, Clone, PartialEq)]
struct ComplexSelector {
    parts: Vec<(Combinator, Vec<SimpleSelector>)>,
}
impl ComplexSelector {
    /// CSS specificity `(ids, classes, tags)` summed over all simples.
    fn specificity(&self) -> (u32, u32, u32) {
        self.parts
            .iter()
            .flat_map(|(_, c)| c)
            .fold((0, 0, 0), |(i, c, t), s| match s {
                SimpleSelector::Id(_) => (i + 1, c, t),
                SimpleSelector::Class(_) => (i, c + 1, t),
                SimpleSelector::Tag(_) => (i, c, t + 1),
                SimpleSelector::Universal => (i, c, t),
            })
    }
}

#[derive(Debug, Clone)]
struct CssRule {
    selector: ComplexSelector,
    /// `(property, value)` pairs in source order, property lowercased.
    decls: Vec<(String, String)>,
    /// `@media` conditions this rule is gated on, if any.
    media: Option<MediaQuery>,
}

fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

fn split_selector_name(s: &str) -> Option<(&str, &str)> {
    let end = s.find(['.', '#']).unwrap_or(s.len());
    valid_name(&s[..end]).then_some((&s[..end], &s[end..]))
}

fn parse_simple_selector(mut rest: &str) -> Option<Vec<SimpleSelector>> {
    let mut parts = Vec::new();
    if let Some(s) = rest.strip_prefix('*') {
        parts.push(SimpleSelector::Universal);
        rest = s;
    } else if !rest.starts_with(['.', '#']) {
        let (tag, tail) = split_selector_name(rest)?;
        parts.push(SimpleSelector::Tag(tag.to_ascii_lowercase()));
        rest = tail;
    }
    while !rest.is_empty() {
        let is_class = rest.starts_with('.');
        let (seg, tail) = split_selector_name(rest.strip_prefix(['.', '#'])?)?;
        parts.push(if is_class {
            SimpleSelector::Class(seg.to_owned())
        } else {
            SimpleSelector::Id(seg.to_owned())
        });
        rest = tail;
    }
    (!parts.is_empty()).then_some(parts)
}

/// Parse one complex selector (`div .hot > span`); `None` if any part
/// is empty or not a supported simple selector.
fn parse_selector(raw: &str) -> Option<ComplexSelector> {
    let mut spaced = String::with_capacity(raw.len() + 8);
    for c in raw.chars() {
        if matches!(c, '>' | '+' | '~') {
            let _ = write!(spaced, " {c} ");
        } else {
            spaced.push(c);
        }
    }
    let (mut parts, mut pending) = (Vec::new(), None);
    for tok in spaced.split_whitespace() {
        match tok {
            ">" | "+" | "~" => {
                if parts.is_empty() || pending.is_some() {
                    return None;
                }
                pending = Some(match tok {
                    ">" => Combinator::Child,
                    "+" => Combinator::AdjacentSibling,
                    _ => Combinator::GeneralSibling,
                });
            }
            s => {
                let comb = pending.take().unwrap_or(if parts.is_empty() {
                    Combinator::Root
                } else {
                    Combinator::Descendant
                });
                parts.push((comb, parse_simple_selector(s)?));
            }
        }
    }
    (pending.is_none() && !parts.is_empty()).then_some(ComplexSelector { parts })
}

fn parse_decls(raw: &str) -> Vec<(String, String)> {
    raw.split(';')
        .filter_map(|d| d.split_once(':'))
        .map(|(p, v)| (p.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect()
}

/// Width conditions from an `@media` query. Neither bound present
/// never happens (parsing requires at least one feature).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct MediaQuery {
    min_width: Option<f32>,
    max_width: Option<f32>,
}
impl MediaQuery {
    fn matches(&self, width: Option<f32>) -> bool {
        match width {
            None => self.min_width.is_none() && self.max_width.is_none(),
            Some(w) => {
                self.min_width.is_none_or(|m| w >= m) && self.max_width.is_none_or(|m| w <= m)
            }
        }
    }
    fn merged(self, o: Self) -> Self {
        Self {
            min_width: [self.min_width, o.min_width]
                .into_iter()
                .flatten()
                .reduce(f32::max),
            max_width: [self.max_width, o.max_width]
                .into_iter()
                .flatten()
                .reduce(f32::min),
        }
    }
}

/// Parse `(min-width: Npx) and (max-width: Mpx)` conjunctions.
/// Any unsupported feature or malformed part rejects the whole query.
fn parse_media_query(raw: &str) -> Option<MediaQuery> {
    let lowered = raw.trim().to_ascii_lowercase();
    let (mut rest, mut q) = (lowered.as_str(), MediaQuery::default());
    loop {
        let (inner, tail) = rest.strip_prefix('(')?.split_once(')')?;
        let (name, val) = inner.split_once(':')?;
        let px = parse_length(val)?;
        match name.trim() {
            "min-width" => q.min_width = Some(q.min_width.map_or(px, |m| m.max(px))),
            "max-width" => q.max_width = Some(q.max_width.map_or(px, |m| m.min(px))),
            _ => return None,
        }
        let tail = tail.trim_start();
        if tail.is_empty() {
            return Some(q);
        }
        let (op, next) = tail.split_once(char::is_whitespace)?;
        if op != "and" {
            return None;
        }
        rest = next.trim_start();
    }
}

/// Parse a stylesheet body (`selector { decls }` rules, comma-separated
/// selector lists, `@media` blocks nested to any depth). Unsupported
/// at-rules and malformed rules are skipped.
fn parse_css(css: &str) -> Vec<CssRule> {
    let (mut stripped, mut rest) = (String::with_capacity(css.len()), css);
    while let Some(s) = rest.find("/*") {
        stripped.push_str(&rest[..s]);
        rest = rest[s + 2..].find("*/").map_or("", |e| &rest[s + 4 + e..]);
    }
    stripped.push_str(rest);
    let mut rules = Vec::new();
    parse_css_block(&stripped, None, &mut rules);
    rules
}

fn parse_css_block(mut rest: &str, media: Option<MediaQuery>, out: &mut Vec<CssRule>) {
    while let Some(open) = rest.find(['{', ';']) {
        if rest.as_bytes()[open] == b';' {
            rest = &rest[open + 1..];
            continue;
        }
        let prelude = rest[..open].trim();
        let (mut depth, mut close) = (0i32, None);
        for (i, b) in rest.bytes().enumerate().skip(open) {
            if b == b'{' {
                depth += 1;
            } else if b == b'}' {
                depth -= 1;
                if depth == 0 {
                    close = Some(i);
                    break;
                }
            }
        }
        let Some(close) = close else { return };
        let body = &rest[open + 1..close];
        if prelude
            .get(..6)
            .is_some_and(|n| n.eq_ignore_ascii_case("@media"))
        {
            if let Some(q) = parse_media_query(&prelude[6..]) {
                parse_css_block(body, Some(media.map_or(q, |p| p.merged(q))), out);
            }
        } else if !prelude.starts_with('@') {
            let decls = parse_decls(body);
            for raw in prelude.split(',') {
                if let Some(selector) = parse_selector(raw.trim()) {
                    out.push(CssRule {
                        selector,
                        decls: decls.clone(),
                        media,
                    });
                }
            }
        }
        rest = &rest[close + 1..];
    }
}

fn collect_stylesheets(nodes: &[HtmlNode], out: &mut Vec<CssRule>, state: &mut HtmlState) {
    for node in nodes {
        let HtmlNode::Element(el) = node else {
            continue;
        };
        if el.tag == "style" {
            out.extend(parse_css(&el.text_content()));
        } else if el.tag == "link"
            && el.attr("rel").is_some_and(|r| {
                r.split_whitespace()
                    .any(|t| t.eq_ignore_ascii_case("stylesheet"))
            })
        {
            if let Some(href) = el.attr("href") {
                out.extend(state.load_stylesheet(href));
            }
        }
        collect_stylesheets(&el.children, out, state);
    }
}

#[derive(Clone, Copy)]
struct ElementPosition<'a> {
    element: &'a Element,
    prev_siblings: &'a [HtmlNode],
}

/// Why a partial selector match failed, so combinators do not retry work
/// that cannot succeed. Without it `div div div p` backtracks exponentially
/// in the nesting depth.
#[derive(Clone, Copy, PartialEq)]
enum Match {
    Yes,
    No,
    /// Ran out of earlier siblings.
    NoSibling,
    /// Ran out of ancestors: no other starting point can do better.
    NoAncestor,
}

fn matches_from(
    parts: &[(Combinator, Vec<SimpleSelector>)],
    idx: usize,
    pos: ElementPosition<'_>,
    anc: &[ElementPosition<'_>],
) -> Match {
    let ok = parts[idx].1.iter().all(|s| match s {
        SimpleSelector::Universal => true,
        SimpleSelector::Tag(t) => pos.element.tag == *t,
        SimpleSelector::Class(c) => pos
            .element
            .attr("class")
            .is_some_and(|cs| cs.split_whitespace().any(|w| w == *c)),
        SimpleSelector::Id(id) => pos.element.attr("id") == Some(id.as_str()),
    });
    if !ok {
        return Match::No;
    }
    if idx == 0 {
        return Match::Yes;
    }
    match parts[idx].0 {
        Combinator::Child => anc.split_last().map_or(Match::NoAncestor, |(p, a)| {
            matches_from(parts, idx - 1, *p, a)
        }),
        Combinator::Descendant => {
            for (i, a) in anc.iter().enumerate().rev() {
                let found = matches_from(parts, idx - 1, *a, &anc[..i]);
                if matches!(found, Match::Yes | Match::NoAncestor) {
                    return found;
                }
            }
            Match::NoAncestor
        }
        Combinator::AdjacentSibling | Combinator::GeneralSibling => {
            for (i, sib) in pos.prev_siblings.iter().enumerate().rev() {
                let HtmlNode::Element(element) = sib else {
                    continue;
                };
                let found = matches_from(
                    parts,
                    idx - 1,
                    ElementPosition {
                        element,
                        prev_siblings: &pos.prev_siblings[..i],
                    },
                    anc,
                );
                if parts[idx].0 == Combinator::AdjacentSibling || found != Match::No {
                    return found;
                }
            }
            Match::NoSibling
        }
        Combinator::Root => Match::Yes,
    }
}

/// Apply declarations; returns which inherited-capable properties were set.
fn apply_decls(s: &mut Style, decls: &[(String, String)]) -> (bool, bool) {
    let (mut fg, mut font) = (false, false);
    for (p, val) in decls {
        let v = val.as_str();
        match p.as_str() {
            "width" | "height" => {
                let slot = if p == "width" {
                    &mut s.width
                } else {
                    &mut s.height
                };
                if v.eq_ignore_ascii_case("auto") {
                    *slot = None;
                } else if let Some(px) = parse_length(v) {
                    *slot = Some(px);
                }
            }
            "background" | "background-color" => {
                if v.eq_ignore_ascii_case("transparent")
                    || (p == "background" && v.eq_ignore_ascii_case("none"))
                {
                    s.bg = None;
                } else if let Some(c) = parse_color(v) {
                    s.bg = Some(c);
                }
            }
            "color" => {
                if let Some(c) = parse_color(v) {
                    s.fg = c;
                    fg = true;
                }
            }
            "flex-direction" => {
                if v.eq_ignore_ascii_case("row") {
                    s.direction = Direction::Row;
                } else if v.eq_ignore_ascii_case("column") {
                    s.direction = Direction::Column;
                }
            }
            "gap" => s.gap = parse_length(v).unwrap_or(s.gap),
            p @ ("padding" | "margin") => {
                if let Some(n) = parse_length(v) {
                    if p == "padding" {
                        s.padding = Edges::all(n);
                    } else {
                        s.margin = Edges::all(n);
                    }
                }
            }
            "font-size" => {
                if let Some(f) = parse_length(v) {
                    s.font_size = f;
                    font = true;
                }
            }
            "text-align" => {
                let align = match v.to_ascii_lowercase().as_str() {
                    "left" | "start" => Some(TextAlign::Start),
                    "center" => Some(TextAlign::Center),
                    "right" | "end" => Some(TextAlign::End),
                    _ => None,
                };
                s.text.align = align.unwrap_or(s.text.align);
            }
            "text-decoration" | "text-decoration-line" => {
                let has = |name| v.split_whitespace().any(|w| w.eq_ignore_ascii_case(name));
                s.text.underline = has("underline");
                s.text.strikethrough = has("line-through");
            }
            "text-overflow" => s.text.ellipsis = v.eq_ignore_ascii_case("ellipsis"),
            _ => {}
        }
    }
    (fg, font)
}

/// Cascaded style for `element`: matching rules in ascending
/// `(specificity, source order)`, then the inline `style` attribute —
/// later declarations overwrite per property. Unset `color`/`font-size`
/// inherit from the parent's computed style.
fn style_from(
    pos: ElementPosition<'_>,
    rules: &[CssRule],
    anc: &[ElementPosition<'_>],
    parent: &Style,
) -> Style {
    let mut style = Style::default();
    if pos.element.tag == "hr" {
        style.height = Some(1.0);
    }
    let (mut fg_set, mut font_set) = (false, false);
    // Alignment is inherited unless a rule below sets it.
    style.text.align = parent.text.align;
    for rule in rules {
        if matches_from(
            &rule.selector.parts,
            rule.selector.parts.len() - 1,
            pos,
            anc,
        ) == Match::Yes
        {
            let (fg, font) = apply_decls(&mut style, &rule.decls);
            fg_set |= fg;
            font_set |= font;
        }
    }
    if let Some(raw) = pos.element.attr("style") {
        let (fg, font) = apply_decls(&mut style, &parse_decls(raw));
        fg_set |= fg;
        font_set |= font;
    }
    if !fg_set {
        style.fg = parent.fg;
    }
    // As in CSS, a parent's line also runs under its children's text.
    style.text.underline |= parent.text.underline;
    style.text.strikethrough |= parent.text.strikethrough;
    if !font_set {
        style.font_size = match pos.element.tag.as_str() {
            "h1" => 28.0,
            "h2" => 22.0,
            "h3" => 18.0,
            "h4" => 16.0,
            "h5" | "h6" => 14.0,
            _ => parent.font_size,
        };
    }
    style
}

type StylesheetLoader = Box<dyn Fn(&str) -> Option<String>>;

/// Interactive state owned by the app across frames, keyed by structural
/// path (`"0/2"` = third child of the first root node).
#[derive(Default)]
pub struct HtmlState {
    inputs: FastMap<String, String>,
    checks: FastMap<String, bool>,
    clicks: Vec<String>,
    stylesheet_loader: Option<StylesheetLoader>,
    sheet_cache: FastMap<String, Vec<CssRule>>,
    media_width: Option<f32>,
}

impl HtmlState {
    /// Empty state: no inputs, checks or clicks.
    pub fn new() -> Self {
        Self::default()
    }
    /// Install the external-stylesheet loader: given an `href` from
    /// `<link rel="stylesheet">`, return the CSS text (or `None` to
    /// skip). Results are parsed once and cached per href; the frontend
    /// itself performs no IO. Installing a loader clears the cache.
    pub fn set_stylesheet_loader(&mut self, loader: impl Fn(&str) -> Option<String> + 'static) {
        self.stylesheet_loader = Some(Box::new(loader));
        self.clear_stylesheet_cache();
    }
    /// Drop cached external stylesheets (next render re-loads them).
    pub fn clear_stylesheet_cache(&mut self) {
        self.sheet_cache.clear();
    }
    /// Set the viewport width `@media` width queries evaluate against
    /// (`None` = unknown: width features never match).
    pub fn set_media_width(&mut self, width: Option<f32>) {
        self.media_width = width;
    }
    /// Paths of the buttons clicked since the last call, oldest first.
    pub fn take_clicks(&mut self) -> Vec<String> {
        core::mem::take(&mut self.clicks)
    }
    /// The persisted buffer for the text input at `path` (created empty).
    pub fn text_input_mut(&mut self, path: &str) -> &mut String {
        self.inputs.entry(path.to_owned()).or_default()
    }
    /// Whether the checkbox at `path` is checked (unchecked if never seen).
    pub fn checkbox(&self, path: &str) -> bool {
        self.checks.get(path).copied().unwrap_or(false)
    }

    fn load_stylesheet(&mut self, href: &str) -> Vec<CssRule> {
        if let Some(cached) = self.sheet_cache.get(href) {
            return cached.clone();
        }
        let rules = self
            .stylesheet_loader
            .as_ref()
            .and_then(|l| l(href))
            .map(|c| parse_css(&c))
            .unwrap_or_default();
        self.sheet_cache.insert(href.to_owned(), rules.clone());
        rules
    }
    /// Render the tree into `ui`. Read this frame's button activations
    /// with [`take_clicks`](HtmlState::take_clicks) after rendering.
    pub fn render<M>(&mut self, ui: &mut Ui<'_, M>, nodes: &[HtmlNode]) {
        self.clicks.clear();
        let mut rules = Vec::new();
        collect_stylesheets(nodes, &mut rules, self);
        rules.retain(|r| r.media.is_none_or(|m| m.matches(self.media_width)));
        rules.sort_by_cached_key(|r| r.selector.specificity());
        let mut ctx = RenderCtx {
            rules: &rules,
            ancestors: Vec::new(),
            parent_style: Style::default(),
        };
        render_nodes(ui, self, nodes, &mut String::new(), &mut ctx);
    }
}

struct RenderCtx<'a> {
    rules: &'a [CssRule],
    ancestors: Vec<ElementPosition<'a>>,
    parent_style: Style,
}

fn render_nodes<'a, M>(
    ui: &mut Ui<'_, M>,
    state: &mut HtmlState,
    nodes: &'a [HtmlNode],
    path: &mut String,
    ctx: &mut RenderCtx<'a>,
) {
    let len = path.len();
    for (i, node) in nodes.iter().enumerate() {
        let _ = write!(path, "/{i}");
        match node {
            HtmlNode::Text(t) => ui.label_styled(
                t,
                Style {
                    fg: ctx.parent_style.fg,
                    font_size: ctx.parent_style.font_size,
                    text: ctx.parent_style.text,
                    ..Style::default()
                },
            ),
            HtmlNode::Element(element) => render_element(
                ui,
                state,
                ElementPosition {
                    element,
                    prev_siblings: &nodes[..i],
                },
                path,
                ctx,
            ),
        }
        path.truncate(len);
    }
}

fn render_element<'a, M>(
    ui: &mut Ui<'_, M>,
    state: &mut HtmlState,
    pos: ElementPosition<'a>,
    path: &mut String,
    ctx: &mut RenderCtx<'a>,
) {
    let el = pos.element;
    if matches!(el.tag.as_str(), "style" | "link") {
        return;
    }
    let style = style_from(pos, ctx.rules, &ctx.ancestors, &ctx.parent_style);
    match el.tag.as_str() {
        "button" => {
            if ui
                .add(Button::new(el.text_content()).style(style))
                .clicked()
            {
                state.clicks.push(path.to_owned());
            }
        }
        "input" => {
            if el
                .attr("type")
                .unwrap_or("text")
                .eq_ignore_ascii_case("checkbox")
            {
                let checked = state
                    .checks
                    .entry(path.to_owned())
                    .or_insert_with(|| el.attr("checked").is_some());
                ui.checkbox_styled(checked, el.attr("value").unwrap_or(""), style);
            } else {
                let buf = state
                    .inputs
                    .entry(path.to_owned())
                    .or_insert_with(|| el.attr("value").unwrap_or("").to_owned());
                ui.text_input(buf, el.attr("placeholder").unwrap_or(""), style);
            }
        }
        "img" => ui.image(el.attr("src").unwrap_or(""), style),
        "br" | "hr" => ui.spacer(style),
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => ui.label_styled(el.text_content(), style),
        _ => {
            ctx.ancestors.push(pos);
            let saved = core::mem::replace(&mut ctx.parent_style, style.clone());
            ui.container(style, |ui| render_nodes(ui, state, &el.children, path, ctx));
            ctx.parent_style = saved;
            ctx.ancestors.pop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effect::Task;
    use crate::ui::{FrameInput, Program, TestHarness};
    use irui_core::core::Size;
    use irui_core::tree::{Kind, NodeSnapshot};
    use std::cell::Cell;
    use std::rc::Rc;

    struct Model {
        state: HtmlState,
        nodes: Vec<HtmlNode>,
    }
    struct Page;
    impl Program for Page {
        type Model = Model;
        type Msg = ();
        fn update(_: &mut Model, _: ()) -> Task<Self::Msg> {
            Task::none()
        }
        fn view(m: &mut Model, ui: &mut Ui<'_, ()>) {
            m.state.render(ui, &m.nodes);
        }
    }

    fn run(html: &str, width: Option<f32>) -> TestHarness<Page> {
        let mut state = HtmlState::new();
        state.set_media_width(width);
        TestHarness::<Page>::new(
            Model {
                state,
                nodes: parse(html).unwrap(),
            },
            Size::new(320.0, 200.0),
        )
    }
    fn harness(html: &str) -> TestHarness<Page> {
        run(html, None)
    }

    #[test]
    fn nesting_past_the_limit_is_an_error() {
        let nested = |n| "<div>".repeat(n) + &"</div>".repeat(n);
        assert!(parse(&nested(MAX_DEPTH)).is_ok());
        let error = parse(&nested(100_000)).unwrap_err();
        assert!(error.message().contains("nested deeper"), "{error}");
    }

    /// Every descendant combinator used to retry every ancestor, so a
    /// selector that fails at its far end took exponential time.
    #[test]
    fn a_failing_descendant_selector_finishes() {
        let selector = "p ".to_owned() + &"div ".repeat(40);
        let html = format!("<style>{selector}b {{ color: red }}</style>")
            + &"<div>".repeat(80)
            + "<b>deep</b>"
            + &"</div>".repeat(80);
        harness(&html);
    }
    fn node_of(app: &TestHarness<Page>, text: &str) -> NodeSnapshot {
        app.app
            .arena_snapshot()
            .into_iter()
            .find(|n| n.text == text)
            .unwrap()
    }
    /// The styled host element of the text node carrying `near_text`
    /// (snapshot text lives on leaf labels; style sits on the parent).
    fn host_of(app: &TestHarness<Page>, text: &str) -> NodeSnapshot {
        let tree = app.app.arena_snapshot();
        let pid = tree
            .iter()
            .find(|n| n.text == text)
            .unwrap()
            .parent
            .unwrap();
        tree.into_iter().find(|n| n.id == pid).unwrap()
    }

    #[test]
    fn parse_entities_errors_and_basic_rendering() {
        for bad in ["<div><span></div>", "<div>", "</div>"] {
            assert!(parse(bad).is_err());
        }
        let err = parse("<div><span></div>").unwrap_err();
        assert_eq!(
            (err.message(), err.offset()),
            ("mismatched closing </div> for <span>", 17)
        );
        assert_eq!(
            err.to_string(),
            "mismatched closing </div> for <span> at byte 17"
        );
        assert_eq!(
            parse("<div>").unwrap_err().to_string(),
            "unclosed <div> at byte 5"
        );
        assert!(parse("<div><input></div>").is_ok());
        for (html, attr, txt) in [
            (
                r#"<p title="a &quot;b&quot;">1 &lt; 2 &#65;</p>"#,
                "a \"b\"",
                "1 < 2 A",
            ),
            (
                r#"<p title="&&quot;">Fish &amp; chips & peas &lt; 12</p>"#,
                "&\"",
                "Fish & chips & peas < 12",
            ),
        ] {
            let HtmlNode::Element(el) = &parse(html).unwrap()[0] else {
                panic!()
            };
            assert_eq!(
                (el.attr("title"), el.text_content().as_str()),
                (Some(attr), txt)
            );
        }
        let app = harness(
            r#"<div><button>OK</button><input placeholder="Name"><p>Hi &amp; bye</p></div>"#,
        );
        let pairs: Vec<_> = app
            .app
            .arena_snapshot()
            .into_iter()
            .map(|n| (n.text, n.kind))
            .collect();
        for w in [
            ("OK", Kind::Button),
            ("Name", Kind::TextInput),
            ("Hi & bye", Kind::Label),
        ] {
            assert!(pairs.iter().any(|(t, k)| t == w.0 && *k == w.1));
        }
        let app = harness(
            r#"<div style="width: 120px; background: #f00; flex-direction: row; gap: 4px"><button>Go</button></div>"#,
        );
        let c = app
            .app
            .arena_snapshot()
            .into_iter()
            .find(|n| n.kind == Kind::Container && n.style.width.is_some())
            .unwrap();
        assert_eq!(
            (c.style.width, c.style.bg, c.style.direction, c.style.gap),
            (
                Some(120.0),
                Some(Color::from_hex(0xff0000)),
                Direction::Row,
                4.0
            )
        );
    }

    #[test]
    fn cascade_specificity_combinators_and_inheritance() {
        let c = Color::from_hex;
        for (html, bg) in [
            (
                r#"<style>#main{background:#333333;}div{background:#111111;width:10px;}.hot{background:#222222;}</style><div id="main" class="hot wide" style="background:#444444">x</div>"#,
                0x444444,
            ),
            (
                r#"<style>#main{background:#333333;}div{background:#111111;}.hot{background:#222222;}</style><div id="main" class="hot">x</div>"#,
                0x333333,
            ),
            (
                r#"<style>div{background:#111111;}.hot{background:#222222;}</style><div class="hot">x</div>"#,
                0x222222,
            ),
        ] {
            let app = harness(html);
            assert_eq!(host_of(&app, "x").style.bg, Some(c(bg)));
            assert!(!app
                .app
                .arena_snapshot()
                .iter()
                .any(|n| n.text.contains("background")));
        }
        let a = harness(
            r#"<style>.hot{background:#111111;}.hot{background:#222222;}span,.wide{width:10px;}</style><div class="hot wide">x</div>"#,
        );
        assert_eq!(
            (host_of(&a, "x").style.bg, host_of(&a, "x").style.width),
            (Some(c(0x222222)), Some(10.0))
        );
        let a = harness(
            r#"<style>div{width:10px;background:#111111;}#main{width:99px;}</style><div id="main">x</div>"#,
        );
        assert_eq!(
            (host_of(&a, "x").style.width, host_of(&a, "x").style.bg),
            (Some(99.0), Some(c(0x111111)))
        );

        let a = harness(
            r#"<style>div span{color:#ff0000;}div>span{background:#00ff00;}</style><div><p><span>deep</span></p><span>direct</span></div><span>outside</span>"#,
        );
        assert_eq!(
            (
                node_of(&a, "deep").style.fg,
                node_of(&a, "direct").style.fg,
                host_of(&a, "direct").style.bg
            ),
            (c(0xff0000), c(0xff0000), Some(c(0x00ff00)))
        );
        assert!(
            host_of(&a, "deep").style.bg != Some(c(0x00ff00))
                && node_of(&a, "outside").style.fg != c(0xff0000)
        );
        assert_eq!(node_of(&harness(r#"<style>.hot{color:#0000ff;}div div span{color:#ff0000;}</style><div><div><span class="hot">x</span></div></div>"#), "x").style.fg, c(0x0000ff));
        let a = harness(r#"<style>*{gap:3px;}div{gap:9px;}</style><div><p>y</p></div>"#);
        assert!(
            a.app.arena_snapshot().iter().any(|n| n.style.gap == 9.0)
                && host_of(&a, "y").style.gap == 3.0
        );

        let a = harness(
            r#"<div style="color:#112233;font-size:20px"><span>kid</span><span style="color:#445566">own</span></div>"#,
        );
        assert_eq!(
            (
                node_of(&a, "kid").style.fg,
                node_of(&a, "kid").style.font_size,
                node_of(&a, "own").style.fg,
                node_of(&a, "own").style.font_size
            ),
            (c(0x112233), 20.0, c(0x445566), 20.0)
        );

        let a = harness(
            r#"<style>div.hot{color:#ff0000;}.a.b{background:#00ff00;}</style><div class="hot">divhot</div><span class="hot">spanhot</span><p class="a">onlya</p><p class="a b">both</p>"#,
        );
        assert!(
            node_of(&a, "divhot").style.fg == c(0xff0000)
                && host_of(&a, "both").style.bg == Some(c(0x00ff00))
        );
        assert!(
            node_of(&a, "spanhot").style.fg != c(0xff0000)
                && host_of(&a, "onlya").style.bg != Some(c(0x00ff00))
        );
        let a = harness(
            r#"<style>div.hot{color:#ff0000;}.hot{color:#0000ff;}#x{background:#111111;}#x.up{background:#222222;}</style><div id="x" class="hot up">t</div>"#,
        );
        assert_eq!(
            (host_of(&a, "t").style.fg, host_of(&a, "t").style.bg),
            (c(0xff0000), Some(c(0x222222)))
        );

        let a = harness(
            r#"<style>h1+p{color:#ff0000;}h1~span{color:#0000ff;}</style><div><h1>title</h1>loose<p>adj</p><p>lat</p><span>any</span></div><p>orp</p>"#,
        );
        assert!(
            node_of(&a, "adj").style.fg == c(0xff0000)
                && node_of(&a, "any").style.fg == c(0x0000ff)
                && node_of(&a, "lat").style.fg != c(0xff0000)
                && node_of(&a, "orp").style.fg != c(0xff0000)
        );
        let a = harness(
            r#"<style>h1+p+span{color:#00ff00;}</style><div><h1>t</h1><p>m</p><span>s</span><span>s2</span></div>"#,
        );
        assert!(
            node_of(&a, "s").style.fg == c(0x00ff00) && node_of(&a, "s2").style.fg != c(0x00ff00)
        );
        let a = harness(
            r#"<style>h1+div>p{color:red;}h1~div span{color:blue;}</style><div><h1>t</h1><div><p>adj</p></div><aside></aside><div><p>oth</p><section><span>des</span></section></div></div>"#,
        );
        assert!(
            node_of(&a, "adj").style.fg == c(0xff0000)
                && node_of(&a, "oth").style.fg != c(0xff0000)
                && node_of(&a, "des").style.fg == c(0x0000ff)
        );
    }

    #[test]
    fn external_sheets_media_queries_and_edge_cases() {
        let (c, calls) = (Color::from_hex, Rc::new(Cell::new(0usize)));
        let make = |html: &str, sheets: &[(&str, &str)], calls: Rc<Cell<usize>>| {
            let mut state = HtmlState::new();
            let owned: Vec<_> = sheets
                .iter()
                .map(|(h, s)| (h.to_string(), s.to_string()))
                .collect();
            state.set_stylesheet_loader(move |href| {
                calls.set(calls.get() + 1);
                owned
                    .iter()
                    .find(|(h, _)| h == href)
                    .map(|(_, s)| s.clone())
            });
            TestHarness::<Page>::new(
                Model {
                    state,
                    nodes: parse(html).unwrap(),
                },
                Size::new(320.0, 200.0),
            )
        };
        let mut app = make(
            r#"<link rel="stylesheet" href="a.css"><style>div{background:#00ff00;}</style><div>x</div>"#,
            &[("a.css", "div{color:#ff0000;}")],
            calls.clone(),
        );
        assert_eq!(
            (
                host_of(&app, "x").style.fg,
                host_of(&app, "x").style.bg,
                calls.get()
            ),
            (c(0xff0000), Some(c(0x00ff00)), 1)
        );
        app.frame(&FrameInput::default());
        assert_eq!(calls.get(), 1);
        app.app.model.state.clear_stylesheet_cache();
        app.frame(&FrameInput::default());
        assert_eq!(calls.get(), 2);

        let c2 = Rc::new(Cell::new(0));
        let app = make(
            r#"<link rel="icon" href="f.ico"><link rel="stylesheet" href="missing.css"><div>x</div>"#,
            &[("other.css", "div{color:#ff0000;}")],
            c2.clone(),
        );
        assert!(c2.get() == 1 && host_of(&app, "x").style.fg != c(0xff0000));
        assert_ne!(
            host_of(
                &harness(r#"<link rel="stylesheet" href="a.css"><div>x</div>"#),
                "x"
            )
            .style
            .fg,
            c(0xff0000)
        );

        let mut app = harness(r#"<link rel="stylesheet" href="a.css"><div>x</div>"#);
        for (css, hex) in [
            ("div{color:red;}", 0xff0000),
            ("div{color:blue;}", 0x0000ff),
        ] {
            let css = css.to_owned();
            app.app
                .model
                .state
                .set_stylesheet_loader(move |_| Some(css.clone()));
            app.frame(&FrameInput::default());
            assert_eq!(host_of(&app, "x").style.fg, c(hex));
        }

        let mh = r#"<style>@media (min-width:600px){div{color:#ff0000;}}@media (min-width:400px) and (max-width:900px){div{background:#00ff00;}}div{gap:7px;}</style><div>x</div>"#;
        for (w, is_red, is_green) in [
            (Some(800.0), true, true),
            (Some(500.0), false, true),
            (Some(1200.0), true, false),
            (None, false, false),
        ] {
            let a = run(mh, w);
            assert_eq!(
                (
                    node_of(&a, "x").style.fg == c(0xff0000),
                    host_of(&a, "x").style.bg == Some(c(0x00ff00)),
                    host_of(&a, "x").style.gap
                ),
                (is_red, is_green, 7.0)
            );
        }
        let conj = r#"<style>@media (min-width:600px) and (min-width:400px){div{color:red;}}@media (max-width:400px) and (max-width:600px){div{background:blue;}}</style><div>x</div>"#;
        assert!(
            host_of(&run(conj, Some(500.0)), "x").style.fg != c(0xff0000)
                && host_of(&run(conj, Some(500.0)), "x").style.bg.is_none()
        );
        for (html, w) in [
            ("<style>@MEDIA (MIN-WIDTH:400PX){div{color:red;}}</style><div>x</div>", Some(500.0)),
            (conj, Some(700.0)),
            ("<style>@media (min-width:400px)\n and\t(max-width:600px){div{color:red;}}</style><div>x</div>", Some(500.0)),
            (r#"<style>@charset "UTF-8"; div{color:red;}</style><div>x</div>"#, None),
            (r#"<style>/* 320 < 640 */ div{color:red;}</style><div>x</div>"#, None),
        ] {
            assert_eq!(host_of(&run(html, w), "x").style.fg, c(0xff0000));
        }
        let s = host_of(&harness(r#"<style>div{width:120px;height:60px;background:blue;flex-direction:row;}</style><div style="width:bad;height:bad;background:bad;flex-direction:bad">x</div>"#), "x").style;
        assert_eq!(
            (s.width, s.height, s.bg, s.direction),
            (Some(120.0), Some(60.0), Some(c(0x0000ff)), Direction::Row)
        );

        let a = harness(
            r#"<style>h1{font-size:18px;}hr{height:4px;}</style><h1>heading</h1><hr><h2>default</h2>"#,
        );
        assert_eq!(
            (
                node_of(&a, "heading").style.font_size,
                node_of(&a, "default").style.font_size
            ),
            (18.0, 22.0)
        );
        assert!(a
            .app
            .arena_snapshot()
            .iter()
            .any(|n| n.style.height == Some(4.0)));
        let tie = r#"<style>span{color:red;}@media (min-width:500px){span{color:blue;}}</style><div><span>tie</span></div>"#;
        assert_eq!(
            (
                node_of(&run(tie, Some(400.0)), "tie").style.fg,
                node_of(&run(tie, Some(600.0)), "tie").style.fg
            ),
            (c(0xff0000), c(0x0000ff))
        );
    }

    #[test]
    fn css_text_styles_are_read_and_inherited() {
        let mut parent = Style::default();
        apply_decls(
            &mut parent,
            &parse_decls("text-align: Center; text-decoration: underline line-through; text-overflow: ellipsis"),
        );
        assert_eq!(parent.text.align, TextAlign::Center);
        assert!(parent.text.underline && parent.text.strikethrough && parent.text.ellipsis);
        apply_decls(
            &mut parent,
            &parse_decls("text-decoration: none; text-align: right"),
        );
        assert!(!parent.text.underline && !parent.text.strikethrough);
        assert_eq!(parent.text.align, TextAlign::End);
    }

    #[test]
    fn interactive_paths_persist_and_route() {
        let mut app = harness("<div><div><input></div><input></div><input>");
        for (p, t) in [("/0/0/0", "nested"), ("/0/1", "sibling"), ("/1", "root")] {
            app.app.model.state.text_input_mut(p).push_str(t);
        }
        app.frame(&FrameInput::default());
        let vals: Vec<_> = app
            .app
            .arena_snapshot()
            .into_iter()
            .filter(|n| n.kind == Kind::TextInput)
            .map(|n| n.text)
            .collect();
        assert_eq!(vals, ["nested", "sibling", "root"]);

        let mut app = harness(r#"<div><button>OK</button><input placeholder="Name"></div>"#);
        app.app.model.state.text_input_mut("/0/1").push_str("Ada");
        app.frame(&FrameInput::default());
        let tree = app.app.arena_snapshot();
        assert!(tree
            .iter()
            .any(|n| n.kind == Kind::TextInput && n.text == "Ada"));
        let bid = tree.iter().find(|n| n.kind == Kind::Button).unwrap().id;
        app.frame(&FrameInput {
            access_click: Some(bid),
            ..Default::default()
        });
        assert_eq!(app.app.model.state.take_clicks(), ["/0/0"]);
    }
}
