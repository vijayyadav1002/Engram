use crate::error::Error;
use crate::git::{COMMIT_FTS_CAP, DECISION_SYMBOL_CAP, SUPERSEDES_NEIGHBOR_CAP};
use crate::hash::blake3_file;
use crate::palace::{
    default_bin, parse_palace_file_config, read_config_text, resolve_opt_in, truncate_drawer_text,
    CliPalaceSearch, PalaceError, PalaceSearch, PALACE_MAX_HITS, PALACE_MIN_REMAINING,
    PALACE_TIMEOUT_MS,
};
use crate::store::{CommitHit, FtsHit, NeighborHit, Store, SymbolHit};
use crate::types::{
    Confidence, ContextEdge, ContextItem, ContextPackage, ContextStats, EdgeKind, GitStats,
    PalaceStats, SymbolKind,
};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

pub const CAP_SYMBOLS: usize = 50;
pub const CAP_FTS: usize = 30;
const ALIAS_CANDIDATES: usize = 500;
pub const CAP_NEIGHBORS: usize = 40;
pub const DEFAULT_BUDGET: u32 = 2000;
pub const MAX_JSON_BYTES: usize = 16_384;

const FTS_SPAN_LINES: u32 = 40;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryPlan {
    pub symbol_terms: Vec<String>,
    pub fts_query: String,
    /// Common words left out of the strict query. They add a small score when
    /// a span also matches a distinctive term. Empty when they are the whole
    /// query, so that query is searched at full weight.
    pub common_terms: Vec<String>,
    pub path_hints: Vec<String>,
}

const STOPWORDS: &[&str] = &[
    "the",
    "a",
    "an",
    "is",
    "in",
    "for",
    "of",
    "where",
    "how",
    "what",
    // Common English question and function words. Left in, these become
    // required AND terms and plain-English questions match nothing.
    "are",
    "was",
    "were",
    "be",
    "been",
    "being",
    "am",
    "do",
    "does",
    "did",
    "done",
    "when",
    "which",
    "who",
    "whom",
    "whose",
    "why",
    "can",
    "could",
    "should",
    "would",
    "will",
    "shall",
    "may",
    "might",
    "must",
    "have",
    "has",
    "had",
    "and",
    "or",
    "but",
    "if",
    "then",
    "than",
    "so",
    "to",
    "from",
    "by",
    "with",
    "at",
    "on",
    "as",
    "into",
    "about",
    "it",
    "its",
    "this",
    "that",
    "these",
    "those",
    "there",
    "here",
    "not",
    "i",
    "we",
    "you",
    "they",
    "my",
    "our",
    "your",
    "me",
    "us",
    "any",
    "some",
    "all",
    "get",
    "work",
    "works",
    "happen",
    "happens",
    // Instruction words that are not domain nouns. "names" stays here;
    // "name" is a common word and is down-weighted instead of deleted.
    "names",
    "files",
    "functions",
    "method",
    "methods",
    "used",
    "using",
    "still",
];

/// Domain words that show up in almost every repository. They stay in the
/// query, but they are not required AND terms when a rarer word is present,
/// and a sentence-initial one ("Name the file") is not an exact symbol.
const COMMON_WORDS: &[&str] = &[
    "user",
    "users",
    "new",
    "name",
    "file",
    "function",
    "code",
    "current",
    "application",
    "repository",
];

/// When the strict AND query returns fewer than this many files, OR results
/// (ranked by bm25) are appended below the strict hits.
const OR_FALLBACK_BELOW: usize = 3;

/// Deterministic query plan: quoted strings and CamelCase/`snake_case` tokens
/// become symbol terms; path-like tokens become hints; the rest is FTS.
pub fn plan_query(query: &str) -> QueryPlan {
    let mut symbol_terms = Vec::new();
    let mut path_hints = Vec::new();
    let mut fts_parts = Vec::new();
    let mut common_parts = Vec::new();
    let mut dropped = Vec::new();

    let (quoted, rest) = extract_quoted(query);
    for q in quoted {
        push_unique(&mut symbol_terms, q);
    }

    // A capitalized common word that opens a sentence ("Name the file") is an
    // instruction. The same word later ("the User model") is an identifier.
    let mut sentence_start = true;
    for raw in rest.split_whitespace() {
        let initial = sentence_start;
        sentence_start = raw.ends_with(['.', '?', '!']);
        let token = trim_token(raw);
        if token.is_empty() {
            continue;
        }
        if is_path_hint(&token) {
            push_unique(&mut path_hints, token);
        } else if is_stopword(&token) {
            push_unique(&mut dropped, token);
        } else if is_common_word(&token) {
            if is_symbol_term(&token) && !initial {
                push_unique(&mut symbol_terms, token.clone());
            }
            push_unique(&mut common_parts, token);
        } else if is_symbol_term(&token) {
            push_unique(&mut symbol_terms, token);
        } else {
            fts_parts.push(token);
        }
    }

    // Filtering must not erase the query. A question that is only common
    // words ("user", "how do I get all users?") searches those words at full
    // weight. A question that is only function words keeps those too.
    if symbol_terms.is_empty() && fts_parts.is_empty() {
        if common_parts.is_empty() {
            fts_parts.append(&mut dropped);
        } else {
            for token in common_parts.drain(..) {
                if is_symbol_term(&token) {
                    push_unique(&mut symbol_terms, token.clone());
                }
                fts_parts.push(token);
            }
        }
    }

    QueryPlan {
        symbol_terms,
        fts_query: fts_parts.join(" "),
        common_terms: common_parts,
        path_hints,
    }
}

pub fn search_symbols(root: &Path, name: &str, limit: usize) -> Result<Vec<SymbolHit>, Error> {
    let store = Store::open_read(&root.join(".engram/index.sqlite"))?;
    Ok(collect_symbols_tagged(&store, &[name.to_string()], limit)?
        .into_iter()
        .map(|(h, _)| h)
        .collect())
}

pub fn search_code(root: &Path, query: &str, limit: usize) -> Result<Vec<FtsHit>, Error> {
    let store = Store::open_read(&root.join(".engram/index.sqlite"))?;
    fts_try(&store, query, limit)
}

#[derive(Default)]
pub struct GetContextOpts {
    pub include_palace: Option<bool>,
    pub palace_search: Option<Arc<dyn PalaceSearch>>,
    /// Output the budget is counted against. Defaults to the CLI digest.
    pub format: crate::render::OutputFormat,
}

pub fn get_context(root: &Path, query: &str, budget_tokens: u32) -> Result<ContextPackage, Error> {
    get_context_with(root, query, budget_tokens, GetContextOpts::default())
}

pub fn get_context_with(
    root: &Path,
    query: &str,
    budget_tokens: u32,
    opts: GetContextOpts,
) -> Result<ContextPackage, Error> {
    let store = Store::open_read(&root.join(".engram/index.sqlite"))?;
    let plan = plan_query(query);
    let aliases = alias_probes(&plan);
    let alias_words = aliases.all();

    let tagged = collect_symbols_tagged(&store, &plan.symbol_terms, CAP_SYMBOLS)?;
    let seen_ids: HashSet<i64> = tagged.iter().map(|(hit, _)| hit.id).collect();
    let alias_syms =
        collect_alias_symbols(&store, &aliases, &seen_ids, CAP_SYMBOLS - tagged.len())?;
    let mut symbol_hits: Vec<SymbolHit> = tagged.iter().map(|(h, _)| h.clone()).collect();
    // Neighbours expand only from real matches; related-word hits must not pull in
    // edges that outrank them.
    symbol_hits.extend(
        alias_syms
            .iter()
            .filter(|a| a.prefix)
            .map(|a| a.hit.clone()),
    );
    let mut by_id: HashMap<i64, SymbolHit> = HashMap::new();
    for h in &symbol_hits {
        by_id.insert(h.id, h.clone());
    }
    let accepted_ids: HashSet<i64> = by_id.keys().copied().collect();

    let alias_only = alias_syms.iter().filter(|a| !a.prefix).count();
    let (fts_hits, or_paths) = collect_fts(&store, &plan, is_code_behavior(query))?;
    let (neighbor_cands, mut neighbor_edges) = collect_neighbors(&store, &symbol_hits, &mut by_id)?;

    let mut terms_for_heading = plan.symbol_terms.clone();
    for w in plan.fts_query.split_whitespace() {
        push_unique(&mut terms_for_heading, w.to_string());
    }

    let mut spans: Vec<SpanCand> = Vec::new();
    for (h, exact) in &tagged {
        spans.push(span_from_symbol(h, why_for_symbol(h, *exact)));
    }
    for a in &alias_syms {
        let mut why = BTreeSet::new();
        why.insert(if a.prefix { "prefix_symbol" } else { "alias" }.to_string());
        let mut span = span_from_symbol(&a.hit, why);
        span.alias_hits = a.words;
        spans.push(span);
    }
    for (h, n) in &neighbor_cands {
        let mut why = BTreeSet::new();
        why.insert(neighbor_why(n.kind).to_string());
        if h.kind == SymbolKind::Heading {
            why.insert("heading".into());
        }
        if h.kind == SymbolKind::Selector {
            why.insert("selector".into());
        }
        let mut span = span_from_symbol(h, why);
        span.neighbor_high = n.confidence == Confidence::High;
        span.neighbor_low = n.confidence == Confidence::Low;
        spans.push(span);
    }

    let btoks = basename_tokens(&plan);
    let mut fts_terms = plan.symbol_terms.clone();
    for w in plan.fts_query.split_whitespace() {
        push_unique(&mut fts_terms, w.to_string());
    }
    let coverage = coverage_terms(&plan);

    for (idx, hit) in fts_hits.iter().enumerate() {
        let fts_norm = 1.0 / (1.0 + idx as f64);
        let mut file_spans =
            fts_spans_for_hit(&store, hit, fts_norm, &plan, &fts_terms, &alias_words)?;
        if or_paths.contains(&hit.path) {
            for s in &mut file_spans {
                s.why.insert("fts_or".into());
            }
        }
        if file_spans.iter().any(|s| s.symbol.is_some()) {
            spans.extend(file_spans);
        } else if let Some(heading) =
            heading_in_file(&store, &hit.path, &terms_for_heading, &symbol_hits)?
        {
            let mut why = BTreeSet::new();
            why.insert("heading".into());
            why.insert("fts".into());
            if or_paths.contains(&hit.path) {
                why.insert("fts_or".into());
            }
            let mut span = span_from_symbol(&heading, why);
            span.fts_norm = fts_norm;
            spans.push(span);
        } else {
            spans.extend(file_spans);
        }
        for mut excerpt in excerpt_span(root, &store, &hit.path, &coverage)? {
            excerpt.fts_norm = fts_norm;
            excerpt.why.insert("fts".into());
            if or_paths.contains(&hit.path) {
                excerpt.why.insert("fts_or".into());
            }
            spans.push(excerpt);
        }
    }

    let mut extra_decision_names: Vec<String> = spans
        .iter()
        .filter(|s| s.kind.as_deref() == Some("heading"))
        .filter_map(|s| s.symbol.clone())
        .collect();
    for hit in &fts_hits {
        for h in store.lookup_symbols_in_path(&hit.path, CAP_SYMBOLS)? {
            if h.kind == SymbolKind::Heading && name_matches(&h.name, &terms_for_heading) {
                push_unique(&mut extra_decision_names, h.name);
            }
        }
    }
    let decision_hits = collect_decisions(
        &store,
        &plan.symbol_terms,
        &extra_decision_names,
        DECISION_SYMBOL_CAP,
    )?;
    for (h, exact) in &decision_hits {
        let mut why = why_for_symbol(h, *exact);
        why.insert("decision".into());
        spans.push(span_from_symbol(h, why));
        by_id.insert(h.id, h.clone());
    }
    let (super_cands, super_edges) =
        collect_supersedes_neighbors(&store, &decision_hits, &mut by_id)?;
    for (h, n) in &super_cands {
        let mut why = BTreeSet::new();
        why.insert("decision".into());
        why.insert("supersedes_neighbor".into());
        let mut span = span_from_symbol(h, why);
        span.neighbor_high = n.confidence == Confidence::High;
        span.neighbor_low = n.confidence == Confidence::Low;
        spans.push(span);
    }
    neighbor_edges.extend(super_edges);

    let (commit_spans, commit_ids, commits_considered) = collect_commits(&store, &plan)?;
    spans.extend(commit_spans);

    let mut fused = fuse_spans(spans);
    let code_paths: HashSet<String> = fused
        .iter()
        .filter(|s| !s.path.starts_with("git://"))
        .map(|s| s.path.clone())
        .collect();
    for s in &mut fused {
        if let Some(sha) = s.path.strip_prefix("git://") {
            if let Some(&id) = commit_ids.get(sha) {
                let files = store.commit_files(id)?;
                if files.iter().any(|f| {
                    plan.path_hints.iter().any(|h| f.contains(h.as_str())) || code_paths.contains(f)
                }) {
                    s.why.insert("commit_path".into());
                }
            }
        }
    }
    let top_files: HashSet<String> = fused
        .iter()
        .filter(|s| s.why.contains("exact_symbol"))
        .map(|s| s.path.clone())
        .collect();
    for s in &mut fused {
        if btoks.iter().any(|t| stem_matches_token(&s.path, t)) {
            s.why.insert("path_basename".into());
        }
    }
    for s in &mut fused {
        rescore(s, &plan.path_hints, &top_files);
    }

    let deduped = dedupe_spans(fused);
    let mut scored = deduped;
    for s in &mut scored {
        if btoks.iter().any(|t| stem_matches_token(&s.path, t)) {
            s.why.insert("path_basename".into());
        }
    }
    for s in &mut scored {
        rescore(s, &plan.path_hints, &top_files);
    }
    classify_noise(&mut scored, root, query);
    annotate_coverage(&mut scored, root, &plan);
    scored.sort_by(|a, b| cmp_score_desc(a, b));

    let files_considered = scored
        .iter()
        .map(|s| s.path.as_str())
        .collect::<HashSet<_>>()
        .len() as u32;
    let symbols_considered =
        accepted_ids.len() as u32 + alias_only as u32 + neighbor_cands.len() as u32;

    let mut first_pass = Vec::new();
    let mut overflow = Vec::new();
    let mut per_path: HashMap<String, usize> = HashMap::new();
    for s in scored {
        let n = per_path.entry(s.path.clone()).or_insert(0);
        if *n < 2 {
            *n += 1;
            first_pass.push(s);
        } else {
            overflow.push(s);
        }
    }

    let qtokens = basename_tokens(&plan);
    if !first_pass.iter().any(|s| span_matches_query(s, &qtokens)) {
        let present: HashSet<String> = first_pass.iter().map(|s| s.path.clone()).collect();
        let mut extra: Vec<SpanCand> = Vec::new();
        for (idx, hit) in fts_hits.iter().enumerate() {
            if present.contains(&hit.path) {
                continue;
            }
            let fts_norm = 1.0 / (1.0 + idx as f64);
            let mut rescued = fts_spans_for_hit(&store, hit, fts_norm, &plan, &qtokens, &[])?;
            if or_paths.contains(&hit.path) {
                for s in &mut rescued {
                    s.why.insert("fts_or".into());
                }
            }
            extra.extend(rescued);
        }
        for s in &mut extra {
            if qtokens.iter().any(|t| stem_matches_token(&s.path, t)) {
                s.why.insert("path_basename".into());
            }
            rescore(s, &plan.path_hints, &top_files);
        }
        classify_noise(&mut extra, root, query);
        first_pass.extend(extra);
        annotate_coverage(&mut first_pass, root, &plan);
        first_pass.sort_by(|a, b| cmp_score_desc(a, b));
        let mut per_path: HashMap<String, usize> = HashMap::new();
        let mut rescued = Vec::new();
        for s in first_pass {
            let n = per_path.entry(s.path.clone()).or_insert(0);
            if *n < 2 {
                *n += 1;
                rescued.push(s);
            }
        }
        first_pass = rescued;
    }

    let mut items = Vec::new();
    let mut used_tokens = 0u32;
    let mut dropped_for_budget = 0u32;
    let mut stale_omitted = 0u32;
    let mut fresh_cache: HashMap<String, bool> = HashMap::new();

    let stopped = fill_items(
        &first_pass,
        root,
        &store,
        u32::MAX,
        &mut items,
        &mut used_tokens,
        &mut dropped_for_budget,
        &mut stale_omitted,
        &mut fresh_cache,
    )?;
    let overflow = cap_per_file(overflow, &first_pass);
    if !stopped && used_tokens < budget_tokens {
        fill_items(
            &overflow,
            root,
            &store,
            u32::MAX,
            &mut items,
            &mut used_tokens,
            &mut dropped_for_budget,
            &mut stale_omitted,
            &mut fresh_cache,
        )?;
    }

    let mut pkg = ContextPackage {
        query: query.to_string(),
        budget_tokens,
        used_tokens,
        items,
        edges: Vec::new(),
        stats: ContextStats {
            files_considered,
            symbols_considered,
            dropped_for_budget,
            stale_omitted,
            stale_index: false,
            truncated: false,
            palace: None,
            git: GitStats::default(),
        },
    };
    pkg.edges = package_edges(&pkg.items, &neighbor_edges);
    pkg.stats.stale_index = stale_index_flag(pkg.stats.stale_omitted, pkg.items.len());

    let terms = coverage_terms(&plan);
    enforce_json_cap(&mut pkg, &neighbor_edges, &terms);
    let included = pkg
        .items
        .iter()
        .filter(|i| i.kind.as_deref() == Some("commit"))
        .count() as u32;
    let status = if store.meta()?.commit_count > 0 {
        "ok"
    } else {
        "absent"
    };
    pkg.stats.git = GitStats {
        status: status.into(),
        commits_considered,
        included,
    };
    attach_palace(
        &mut pkg,
        root,
        query,
        budget_tokens,
        &opts,
        &neighbor_edges,
        &terms,
    );
    if is_why_or_history(query) {
        // Commits and ADRs answer a why question. Do not move code in front
        // of them. Still pin code that already ranks ahead, so the budget
        // keeps the explanation.
        let split = pkg
            .items
            .iter()
            .position(is_history_item)
            .unwrap_or(pkg.items.len());
        let mut head: Vec<_> = pkg.items.drain(..split).collect();
        pin_best_coverage(&mut head, root, query, &plan);
        head.append(&mut pkg.items);
        pkg.items = head;
    } else if asks_for_docs(query) {
        // Docs stay in front. Pinning source over them would undo that.
        pin_code_ahead_of_commits(&mut pkg.items);
    } else {
        // Commits sort with source and used to fill the budget before the code
        // that answers the question. Keep two, after the code.
        pin_code_ahead_of_commits(&mut pkg.items);
        // The span that contains the question's words has to survive the budget
        // trim. Exact symbol hits stay in front of it.
        pin_best_coverage(&mut pkg.items, root, query, &plan);
    }
    fit_output_budget(
        &mut pkg,
        budget_tokens,
        opts.format,
        &neighbor_edges,
        &terms,
    );
    Ok(pkg)
}

/// Estimated tokens of the output pkg produces in format.
pub fn output_tokens(pkg: &ContextPackage, format: crate::render::OutputFormat) -> u32 {
    crate::render::estimate_tokens(&crate::render::render_for_budget(pkg, format))
}

fn set_used_tokens(pkg: &mut ContextPackage, format: crate::render::OutputFormat) {
    // used_tokens is itself rendered (digest header, JSON field), so writing it
    // can change the size being measured. Iterate until the written value
    // equals the rendered size. The size only depends on the digit count of
    // used_tokens and never shrinks as that count grows, so the sequence is
    // monotonic after the first step and reaches a fixed point.
    loop {
        let measured = output_tokens(pkg, format);
        if measured == pkg.used_tokens {
            break;
        }
        pkg.used_tokens = measured;
    }
}

/// Keep at most two commit spans, and put them after code so a budget trim
/// drops commit messages before the span that answers the question.
fn pin_code_ahead_of_commits(items: &mut Vec<ContextItem>) {
    let mut code = Vec::with_capacity(items.len());
    let mut commits = Vec::new();
    for item in items.drain(..) {
        let is_commit = item.path.starts_with("git://") || item.kind.as_deref() == Some("commit");
        if is_commit {
            if commits.len() < MAX_PACKAGE_COMMITS {
                commits.push(item);
            }
        } else {
            code.push(item);
        }
    }
    code.append(&mut commits);
    *items = code;
}

fn coverage_score(text: &str, term_stems: &[HashSet<String>]) -> u32 {
    let mut hit = HashSet::new();
    for line in text.lines() {
        let stems = stem_set_of_words(&words_in(line));
        for (i, stems_of_term) in term_stems.iter().enumerate() {
            if stems_of_term.iter().any(|s| stems.contains(s)) {
                hit.insert(i);
            }
        }
    }
    hit.len() as u32
}

fn is_pinned_code(root: &Path, path: &str) -> bool {
    if path.starts_with("git://") || is_manifest_or_doc(path) || is_test_or_fixture(path) {
        return false;
    }
    if generated_by_name(path) || generated_by_header(root, path) {
        return false;
    }
    let name = file_name(path).to_ascii_lowercase();
    !name.ends_with(".yml")
        && !name.ends_with(".yaml")
        && !name.ends_with(".json")
        && !name.ends_with(".toml")
        && !name.ends_with(".ini")
        && !name.ends_with(".lock")
}

/// How many files may contribute a pinned span. One file's early span can tie
/// on coverage and block a later file that states the mechanism.
const PIN_FILES: usize = 3;

/// Move the best short code span from each of a few files to the front of the
/// non-exact items, so a budget trim cannot drop the explanation.
fn pin_best_coverage(items: &mut Vec<ContextItem>, root: &Path, query: &str, plan: &QueryPlan) {
    let terms = coverage_terms(plan);
    if terms.is_empty() || items.len() < 2 {
        return;
    }
    let term_stems: Vec<HashSet<String>> = terms.iter().map(|term| stem_set(term)).collect();
    let exact_end = items
        .iter()
        .position(|item| !item.why.iter().any(|w| w == "exact_symbol"))
        .unwrap_or(items.len());
    if exact_end >= items.len() {
        return;
    }
    // A question that names a test, or asks about tests, already ranked that
    // file first. Leave it there.
    let head = &items[exact_end];
    if is_test_or_fixture(&head.path) {
        let stem = file_stem(&head.path);
        let named = query
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .any(|w| !is_stopword(w) && w.eq_ignore_ascii_case(stem));
        if named || query_mentions_tests(query) {
            return;
        }
    }
    // index, score, length, path. Ties keep the shorter span so a long route
    // cannot sit in front of the class body and be the last thing the budget holds.
    let mut best_by_path: Vec<(usize, u32, u32, String)> = Vec::new();
    for (i, item) in items.iter().enumerate().skip(exact_end) {
        if !is_pinned_code(root, &item.path)
            || item.end_line.saturating_sub(item.start_line) >= EXCERPT_MAX_LINES
        {
            continue;
        }
        let score = coverage_score(&item.text, &term_stems);
        if score < 2 {
            continue;
        }
        let len = item.end_line.saturating_sub(item.start_line);
        if let Some(existing) = best_by_path
            .iter_mut()
            .find(|(_, _, _, path)| path == &item.path)
        {
            let better = score > existing.1 || (score == existing.1 && len < existing.2);
            if better {
                existing.0 = i;
                existing.1 = score;
                existing.2 = len;
            }
        } else {
            best_by_path.push((i, score, len, item.path.clone()));
        }
    }
    if best_by_path.is_empty() {
        return;
    }
    best_by_path.sort_by(|a, b| b.1.cmp(&a.1).then(a.2.cmp(&b.2)).then(a.0.cmp(&b.0)));
    best_by_path.truncate(PIN_FILES);
    let picks: Vec<usize> = best_by_path.into_iter().map(|(i, _, _, _)| i).collect();
    if picks.iter().enumerate().all(|(n, i)| *i == exact_end + n) {
        return;
    }
    let mut remove_order = picks.clone();
    remove_order.sort_unstable_by(|a, b| b.cmp(a));
    let mut taken: Vec<(usize, ContextItem)> = Vec::new();
    for idx in remove_order {
        taken.push((idx, items.remove(idx)));
    }
    for (offset, original) in picks.iter().enumerate() {
        let pos = taken
            .iter()
            .position(|(i, _)| i == original)
            .expect("picked");
        let (_, item) = taken.remove(pos);
        items.insert(exact_end + offset, item);
    }
}

/// Drop lowest-ranked items from the end until the rendered output fits the
/// budget, then record the rendered size as used_tokens. A symbol that cannot
/// fit whole is trimmed to its signature, matching method signatures, matching
/// code lines, and a short docstring. Extra docstring text is kept only when
/// none of those lines match. The trimmed form is dropped when it still does
/// not fit.
fn fit_output_budget(
    pkg: &mut ContextPackage,
    budget_tokens: u32,
    format: crate::render::OutputFormat,
    neighbors: &[NeighborHit],
    terms: &[String],
) {
    let set_git_included = |pkg: &mut ContextPackage| {
        pkg.stats.git.included = pkg
            .items
            .iter()
            .filter(|i| i.kind.as_deref() == Some("commit"))
            .count() as u32;
    };
    set_git_included(pkg);
    set_used_tokens(pkg, format);
    let mut phase = vec![0u8; pkg.items.len()];
    while pkg.used_tokens > budget_tokens && !pkg.items.is_empty() {
        if trim_oversized_symbol(pkg, &mut phase, terms, |item| {
            crate::render::estimate_tokens(&item.text) + 80 > budget_tokens
        }) {
            set_git_included(pkg);
            set_used_tokens(pkg, format);
            continue;
        }
        let removed = pkg.items.pop().expect("non-empty");
        phase.pop();
        if removed.why.iter().any(|w| w == "palace") {
            if let Some(p) = pkg.stats.palace.as_mut() {
                p.included = p.included.saturating_sub(1);
                p.dropped_for_budget += 1;
            }
        }
        pkg.stats.dropped_for_budget += 1;
        pkg.edges = package_edges(&pkg.items, neighbors);
        pkg.stats.stale_index = stale_index_flag(pkg.stats.stale_omitted, pkg.items.len());
        // git.included is rendered in JSON, so update it before measuring.
        set_git_included(pkg);
        set_used_tokens(pkg, format);
    }
}

#[derive(Debug, Clone)]
struct SpanCand {
    path: String,
    start_line: u32,
    end_line: u32,
    symbol: Option<String>,
    kind: Option<String>,
    why: BTreeSet<String>,
    fts_norm: f64,
    neighbor_high: bool,
    neighbor_low: bool,
    /// Distinct alias words found in the symbol name (0 unless the span is an alias hit).
    alias_hits: u32,
    score: f64,
    prequoted: Option<String>,
    /// 0 = source, 1 = test or fixture, 2 = generated. Lower sorts first.
    noise: u8,
    /// Query terms found in this span's own text. Breaks ties toward the span
    /// that actually mentions the words the question asked about.
    term_hits: u32,
}

fn extract_quoted(query: &str) -> (Vec<String>, String) {
    let mut quoted = Vec::new();
    let mut rest = String::with_capacity(query.len());
    let mut chars = query.chars();
    while let Some(c) = chars.next() {
        if c == '"' {
            let mut inner = String::new();
            let mut closed = false;
            while let Some(ch) = chars.next() {
                if ch == '"' {
                    closed = true;
                    break;
                }
                inner.push(ch);
            }
            if closed {
                let t = inner.trim();
                if !t.is_empty() {
                    quoted.push(t.to_string());
                }
                rest.push(' ');
            } else {
                rest.push('"');
                rest.push_str(&inner);
            }
        } else {
            rest.push(c);
        }
    }
    (quoted, rest)
}

fn trim_token(raw: &str) -> String {
    raw.trim_matches(|c: char| {
        matches!(
            c,
            '?' | '!' | ',' | ';' | ':' | '(' | ')' | '[' | ']' | '{' | '}' | '\'' | '"'
        )
    })
    .to_string()
}

fn is_path_hint(token: &str) -> bool {
    if token.contains('/') {
        return true;
    }
    let mut chars = token.chars();
    matches!(chars.next(), Some('.')) && matches!(chars.next(), Some(c) if c.is_ascii_alphabetic())
}

fn file_stem(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    match name.rfind('.') {
        Some(i) if i > 0 => &name[..i],
        _ => name,
    }
}

fn stem_matches_token(path: &str, token: &str) -> bool {
    if token.is_empty() {
        return false;
    }
    let stem = file_stem(path).to_ascii_lowercase();
    let tok = token.to_ascii_lowercase();
    stem == tok || stem.starts_with(&format!("{tok}_")) || stem.starts_with(&format!("{tok}-"))
}

fn basename_tokens(plan: &QueryPlan) -> Vec<String> {
    let mut out = plan.symbol_terms.clone();
    for w in plan.fts_query.split_whitespace() {
        if !is_stopword(w) {
            push_unique(&mut out, w.to_string());
        }
    }
    out
}

fn span_matches_query(span: &SpanCand, tokens: &[String]) -> bool {
    tokens.iter().any(|t| {
        stem_matches_token(&span.path, t)
            || span
                .symbol
                .as_ref()
                .is_some_and(|n| n.to_ascii_lowercase().contains(&t.to_ascii_lowercase()))
    })
}

fn fts_spans_for_hit(
    store: &Store,
    hit: &FtsHit,
    fts_norm: f64,
    plan: &QueryPlan,
    match_terms: &[String],
    aliases: &[String],
) -> Result<Vec<SpanCand>, Error> {
    let file_syms = store.lookup_symbols_in_path(&hit.path, CAP_SYMBOLS)?;
    let mut out = Vec::new();
    for h in &file_syms {
        if h.kind == SymbolKind::Heading || h.kind == SymbolKind::Selector {
            continue;
        }
        if !match_terms.iter().any(|t| {
            h.name.eq_ignore_ascii_case(t)
                || h.name
                    .to_ascii_lowercase()
                    .contains(&t.to_ascii_lowercase())
        }) {
            let alias_hits = alias_word_hits(&h.name, aliases);
            if alias_hits > 0 {
                let mut why = BTreeSet::new();
                why.insert("alias".to_string());
                let mut span = span_from_symbol(h, why);
                span.alias_hits = alias_hits;
                out.push(span);
            }
            continue;
        }
        let exact = plan
            .symbol_terms
            .iter()
            .any(|t| h.name.eq_ignore_ascii_case(t));
        let mut why = why_for_symbol(h, exact);
        why.insert("fts".into());
        let mut span = span_from_symbol(h, why);
        span.fts_norm = fts_norm;
        out.push(span);
    }
    if out.is_empty() {
        let mut why = BTreeSet::new();
        why.insert("fts".into());
        out.push(SpanCand {
            path: hit.path.clone(),
            start_line: 1,
            end_line: FTS_SPAN_LINES,
            symbol: None,
            kind: None,
            why,
            fts_norm,
            neighbor_high: false,
            neighbor_low: false,
            alias_hits: 0,
            score: 0.0,
            prequoted: None,
            noise: 0,
            term_hits: 0,
        });
    }
    Ok(out)
}

fn is_symbol_term(token: &str) -> bool {
    if token.is_empty() {
        return false;
    }
    let dotted: Vec<&str> = token.split('.').collect();
    if dotted.len() > 1 && dotted.iter().all(|p| is_ident(p)) {
        return true;
    }
    is_ident(token) && token.chars().any(|c| c.is_ascii_uppercase() || c == '_')
}

fn is_ident(token: &str) -> bool {
    let mut chars = token.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {
            chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        }
        _ => false,
    }
}

fn is_stopword(token: &str) -> bool {
    STOPWORDS.iter().any(|w| token.eq_ignore_ascii_case(w))
}

fn is_common_word(token: &str) -> bool {
    COMMON_WORDS.iter().any(|w| token.eq_ignore_ascii_case(w))
}

/// Why and history questions are answered by commits and ADRs as well as code.
fn is_why_or_history(query: &str) -> bool {
    query.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| {
        matches!(
            w.to_ascii_lowercase().as_str(),
            "why" | "history" | "historical" | "decision" | "decisions" | "decided" | "rationale"
        )
    })
}

fn is_history_item(item: &ContextItem) -> bool {
    item.path.starts_with("git://")
        || item.kind.as_deref() == Some("commit")
        || item.kind.as_deref() == Some("decision")
        || crate::extract::markdown::is_adr_path(&item.path)
}

fn push_unique(out: &mut Vec<String>, item: String) {
    if !out.iter().any(|e| e == &item) {
        out.push(item);
    }
}

/// Words probed in addition to the plan when the question uses a word the code
/// usually does not (`authentication` -> `auth`, `verify`, ...).
#[derive(Debug, Default, PartialEq, Eq)]
struct AliasProbes {
    /// Query words that have alias entries. Code names rarely contain them as a
    /// separate FTS token (`loginUser`), so they are probed as whole words too.
    own: Vec<String>,
    /// Related words from the alias table. Their hits always rank below real matches.
    related: Vec<String>,
}

impl AliasProbes {
    fn is_empty(&self) -> bool {
        self.own.is_empty() && self.related.is_empty()
    }

    fn all(&self) -> Vec<String> {
        let mut out = self.own.clone();
        for word in &self.related {
            push_unique(&mut out, word.clone());
        }
        out
    }
}

fn alias_probes(plan: &QueryPlan) -> AliasProbes {
    const TABLE: &[(&str, &[&str])] = &[
        (
            "authentication",
            &["auth", "session", "token", "verify", "login", "credential"],
        ),
        (
            "authenticate",
            &["auth", "session", "token", "verify", "login", "credential"],
        ),
        (
            "authenticated",
            &["auth", "session", "token", "verify", "login", "credential"],
        ),
        ("auth", &["session", "token", "verify", "login"]),
        ("login", &["auth", "session", "signin"]),
        ("signin", &["auth", "session", "login"]),
        ("websocket", &["socket"]),
        ("websockets", &["socket", "websocket"]),
        // `get_db` / `init_db` do not contain the word "database".
        ("database", &["db"]),
        ("databases", &["db"]),
    ];
    let mut seeds = Vec::new();
    for term in &plan.symbol_terms {
        push_unique(&mut seeds, term.to_ascii_lowercase());
    }
    for word in plan.fts_query.split_whitespace() {
        push_unique(&mut seeds, word.to_ascii_lowercase());
    }
    let mut probes = AliasProbes::default();
    let is_plan_term = |word: &str| {
        plan.symbol_terms
            .iter()
            .any(|term| term.eq_ignore_ascii_case(word))
    };
    for seed in &seeds {
        for (key, vals) in TABLE {
            if seed != key {
                continue;
            }
            if !is_plan_term(key) {
                push_unique(&mut probes.own, (*key).to_string());
            }
            for val in *vals {
                push_unique(&mut probes.related, (*val).to_string());
            }
        }
    }
    let own = probes.own.clone();
    probes
        .related
        .retain(|word| !own.contains(word) && !is_plan_term(word));
    probes
}

/// Lowercased words of an identifier: splits on `_`, `-`, `.` and on camelCase
/// boundaries (`verifyToken` -> verify, token; `HTTPServer` -> http, server).
fn name_words(name: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    for chunk in name.split(|c: char| !c.is_ascii_alphanumeric()) {
        let chars: Vec<char> = chunk.chars().collect();
        let mut start = 0;
        for i in 1..chars.len() {
            let (prev, cur) = (chars[i - 1], chars[i]);
            let next_lower = chars.get(i + 1).is_some_and(|c| c.is_ascii_lowercase());
            let boundary = (prev.is_ascii_lowercase() || prev.is_ascii_digit())
                && cur.is_ascii_uppercase()
                || prev.is_ascii_uppercase() && cur.is_ascii_uppercase() && next_lower;
            if boundary {
                words.push(
                    chars[start..i]
                        .iter()
                        .collect::<String>()
                        .to_ascii_lowercase(),
                );
                start = i;
            }
        }
        if start < chars.len() {
            words.push(
                chars[start..]
                    .iter()
                    .collect::<String>()
                    .to_ascii_lowercase(),
            );
        }
    }
    words
}

/// True when `alias` is a whole word of `name`, or equals a run of adjacent words
/// (`signIn` matches `signin`). Substrings inside a word never match.
fn alias_matches_name(words: &[String], alias: &str) -> bool {
    alias_run_matches(words, alias, false)
}

/// Like `alias_matches_name`; with `from_start` the run must begin at the first word,
/// i.e. `alias` is a true prefix of the name (`loginUser` for `login`, not `useLogin`).
fn alias_run_matches(words: &[String], alias: &str, from_start: bool) -> bool {
    let alias = alias.to_ascii_lowercase();
    if alias.is_empty() {
        return false;
    }
    let last_start = if from_start { 1 } else { words.len() };
    (0..last_start.min(words.len())).any(|start| {
        let mut joined = String::new();
        for word in &words[start..] {
            joined.push_str(word);
            if joined == alias {
                return true;
            }
            if joined.len() >= alias.len() {
                break;
            }
        }
        false
    })
}

/// How many distinct aliases match `name` as whole words.
fn alias_word_hits(name: &str, aliases: &[String]) -> u32 {
    if aliases.is_empty() {
        return 0;
    }
    let words = name_words(name);
    aliases
        .iter()
        .filter(|alias| alias_matches_name(&words, alias))
        .count() as u32
}

/// Symbols that contain a probe word as a whole word, best first. Skips ids already
/// found by real matches. `prefix` marks hits where one of the query's own words is a
/// true prefix of the name; those count as real matches.
struct AliasSymbol {
    hit: SymbolHit,
    words: u32,
    prefix: bool,
}

fn collect_alias_symbols(
    store: &Store,
    probes: &AliasProbes,
    skip: &HashSet<i64>,
    cap: usize,
) -> Result<Vec<AliasSymbol>, Error> {
    if probes.is_empty() || cap == 0 {
        return Ok(Vec::new());
    }
    let all = probes.all();
    let mut found: HashMap<i64, SymbolHit> = HashMap::new();
    for word in &all {
        for hit in store.lookup_symbols_containing(word, ALIAS_CANDIDATES)? {
            if !skip.contains(&hit.id) && alias_matches_name(&name_words(&hit.name), word) {
                found.entry(hit.id).or_insert(hit);
            }
        }
    }
    let mut out: Vec<AliasSymbol> = found
        .into_values()
        .map(|hit| {
            let words = name_words(&hit.name);
            let prefix = probes
                .own
                .iter()
                .any(|own| alias_run_matches(&words, own, true));
            let n = alias_word_hits(&hit.name, &all);
            AliasSymbol {
                hit,
                words: n,
                prefix,
            }
        })
        .collect();
    out.sort_by(|a, b| {
        b.prefix
            .cmp(&a.prefix)
            .then_with(|| b.words.cmp(&a.words))
            .then_with(|| a.hit.name.cmp(&b.hit.name))
            .then_with(|| a.hit.path.cmp(&b.hit.path))
    });
    out.truncate(cap);
    Ok(out)
}

/// Quote one FTS term as a phrase so punctuation cannot break the query syntax.
fn fts_phrase(term: &str) -> String {
    format!("\"{term}\"", term = term.replace('"', ""))
}

/// Returns the hits in rank order (strict hits first, then OR fallback hits)
/// and the set of paths that only matched through the OR fallback.
fn collect_fts(
    store: &Store,
    plan: &QueryPlan,
    reserve_source: bool,
) -> Result<(Vec<FtsHit>, HashSet<String>), Error> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut or_paths = HashSet::new();
    if !plan.fts_query.is_empty() {
        for h in fts_try(store, &plan.fts_query, CAP_FTS)? {
            if seen.insert(h.path.clone()) {
                out.push(h);
                if out.len() >= CAP_FTS {
                    break;
                }
            }
        }
        let terms: Vec<&str> = plan.fts_query.split_whitespace().collect();
        if out.len() < OR_FALLBACK_BELOW && out.len() < CAP_FTS && terms.len() >= 2 {
            let or_q = terms
                .iter()
                .map(|t| fts_phrase(t))
                .collect::<Vec<_>>()
                .join(" OR ");
            // bm25 order comes from the store (ORDER BY rank).
            for h in fts_match(store, &or_q, CAP_FTS)? {
                if out.len() >= CAP_FTS {
                    break;
                }
                if seen.insert(h.path.clone()) {
                    or_paths.insert(h.path.clone());
                    out.push(h);
                }
            }
        }
    }
    for term in &plan.symbol_terms {
        if out.len() >= CAP_FTS {
            break;
        }
        let remain = CAP_FTS - out.len();
        for h in fts_try(store, term, remain)? {
            if seen.insert(h.path.clone()) {
                out.push(h);
                if out.len() >= CAP_FTS {
                    break;
                }
            }
        }
    }
    if reserve_source {
        reserve_source_hits(store, plan, &mut out, &mut seen)?;
    }
    Ok((out, or_paths))
}

/// Non-doc files kept for a code-behavior question when docs would
/// otherwise take every FTS slot.
const SOURCE_RESERVE: usize = 5;
const WIDE_FTS: usize = CAP_FTS * 3;

fn reserve_source_hits(
    store: &Store,
    plan: &QueryPlan,
    out: &mut Vec<FtsHit>,
    seen: &mut HashSet<String>,
) -> Result<(), Error> {
    if plan.fts_query.is_empty() {
        return Ok(());
    }
    // Tests and fixtures are not the implementation this reserve is holding open.
    let present = out
        .iter()
        .filter(|hit| !is_manifest_or_doc(&hit.path) && !is_test_or_fixture(&hit.path))
        .count();
    if present >= SOURCE_RESERVE {
        return Ok(());
    }
    let need = SOURCE_RESERVE - present;
    let wide = fts_try(store, &plan.fts_query, WIDE_FTS)?;
    let mut extra = Vec::new();
    for hit in wide {
        if seen.contains(&hit.path)
            || is_manifest_or_doc(&hit.path)
            || is_test_or_fixture(&hit.path)
        {
            continue;
        }
        extra.push(hit);
        if extra.len() >= need {
            break;
        }
    }
    if extra.is_empty() {
        return Ok(());
    }
    let mut to_free = extra.len();
    while to_free > 0 && out.len() + to_free > CAP_FTS {
        let Some(pos) = out.iter().rposition(|hit| is_manifest_or_doc(&hit.path)) else {
            break;
        };
        let removed = out.remove(pos);
        seen.remove(&removed.path);
        to_free -= 1;
    }
    for hit in extra {
        if out.len() >= CAP_FTS {
            break;
        }
        if seen.insert(hit.path.clone()) {
            out.push(hit);
        }
    }
    Ok(())
}

fn hyphen_underscore_or_query(query: &str) -> Option<String> {
    if !(query.contains('-') || query.contains('_')) {
        return None;
    }
    let parts: Vec<&str> = query
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    if parts.len() < 2 {
        return None;
    }
    Some(parts.join(" OR "))
}

fn fts_try(store: &Store, query: &str, limit: usize) -> Result<Vec<FtsHit>, Error> {
    if query.trim().is_empty() || limit == 0 {
        return Ok(vec![]);
    }
    let mut out = fts_match(store, query, limit)?;
    let Some(or_q) = hyphen_underscore_or_query(query) else {
        return Ok(out);
    };
    if out.len() >= limit {
        return Ok(out);
    }
    let mut seen: HashSet<String> = out.iter().map(|h| h.path.clone()).collect();
    for h in fts_match(store, &or_q, limit)? {
        if seen.insert(h.path.clone()) {
            out.push(h);
            if out.len() >= limit {
                break;
            }
        }
    }
    Ok(out)
}

fn fts_match(store: &Store, query: &str, limit: usize) -> Result<Vec<FtsHit>, Error> {
    match store.fts_search(query, limit) {
        Ok(hits) => Ok(hits),
        Err(_) => {
            let quoted = format!("\"{}\"", query.replace('"', ""));
            match store.fts_search(&quoted, limit) {
                Ok(hits) => Ok(hits),
                Err(_) => {
                    let tokens: Vec<&str> = query
                        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                        .filter(|t| !t.is_empty())
                        .collect();
                    if tokens.is_empty() {
                        Ok(vec![])
                    } else {
                        match store.fts_search(&tokens.join(" "), limit) {
                            Ok(hits) => Ok(hits),
                            Err(_) => Ok(vec![]),
                        }
                    }
                }
            }
        }
    }
}

fn collect_neighbors(
    store: &Store,
    accepted: &[SymbolHit],
    by_id: &mut HashMap<i64, SymbolHit>,
) -> Result<(Vec<(SymbolHit, NeighborHit)>, Vec<NeighborHit>), Error> {
    let mut edges = Vec::new();
    let mut high: Vec<NeighborHit> = Vec::new();
    let mut low: Vec<NeighborHit> = Vec::new();
    let accepted_ids: HashSet<i64> = accepted.iter().map(|h| h.id).collect();

    for h in accepted {
        for n in store.neighbors(h.id, CAP_NEIGHBORS)? {
            edges.push(n.clone());
            match n.confidence {
                Confidence::High => high.push(n),
                Confidence::Low => low.push(n),
            }
        }
    }

    let mut cands = Vec::new();
    let mut taken = HashSet::new();
    for n in high.into_iter().chain(low) {
        if taken.len() >= CAP_NEIGHBORS {
            break;
        }
        let other_id = if accepted_ids.contains(&n.src_id) && !accepted_ids.contains(&n.dst_id) {
            n.dst_id
        } else if accepted_ids.contains(&n.dst_id) && !accepted_ids.contains(&n.src_id) {
            n.src_id
        } else {
            continue;
        };
        if !taken.insert(other_id) {
            continue;
        }
        let hit = match resolve_neighbor(store, by_id, other_id, &n)? {
            Some(h) => h,
            None => {
                taken.remove(&other_id);
                continue;
            }
        };
        by_id.insert(hit.id, hit.clone());
        cands.push((hit, n));
    }
    Ok((cands, edges))
}

fn resolve_neighbor(
    store: &Store,
    by_id: &HashMap<i64, SymbolHit>,
    other_id: i64,
    n: &NeighborHit,
) -> Result<Option<SymbolHit>, Error> {
    if let Some(h) = by_id.get(&other_id) {
        return Ok(Some(h.clone()));
    }
    let (name, path) = if n.src_id == other_id {
        (n.src_name.as_str(), n.src_path.as_str())
    } else {
        (n.dst_name.as_str(), n.dst_path.as_str())
    };
    Ok(store
        .lookup_symbols_exact(name, CAP_SYMBOLS)?
        .into_iter()
        .find(|h| h.id == other_id && h.path == path))
}

fn neighbor_why(kind: EdgeKind) -> &'static str {
    match kind {
        EdgeKind::Import => "import_neighbor",
        EdgeKind::Call => "call_neighbor",
        EdgeKind::Supersedes => "supersedes_neighbor",
    }
}

fn collect_decisions(
    store: &Store,
    terms: &[String],
    extra_names: &[String],
    cap: usize,
) -> Result<Vec<(SymbolHit, bool)>, Error> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    if cap == 0 {
        return Ok(out);
    }
    for term in terms {
        if out.len() >= cap {
            break;
        }
        if term.is_empty() {
            continue;
        }
        let remain = cap - out.len();
        for h in store.lookup_symbols_kind_exact(term, SymbolKind::Decision, remain)? {
            if seen.insert(h.id) {
                out.push((h, true));
                if out.len() >= cap {
                    return Ok(out);
                }
            }
        }
        let remain = cap - out.len();
        for h in store.lookup_symbols_kind_prefix(term, SymbolKind::Decision, remain)? {
            if seen.insert(h.id) {
                out.push((h, false));
                if out.len() >= cap {
                    return Ok(out);
                }
            }
        }
    }
    for name in extra_names {
        if out.len() >= cap {
            break;
        }
        if name.is_empty() {
            continue;
        }
        let remain = cap - out.len();
        for h in store.lookup_symbols_kind_exact(name, SymbolKind::Decision, remain)? {
            if seen.insert(h.id) {
                out.push((h, true));
                if out.len() >= cap {
                    return Ok(out);
                }
            }
        }
    }
    Ok(out)
}

fn collect_supersedes_neighbors(
    store: &Store,
    decisions: &[(SymbolHit, bool)],
    by_id: &mut HashMap<i64, SymbolHit>,
) -> Result<(Vec<(SymbolHit, NeighborHit)>, Vec<NeighborHit>), Error> {
    let mut edges = Vec::new();
    let mut high: Vec<NeighborHit> = Vec::new();
    let mut low: Vec<NeighborHit> = Vec::new();
    let accepted_ids: HashSet<i64> = decisions.iter().map(|(h, _)| h.id).collect();

    for (h, _) in decisions {
        for n in store.neighbors(h.id, SUPERSEDES_NEIGHBOR_CAP)? {
            if n.kind != EdgeKind::Supersedes {
                continue;
            }
            edges.push(n.clone());
            match n.confidence {
                Confidence::High => high.push(n),
                Confidence::Low => low.push(n),
            }
        }
    }

    let mut cands = Vec::new();
    let mut taken = HashSet::new();
    for n in high.into_iter().chain(low) {
        if taken.len() >= SUPERSEDES_NEIGHBOR_CAP {
            break;
        }
        let other_id = if accepted_ids.contains(&n.src_id) && !accepted_ids.contains(&n.dst_id) {
            n.dst_id
        } else if accepted_ids.contains(&n.dst_id) && !accepted_ids.contains(&n.src_id) {
            n.src_id
        } else {
            continue;
        };
        if !taken.insert(other_id) {
            continue;
        }
        let hit = match resolve_neighbor(store, by_id, other_id, &n)? {
            Some(h) => h,
            None => {
                taken.remove(&other_id);
                continue;
            }
        };
        by_id.insert(hit.id, hit.clone());
        cands.push((hit, n));
    }
    Ok((cands, edges))
}

fn collect_commits(
    store: &Store,
    plan: &QueryPlan,
) -> Result<(Vec<SpanCand>, HashMap<String, i64>, u32), Error> {
    let fts_hits = if plan.fts_query.is_empty() {
        vec![]
    } else {
        match store.search_commits_fts(&plan.fts_query, COMMIT_FTS_CAP) {
            Ok(v) => v,
            Err(_) => vec![],
        }
    };
    let subject = match store.search_commits_subject(&plan.symbol_terms, COMMIT_FTS_CAP) {
        Ok(v) => v,
        Err(_) => vec![],
    };
    let mut fts_norm_by_sha: HashMap<String, f64> = HashMap::new();
    for (idx, (hit, _)) in fts_hits.iter().enumerate() {
        fts_norm_by_sha
            .entry(hit.sha.clone())
            .or_insert(1.0 / (1.0 + idx as f64));
    }
    let mut seen = HashSet::new();
    let mut ordered: Vec<(CommitHit, f64)> = Vec::new();
    for hit in subject {
        if ordered.len() >= COMMIT_FTS_CAP {
            break;
        }
        if seen.insert(hit.sha.clone()) {
            let fts_norm = fts_norm_by_sha.get(&hit.sha).copied().unwrap_or(1.0);
            ordered.push((hit, fts_norm));
        }
    }
    for (idx, (hit, _)) in fts_hits.into_iter().enumerate() {
        if ordered.len() >= COMMIT_FTS_CAP {
            break;
        }
        if seen.insert(hit.sha.clone()) {
            ordered.push((hit, 1.0 / (1.0 + idx as f64)));
        }
    }
    let commits_considered = ordered.len() as u32;
    let mut ids = HashMap::new();
    let mut spans = Vec::new();
    for (hit, fts_norm) in ordered {
        ids.insert(hit.sha.clone(), hit.id);
        let mut why = BTreeSet::new();
        why.insert("commit".into());
        why.insert("commit_fts".into());
        let prequoted = if hit.body.is_empty() {
            hit.subject.clone()
        } else {
            format!("{}\n\n{}", hit.subject, hit.body)
        };
        spans.push(SpanCand {
            path: format!("git://{}", hit.sha),
            start_line: 1,
            end_line: 1,
            symbol: Some(hit.sha.chars().take(7).collect()),
            kind: Some("commit".into()),
            why,
            fts_norm,
            neighbor_high: false,
            neighbor_low: false,
            alias_hits: 0,
            score: 0.0,
            prequoted: Some(prequoted),
            noise: 0,
            term_hits: 0,
        });
    }
    Ok((spans, ids, commits_considered))
}

fn why_for_symbol(h: &SymbolHit, exact_first: bool) -> BTreeSet<String> {
    let mut why = BTreeSet::new();
    if exact_first {
        why.insert("exact_symbol".into());
    } else {
        why.insert("prefix_symbol".into());
    }
    if h.kind == SymbolKind::Heading {
        why.insert("heading".into());
    }
    if h.kind == SymbolKind::Selector {
        why.insert("selector".into());
    }
    if h.kind == SymbolKind::Decision {
        why.insert("decision".into());
    }
    why
}

fn span_from_symbol(h: &SymbolHit, why: BTreeSet<String>) -> SpanCand {
    SpanCand {
        path: h.path.clone(),
        start_line: h.start_line,
        end_line: h.end_line.max(h.start_line),
        symbol: Some(h.name.clone()),
        kind: Some(h.kind.as_str().to_string()),
        why,
        fts_norm: 0.0,
        neighbor_high: false,
        neighbor_low: false,
        alias_hits: 0,
        score: 0.0,
        prequoted: None,
        noise: 0,
        term_hits: 0,
    }
}

fn heading_in_file(
    store: &Store,
    path: &str,
    terms: &[String],
    known: &[SymbolHit],
) -> Result<Option<SymbolHit>, Error> {
    for h in known {
        if h.path == path && h.kind == SymbolKind::Heading && name_matches(&h.name, terms) {
            return Ok(Some(h.clone()));
        }
    }
    for term in terms {
        for h in store.lookup_symbols_exact(term, CAP_SYMBOLS)? {
            if h.path == path && h.kind == SymbolKind::Heading {
                return Ok(Some(h));
            }
        }
    }
    Ok(None)
}

fn name_matches(name: &str, terms: &[String]) -> bool {
    let lower = name.to_ascii_lowercase();
    terms
        .iter()
        .any(|t| name.eq_ignore_ascii_case(t) || lower.contains(&t.to_ascii_lowercase()))
}

fn fuse_spans(spans: Vec<SpanCand>) -> Vec<SpanCand> {
    let mut map: HashMap<(String, u32, u32), SpanCand> = HashMap::new();
    for s in spans {
        let key = (s.path.clone(), s.start_line, s.end_line);
        if let Some(dst) = map.get_mut(&key) {
            fuse_into(dst, s);
        } else {
            map.insert(key, s);
        }
    }
    map.into_values().collect()
}

fn fuse_into(dst: &mut SpanCand, src: SpanCand) {
    dst.why.extend(src.why);
    if dst.symbol.is_none() {
        dst.symbol = src.symbol;
        dst.kind = src.kind;
    }
    dst.fts_norm = dst.fts_norm.max(src.fts_norm);
    dst.neighbor_high |= src.neighbor_high;
    dst.neighbor_low |= src.neighbor_low;
    dst.alias_hits = dst.alias_hits.max(src.alias_hits);
    if dst.prequoted.is_none() {
        dst.prequoted = src.prequoted;
    }
}

fn rescore(span: &mut SpanCand, path_hints: &[String], top_files: &HashSet<String>) {
    if path_hints.iter().any(|h| span.path.contains(h.as_str())) {
        span.why.insert("path_hint".into());
    }
    let mut score = 0.0;
    if span.why.contains("exact_symbol") {
        score += 5.0;
    }
    if span.why.contains("prefix_symbol") {
        score += 3.0;
    }
    if span.why.contains("alias") {
        // Below every real match (prefix 3, fts up to 2): alias hits only break ties.
        score += (0.5 * f64::from(span.alias_hits.max(1))).min(1.5);
    }
    if span.why.contains("path_basename") {
        score += 3.0;
    }
    if span.why.contains("fts") {
        score += 2.0 * span.fts_norm;
    }
    if span.why.contains("heading") || span.why.contains("selector") {
        score += 2.0;
    }
    if span.neighbor_high {
        score += 1.5;
    } else if span.neighbor_low {
        score += 0.5;
    }
    if path_hints.iter().any(|h| span.path.contains(h.as_str())) {
        score += 1.0;
    }
    if top_files.contains(&span.path) {
        score += 1.0;
    }
    if span.why.contains("commit_fts") {
        score += 2.0 * span.fts_norm;
    }
    if span.why.contains("commit_path") {
        score += 1.0;
    }
    span.score = score;
}

fn dedupe_spans(spans: Vec<SpanCand>) -> Vec<SpanCand> {
    let mut by_path: HashMap<String, Vec<SpanCand>> = HashMap::new();
    for s in spans {
        by_path.entry(s.path.clone()).or_default().push(s);
    }
    let mut out = Vec::new();
    for (_, group) in by_path {
        out.extend(merge_path_spans(group));
    }
    out
}

fn merge_path_spans(mut spans: Vec<SpanCand>) -> Vec<SpanCand> {
    // `<file>` covers the whole file. Left in beside a real symbol, it swallows that symbol.
    let has_named = spans
        .iter()
        .any(|s| s.symbol.as_deref().is_some_and(|name| name != "<file>"));
    if has_named {
        spans.retain(|s| s.symbol.as_deref() != Some("<file>"));
    }
    let symbols: Vec<SpanCand> = spans
        .iter()
        .filter(|s| s.symbol.is_some())
        .cloned()
        .collect();
    spans.retain(|s| {
        if s.symbol.is_some() || !s.why.contains("fts") {
            return true;
        }
        // Drop a symbol-less span only when a named span already covers it.
        // A wider excerpt still has the lines the function does not (the
        // Argon2 setup above get_password_hash, the dummy-hash constant).
        !symbols
            .iter()
            .any(|sym| sym.start_line <= s.start_line && sym.end_line >= s.end_line)
    });
    spans.sort_by(|a, b| {
        a.start_line
            .cmp(&b.start_line)
            .then(a.end_line.cmp(&b.end_line))
            .then(
                b.score
                    .partial_cmp(&a.score)
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
    });
    let mut out: Vec<SpanCand> = Vec::new();
    for s in spans {
        if let Some(last) = out.last_mut() {
            if s.start_line <= last.end_line {
                last.start_line = last.start_line.min(s.start_line);
                last.end_line = last.end_line.max(s.end_line);
                fuse_into(last, s);
                continue;
            }
        }
        out.push(s);
    }
    out
}

/// 0: exact symbol match; 1: any strict match; 2: OR-fallback-only text match.
fn rank_tier(s: &SpanCand) -> u8 {
    if s.why.contains("exact_symbol") {
        0
    } else if s.why.contains("fts_or") && !s.why.contains("path_basename") {
        // OR-fallback spans also carry `fts` (and may carry `prefix_symbol`),
        // so only a basename match keeps them out of this tier.
        2
    } else {
        1
    }
}

/// Maximum spans one file contributes to a package.
const MAX_ITEMS_PER_FILE: usize = 3;
const MAX_PACKAGE_COMMITS: usize = 2;
const NOISE_SOURCE: u8 = 0;
const NOISE_DOC: u8 = 1;
const NOISE_TEST: u8 = 2;
const NOISE_GENERATED: u8 = 3;
const EXCERPT_MAX_LINES: u32 = 40;
const EXCERPT_GAP: u32 = 18;
/// Lines above a function that may hold the constant the body names.
const EXCERPT_LOOKBACK: u32 = 12;
const GENERATED_HEADER_LINES: usize = 5;

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Name patterns: *.gen.*, *.generated.*, *_pb2.py, *_pb2_grpc.py.
fn generated_by_name(path: &str) -> bool {
    let name = file_name(path).to_ascii_lowercase();
    let parts: Vec<&str> = name.split('.').collect();
    if parts.len() >= 3
        && parts[1..parts.len() - 1]
            .iter()
            .any(|p| *p == "gen" || *p == "generated")
    {
        return true;
    }
    name.ends_with("_pb2.py") || name.ends_with("_pb2_grpc.py")
}

/// Docs and manifests match almost every English question and are not the mechanism.
fn is_manifest_or_doc(path: &str) -> bool {
    let name = file_name(path).to_ascii_lowercase();
    name.ends_with(".md")
        || name.ends_with(".rst")
        || name == "package.json"
        || name.ends_with(".lock")
        || name == "bun.lock"
}

fn generated_by_header(root: &Path, path: &str) -> bool {
    use std::io::BufRead;
    let Ok(file) = std::fs::File::open(root.join(path)) else {
        return false;
    };
    std::io::BufReader::new(file)
        .lines()
        .take(GENERATED_HEADER_LINES)
        .map_while(Result::ok)
        .any(|line| {
            let l = line.to_ascii_lowercase();
            l.contains("auto-generated") || l.contains("@generated")
        })
}

fn is_test_or_fixture(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let mut comps: Vec<&str> = lower.split('/').collect();
    let name = comps.pop().unwrap_or("");
    if comps.iter().any(|c| {
        matches!(
            *c,
            "test"
                | "tests"
                | "__tests__"
                | "spec"
                | "specs"
                | "fixture"
                | "fixtures"
                | "__fixtures__"
                | "testdata"
                | "e2e"
        )
    }) {
        return true;
    }
    let stem = name.split('.').next().unwrap_or(name);
    let dotted: Vec<&str> = name.split('.').collect();
    stem.starts_with("test_")
        || stem.ends_with("_test")
        || stem == "conftest"
        || (dotted.len() >= 3
            && dotted[1..dotted.len() - 1]
                .iter()
                .any(|p| *p == "spec" || *p == "test"))
}

fn query_words(query: &str) -> Vec<String> {
    query
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_ascii_lowercase())
        .collect()
}

/// The question asks for documentation, so docs stay ahead of source.
fn asks_for_docs(query: &str) -> bool {
    query_words(query).iter().any(|word| {
        matches!(
            word.as_str(),
            "doc"
                | "docs"
                | "document"
                | "documents"
                | "documentation"
                | "documented"
                | "readme"
                | "changelog"
        )
    })
}

/// A question about how code behaves. "work" is not required.
/// "how is the widget pipeline invoked?" counts. A docs question does not.
fn is_code_behavior(query: &str) -> bool {
    if asks_for_docs(query) {
        return false;
    }
    query_words(query)
        .iter()
        .any(|word| matches!(word.as_str(), "how" | "where" | "when"))
}

fn is_test_word(word: &str) -> bool {
    matches!(
        word,
        "test" | "tests" | "testing" | "spec" | "specs" | "fixture" | "fixtures"
    )
}

/// The word after "test" names the test itself (`test file`, `test suite`),
/// not a source component (`test runner`).
fn is_test_meta(word: &str) -> bool {
    matches!(
        word,
        "case"
            | "cases"
            | "suite"
            | "suites"
            | "file"
            | "files"
            | "function"
            | "functions"
            | "method"
            | "methods"
            | "code"
            | "module"
            | "modules"
            | "class"
            | "classes"
            | "coverage"
            | "data"
    )
}

fn query_mentions_tests(query: &str) -> bool {
    let words = query_words(query);
    words.iter().enumerate().any(|(i, word)| {
        if !is_test_word(word) {
            return false;
        }
        // "tests" / "specs" / "fixtures" ask for the suite.
        if matches!(word.as_str(), "tests" | "specs" | "fixtures") {
            return true;
        }
        // "test runner" modifies a source component, so test files stay down-ranked.
        match words.get(i + 1).map(String::as_str) {
            Some(next) if !is_stopword(next) && !is_test_word(next) && !is_test_meta(next) => false,
            _ => true,
        }
    })
}

/// True when the query names this file (path or file stem) or one of its symbols.
fn query_names_file_or_symbol(span: &SpanCand, query: &str, plan: &QueryPlan) -> bool {
    let lower = query.to_ascii_lowercase();
    let path = span.path.to_ascii_lowercase();
    if lower.contains(&path) {
        return true;
    }
    let stem = file_stem(&span.path).to_ascii_lowercase();
    let words: Vec<String> = lower
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.'))
        .map(|w| w.trim_matches('.'))
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect();
    if stem.len() >= 3
        && words.iter().any(|w| {
            !is_stopword(w) && (*w == stem || *w == file_name(&path) || file_stem(w) == stem)
        })
    {
        return true;
    }
    if plan
        .path_hints
        .iter()
        .any(|h| path.contains(&h.to_ascii_lowercase()))
    {
        return true;
    }
    if let Some(sym) = &span.symbol {
        let sym = sym.to_ascii_lowercase();
        if sym.len() >= 3 && words.iter().any(|w| *w == sym) {
            return true;
        }
    }
    false
}

fn classify_noise(spans: &mut [SpanCand], root: &Path, query: &str) {
    let plan = plan_query(query);
    let mentions_tests = query_mentions_tests(query);
    let history = is_why_or_history(query);
    let doc_question = asks_for_docs(query);
    let mut generated_cache: HashMap<String, bool> = HashMap::new();
    for s in spans.iter_mut() {
        if s.path.starts_with("git://") {
            s.noise = NOISE_SOURCE;
            continue;
        }
        if history
            && (s.kind.as_deref() == Some("decision")
                || crate::extract::markdown::is_adr_path(&s.path))
        {
            s.noise = NOISE_SOURCE;
            continue;
        }
        let generated = *generated_cache
            .entry(s.path.clone())
            .or_insert_with(|| generated_by_name(&s.path) || generated_by_header(root, &s.path));
        let named = query_names_file_or_symbol(s, query, &plan);
        s.noise = if generated {
            // Generated files rank last unless the query names the file or symbol.
            if named {
                NOISE_SOURCE
            } else {
                NOISE_GENERATED
            }
        } else if is_manifest_or_doc(&s.path) {
            // A docs question ranks the docs with source. Other docs stay behind
            // unless the query names that file.
            if doc_question || named {
                NOISE_SOURCE
            } else {
                NOISE_DOC
            }
        } else if doc_question && !is_test_or_fixture(&s.path) {
            NOISE_DOC
        } else if is_test_or_fixture(&s.path) && !mentions_tests && !named {
            NOISE_TEST
        } else {
            NOISE_SOURCE
        };
    }
}

/// Drop overflow spans for files that already contribute MAX_ITEMS_PER_FILE spans.
fn cap_per_file(overflow: Vec<SpanCand>, kept: &[SpanCand]) -> Vec<SpanCand> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for s in kept {
        *counts.entry(s.path.clone()).or_insert(0) += 1;
    }
    overflow
        .into_iter()
        .filter(|s| {
            let n = counts.entry(s.path.clone()).or_insert(0);
            if *n < MAX_ITEMS_PER_FILE {
                *n += 1;
                true
            } else {
                false
            }
        })
        .collect()
}

fn cmp_score_desc(a: &SpanCand, b: &SpanCand) -> std::cmp::Ordering {
    a.noise
        .cmp(&b.noise)
        .then_with(|| rank_tier(a).cmp(&rank_tier(b)))
        .then_with(|| {
            let sb = b.score + f64::from(b.term_hits) * 3.0;
            let sa = a.score + f64::from(a.term_hits) * 3.0;
            sb.partial_cmp(&sa).unwrap_or(std::cmp::Ordering::Equal)
        })
        .then_with(|| a.path.cmp(&b.path))
        .then_with(|| a.start_line.cmp(&b.start_line))
}

/// Terms long enough to be a mechanism word. "hash" is 4 letters and is the
/// whole question for password hashing. Instruction words of that length are
/// stopwords, so they never become terms.
fn coverage_terms(plan: &QueryPlan) -> Vec<String> {
    let mut terms = Vec::new();
    let fts_words: Vec<&str> = plan.fts_query.split_whitespace().collect();
    for raw in plan
        .symbol_terms
        .iter()
        .map(String::as_str)
        .chain(fts_words)
    {
        let token = raw.to_ascii_lowercase();
        if token.len() >= 4 && !is_stopword(&token) {
            push_unique(&mut terms, token);
        }
    }
    terms
}

fn words_in(text: &str) -> HashSet<String> {
    let mut set = HashSet::new();
    let mut cur = String::new();
    for c in text.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            cur.push(c.to_ascii_lowercase());
        } else if !cur.is_empty() {
            push_word(&mut set, &cur);
            cur.clear();
        }
    }
    if !cur.is_empty() {
        push_word(&mut set, &cur);
    }
    set
}

fn push_word(set: &mut HashSet<String>, word: &str) {
    if word.len() >= 4 {
        set.insert(word.to_string());
    }
    for part in word.split('_') {
        if part.len() >= 4 {
            set.insert(part.to_string());
        }
    }
}

fn line_slice(text: &str, start: u32, end: u32) -> String {
    let start = start.max(1) as usize;
    let end = (end.max(start as u32) as usize).max(start);
    text.lines()
        .skip(start - 1)
        .take(end - start + 1)
        .collect::<Vec<_>>()
        .join("\n")
}

fn span_words(
    span: &SpanCand,
    files: &mut HashMap<String, String>,
    root: &Path,
) -> HashSet<String> {
    if span.path.starts_with("git://") {
        return words_in(span.prequoted.as_deref().unwrap_or(""));
    }
    if !files.contains_key(&span.path) {
        let text = std::fs::read_to_string(root.join(&span.path)).unwrap_or_default();
        files.insert(span.path.clone(), text);
    }
    let mut words = words_in(&line_slice(
        &files[&span.path],
        span.start_line,
        span.end_line,
    ));
    if let Some(name) = &span.symbol {
        words.extend(words_in(name));
    }
    words
}

fn annotate_coverage(spans: &mut [SpanCand], root: &Path, plan: &QueryPlan) {
    let terms = coverage_terms(plan);
    if terms.is_empty() || spans.is_empty() {
        return;
    }
    let term_stems: Vec<HashSet<String>> = terms.iter().map(|term| stem_set(term)).collect();
    let mut files = HashMap::new();
    for span in spans.iter_mut() {
        let words = span_words(span, &mut files, root);
        let stems = stem_set_of_words(&words);
        span.term_hits = term_stems
            .iter()
            .filter(|stems_of_term| stems_of_term.iter().any(|s| stems.contains(s)))
            .count() as u32;
        // Common words are not required matches. A span that also contains
        // them sorts a little higher, and cannot pass a span with one more
        // real term (those are worth 3 in the sort key).
        if !plan.common_terms.is_empty() {
            let body = if span.path.starts_with("git://") {
                span.prequoted.clone().unwrap_or_default()
            } else {
                line_slice(
                    files.get(&span.path).map(String::as_str).unwrap_or(""),
                    span.start_line,
                    span.end_line,
                )
            };
            let raw = match &span.symbol {
                Some(name) => raw_tokens(&format!("{body}\n{name}")),
                None => raw_tokens(&body),
            };
            let hits = plan
                .common_terms
                .iter()
                .filter(|term| raw_has_term(&raw, term))
                .count();
            span.score += 0.2 * hits as f64;
        }
    }
}

fn raw_tokens(text: &str) -> HashSet<String> {
    let mut set = HashSet::new();
    let mut cur = String::new();
    for c in text.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            cur.push(c.to_ascii_lowercase());
        } else if !cur.is_empty() {
            set.insert(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        set.insert(cur);
    }
    set
}

/// `users` matches `user`, and `user` matches `users`.
fn raw_has_term(words: &HashSet<String>, term: &str) -> bool {
    let term = term.to_ascii_lowercase();
    if words.contains(&term) {
        return true;
    }
    let stem = term
        .strip_suffix('s')
        .filter(|stem| stem.len() >= 3 && !term.ends_with("ss"))
        .unwrap_or(term.as_str());
    words.iter().any(|word| {
        word == stem
            || (word.len() == stem.len() + 1 && word.starts_with(stem) && word.ends_with('s'))
    })
}

/// Inflections of one word: the word itself, a trailing plural, and -ed/-ing.
fn stem_set(word: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    let w = word.to_ascii_lowercase();
    let mut push = |s: String| {
        if s.len() >= 4 {
            out.insert(s);
        }
    };
    push(w.clone());
    if w.len() >= 5 && w.ends_with('s') && !w.ends_with("ss") {
        push(w[..w.len() - 1].to_string());
    }
    if w.len() >= 5 && w.ends_with("ed") {
        let base = &w[..w.len() - 2];
        push(base.to_string());
        push(format!("{base}e"));
    }
    if w.len() >= 6 && w.ends_with("ing") {
        let base = &w[..w.len() - 3];
        push(base.to_string());
        push(format!("{base}e"));
    }
    out
}

fn stem_set_of_words(words: &HashSet<String>) -> HashSet<String> {
    let mut out = HashSet::new();
    for word in words {
        out.extend(stem_set(word));
    }
    out
}

fn line_term_score(line: &str, term_stems: &[HashSet<String>]) -> u32 {
    let words = words_in(line);
    if words.is_empty() {
        return 0;
    }
    let stems = stem_set_of_words(&words);
    term_stems
        .iter()
        .filter(|stems_of_term| stems_of_term.iter().any(|s| stems.contains(s)))
        .count() as u32
}

fn is_excerpt_symbol(h: &SymbolHit) -> bool {
    h.name != "<file>"
        && !matches!(
            h.kind,
            SymbolKind::Heading | SymbolKind::Selector | SymbolKind::Module
        )
}

/// Smallest real symbol that contains `best_line`, extended up to
/// `EXCERPT_LOOKBACK` lines so a module-level constant just above the
/// function stays in the span. `DUMMY_HASH` sits above `authenticate`.
fn symbol_holding_line(
    symbols: &[SymbolHit],
    scores: &[u32],
    best_line: u32,
) -> Option<(u32, u32, String, String)> {
    let holder = symbols
        .iter()
        .filter(|h| {
            is_excerpt_symbol(h)
                && h.start_line <= best_line
                && h.end_line >= best_line
                && h.end_line.saturating_sub(h.start_line) <= 60
        })
        .min_by_key(|h| h.end_line.saturating_sub(h.start_line))?;
    let floor = holder.start_line.saturating_sub(EXCERPT_LOOKBACK).max(1);
    let mut start = holder.start_line;
    for line_no in floor..holder.start_line {
        let idx = (line_no as usize).saturating_sub(1);
        if scores.get(idx).copied().unwrap_or(0) == 0 {
            continue;
        }
        let inside_other = symbols.iter().any(|o| {
            is_excerpt_symbol(o)
                && (o.start_line != holder.start_line || o.name != holder.name)
                && o.end_line < holder.start_line
                && o.start_line <= line_no
                && o.end_line >= line_no
        });
        if !inside_other {
            start = line_no;
            break;
        }
    }
    Some((
        start,
        holder.end_line.max(holder.start_line),
        holder.name.clone(),
        holder.kind.as_str().to_string(),
    ))
}

fn blank_span(
    path: &str,
    start: u32,
    end: u32,
    symbol: Option<String>,
    kind: Option<String>,
) -> SpanCand {
    SpanCand {
        path: path.to_string(),
        start_line: start,
        end_line: end,
        symbol,
        kind,
        why: BTreeSet::new(),
        fts_norm: 0.0,
        neighbor_high: false,
        neighbor_low: false,
        alias_hits: 0,
        score: 0.0,
        prequoted: None,
        noise: 0,
        term_hits: 0,
    }
}

/// The lines in a file that actually contain the question's words, snapped to
/// the function that holds them when that function is small. Name matching
/// misses `authenticate` when the question says "password hash".
fn excerpt_span(
    root: &Path,
    store: &Store,
    path: &str,
    terms: &[String],
) -> Result<Vec<SpanCand>, Error> {
    if terms.is_empty() || path.starts_with("git://") {
        return Ok(Vec::new());
    }
    let text = match std::fs::read_to_string(root.join(path)) {
        Ok(text) => text,
        Err(_) => return Ok(Vec::new()),
    };
    let term_stems: Vec<HashSet<String>> = terms.iter().map(|term| stem_set(term)).collect();
    let lines: Vec<&str> = text.lines().collect();
    if lines.is_empty() {
        return Ok(Vec::new());
    }
    let scores: Vec<u32> = lines
        .iter()
        .map(|line| line_term_score(line, &term_stems))
        .collect();
    let Some((best_idx, best_score)) = scores
        .iter()
        .enumerate()
        .max_by_key(|(i, score)| (*score, std::cmp::Reverse(*i)))
    else {
        return Ok(Vec::new());
    };
    if *best_score == 0 {
        return Ok(Vec::new());
    }
    let symbols = store.lookup_symbols_in_path(path, CAP_SYMBOLS)?;
    let best_line = (best_idx as u32) + 1;
    // A wide window swallows every helper that shares one word. Keep the
    // function that holds the best line, plus a constant sitting just above it.
    if let Some((start, end, symbol_name, kind)) = symbol_holding_line(&symbols, &scores, best_line)
    {
        return Ok(vec![blank_span(
            path,
            start,
            end,
            Some(symbol_name),
            Some(kind),
        )]);
    }
    let mut out = Vec::new();
    // An import can tie the function that actually uses the words
    // (`from security import verify_password` vs `authenticate`). Quote the
    // function too. The import stays in the window below so a module-level
    // setup such as Argon2 is not replaced by the two-line wrapper.
    if let Some(idx) = scores.iter().enumerate().find_map(|(i, score)| {
        if *score != *best_score || i == best_idx {
            return None;
        }
        let line_no = (i as u32) + 1;
        symbol_holding_line(&symbols, &scores, line_no).map(|_| i)
    }) {
        if let Some((start, end, symbol_name, kind)) =
            symbol_holding_line(&symbols, &scores, (idx as u32) + 1)
        {
            out.push(blank_span(path, start, end, Some(symbol_name), Some(kind)));
        }
    }
    let mut lo = best_idx;
    let mut hi = best_idx;
    loop {
        let mut grew = false;
        for (i, score) in scores.iter().enumerate() {
            if *score == 0 {
                continue;
            }
            let near = i + EXCERPT_GAP as usize >= lo && i <= hi + EXCERPT_GAP as usize;
            if !near {
                continue;
            }
            if i < lo {
                lo = i;
                grew = true;
            }
            if i > hi {
                hi = i;
                grew = true;
            }
        }
        if !grew {
            break;
        }
    }
    if hi - lo + 1 > EXCERPT_MAX_LINES as usize {
        let half = (EXCERPT_MAX_LINES as usize) / 2;
        lo = best_idx.saturating_sub(half);
        hi = (lo + EXCERPT_MAX_LINES as usize - 1).min(lines.len() - 1);
        lo = hi.saturating_sub(EXCERPT_MAX_LINES as usize - 1);
    }
    let start = (lo as u32) + 1;
    let end = (hi as u32) + 1;
    let symbol = symbols
        .iter()
        .filter(|h| {
            h.name != "<file>"
                && !matches!(
                    h.kind,
                    SymbolKind::Heading | SymbolKind::Selector | SymbolKind::Module
                )
                && h.start_line <= start
                && h.end_line >= end
                && h.end_line.saturating_sub(h.start_line) <= 60
        })
        .min_by_key(|h| h.end_line.saturating_sub(h.start_line));
    let (start, end, symbol_name, kind) = if let Some(h) = symbol {
        (
            h.start_line,
            h.end_line.max(h.start_line),
            Some(h.name.clone()),
            Some(h.kind.as_str().to_string()),
        )
    } else {
        (start, end, None, None)
    };
    out.push(blank_span(path, start, end, symbol_name, kind));
    Ok(out)
}

fn fill_items(
    spans: &[SpanCand],
    root: &Path,
    store: &Store,
    budget_tokens: u32,
    items: &mut Vec<ContextItem>,
    used_tokens: &mut u32,
    dropped_for_budget: &mut u32,
    stale_omitted: &mut u32,
    fresh_cache: &mut HashMap<String, bool>,
) -> Result<bool, Error> {
    for s in spans {
        if s.path.starts_with("git://") {
            let Some(text) = s.prequoted.as_ref().filter(|t| !t.is_empty()).cloned() else {
                continue;
            };
            let cost = token_cost(&text);
            if *used_tokens + cost > budget_tokens {
                *dropped_for_budget += 1;
                return Ok(true);
            }
            *used_tokens += cost;
            items.push(ContextItem {
                path: s.path.clone(),
                start_line: s.start_line,
                end_line: s.end_line,
                symbol: s.symbol.clone(),
                kind: s.kind.clone(),
                text,
                why: s.why.iter().cloned().collect(),
            });
            continue;
        }
        if !file_is_fresh(store, root, &s.path, fresh_cache)? {
            *stale_omitted += 1;
            continue;
        }
        let abs = root.join(&s.path);
        let text = match read_span(&abs, s.start_line, s.end_line) {
            Ok(t) if !t.is_empty() => t,
            Ok(_) => continue,
            Err(_) => {
                *stale_omitted += 1;
                continue;
            }
        };
        let cost = token_cost(&text);
        if *used_tokens + cost > budget_tokens {
            *dropped_for_budget += 1;
            return Ok(true);
        }
        *used_tokens += cost;
        items.push(ContextItem {
            path: s.path.clone(),
            start_line: s.start_line,
            end_line: s
                .end_line
                .min(s.start_line.max(1) + text.lines().count() as u32 - 1),
            symbol: s.symbol.clone(),
            kind: s.kind.clone(),
            text,
            why: s.why.iter().cloned().collect(),
        });
    }
    Ok(false)
}

fn file_is_fresh(
    store: &Store,
    root: &Path,
    path: &str,
    cache: &mut HashMap<String, bool>,
) -> Result<bool, Error> {
    if let Some(&fresh) = cache.get(path) {
        return Ok(fresh);
    }
    let Some(row) = store.get_file(path)? else {
        cache.insert(path.to_string(), false);
        return Ok(false);
    };
    let disk = match blake3_file(&root.join(path)) {
        Ok(h) => h,
        Err(_) => {
            cache.insert(path.to_string(), false);
            return Ok(false);
        }
    };
    let fresh = disk == row.hash;
    cache.insert(path.to_string(), fresh);
    Ok(fresh)
}

fn read_span(path: &Path, start_line: u32, end_line: u32) -> Result<String, Error> {
    let content = std::fs::read_to_string(path)?;
    let lines: Vec<&str> = content.lines().collect();
    if lines.is_empty() {
        return Ok(String::new());
    }
    let start = (start_line.max(1) as usize - 1).min(lines.len());
    let end = (end_line as usize).clamp(start, lines.len());
    Ok(lines[start..end].join("\n"))
}

pub(crate) fn token_cost(text: &str) -> u32 {
    text.split_whitespace().count() as u32 + 2
}

fn palace_stats(status: &str) -> PalaceStats {
    PalaceStats {
        status: status.to_string(),
        attempted: 0,
        included: 0,
        dropped_for_budget: 0,
    }
}

fn attach_palace(
    pkg: &mut ContextPackage,
    root: &Path,
    query: &str,
    budget_tokens: u32,
    opts: &GetContextOpts,
    neighbors: &[NeighborHit],
    terms: &[String],
) {
    let env = std::env::var("ENGRAM_PALACE").ok();
    let cfg = read_config_text(root);
    if !resolve_opt_in(opts.include_palace, env.as_deref(), cfg.as_deref()) {
        return;
    }
    let remaining = budget_tokens.saturating_sub(output_tokens(pkg, opts.format));
    if remaining < PALACE_MIN_REMAINING {
        pkg.stats.palace = Some(palace_stats("ok"));
        return;
    }
    let file_cfg = parse_palace_file_config(cfg.as_deref().unwrap_or(""));
    let wing = file_cfg.wing.filter(|w| !w.is_empty());
    if wing.is_none() {
        pkg.stats.palace = Some(palace_stats("unscoped_disabled"));
        return;
    }
    let searcher = opts.palace_search.clone().unwrap_or_else(|| {
        Arc::new(CliPalaceSearch {
            bin: default_bin(),
            cwd: root.to_path_buf(),
            timeout_ms: PALACE_TIMEOUT_MS,
        })
    });
    match searcher.search(
        query,
        PALACE_MAX_HITS,
        wing.as_deref(),
        file_cfg.room.as_deref(),
    ) {
        Err(PalaceError::NotInstalled) => {
            pkg.stats.palace = Some(palace_stats("not_installed"));
        }
        Err(PalaceError::Timeout) => {
            pkg.stats.palace = Some(palace_stats("timeout"));
        }
        Err(PalaceError::Unparseable) | Err(PalaceError::Io(_)) => {
            pkg.stats.palace = Some(palace_stats("unparseable"));
        }
        Ok(drawers) => {
            let min_cos = file_cfg.min_cosine;
            let attempted = drawers.len().min(PALACE_MAX_HITS) as u32;
            let passed: Vec<_> = drawers
                .into_iter()
                .take(PALACE_MAX_HITS)
                .filter(|d| d.cosine.is_some_and(|c| c >= min_cos))
                .collect();
            if passed.is_empty() {
                pkg.stats.palace = Some(PalaceStats {
                    status: "below_threshold".into(),
                    attempted,
                    included: 0,
                    dropped_for_budget: 0,
                });
                return;
            }
            let mut included = 0u32;
            let mut dropped_for_budget = 0u32;
            for d in passed {
                let text = truncate_drawer_text(&d.text);
                let item = ContextItem {
                    path: format!("palace://{}/{}", d.wing, d.room),
                    start_line: 1,
                    end_line: 1,
                    symbol: None,
                    kind: Some("palace".into()),
                    text,
                    why: vec!["palace".into()],
                };
                pkg.items.push(item);
                if output_tokens(pkg, opts.format) > budget_tokens {
                    pkg.items.pop();
                    dropped_for_budget += 1;
                    break;
                }
                let over_json = serde_json::to_vec(pkg)
                    .map(|bytes| bytes.len() > MAX_JSON_BYTES)
                    .unwrap_or(true);
                if over_json {
                    pkg.items.pop();
                    dropped_for_budget += 1;
                    break;
                }
                included += 1;
            }
            pkg.stats.palace = Some(PalaceStats {
                status: "ok".into(),
                attempted,
                included,
                dropped_for_budget,
            });
            enforce_json_cap(pkg, neighbors, terms);
            if let Some(p) = pkg.stats.palace.as_mut() {
                let kept = pkg
                    .items
                    .iter()
                    .filter(|i| i.kind.as_deref() == Some("palace"))
                    .count() as u32;
                if kept < p.included {
                    p.dropped_for_budget += p.included - kept;
                    p.included = kept;
                }
            }
        }
    }
}

fn package_edges(items: &[ContextItem], neighbors: &[NeighborHit]) -> Vec<ContextEdge> {
    let present: HashSet<String> = items
        .iter()
        .filter_map(|i| i.symbol.as_ref().map(|s| format!("{}:{}", i.path, s)))
        .collect();
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for n in neighbors {
        let from = format!("{}:{}", n.src_path, n.src_name);
        let to = format!("{}:{}", n.dst_path, n.dst_name);
        if !present.contains(&from) || !present.contains(&to) {
            continue;
        }
        let key = (from.clone(), to.clone(), n.kind.as_str().to_string());
        if !seen.insert(key) {
            continue;
        }
        out.push(ContextEdge {
            from,
            to,
            kind: n.kind.as_str().to_string(),
            confidence: n.confidence.as_str().to_string(),
        });
    }
    out
}

fn stale_index_flag(stale_omitted: u32, items_len: usize) -> bool {
    stale_omitted * 2 > (items_len as u32 + stale_omitted)
}

fn enforce_json_cap(pkg: &mut ContextPackage, neighbors: &[NeighborHit], terms: &[String]) {
    let mut phase = vec![0u8; pkg.items.len()];
    loop {
        let Ok(bytes) = serde_json::to_vec(pkg) else {
            break;
        };
        if bytes.len() <= MAX_JSON_BYTES {
            break;
        }
        if trim_oversized_symbol(pkg, &mut phase, terms, |item| {
            item.text.len() + 4_096 > MAX_JSON_BYTES
        }) {
            pkg.used_tokens = pkg.items.iter().map(|i| token_cost(&i.text)).sum();
            pkg.edges = package_edges(&pkg.items, neighbors);
            pkg.stats.stale_index = stale_index_flag(pkg.stats.stale_omitted, pkg.items.len());
            continue;
        }
        if pkg.items.pop().is_none() {
            pkg.stats.truncated = true;
            break;
        }
        phase.pop();
        pkg.stats.truncated = true;
        pkg.used_tokens = pkg.items.iter().map(|i| token_cost(&i.text)).sum();
        pkg.edges = package_edges(&pkg.items, neighbors);
        pkg.stats.stale_index = stale_index_flag(pkg.stats.stale_omitted, pkg.items.len());
    }
}

struct TrimmedExcerpt {
    text: String,
    end_line: u32,
}

fn symbol_text_can_trim(item: &ContextItem) -> bool {
    item.symbol.is_some()
        && !item.path.starts_with("git://")
        && !matches!(item.kind.as_deref(), Some("palace" | "commit"))
        && item.text.lines().nth(1).is_some()
}

/// `phase` 0 keeps the signature, matching method signatures, and matching
/// code lines ahead of extra docstring text.
/// `phase` 1 keeps the signature only. Returns true when the text shrinks.
fn trim_oversized_symbol(
    pkg: &mut ContextPackage,
    phase: &mut Vec<u8>,
    terms: &[String],
    exceeds: impl Fn(&ContextItem) -> bool,
) -> bool {
    let Some(i) = (0..pkg.items.len()).rev().find(|&i| {
        phase.get(i).copied().unwrap_or(2) < 2
            && exceeds(&pkg.items[i])
            && symbol_text_can_trim(&pkg.items[i])
    }) else {
        return false;
    };
    let trimmed = if phase[i] == 0 {
        trim_symbol_excerpt(&pkg.items[i], terms, 8)
    } else {
        signature_only(&pkg.items[i])
    };
    phase[i] = phase[i].saturating_add(1);
    if trimmed.text.len() >= pkg.items[i].text.len() {
        // This phase did not shrink. Try the next one immediately.
        return trim_oversized_symbol(pkg, phase, terms, exceeds);
    }
    pkg.items[i].text = trimmed.text;
    pkg.items[i].end_line = trimmed.end_line;
    pkg.stats.truncated = true;
    true
}

fn is_method_signature_line(line: &str) -> bool {
    let t = line.trim_start();
    let t = t.strip_prefix("async ").unwrap_or(t).trim_start();
    let t = t.strip_prefix("pub ").unwrap_or(t).trim_start();
    let t = t.strip_prefix("async ").unwrap_or(t).trim_start();
    t.starts_with("def ")
        || t.starts_with("fn ")
        || t.starts_with("func ")
        || t.starts_with("function ")
}

fn signature_only(item: &ContextItem) -> TrimmedExcerpt {
    let line = item
        .text
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("");
    TrimmedExcerpt {
        text: format!("{line}\n"),
        end_line: item.start_line,
    }
}

fn trim_symbol_excerpt(
    item: &ContextItem,
    terms: &[String],
    relevant_limit: usize,
) -> TrimmedExcerpt {
    let lines: Vec<&str> = item.text.lines().collect();
    if lines.is_empty() {
        return TrimmedExcerpt {
            text: item.text.clone(),
            end_line: item.end_line,
        };
    }
    let sig = lines
        .iter()
        .position(|line| !line.trim().is_empty())
        .unwrap_or(0);
    let mut keep: BTreeSet<usize> = BTreeSet::new();
    keep.insert(sig);
    let doc = docstring_range(&lines, sig);
    // The first docstring line is the summary. The rest is extra text.
    if let Some((lo, _)) = doc {
        keep.insert(lo);
    }
    let term_stems: Vec<HashSet<String>> = terms.iter().map(|term| stem_set(term)).collect();
    let exact_class =
        item.kind.as_deref() == Some("class") && item.why.iter().any(|w| w == "exact_symbol");
    let mut methods: Vec<(u32, usize)> = Vec::new();
    let mut code: Vec<(u32, usize)> = Vec::new();
    let mut extra_doc: Vec<(u32, usize)> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if keep.contains(&i) {
            continue;
        }
        let in_doc = doc.is_some_and(|(lo, hi)| i >= lo && i <= hi);
        let method = is_method_signature_line(line);
        let score = line_term_score(line, &term_stems);
        // An exact class-name query asks for that class. Its method signatures
        // are the definition, even when the method name is not the class name.
        if exact_class && method && !in_doc {
            methods.push((score.max(1), i));
            continue;
        }
        if score == 0 {
            continue;
        }
        if in_doc {
            extra_doc.push((score, i));
        } else if method {
            methods.push((score, i));
        } else {
            code.push((score, i));
        }
    }
    let by_score = |a: &(u32, usize), b: &(u32, usize)| b.0.cmp(&a.0).then(a.1.cmp(&b.1));
    methods.sort_by(by_score);
    code.sort_by(by_score);
    extra_doc.sort_by(by_score);
    for (_, i) in &methods {
        keep.insert(*i);
    }
    if relevant_limit > 0 {
        code.truncate(relevant_limit);
        for (_, i) in &code {
            keep.insert(*i);
        }
    }
    // Extra docstring text fills slots only when no method or code line matched.
    if methods.is_empty() && code.is_empty() && relevant_limit > 0 {
        extra_doc.truncate(relevant_limit);
        for (_, i) in &extra_doc {
            keep.insert(*i);
        }
    }
    let mut text = String::new();
    let mut prev: Option<usize> = None;
    let mut last = sig;
    for i in &keep {
        if prev.is_some_and(|p| *i > p + 1) {
            text.push_str("...\n");
        }
        text.push_str(lines[*i]);
        text.push('\n');
        prev = Some(*i);
        last = *i;
    }
    TrimmedExcerpt {
        text,
        end_line: item.start_line.saturating_add(last as u32),
    }
}

/// How far to scan for a closing triple quote. Past this, the quote is treated
/// as unclosed so the body underneath is still eligible to keep.
const DOCSTRING_SEARCH: usize = 120;

/// Docstring or leading comment immediately under the signature.
/// Indexes are into `lines`.
fn docstring_range(lines: &[&str], sig: usize) -> Option<(usize, usize)> {
    let mut i = sig + 1;
    while i < lines.len() && lines[i].trim().is_empty() {
        i += 1;
    }
    if i >= lines.len() {
        return None;
    }
    let trimmed = lines[i].trim();
    if trimmed.starts_with("\"\"\"") || trimmed.starts_with("'''") {
        let quote = &trimmed[..3];
        if trimmed[3..].contains(quote) {
            return Some((i, i));
        }
        let start = i;
        let mut j = i + 1;
        // A class docstring can run past 30 lines. Stop at the closer when it
        // is there. An unclosed quote must not swallow the methods below it.
        while j < lines.len() && j <= start + DOCSTRING_SEARCH {
            if lines[j].contains(quote) {
                return Some((start, j));
            }
            j += 1;
        }
        return Some((start, (start + 12).min(lines.len() - 1)));
    }
    let comment = trimmed.starts_with('#')
        || trimmed.starts_with("//")
        || trimmed.starts_with("/*")
        || trimmed.starts_with("///");
    if !comment {
        return None;
    }
    let start = i;
    while i + 1 < lines.len() && i < start + 30 {
        let next = lines[i + 1].trim();
        if next.starts_with('#')
            || next.starts_with("//")
            || next.starts_with('*')
            || next.starts_with("/*")
        {
            i += 1;
        } else {
            break;
        }
    }
    Some((start, i))
}

fn collect_symbols_tagged(
    store: &Store,
    terms: &[String],
    cap: usize,
) -> Result<Vec<(SymbolHit, bool)>, Error> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    if cap == 0 {
        return Ok(out);
    }
    for term in terms {
        if out.len() >= cap {
            break;
        }
        let remain = cap - out.len();
        for h in store.lookup_symbols_exact(term, remain)? {
            if seen.insert(h.id) {
                out.push((h, true));
                if out.len() >= cap {
                    return Ok(out);
                }
            }
        }
        let remain = cap - out.len();
        for h in store.lookup_symbols_prefix(term, remain)? {
            if seen.insert(h.id) {
                out.push((h, false));
                if out.len() >= cap {
                    return Ok(out);
                }
            }
        }
    }
    Ok(out)
}

#[test]
fn plan_extracts_quotes_camel_paths() {
    let p = plan_query(r#"where is "createSession" in src/auth for LoginBanner?"#);
    assert!(p.symbol_terms.iter().any(|t| t == "createSession"));
    assert!(p.symbol_terms.iter().any(|t| t == "LoginBanner"));
    assert!(p.path_hints.iter().any(|h| h.contains("src/auth")));
}

#[test]
fn common_words_stay_in_the_plan_and_the_query_is_never_empty() {
    let user = plan_query("user");
    assert!(
        user.fts_query.eq_ignore_ascii_case("user"),
        "a one-word query must survive filtering: {user:?}"
    );
    assert!(
        user.common_terms.is_empty(),
        "the only word is the query, not a down-weighted extra: {user:?}"
    );

    let users = plan_query("how do I get all users?");
    assert!(
        users.fts_query.to_ascii_lowercase().contains("users"),
        "users must not be filtered away: {users:?}"
    );
    assert!(
        !users.symbol_terms.is_empty() || !users.fts_query.trim().is_empty(),
        "query became empty: {users:?}"
    );

    let model = plan_query("Where is the User model?");
    assert!(
        model.symbol_terms.iter().any(|term| term == "User"),
        "User is an identifier, not an instruction: {model:?}"
    );
    assert!(
        model.fts_query.to_ascii_lowercase().contains("model"),
        "model stays a search term: {model:?}"
    );

    let named = plan_query(
        "How are user passwords hashed? Name the file and the algorithm used for new passwords.",
    );
    assert!(
        !named
            .symbol_terms
            .iter()
            .any(|term| term.eq_ignore_ascii_case("name")),
        "sentence-initial Name is not a symbol: {named:?}"
    );
    assert!(
        !named.fts_query.split_whitespace().any(|word| {
            matches!(
                word.to_ascii_lowercase().as_str(),
                "name" | "file" | "new" | "user"
            )
        }),
        "common words are not required AND terms: {named:?}"
    );
    assert!(
        named
            .common_terms
            .iter()
            .any(|term| term.eq_ignore_ascii_case("user")),
        "user is down-weighted, not deleted: {named:?}"
    );

    for query in ["how", "the", "where is"] {
        let plan = plan_query(query);
        assert!(
            !plan.symbol_terms.is_empty() || !plan.fts_query.trim().is_empty(),
            "{query:?} became empty: {plan:?}"
        );
    }
}

#[test]
fn plan_trash_retention_is_fts_not_path_hint() {
    let p = plan_query("how does trash soft-delete work?");
    assert!(
        !p.path_hints.iter().any(|h| h.eq_ignore_ascii_case("trash")),
        "trash must not become a path hint: {:?}",
        p.path_hints
    );
    assert!(
        !p.symbol_terms.iter().any(|t| t == "trash"),
        "lowercase trash is FTS, not a symbol: {:?}",
        p.symbol_terms
    );
    assert!(p.fts_query.to_ascii_lowercase().contains("trash"));
}

#[test]
fn stem_matches_token_prefix_separator_not_substring() {
    assert!(stem_matches_token("services/trash.ts", "trash"));
    assert!(stem_matches_token("Trash.ts", "trash"));
    assert!(stem_matches_token("trash_service.ts", "trash"));
    assert!(stem_matches_token("lib/trash-service.ts", "trash"));
    assert!(!stem_matches_token("lib/mytrash.ts", "trash"));
    assert!(!stem_matches_token("services/config.ts", "trash"));
}

#[test]
fn rescore_path_basename_beats_fts_only() {
    use std::collections::BTreeSet;
    let mut trash = SpanCand {
        path: "services/trash.ts".into(),
        start_line: 1,
        end_line: 10,
        symbol: Some("purgeTrash".into()),
        kind: Some("function".into()),
        why: {
            let mut w = BTreeSet::new();
            w.insert("fts".into());
            w.insert("path_basename".into());
            w
        },
        fts_norm: 0.5,
        neighbor_high: false,
        neighbor_low: false,
        alias_hits: 0,
        score: 0.0,
        prequoted: None,
        noise: 0,
        term_hits: 0,
    };
    let mut ui = SpanCand {
        path: "RemoveTagsDialog.tsx".into(),
        start_line: 1,
        end_line: 10,
        symbol: None,
        kind: None,
        why: {
            let mut w = BTreeSet::new();
            w.insert("fts".into());
            w
        },
        fts_norm: 1.0,
        neighbor_high: false,
        neighbor_low: false,
        alias_hits: 0,
        score: 0.0,
        prequoted: None,
        noise: 0,
        term_hits: 0,
    };
    let hints: Vec<String> = vec![];
    let top = HashSet::new();
    rescore(&mut trash, &hints, &top);
    rescore(&mut ui, &hints, &top);
    assert!(
        trash.score > ui.score,
        "basename+fts {} vs fts-only {}",
        trash.score,
        ui.score
    );
}

#[test]
fn span_matches_query_uses_stem_or_symbol() {
    let mut why = BTreeSet::new();
    why.insert("fts".into());
    let span = SpanCand {
        path: "pdf_thumbnail.ts".into(),
        start_line: 1,
        end_line: 4,
        symbol: Some("renderPdfThumbnail".into()),
        kind: Some("function".into()),
        why,
        fts_norm: 1.0,
        neighbor_high: false,
        neighbor_low: false,
        alias_hits: 0,
        score: 0.0,
        prequoted: None,
        noise: 0,
        term_hits: 0,
    };
    let tokens = vec!["trash".into()];
    assert!(!span_matches_query(&span, &tokens));
    let tokens = vec!["thumbnail".into()];
    assert!(span_matches_query(&span, &tokens));
}

#[test]
fn hyphen_underscore_or_query_joins_parts() {
    assert_eq!(
        hyphen_underscore_or_query("does trash soft-delete work").as_deref(),
        Some("does OR trash OR soft OR delete OR work")
    );
    assert_eq!(
        hyphen_underscore_or_query("TRASH_RETENTION_DAYS").as_deref(),
        Some("TRASH OR RETENTION OR DAYS")
    );
    assert_eq!(hyphen_underscore_or_query("trash retention"), None);
}
