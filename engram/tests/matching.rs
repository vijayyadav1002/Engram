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
fn common_domain_words_still_find_user_code() {
    let root = repo(&[
        (
            "app/models.py",
            "class User:\n    \"\"\"The User model.\"\"\"\n    email = 'e'\n",
        ),
        (
            "app/users.py",
            "def get_all_users():\n    return list_users()\n\ndef list_users():\n    return []\n",
        ),
        (
            "app/billing.py",
            "class Invoice:\n    \"\"\"Invoice model for accounts.\"\"\"\n    total = 1\n",
        ),
    ]);

    let user = get_context(&root, "user", 2000).unwrap();
    let user_paths = paths(&user);
    assert!(
        user_paths
            .iter()
            .any(|p| p == "app/models.py" || p == "app/users.py"),
        "query 'user' should find the user code: {user_paths:?}"
    );
    assert_ne!(
        user_paths.first().map(String::as_str),
        Some("app/billing.py"),
        "billing is not the user code: {user_paths:?}"
    );

    let all = get_context(&root, "how do I get all users?", 2000).unwrap();
    let all_paths = paths(&all);
    let users_at = all_paths.iter().position(|p| p == "app/users.py");
    assert!(
        users_at.is_some(),
        "get all users should find app/users.py: {all_paths:?}"
    );
    if let Some(billing_at) = all_paths.iter().position(|p| p == "app/billing.py") {
        assert!(
            users_at.unwrap() < billing_at,
            "users.py should rank ahead of the invoice model: {all_paths:?}"
        );
    }

    let model = get_context(&root, "Where is the User model?", 2000).unwrap();
    let model_paths = paths(&model);
    let user_model = model_paths.iter().position(|p| p == "app/models.py");
    let billing = model_paths.iter().position(|p| p == "app/billing.py");
    assert!(
        user_model.is_some(),
        "User model should find app/models.py: {model_paths:?}"
    );
    if let Some(billing_at) = billing {
        assert!(
            user_model.unwrap() < billing_at,
            "the User model should rank ahead of the invoice model: {model_paths:?}"
        );
    }
    let _ = fs::remove_dir_all(&root);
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
fn name_the_file_is_not_a_symbol_query() {
    let plan = plan_query(
        "How are user passwords hashed? Name the file and the algorithm used for new passwords.",
    );
    assert!(
        !plan
            .symbol_terms
            .iter()
            .any(|t| t.eq_ignore_ascii_case("name")),
        "Name is an instruction, not a symbol: {:?}",
        plan.symbol_terms
    );
    let fts = plan.fts_query.to_ascii_lowercase();
    assert!(!fts
        .split_whitespace()
        .any(|w| w == "name" || w == "file" || w == "new"));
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
        ["src/loose_a.py", "src/loose_b.py"]
            .iter()
            .any(|l| ps.iter().any(|p| p == l)),
        "OR fallback should add partial matches here: {ps:?}"
    );
    for loose in ["src/loose_a.py", "src/loose_b.py"] {
        if let Some(i) = ps.iter().position(|p| p == loose) {
            assert!(
                strict.unwrap() < i,
                "OR hit {loose} outranked strict hit: {ps:?}"
            );
        }
    }
}

#[test]
fn explanatory_class_body_outranks_earlier_sibling() {
    // The named function does not mention items. An earlier class in the same
    // file matches the prefix "user" and used to take the per-file slot, so the
    // cascade relationship never reached the package.
    let root = repo(&[
        (
            "backend/app/models.py",
            "class UserBase:\n    email = 'e'\n\nclass UserCreate(UserBase):\n    password = 'p'\n\nclass User(UserBase):\n    items = Relationship(cascade_delete=True)\n",
        ),
        (
            "backend/app/api/routes/users.py",
            "def delete_user_me(current_user):\n    session.delete(current_user)\n",
        ),
        (
            "backend/app/api/routes/items.py",
            "def read_items(current_user):\n    return current_user.items\n\ndef delete_item(current_user):\n    return current_user\n",
        ),
    ]);
    let pkg = get_context(
        &root,
        "Why does deleting the current user (delete_user_me) not delete that user's items in application code?",
        2000,
    )
    .unwrap();
    let cascade = pkg
        .items
        .iter()
        .any(|item| item.text.contains("cascade_delete"));
    assert!(
        cascade,
        "package dropped the relationship that explains the delete: {:?}",
        pkg.items
            .iter()
            .map(|i| format!("{}:{}", i.path, i.symbol.as_deref().unwrap_or("-")))
            .collect::<Vec<_>>()
    );
    let pos = pkg
        .items
        .iter()
        .position(|item| item.text.contains("cascade_delete"))
        .unwrap();
    assert!(
        pos < 4,
        "cascade span should lead the package, was at {pos}: {:?}",
        paths(&pkg)
    );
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
    assert!(
        first.why.iter().any(|w| w == "exact_symbol"),
        "{:?}",
        first.why
    );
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
    assert!(
        paths(&pkg).iter().any(|p| p == "src/security.py"),
        "{:?}",
        paths(&pkg)
    );

    // Incremental index after migration still works and keeps stemming.
    index_repo(&root, false).unwrap();
    let pkg = get_context(&root, "passwords hashed", 3000).unwrap();
    assert!(
        paths(&pkg).iter().any(|p| p == "src/security.py"),
        "{:?}",
        paths(&pkg)
    );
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

#[test]
fn hash_question_leads_with_the_algorithm() {
    let root = repo(&[
        ("package.json", "{\n  \"name\": \"demo\"\n}\n"),
        (
            "emails/new_account.tsx",
            "export function NewAccount() { return 'new account' }\n",
        ),
        (
            "src/security.py",
            "from pwdlib.hashers.argon2 import Argon2Hasher\npassword_hash = Argon2Hasher()\n\ndef get_password_hash(password):\n    return password_hash.hash(password)\n",
        ),
        ("src/other.py", "def unrelated():\n    return 1\n"),
    ]);
    let pkg = get_context(
        &root,
        "How are user passwords hashed? Name the file and the algorithm used for new passwords.",
        2000,
    )
    .unwrap();
    let first = pkg.items.first().expect("package");
    assert_eq!(first.path, "src/security.py", "items: {:?}", paths(&pkg));
    assert!(
        first.text.contains("Argon2"),
        "algorithm missing from the lead span: {}",
        first.text
    );
}

#[test]
fn dummy_hash_body_is_in_the_package() {
    let root = repo(&[(
        "backend/app/crud.py",
        "def create_user(password):\n    return hash(password)\n\n# Dummy hash to keep comparison constant time\nDUMMY_HASH = 'argon2id'\n\ndef authenticate(email, password):\n    # Prevent timing attacks by verifying even when the email is not registered\n    verify_password(password, DUMMY_HASH)\n",
    )]);
    let pkg = get_context(
        &root,
        "Why does authentication still verify a password hash when the email address is not registered?",
        2000,
    )
    .unwrap();
    assert!(
        pkg.items
            .iter()
            .any(|item| item.text.contains("DUMMY_HASH")),
        "explanatory body missing: {:?}",
        pkg.items
            .iter()
            .map(|i| format!(
                "{}:{}:{}",
                i.path,
                i.start_line,
                i.symbol.as_deref().unwrap_or("-")
            ))
            .collect::<Vec<_>>()
    );
}

#[test]
fn database_session_question_includes_get_db() {
    let root = repo(&[
        (
            "backend/app/core/db.py",
            "engine = create_engine(DATABASE_URL)\n\ndef init_db(session):\n    # tables are created here\n    return session\n",
        ),
        (
            "backend/app/api/deps.py",
            "def get_db():\n    with Session(engine) as session:\n        yield session\n",
        ),
        (
            "docs/deployment.md",
            "# Deploy\n\nThe database session is created for each request in production.\n",
        ),
    ]);
    let pkg = get_context(
        &root,
        "How is the database session created for a request? Name the function and the file.",
        2000,
    )
    .unwrap();
    assert!(
        pkg.items.iter().any(|item| {
            item.path.ends_with("deps.py")
                && item.text.contains("get_db")
                && item.text.contains("Session")
        }),
        "get_db missing: {:?}",
        paths(&pkg)
    );
}

#[test]
fn dummy_hash_survives_when_email_helper_sits_above_it() {
    // The real crud.py shape: earlier helpers, then a constant, then
    // authenticate. A file-level window used to be dropped because
    // get_user_by_email sits inside it, taking DUMMY_HASH with it.
    let root = repo(&[
        (
            "backend/app/crud.py",
            "from app.core.security import get_password_hash, verify_password\n\n\
             def create_user(password):\n    return hash(password)\n\n\
             def update_user(password):\n    return hash(password)\n\n\
             def get_user_by_email(email):\n    return email\n\n\
             # Dummy hash to use for timing attack prevention when user is not found\n\
             DUMMY_HASH = 'argon2id'\n\n\
             def authenticate(email, password):\n    \
             # Prevent timing attacks by verifying even when the email is not registered\n    \
             verify_password(password, DUMMY_HASH)\n",
        ),
        (
            "backend/app/core/security.py",
            "def verify_password(password, hashed):\n    return hashed == hash(password)\n",
        ),
    ]);
    let pkg = get_context(
        &root,
        "Why does authentication still verify a password hash when the email address is not registered?",
        2000,
    )
    .unwrap();
    assert!(
        pkg.items
            .iter()
            .any(|item| item.text.contains("DUMMY_HASH")),
        "explanatory body missing: {:?}",
        pkg.items
            .iter()
            .map(|i| format!(
                "{}:{}-{}:{}",
                i.path,
                i.start_line,
                i.end_line,
                i.symbol.as_deref().unwrap_or("-")
            ))
            .collect::<Vec<_>>()
    );
}

#[test]
fn cascade_class_survives_a_small_budget() {
    let mut route = String::from(
        "def delete_item(current_user):\n    # delete the user's items in application code\n",
    );
    for i in 0..45 {
        route.push_str(&format!("    # delete items step {i}\n"));
    }
    route.push_str("    return current_user\n");
    let root = repo(&[
        (
            "backend/app/api/routes/users.py",
            "def delete_user_me(current_user):\n    session.delete(current_user)\n",
        ),
        ("backend/app/api/routes/items.py", &route),
        (
            "backend/app/models.py",
            "class User:\n    email = 'e'\n    items = Relationship(cascade_delete=True)\n",
        ),
    ]);
    let pkg = get_context(
        &root,
        "Why does deleting the current user (`delete_user_me`) not delete that user's items in application code?",
        250,
    )
    .unwrap();
    assert!(
        pkg.items
            .iter()
            .any(|item| item.text.contains("cascade_delete")),
        "cascade trimmed: {:?}",
        pkg.items
            .iter()
            .map(|i| format!(
                "{}:{}-{} ({})",
                i.path,
                i.start_line,
                i.end_line,
                i.symbol.as_deref().unwrap_or("-")
            ))
            .collect::<Vec<_>>()
    );
}
