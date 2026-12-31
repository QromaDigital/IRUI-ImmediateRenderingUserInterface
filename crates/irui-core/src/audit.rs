//! Scored accessibility/layout rule reporting (axe-core / Lighthouse pattern,
//! List 4 #94 & #99), case-insensitive wildcard matching (D18), and MCP tool
//! safety annotations (D22). Pure `no_std`, zero dependencies.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::core::NodeId;

/// Impact severity for one [`AuditFinding`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AuditSeverity {
    /// Informational suggestion (does not reduce score).
    Info,
    /// Moderate issue (small score penalty).
    Warning,
    /// Blocking accessibility or layout defect (large score penalty).
    Error,
}

/// Standards/category tag attached to an [`AuditFinding`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AuditTag {
    /// WCAG 2.x Level A requirement.
    Wcag2A,
    /// WCAG 2.x Level AA requirement.
    Wcag2AA,
    /// General UI/UX best practice.
    BestPractice,
    /// Repaint, damage, or layout performance budget.
    Performance,
}

/// One structured rule violation emitted during a UI audit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditFinding {
    /// Stable rule identifier (e.g. `"missing-label"`, `"tiny-target"`).
    pub rule_id: String,
    /// Severity level.
    pub severity: AuditSeverity,
    /// Standard/category tag.
    pub tag: AuditTag,
    /// Node associated with the finding, if any.
    pub node: Option<NodeId>,
    /// Human-readable explanation.
    pub message: String,
}

/// Aggregated audit report with Lighthouse-style `0..=100` scoring.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AuditReport {
    findings: Vec<AuditFinding>,
}

impl AuditReport {
    /// Create an empty audit report.
    pub fn new() -> Self {
        Self::default()
    }

    /// Append a finding.
    pub fn push(&mut self, finding: AuditFinding) {
        self.findings.push(finding);
    }

    /// All findings in recorded order.
    pub fn findings(&self) -> &[AuditFinding] {
        &self.findings
    }

    /// Count findings with a given severity.
    pub fn count_severity(&self, severity: AuditSeverity) -> usize {
        self.findings
            .iter()
            .filter(|f| f.severity == severity)
            .count()
    }

    /// True when no `Error` findings were recorded.
    pub fn is_clean(&self) -> bool {
        self.count_severity(AuditSeverity::Error) == 0
    }

    /// Compute a `0..=100` health score (`Error`: -20, `Warning`: -5, `Info`: 0).
    pub fn score(&self) -> u8 {
        let mut penalty = 0u32;
        for f in &self.findings {
            penalty = penalty.saturating_add(match f.severity {
                AuditSeverity::Error => 20,
                AuditSeverity::Warning => 5,
                AuditSeverity::Info => 0,
            });
        }
        100u32.saturating_sub(penalty) as u8
    }

    /// Return findings matching `tag`.
    pub fn with_tag(&self, tag: AuditTag) -> Vec<&AuditFinding> {
        self.findings.iter().filter(|f| f.tag == tag).collect()
    }
}

/// Case-insensitive ASCII/Unicode wildcard matcher supporting `*` (any run of
/// chars) and `?` (any single char) without pulling in a regex dependency.
pub fn match_glob(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().flat_map(char::to_lowercase).collect();
    let t: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_idx: Option<usize> = None;
    let mut match_idx = 0usize;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(star) = star_idx {
            pi = star + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Safety and idempotency hints describing an MCP tool (D22).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToolAnnotation {
    /// Tool does not modify application state.
    pub read_only_hint: bool,
    /// Tool may perform destructive or irreversible actions.
    pub destructive_hint: bool,
    /// Repeating the call with identical arguments has no additional effect.
    pub idempotent_hint: bool,
    /// Tool interacts with external systems outside the local app.
    pub open_world_hint: bool,
}

impl ToolAnnotation {
    /// Preset for read-only inspection tools (`tree`, `find`, `screenshot`, `stats`).
    pub const fn read_only() -> Self {
        Self {
            read_only_hint: true,
            destructive_hint: false,
            idempotent_hint: true,
            open_world_hint: false,
        }
    }

    /// Preset for reversible UI interaction tools (`click`, `type`, `key`, `scroll`).
    pub const fn ui_action() -> Self {
        Self {
            read_only_hint: false,
            destructive_hint: false,
            idempotent_hint: false,
            open_world_hint: false,
        }
    }
}

/// Convenience constructor for [`AuditFinding`].
pub fn finding(
    rule_id: &str,
    severity: AuditSeverity,
    tag: AuditTag,
    node: Option<NodeId>,
    message: &str,
) -> AuditFinding {
    AuditFinding {
        rule_id: rule_id.to_string(),
        severity,
        tag,
        node,
        message: message.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_report_scores_and_filters_by_tag() {
        let mut report = AuditReport::new();
        assert_eq!(report.score(), 100);
        assert!(report.is_clean());

        report.push(finding(
            "tiny-target",
            AuditSeverity::Warning,
            AuditTag::Wcag2AA,
            Some(1),
            "Button smaller than 24x24",
        ));
        report.push(finding(
            "missing-label",
            AuditSeverity::Error,
            AuditTag::Wcag2A,
            Some(2),
            "Icon button has no accessible name",
        ));
        report.push(finding(
            "hint",
            AuditSeverity::Info,
            AuditTag::Performance,
            None,
            "Consider memo region",
        ));

        assert!(!report.is_clean());
        assert_eq!(report.score(), 75);
        assert_eq!(report.count_severity(AuditSeverity::Error), 1);
        assert_eq!(report.count_severity(AuditSeverity::Warning), 1);
        assert_eq!(report.with_tag(AuditTag::Wcag2A).len(), 1);
    }

    #[test]
    fn glob_matcher_supports_star_question_and_case_folding() {
        assert!(match_glob("Save*", "save_as_button"));
        assert!(match_glob("*btn?", "MainBtn1"));
        assert!(match_glob("Exact", "exact"));
        assert!(match_glob("***", "anything"));
        assert!(!match_glob("Save?", "Save"));
        assert!(!match_glob("foo*bar", "foo_baz"));
        assert!(!match_glob("a", ""));
        assert!(match_glob("", ""));
    }

    #[test]
    fn tool_annotation_presets() {
        let ro = ToolAnnotation::read_only();
        assert!(ro.read_only_hint && ro.idempotent_hint && !ro.destructive_hint);
        let act = ToolAnnotation::ui_action();
        assert!(!act.read_only_hint && !act.open_world_hint);
    }
}
