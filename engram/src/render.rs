use crate::types::ContextPackage;

/// One-line nudge shown when most matching spans were omitted as stale.
pub const STALE_INDEX_WARNING: &str = "warning: index is stale (most matching spans changed since indexing); run `engram index` before building on this context.";

/// Closing line of a text package. Counted in the budget.
const ANSWER_FROM_SPANS: &str = "If these spans state the mechanism, answer from them. Verify against the file if the span is partial, stale, or a comment is the only evidence.\n";

/// `Some(STALE_INDEX_WARNING)` when `stats.stale_index` is set, else `None`.
pub fn stale_warning(pkg: &ContextPackage) -> Option<&'static str> {
    pkg.stats.stale_index.then_some(STALE_INDEX_WARNING)
}

/// Extractive text digest of a context package (path, line range, fenced source).
pub fn render_digest(pkg: &ContextPackage) -> String {
    let mut out = String::new();
    out.push_str("# ");
    out.push_str(&pkg.query);
    out.push('\n');
    out.push_str(&format!(
        "budget {} used {}\n",
        pkg.budget_tokens, pkg.used_tokens
    ));
    if let Some(w) = stale_warning(pkg) {
        out.push_str(w);
        out.push('\n');
    }

    for item in &pkg.items {
        out.push('\n');
        out.push_str("## ");
        out.push_str(&item.path);
        out.push(':');
        out.push_str(&item.start_line.to_string());
        out.push('-');
        out.push_str(&item.end_line.to_string());
        if let Some(sym) = &item.symbol {
            out.push_str(" (");
            out.push_str(sym);
            out.push(')');
        }
        if !item.why.is_empty() {
            out.push_str(" [");
            out.push_str(&item.why.join(", "));
            out.push(']');
        }
        out.push('\n');
        out.push_str("```\n");
        out.push_str(&item.text);
        if !item.text.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("```\n");
    }
    out.push('\n');
    out.push_str(ANSWER_FROM_SPANS);
    out
}

/// Compact rendering: one header line per item (path:start-end symbol)
/// followed by its source. No metadata, why-tags, stats or fences.
pub fn render_compact(pkg: &ContextPackage) -> String {
    let mut out = String::new();
    out.push_str("# ");
    out.push_str(&pkg.query);
    out.push('\n');
    if let Some(w) = stale_warning(pkg) {
        out.push_str(w);
        out.push('\n');
    }
    for item in &pkg.items {
        out.push('\n');
        out.push_str(&item.path);
        out.push(':');
        out.push_str(&item.start_line.to_string());
        out.push('-');
        out.push_str(&item.end_line.to_string());
        if let Some(sym) = &item.symbol {
            out.push(' ');
            out.push_str(sym);
        }
        out.push('\n');
        out.push_str(&item.text);
        if !item.text.ends_with('\n') {
            out.push('\n');
        }
    }
    out.push('\n');
    out.push_str(ANSWER_FROM_SPANS);
    out
}

/// Output format whose serialized size the budget is counted against.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OutputFormat {
    /// CLI digest (default CLI output).
    #[default]
    Digest,
    /// CLI --json (pretty-printed package).
    JsonPretty,
    /// MCP compact text (default MCP get_context output).
    Compact,
    /// MCP full package JSON (compact serialization).
    Json,
}

/// Estimated tokens of text: characters / 4, rounded up.
pub fn estimate_tokens(text: &str) -> u32 {
    text.chars().count().div_ceil(4) as u32
}

/// The text a caller receives for pkg in format, including the stale-index
/// warning where that format carries it.
pub fn render_for_budget(pkg: &ContextPackage, format: OutputFormat) -> String {
    match format {
        OutputFormat::Digest => render_digest(pkg),
        OutputFormat::Compact => render_compact(pkg),
        OutputFormat::JsonPretty => {
            let mut s = serde_json::to_string_pretty(pkg).unwrap_or_default();
            if let Some(w) = stale_warning(pkg) {
                s.push('\n');
                s.push_str(w);
            }
            s
        }
        OutputFormat::Json => {
            let mut s = serde_json::to_string(pkg).unwrap_or_default();
            if let Some(w) = stale_warning(pkg) {
                s.push('\n');
                s.push_str(w);
            }
            s
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::types::{ContextItem, ContextPackage, ContextStats, GitStats};

    fn sample_package() -> ContextPackage {
        ContextPackage {
            query: "q".into(),
            budget_tokens: 3000,
            used_tokens: 12,
            items: vec![ContextItem {
                path: "a.ts".into(),
                start_line: 1,
                end_line: 2,
                symbol: Some("foo".into()),
                kind: Some("function".into()),
                text: "fn foo() {}".into(),
                why: vec!["exact_symbol".into()],
            }],
            edges: vec![],
            stats: ContextStats {
                files_considered: 1,
                symbols_considered: 1,
                dropped_for_budget: 0,
                stale_omitted: 0,
                stale_index: false,
                truncated: false,
                palace: None,
                git: GitStats::default(),
            },
        }
    }

    #[test]
    fn digest_is_extractive() {
        let pkg = sample_package();
        let t = crate::render::render_digest(&pkg);
        assert!(t.contains("a.ts"));
        assert!(t.contains("```"));
        assert!(t.contains("fn foo"));
    }

    #[test]
    fn digest_warns_only_when_index_is_stale() {
        let mut pkg = sample_package();
        let fresh = crate::render::render_digest(&pkg);
        assert!(!fresh.contains("warning:"));
        assert_eq!(crate::render::stale_warning(&pkg), None);

        pkg.stats.stale_omitted = 3;
        pkg.stats.stale_index = true;
        let stale = crate::render::render_digest(&pkg);
        let warnings: Vec<&str> = stale
            .lines()
            .filter(|l| l.starts_with("warning:"))
            .collect();
        assert_eq!(warnings, vec![crate::render::STALE_INDEX_WARNING]);
        assert!(warnings[0].contains("engram index"));
    }
}
