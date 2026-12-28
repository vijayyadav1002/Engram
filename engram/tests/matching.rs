//! Phase 1: stemming, question stopwords, AND-then-OR fallback, schema migration.
use engram::compile::{get_context, plan_query};
use engram::index::index_repo;
use engram::store::Store;
use std::fs;
use std::path::PathBuf;

fn unique_name() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!(
        "{}-{}-{}",
        std::process::id(),
        n,
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    )
}

fn repo(files: &[(&str, &str)]) -> PathBuf {
    let root = std::env::temp_dir().join(format!("engram-match-{}", unique_name()));
    fs::create_dir_all(root.join(".engram")).unwrap();
    for (path, content) in files {
        let p = root.join(path);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, content).unwrap();
    }
    Store::create(&root.join(".engram/index.sqlite"), root.to_str().unwrap()).unwrap();
    index_repo(&root, true).unwrap();
    root
}

fn paths(pkg: &engram::types::ContextPackage) -> Vec<String> {
    pkg.items.iter().map(|i| i.path.clone()).collect()
}

#[test]
fn porter_stemming_matches_inflected_question_words() {
    let root = repo(&[
        (
            "src/security.py",
            "def get_password_hash(password):\n    return hasher.hash(password)\n",
        ),
        ("src/other.py", "def unrelated():\n    return 1\n"),
    ]);
    let pkg = get_context(&root, "passwords hashed", 3000).unwrap();
    assert!(
        paths(&pkg).iter().any(|p| p == "src/security.py"),
        "stemmed 'passwords hashed' should match 'password'/'hash': {:?}",
        paths(&pkg)
    );
}

#[test]
fn question_words_are_not_required_terms() {
    for w in ["are", "does", "do", "when", "did", "was", "were", "can"] {
        let plan = plan_query(&format!("{w} widgets"));
        assert_eq!(plan.fts_query, "widgets", "{w} should be a stopword");
    }
    let plan = plan_query("how are passwords hashed?");
    assert_eq!(plan.fts_query, "passwords hashed");
}

#[test]
fn or_fallback_returns_partial_matches_when_and_finds_few() {
    let root = repo(&[
        (
            "src/accounts.py",
            "def remove_account(user):\n    # delete the user and cascade items\n    return user\n",
        ),
        ("src/other.py", "def unrelated():\n    return 1\n"),
    ]);
    // "happens" appears nowhere, so the strict AND query finds nothing.
    let pkg = get_context(&root, "what happens when a user is deleted?", 3000).unwrap();
    assert!(
        paths(&pkg).iter().any(|p| p == "src/accounts.py"),
        "OR fallback should surface partial matches: {:?}",
        paths(&pkg)
    );
}

#[test]
fn strict_hits_rank_above_or_fallback_hits() {
    let root = repo(&[
        (
            "src/strict.py",
            "def purge_cache(cache):\n    # evict stale cache entries\n    return cache\n",
        ),
        (
            "src/loose_a.py",
            "def evict():\n    # cache cache cache cache cache\n    return 1\n",
        ),
        ("src/loose_b.py", "def stale():\n    return 'stale stale'\n"),
    ]);
    let pkg = get_context(&root, "purge cache stale", 3000).unwrap();
    let ps = paths(&pkg);
    let strict = ps.iter().position(|p| p == "src/strict.py");
    assert!(strict.is_some(), "strict hit missing: {ps:?}");
    assert!(
        ["src/loose_a.py", "src/loose_b.py"].iter().any(|l| ps.iter().any(|p| p == l)),
        "OR fallback should add partial matches here: {ps:?}"
    );
    for loose in ["src/loose_a.py", "src/loose_b.py"] {
        if let Some(i) = ps.iter().position(|p| p == loose) {
            assert!(strict.unwrap() < i, "OR hit {loose} outranked strict hit: {ps:?}");
        }
    }
}

#[test]
fn exact_symbol_match_stays_above_text_matches() {
    let root = repo(&[
        (
            "src/a.py",
            "def compute_totals(orders):\n    return sum(orders)\n",
        ),
        (
            "src/b.py",
            "# compute_totals compute_totals compute_totals\n# compute totals totals\ndef helper():\n    return compute_totals\n",
        ),
    ]);
    let pkg = get_context(&root, "compute_totals", 3000).unwrap();
    let first = pkg.items.first().expect("some item");
    assert_eq!(first.path, "src/a.py", "items: {:?}", paths(&pkg));
    assert!(first.why.iter().any(|w| w == "exact_symbol"), "{:?}", first.why);
}

fn fts_sql(db: &PathBuf, name: &str) -> String {
    let conn = rusqlite::Connection::open(db).unwrap();
    conn.query_row(
        "SELECT sql FROM sqlite_master WHERE name = ?1",
        [name],
        |r| r.get::<_, String>(0),
    )
    .unwrap()
}

#[test]
fn migrating_version_2_index_rebuilds_fts_with_porter_and_keeps_rows() {
    let root = repo(&[
        (
            "src/security.py",
            "def get_password_hash(password):\n    return hasher.hash(password)\n",
        ),
        ("src/other.py", "def unrelated():\n    return 1\n"),
    ]);
    let db = root.join(".engram/index.sqlite");
    // Downgrade the FTS tables to the version 2 layout (unicode61, no stemming).
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE file_fts_old_copy AS SELECT path, content FROM file_fts;
             DROP TABLE file_fts;
             CREATE VIRTUAL TABLE file_fts USING fts5(path, content, tokenize = 'unicode61');
             INSERT INTO file_fts (path, content) SELECT path, content FROM file_fts_old_copy;
             DROP TABLE file_fts_old_copy;
             CREATE TABLE commit_fts_old_copy AS SELECT rowid, sha, subject, body FROM commit_fts;
             DROP TABLE commit_fts;
             CREATE VIRTUAL TABLE commit_fts USING fts5(sha, subject, body, tokenize = 'unicode61');
             INSERT INTO commit_fts (rowid, sha, subject, body) SELECT rowid, sha, subject, body FROM commit_fts_old_copy;
             DROP TABLE commit_fts_old_copy;
             UPDATE meta SET schema_version = 2;",
        )
        .unwrap();
    }
    assert!(fts_sql(&db, "file_fts").contains("'unicode61'"));
    let before: i64 = {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.query_row("SELECT count(*) FROM file_fts", [], |r| r.get(0))
            .unwrap()
    };
    assert!(before >= 2);

    // Opening for write (what engram index does) migrates.
    {
        let store = Store::open_write(&db).unwrap();
        assert_eq!(store.meta().unwrap().schema_version, 3);
    }
    let file_sql = fts_sql(&db, "file_fts");
    let commit_sql = fts_sql(&db, "commit_fts");
    assert!(file_sql.contains("porter"), "{file_sql}");
    assert!(commit_sql.contains("porter"), "{commit_sql}");
    let after: i64 = {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.query_row("SELECT count(*) FROM file_fts", [], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(before, after, "migration must keep indexed rows");

    // Stemmed lookup works on the migrated index without a forced reindex.
    let pkg = get_context(&root, "passwords hashed", 3000).unwrap();
    assert!(paths(&pkg).iter().any(|p| p == "src/security.py"), "{:?}", paths(&pkg));

    // Incremental index after migration still works and keeps stemming.
    index_repo(&root, false).unwrap();
    let pkg = get_context(&root, "passwords hashed", 3000).unwrap();
    assert!(paths(&pkg).iter().any(|p| p == "src/security.py"), "{:?}", paths(&pkg));
}

#[test]
fn new_indexes_use_porter_tokenizer() {
    let root = repo(&[("src/a.py", "x = 1\n")]);
    let db = root.join(".engram/index.sqlite");
    assert!(fts_sql(&db, "file_fts").contains("porter"));
    assert!(fts_sql(&db, "commit_fts").contains("porter"));
    let store = Store::open_read(&db).unwrap();
    assert_eq!(store.meta().unwrap().schema_version, 3);
}

#[test]
fn or_fallback_heading_and_prefix_hits_rank_below_strict_hits() {
    let root = repo(&[
        (
            "src/strict.py",
            "def run(items):\n    # purge the cache when stale entries pile up\n    return items\n",
        ),
        ("src/loose.py", "def clear_cache():\n    return 1\n"),
        ("docs/notes.md", "# Purge\n\nSome text.\n"),
    ]);
    let pkg = get_context(&root, "purge cache stale", 3000).unwrap();
    let ps = paths(&pkg);
    let pos = |p: &str| ps.iter().position(|x| x == p);
    let strict = pos("src/strict.py").unwrap_or_else(|| panic!("strict hit missing: {ps:?}"));
    for loose in ["src/loose.py", "docs/notes.md"] {
        let i = pos(loose).unwrap_or_else(|| panic!("OR hit {loose} missing: {ps:?}"));
        assert!(
            strict < i,
            "OR-only hit {loose} outranked strict hit: {ps:?}"
        );
    }
    let why = |p: &str| {
        pkg.items
            .iter()
            .find(|i| i.path == p)
            .map(|i| i.why.clone())
            .unwrap_or_default()
    };
    assert!(
        why("src/loose.py").iter().any(|w| w == "fts_or"),
        "{:?}",
        why("src/loose.py")
    );
    assert!(
        why("docs/notes.md").iter().any(|w| w == "fts_or"),
        "heading OR hit must be tagged fts_or: {:?}",
        why("docs/notes.md")
    );
    assert!(
        !why("src/strict.py").iter().any(|w| w == "fts_or"),
        "strict hit must not be tagged fts_or: {:?}",
        why("src/strict.py")
    );
}
