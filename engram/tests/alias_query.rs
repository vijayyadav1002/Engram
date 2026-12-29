use engram::compile::get_context;
use engram::index::index_repo;
use engram::store::Store;
use engram::types::ContextPackage;
use std::fs;
use std::path::PathBuf;

fn repo(files: &[(&str, &str)]) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "engram-alias-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(root.join(".engram")).unwrap();
    for (rel, body) in files {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    Store::create(&root.join(".engram/index.sqlite"), root.to_str().unwrap()).unwrap();
    index_repo(&root, true).unwrap();
    root
}

fn symbols(pkg: &ContextPackage) -> Vec<&str> {
    pkg.items
        .iter()
        .filter_map(|item| item.symbol.as_deref())
        .collect()
}

/// QA repro: look-alike names (`authorName`, `tokenizer`, ...) next to one real hit.
fn lookalike_repo() -> PathBuf {
    repo(&[
        (
            "src/author.ts",
            "export function authorName() { return \"a\" }\nexport function authority() { return 1 }\n",
        ),
        (
            "src/misc.ts",
            "export function tokenizer() { return 1 }\n\
             export function verifyAge(n: number) { return n > 18 }\n\
             export function credentialsPath() { return \"/x\" }\n",
        ),
        (
            "src/session.ts",
            "export function verifyToken(token: string) { return token.length > 0 }\n",
        ),
    ])
}

#[test]
fn alias_probe_ignores_substring_lookalikes() {
    let root = lookalike_repo();
    let pkg = get_context(&root, "where is authentication handled?", 3000).unwrap();
    let names = symbols(&pkg);
    for noise in ["authorName", "authority", "tokenizer", "credentialsPath"] {
        assert!(
            !names.contains(&noise),
            "{noise} is not an auth word: {names:?}"
        );
    }
    assert_eq!(names.first(), Some(&"verifyToken"), "got {names:?}");
}

#[test]
fn alias_hit_survives_a_tiny_budget() {
    let root = lookalike_repo();
    // Budgets are counted against the rendered digest. The header is about 15
    // tokens and the stop line is about 20, so a single symbol needs 80.
    for budget in [80, 120] {
        let pkg = get_context(&root, "where is authentication handled?", budget).unwrap();
        assert!(
            symbols(&pkg).contains(&"verifyToken"),
            "budget {budget}: got {:?}",
            symbols(&pkg)
        );
    }
}

#[test]
fn alias_hits_are_tagged_alias_not_prefix() {
    let root = lookalike_repo();
    let pkg = get_context(&root, "where is authentication handled?", 3000).unwrap();
    let item = pkg
        .items
        .iter()
        .find(|item| item.symbol.as_deref() == Some("verifyToken"))
        .expect("verifyToken");
    assert!(item.why.iter().any(|w| w == "alias"), "{:?}", item.why);
    assert!(
        !item.why.iter().any(|w| w == "prefix_symbol"),
        "{:?}",
        item.why
    );
}

#[test]
fn credential_is_an_authentication_alias() {
    let root = repo(&[(
        "src/vault.ts",
        "export function loadCredential() { return 1 }\nexport function paint() { return 2 }\n",
    )]);
    for question in [
        "how does authentication work?",
        "how do we authenticate users?",
    ] {
        let pkg = get_context(&root, question, 3000).unwrap();
        assert!(
            symbols(&pkg).contains(&"loadCredential"),
            "{question}: {:?}",
            symbols(&pkg)
        );
        assert!(!symbols(&pkg).contains(&"paint"));
    }
}

#[test]
fn login_and_signin_find_login_symbols() {
    let root = repo(&[
        (
            "src/author.ts",
            "export function authorName() { return 1 }\nexport function authority() { return 2 }\n",
        ),
        (
            "src/auth/session.ts",
            "export function loginUser() { return 1 }\n",
        ),
        (
            "src/auth/LoginBanner.tsx",
            "export function LoginBanner() { return 1 }\n",
        ),
    ]);
    for question in ["login", "where is login handled?", "signin"] {
        let pkg = get_context(&root, question, 3000).unwrap();
        let names = symbols(&pkg);
        assert!(names.contains(&"loginUser"), "{question}: {names:?}");
        assert!(names.contains(&"LoginBanner"), "{question}: {names:?}");
        assert!(
            !names.contains(&"authorName") && !names.contains(&"authority"),
            "{question}: {names:?}"
        );
    }
}

#[test]
fn own_word_prefix_outranks_related_word_hits() {
    let root = repo(&[
        ("src/a.ts", "export function createSession() { return 1 }\n"),
        ("src/b.ts", "export function loginUser() { return 1 }\n"),
    ]);
    let pkg = get_context(&root, "login", 3000).unwrap();
    assert_eq!(
        symbols(&pkg).first(),
        Some(&"loginUser"),
        "{:?}",
        symbols(&pkg)
    );
    let login = &pkg.items[0];
    assert!(
        login.why.iter().any(|w| w == "prefix_symbol"),
        "{:?}",
        login.why
    );
}

#[test]
fn authentication_question_finds_verify_token() {
    let root = std::env::temp_dir().join(format!(
        "engram-alias-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(root.join("src/auth")).unwrap();
    fs::create_dir_all(root.join(".engram")).unwrap();
    fs::write(
        root.join("src/auth/session.ts"),
        "export type Session = { guestId: string };\n\
         export function createSession(guestId: string) { return guestId }\n\
         export function verifyToken(token: string): Session | null { return token ? { guestId: token } : null }\n",
    )
    .unwrap();
    Store::create(&root.join(".engram/index.sqlite"), root.to_str().unwrap()).unwrap();
    index_repo(&root, true).unwrap();
    let pkg = get_context(&root, "where is authentication handled?", 3000).unwrap();
    assert!(
        pkg.items.iter().any(|item| {
            item.path.ends_with("src/auth/session.ts")
                && matches!(
                    item.symbol.as_deref(),
                    Some("verifyToken") | Some("createSession") | Some("Session")
                )
        }),
        "expected a session symbol, got {:?}",
        pkg.items
            .iter()
            .map(|item| (item.path.clone(), item.symbol.clone(), item.why.clone()))
            .collect::<Vec<_>>()
    );
}
