use engram::compile::{get_context, get_context_with, GetContextOpts};
use engram::git::{FakeGitSource, GitCommit};
use engram::index::{index_repo_with, IndexOpts};
use engram::store::Store;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

fn repo() -> PathBuf {
    let root = std::env::temp_dir().join(format!("engram-git-dec-{}", unique_name()));
    fs::create_dir_all(root.join("src/auth")).unwrap();
    fs::create_dir_all(root.join("docs/adr")).unwrap();
    fs::create_dir_all(root.join(".git")).unwrap();
    fs::create_dir_all(root.join(".engram")).unwrap();
    fs::write(
        root.join("src/auth/session.ts"),
        "export function createSession() { return 1 } // WebSockets\n",
    )
    .unwrap();
    fs::write(
        root.join("docs/adr/007-websockets.md"),
        "# Use WebSockets\n\n## Decision\n\nUse WebSockets instead of polling.\n",
    )
    .unwrap();
    Store::create(&root.join(".engram/index.sqlite"), root.to_str().unwrap()).unwrap();
    let fake = FakeGitSource {
        head: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
        ancestor: false,
        commits: vec![GitCommit {
            sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            author: "Ada".into(),
            authored_at: "2026-01-01T00:00:00Z".into(),
            subject: "use websockets".into(),
            body: "replace polling".into(),
            files: vec!["src/auth/session.ts".into()],
        }],
        head_err: None,
        log_err: None,
    };
    index_repo_with(
        &root,
        true,
        IndexOpts {
            git: Some(Arc::new(fake)),
            ..Default::default()
        },
    )
    .unwrap();
    root
}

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

#[test]
fn why_websockets_includes_decision_commit_and_code() {
    let root = repo();
    let pkg = get_context(&root, "why WebSockets", 3000).unwrap();
    assert!(pkg
        .items
        .iter()
        .any(|i| i.kind.as_deref() == Some("decision")));
    let sha = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let commit = pkg
        .items
        .iter()
        .find(|i| i.kind.as_deref() == Some("commit"))
        .unwrap();
    assert_eq!(commit.path, format!("git://{sha}"));
    assert_eq!(
        commit.path.strip_prefix("git://").unwrap().chars().count(),
        40
    );
    assert_eq!(commit.symbol.as_deref().map(|s| s.chars().count()), Some(7));
    assert_eq!(commit.kind.as_deref(), Some("commit"));
    assert!(commit.why.iter().any(|w| w == "commit_path"));
    let code = pkg
        .items
        .iter()
        .find(|i| i.path == "src/auth/session.ts")
        .unwrap();
    assert!(code.text.contains("createSession"));
    assert!(code.why.iter().any(|w| w == "fts"));
    assert!(!code.why.iter().any(|w| w == "commit"));
    assert!(pkg
        .items
        .iter()
        .filter(|i| !i.path.starts_with("git://"))
        .all(|i| !i.why.iter().any(|w| w == "commit")));
    assert_eq!(pkg.stats.git.status, "ok");
    assert!(pkg.stats.git.commits_considered >= 1);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn why_question_does_not_bury_decision_or_commit() {
    let root = repo();
    let pkg = get_context(&root, "why WebSockets", 3000).unwrap();
    let pos = |kind: &str| {
        pkg.items
            .iter()
            .position(|item| item.kind.as_deref() == Some(kind))
    };
    let code = pkg
        .items
        .iter()
        .position(|item| item.path == "src/auth/session.ts")
        .expect("code span");
    let decision = pos("decision").expect("decision span");
    let commit = pos("commit").expect("commit span");
    assert!(
        decision < code,
        "ADR was pushed behind the comment-only code span: {:?}",
        paths_of(&pkg)
    );
    assert!(
        commit < code,
        "commit was pushed behind the comment-only code span: {:?}",
        paths_of(&pkg)
    );
    let _ = fs::remove_dir_all(&root);
}

fn paths_of(pkg: &engram::types::ContextPackage) -> Vec<&str> {
    pkg.items.iter().map(|item| item.path.as_str()).collect()
}

#[test]
fn exact_symbol_outranks_weak_commit() {
    let root = repo();
    let pkg = get_context(&root, "createSession", 3000).unwrap();
    let first_symbol = pkg
        .items
        .iter()
        .find(|i| i.symbol.as_deref() == Some("createSession"));
    assert!(first_symbol.is_some());
    let pos_sym = pkg
        .items
        .iter()
        .position(|i| i.symbol.as_deref() == Some("createSession"))
        .unwrap();
    if let Some(pos_commit) = pkg
        .items
        .iter()
        .position(|i| i.kind.as_deref() == Some("commit"))
    {
        assert!(pos_sym < pos_commit);
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn small_budget_can_drop_commit() {
    let root = repo();
    let pkg = get_context(&root, "why WebSockets", 400).unwrap();
    assert!(pkg.items.iter().any(|i| {
        i.path == "src/auth/session.ts"
            || i.symbol.as_deref() == Some("createSession")
            || i.kind.as_deref() == Some("decision")
    }));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn subject_hit_survives_fts_why_cap() {
    let root = std::env::temp_dir().join(format!("engram-git-dec-cap-{}", unique_name()));
    fs::create_dir_all(root.join("src/auth")).unwrap();
    fs::create_dir_all(root.join("docs/adr")).unwrap();
    fs::create_dir_all(root.join(".git")).unwrap();
    fs::create_dir_all(root.join(".engram")).unwrap();
    fs::write(
        root.join("src/auth/session.ts"),
        "export function createSession() { return 1 } // WebSockets\n",
    )
    .unwrap();
    fs::write(
        root.join("docs/adr/007-websockets.md"),
        "# Use WebSockets\n\n## Decision\n\nUse WebSockets instead of polling.\n",
    )
    .unwrap();
    Store::create(&root.join(".engram/index.sqlite"), root.to_str().unwrap()).unwrap();
    let ws_sha = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let mut commits: Vec<GitCommit> = (0..20)
        .map(|i| GitCommit {
            sha: format!("{:040x}", i + 1),
            author: "Ada".into(),
            authored_at: "2026-01-01T00:00:00Z".into(),
            subject: format!("why change {i}"),
            body: String::new(),
            files: vec!["src/auth/session.ts".into()],
        })
        .collect();
    commits.push(GitCommit {
        sha: ws_sha.into(),
        author: "Ada".into(),
        authored_at: "2026-01-02T00:00:00Z".into(),
        subject: "use websockets".into(),
        body: "replace polling".into(),
        files: vec!["src/auth/session.ts".into()],
    });
    let fake = FakeGitSource {
        head: ws_sha.into(),
        ancestor: false,
        commits,
        head_err: None,
        log_err: None,
    };
    index_repo_with(
        &root,
        true,
        IndexOpts {
            git: Some(Arc::new(fake)),
            ..Default::default()
        },
    )
    .unwrap();
    let pkg = get_context(&root, "why WebSockets", 3000).unwrap();
    assert!(
        pkg.items
            .iter()
            .any(|i| i.path == format!("git://{ws_sha}")),
        "subject-term commit must survive when FTS remainder fills the cap"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn palace_still_omitted_by_default() {
    let root = repo();
    let pkg = get_context_with(&root, "why WebSockets", 3000, GetContextOpts::default()).unwrap();
    assert!(pkg.stats.palace.is_none());
    let _ = fs::remove_dir_all(&root);
}
