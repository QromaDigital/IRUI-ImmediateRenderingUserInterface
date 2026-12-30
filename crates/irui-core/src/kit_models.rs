//! Pure `no_std` data models for specialized kit widgets and parsers
//! (Section 3 of `handoff.md`): date-range, kanban, log viewer, node graph,
//! signature pad, lightweight Markdown block parser, and CSS selector matcher.

use alloc::collections::VecDeque;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::core::Point;

/// Inclusive date range represented as ordinal day numbers (`(year, month, day)`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DateRange {
    /// Start date `(year, month, day)`.
    pub start: (i32, u8, u8),
    /// End date `(year, month, day)`.
    pub end: (i32, u8, u8),
}

impl DateRange {
    /// Construct a range, ordering `start <= end` automatically.
    pub fn ordered(a: (i32, u8, u8), b: (i32, u8, u8)) -> Self {
        if a <= b {
            Self { start: a, end: b }
        } else {
            Self { start: b, end: a }
        }
    }

    /// True when `date` falls within `[start, end]` inclusive.
    pub fn contains(&self, date: (i32, u8, u8)) -> bool {
        date >= self.start && date <= self.end
    }
}

/// One card on a [`KanbanBoard`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KanbanCard {
    /// Stable card ID.
    pub id: u64,
    /// Card title.
    pub title: String,
}

/// One column on a [`KanbanBoard`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KanbanColumn {
    /// Stable column ID.
    pub id: u64,
    /// Column heading.
    pub title: String,
    /// Ordered cards in this column.
    pub cards: Vec<KanbanCard>,
}

/// Simple multi-column kanban board state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KanbanBoard {
    /// Ordered board columns.
    pub columns: Vec<KanbanColumn>,
}

impl KanbanBoard {
    /// Move card `card_id` from its current column to column `to_column_id`.
    /// Returns `false` without mutating the board if either the card or the
    /// destination column does not exist.
    pub fn move_card(&mut self, card_id: u64, to_column_id: u64) -> bool {
        let Some(dest_idx) = self.columns.iter().position(|c| c.id == to_column_id) else {
            return false;
        };
        let mut extracted = None;
        for col in &mut self.columns {
            if let Some(pos) = col.cards.iter().position(|c| c.id == card_id) {
                extracted = Some(col.cards.remove(pos));
                break;
            }
        }
        let Some(card) = extracted else {
            return false;
        };
        self.columns[dest_idx].cards.push(card);
        true
    }
}

/// Severity level for [`LogBuffer`] entries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevel {
    /// Trace diagnostics.
    Trace,
    /// Debug information.
    Debug,
    /// Normal informational message.
    Info,
    /// Non-fatal warning.
    Warn,
    /// Error event.
    Error,
}

/// One structured log line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogEntry {
    /// Severity.
    pub level: LogLevel,
    /// Log message text.
    pub message: String,
}

/// Bounded follow-tail log ring with severity and substring filtering.
#[derive(Clone, Debug)]
pub struct LogBuffer {
    entries: VecDeque<LogEntry>,
    capacity: usize,
}

impl LogBuffer {
    /// Create a log buffer retaining at most `capacity` newest entries.
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            entries: VecDeque::with_capacity(cap),
            capacity: cap,
        }
    }

    /// Push a new log line, evicting the oldest entry if full.
    pub fn push(&mut self, level: LogLevel, message: impl Into<String>) {
        if self.entries.len() >= self.capacity {
            self.entries.pop_front();
        }
        self.entries.push_back(LogEntry {
            level,
            message: message.into(),
        });
    }

    /// Filter entries at or above `min_level` and containing `query` (case-insensitive ASCII).
    pub fn filter(&self, min_level: LogLevel, query: &str) -> Vec<&LogEntry> {
        let q = query.to_ascii_lowercase();
        self.entries
            .iter()
            .filter(|e| {
                e.level >= min_level
                    && (q.is_empty() || e.message.to_ascii_lowercase().contains(&q))
            })
            .collect()
    }

    /// Number of retained entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Directed edge between two node ports in a [`NodeGraph`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GraphEdge {
    /// Source node ID.
    pub from_node: u64,
    /// Source port index.
    pub from_port: u16,
    /// Destination node ID.
    pub to_node: u64,
    /// Destination port index.
    pub to_port: u16,
}

/// Node metadata inside a [`NodeGraph`].
#[derive(Clone, Debug, PartialEq)]
pub struct GraphNode {
    /// Node ID.
    pub id: u64,
    /// Display title.
    pub title: String,
    /// Canvas position.
    pub pos: Point,
}

/// Minimal node-graph state preventing self-loops and duplicate edges.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NodeGraph {
    /// Nodes in the graph.
    pub nodes: Vec<GraphNode>,
    /// Edges connecting node ports.
    pub edges: Vec<GraphEdge>,
}

impl NodeGraph {
    /// Add an edge if both nodes exist, it is not a self-loop, and not duplicated.
    pub fn connect(&mut self, edge: GraphEdge) -> bool {
        if edge.from_node == edge.to_node {
            return false;
        }
        let has_from = self.nodes.iter().any(|n| n.id == edge.from_node);
        let has_to = self.nodes.iter().any(|n| n.id == edge.to_node);
        if !has_from || !has_to || self.edges.contains(&edge) {
            return false;
        }
        self.edges.push(edge);
        true
    }
}

/// Freehand ink/signature stroke capture model.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SignaturePad {
    /// Completed and in-progress polylines.
    pub strokes: Vec<Vec<Point>>,
}

impl SignaturePad {
    /// Start a new stroke at `p`.
    pub fn begin_stroke(&mut self, p: Point) {
        self.strokes.push(alloc::vec![p]);
    }

    /// Append a point to the active stroke.
    pub fn push_point(&mut self, p: Point) {
        if let Some(stroke) = self.strokes.last_mut() {
            stroke.push(p);
        }
    }

    /// Total sample points captured across all strokes.
    pub fn point_count(&self) -> usize {
        self.strokes.iter().map(Vec::len).sum()
    }

    /// Clear all captured strokes.
    pub fn clear(&mut self) {
        self.strokes.clear();
    }
}

/// Block-level AST element emitted by [`parse_markdown`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarkdownBlock {
    /// ATX heading (`#`..`######`).
    Heading {
        /// Heading level `1..=6`.
        level: u8,
        /// Heading text.
        text: String,
    },
    /// Paragraph text.
    Paragraph(String),
    /// Unordered list item (`- ` or `* `).
    ListItem(String),
    /// Blockquote line (`> `).
    Quote(String),
    /// Fenced code block (```` ```lang ````).
    CodeBlock {
        /// Optional language tag.
        lang: String,
        /// Raw code body.
        code: String,
    },
}

/// Lightweight `no_std` CommonMark-style block parser.
pub fn parse_markdown(src: &str) -> Vec<MarkdownBlock> {
    let mut blocks = Vec::new();
    let mut fence_len: usize = 0;
    let mut code_lang = String::new();
    let mut code_buf = String::new();

    for line in src.lines() {
        let backticks = line.bytes().take_while(|&b| b == b'`').count();
        if fence_len > 0 {
            if backticks >= fence_len && line[backticks..].trim().is_empty() {
                blocks.push(MarkdownBlock::CodeBlock {
                    lang: core::mem::take(&mut code_lang),
                    code: core::mem::take(&mut code_buf),
                });
                fence_len = 0;
            } else {
                if !code_buf.is_empty() {
                    code_buf.push('\n');
                }
                code_buf.push_str(line);
            }
            continue;
        }
        if backticks >= 3 {
            fence_len = backticks;
            code_lang = line[backticks..].trim().to_string();
            continue;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes)
            && (hashes == trimmed.len()
                || trimmed.as_bytes()[hashes] == b' '
                || trimmed.as_bytes()[hashes] == b'\t')
        {
            let text = trimmed[hashes..].trim().to_string();
            blocks.push(MarkdownBlock::Heading {
                level: hashes as u8,
                text,
            });
        } else if let Some(item) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            blocks.push(MarkdownBlock::ListItem(item.to_string()));
        } else if let Some(q) = trimmed.strip_prefix("> ") {
            blocks.push(MarkdownBlock::Quote(q.to_string()));
        } else {
            blocks.push(MarkdownBlock::Paragraph(trimmed.to_string()));
        }
    }
    if fence_len > 0 {
        blocks.push(MarkdownBlock::CodeBlock {
            lang: code_lang,
            code: code_buf,
        });
    }
    blocks
}

/// Simple CSS selector matcher supporting a single tag, `.class`, or `#id`
/// token with optional `:hover` and `[disabled]` suffixes in any order.
pub fn matches_css_selector(
    selector: &str,
    tag: &str,
    id: Option<&str>,
    classes: &[&str],
    hovered: bool,
    disabled: bool,
) -> bool {
    let mut s = selector.trim();
    if s.is_empty() {
        return false;
    }
    loop {
        if let Some(rest) = s.strip_suffix("[disabled]") {
            if !disabled {
                return false;
            }
            s = rest;
        } else if let Some(rest) = s.strip_suffix(":hover") {
            if !hovered {
                return false;
            }
            s = rest;
        } else {
            break;
        }
    }
    if let Some(class_name) = s.strip_prefix('.') {
        return classes.contains(&class_name);
    }
    if let Some(want_id) = s.strip_prefix('#') {
        return id == Some(want_id);
    }
    s.is_empty() || s == "*" || s.eq_ignore_ascii_case(tag)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_range_kanban_log_graph_and_signature() {
        let dr = DateRange::ordered((2026, 12, 30), (2026, 12, 1));
        assert!(dr.contains((2026, 12, 15)));
        assert!(!dr.contains((2027, 1, 1)));

        let mut board = KanbanBoard {
            columns: alloc::vec![
                KanbanColumn {
                    id: 1,
                    title: "Todo".into(),
                    cards: alloc::vec![KanbanCard {
                        id: 42,
                        title: "Ship".into(),
                    }],
                },
                KanbanColumn {
                    id: 2,
                    title: "Done".into(),
                    cards: Vec::new(),
                },
            ],
        };
        assert!(!board.move_card(42, 999));
        assert_eq!(board.columns[0].cards.len(), 1);
        assert!(board.move_card(42, 2));
        assert!(board.columns[0].cards.is_empty());
        assert_eq!(board.columns[1].cards.len(), 1);

        let mut logs = LogBuffer::new(2);
        logs.push(LogLevel::Info, "boot");
        logs.push(LogLevel::Warn, "slow frame");
        logs.push(LogLevel::Error, "gpu lost");
        assert_eq!(logs.len(), 2);
        assert_eq!(logs.filter(LogLevel::Error, "GPU").len(), 1);

        let mut graph = NodeGraph {
            nodes: alloc::vec![
                GraphNode {
                    id: 1,
                    title: "A".into(),
                    pos: Point::new(0.0, 0.0),
                },
                GraphNode {
                    id: 2,
                    title: "B".into(),
                    pos: Point::new(100.0, 0.0),
                },
            ],
            edges: Vec::new(),
        };
        let edge = GraphEdge {
            from_node: 1,
            from_port: 0,
            to_node: 2,
            to_port: 0,
        };
        assert!(graph.connect(edge));
        assert!(!graph.connect(edge));
        assert!(!graph.connect(GraphEdge {
            from_node: 1,
            from_port: 0,
            to_node: 1,
            to_port: 0,
        }));

        let mut pad = SignaturePad::default();
        pad.begin_stroke(Point::new(1.0, 2.0));
        pad.push_point(Point::new(3.0, 4.0));
        assert_eq!(pad.point_count(), 2);
        pad.clear();
        assert_eq!(pad.point_count(), 0);
    }

    #[test]
    fn markdown_parser_and_css_selector_matcher() {
        let md =
            "# Title\n#hashtag\n####### not heading\n- item 1\n> quote\n````md\n```\ninside\n````";
        let blocks = parse_markdown(md);
        assert_eq!(blocks.len(), 6);
        assert_eq!(
            blocks[0],
            MarkdownBlock::Heading {
                level: 1,
                text: "Title".into()
            }
        );
        assert_eq!(blocks[1], MarkdownBlock::Paragraph("#hashtag".into()));
        assert_eq!(
            blocks[2],
            MarkdownBlock::Paragraph("####### not heading".into())
        );
        assert_eq!(
            blocks[5],
            MarkdownBlock::CodeBlock {
                lang: "md".into(),
                code: "```\ninside".into()
            }
        );
        assert!(matches_css_selector(
            "button:hover[disabled]",
            "button",
            None,
            &[],
            true,
            true
        ));

        assert!(matches_css_selector(
            ".btn:hover",
            "button",
            None,
            &["btn", "primary"],
            true,
            false
        ));
        assert!(!matches_css_selector(
            ".btn:hover",
            "button",
            None,
            &["btn"],
            false,
            false
        ));
        assert!(matches_css_selector(
            "button[disabled]",
            "button",
            None,
            &[],
            false,
            true
        ));
        assert!(matches_css_selector(
            "#save",
            "button",
            Some("save"),
            &[],
            false,
            false
        ));
    }
}
