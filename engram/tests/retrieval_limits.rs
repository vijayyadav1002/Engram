//! Oversized symbols, test-runner questions, and how-does-it-work docs.
use engram::compile::{get_context, MAX_JSON_BYTES};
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
    let root = std::env::temp_dir().join(format!("engram-limits-{}", unique_name()));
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

fn joined_text(pkg: &engram::types::ContextPackage) -> String {
    pkg.items
        .iter()
        .map(|item| item.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// A function bigger than the package is trimmed, not discarded.
#[test]
fn oversized_symbol_is_trimmed_not_dropped() {
    let mut body = String::from(
        "def apply_discount(order):\n    \"\"\"Apply the discount to the order total.\"\"\"\n",
    );
    for _ in 0..800 {
        body.push_str("    padding_line = \"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\"\n");
    }
    body.push_str("    total = order.amount - discount\n");
    for _ in 0..200 {
        body.push_str("    padding_line = \"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\"\n");
    }
    let root = repo(&[("src/billing.py", &body)]);
    let query = "how does apply_discount apply the discount?";

    let pkg = get_context(&root, query, 2000).unwrap();
    assert!(!pkg.items.is_empty(), "budget 2000 dropped the only symbol");
    assert!(
        pkg.used_tokens <= 2000,
        "budget 2000 used {}",
        pkg.used_tokens
    );
    let text = joined_text(&pkg);
    assert!(
        text.contains("def apply_discount"),
        "missing signature: {text}"
    );
    assert!(
        text.contains("Apply the discount to the order total."),
        "missing docstring: {text}"
    );
    assert!(
        text.contains("order.amount - discount"),
        "missing the relevant line: {text}"
    );
    assert!(
        !text.contains("padding_line"),
        "trimmed span still contains padding: {text}"
    );

    let wide = get_context(&root, query, 100_000).unwrap();
    assert!(!wide.items.is_empty(), "json cap dropped the only symbol");
    let bytes = serde_json::to_vec(&wide).unwrap();
    assert!(
        bytes.len() <= MAX_JSON_BYTES,
        "json is {} bytes",
        bytes.len()
    );
    let wide_text = joined_text(&wide);
    assert!(wide_text.contains("def apply_discount"), "{wide_text}");
    assert!(
        wide_text.contains("Apply the discount to the order total."),
        "{wide_text}"
    );
    assert!(wide_text.contains("order.amount - discount"), "{wide_text}");
    assert!(!wide_text.contains("padding_line"), "{wide_text}");
}

/// "test runner" names a source component. Test files stay below that source.
#[test]
fn test_runner_question_keeps_test_files_below_source() {
    let mut source = String::from(
        "class TestRunner:\n    \"\"\"The test runner used to invoke a command.\"\"\"\n    def invoke(self, command):\n        return command\n",
    );
    for i in 0..40 {
        source.push_str(&format!("    unrelated_{i} = {i}\n"));
    }
    let root = repo(&[
        ("src/runner.py", &source),
        (
            "tests/test_runner.py",
            "def test_invoke(command):\n    \"\"\"test runner invoke command\"\"\"\n    return command\n",
        ),
    ]);
    let pkg = get_context(&root, "how does the test runner invoke a command?", 3000).unwrap();
    let ps = paths(&pkg);
    let src = ps
        .iter()
        .position(|p| p == "src/runner.py")
        .unwrap_or_else(|| {
            panic!("source missing: {ps:?}");
        });
    let test = ps
        .iter()
        .position(|p| p == "tests/test_runner.py")
        .unwrap_or_else(|| {
            panic!("test file missing: {ps:?}");
        });
    assert!(
        src < test,
        "test runner question ranked tests ahead of the runner: {ps:?}"
    );
}

/// Docs must not occupy every hit of a "how does X work" question.
#[test]
fn how_does_it_work_reserves_a_source_file() {
    let mut files: Vec<(String, String)> = Vec::new();
    for i in 0..30 {
        files.push((
            format!("docs/note_{i:02}.md"),
            "widget pipeline\n".to_string(),
        ));
    }
    let mut source =
        String::from("def run_flow():\n    \"\"\"Run the widget pipeline.\"\"\"\n    return 1\n");
    for i in 0..80 {
        source.push_str(&format!("    unrelated_{i} = {i}\n"));
    }
    files.push(("src/pipeline.py".into(), source));
    let borrowed: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, c)| (p.as_str(), c.as_str()))
        .collect();
    let root = repo(&borrowed);
    let pkg = get_context(&root, "how does the widget pipeline work?", 3000).unwrap();
    let ps = paths(&pkg);
    assert!(
        ps.iter().any(|p| p == "src/pipeline.py"),
        "docs filled every slot: {ps:?}"
    );
    assert!(
        ps.iter().any(|p| p.ends_with(".md")),
        "expected the docs to remain alongside source: {ps:?}"
    );
}
