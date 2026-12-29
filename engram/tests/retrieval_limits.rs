//! Oversized symbols, test-runner questions, source reserve, and class trim.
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

fn symbol_text(pkg: &engram::types::ContextPackage, symbol: &str) -> String {
    pkg.items
        .iter()
        .filter(|item| item.symbol.as_deref() == Some(symbol))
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

/// A mechanism question reserves source even when it never says "work".
/// A question that asks for docs keeps those docs ahead of source.
#[test]
fn code_behavior_reserves_source_unless_the_question_asks_for_docs() {
    let mut files: Vec<(String, String)> = Vec::new();
    for i in 0..30 {
        files.push((
            format!("docs/note_{i:02}.md"),
            "widget pipeline invoked\n".to_string(),
        ));
    }
    let mut source = String::from(
        "def run_flow():\n    \"\"\"Run the widget pipeline invoked.\"\"\"\n    return 1\n",
    );
    for i in 0..80 {
        source.push_str(&format!("    unrelated_{i} = {i}\n"));
    }
    files.push(("src/pipeline.py".into(), source));
    let borrowed: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, c)| (p.as_str(), c.as_str()))
        .collect();
    let root = repo(&borrowed);
    let pkg = get_context(&root, "how is the widget pipeline invoked?", 3000).unwrap();
    let ps = paths(&pkg);
    assert!(
        ps.iter().any(|p| p == "src/pipeline.py"),
        "docs filled every slot of a code-behavior question: {ps:?}"
    );
    assert!(
        ps.iter().any(|p| p.ends_with(".md")),
        "expected the docs to remain alongside source: {ps:?}"
    );

    let docs_root = repo(&[
        ("docs/guide.md", "widget pipeline docs\n"),
        (
            "src/pipeline.py",
            "def run_flow():\n    \"\"\"Run the widget pipeline docs.\"\"\"\n    return 1\n",
        ),
    ]);
    let docs = get_context(
        &docs_root,
        "where are the docs for the widget pipeline?",
        3000,
    )
    .unwrap();
    let docs_paths = paths(&docs);
    let doc_at = docs_paths.iter().position(|p| p.ends_with(".md"));
    let src_at = docs_paths.iter().position(|p| p == "src/pipeline.py");
    assert!(
        doc_at.is_some(),
        "doc question missed the docs: {docs_paths:?}"
    );
    if let Some(src_at) = src_at {
        assert!(
            doc_at.unwrap() < src_at,
            "doc question ranked source ahead of docs: {docs_paths:?}"
        );
    }
}

fn large_class(name: &str, bases: &str, methods: &[(&str, &str)], pad: &str) -> String {
    let mut body = format!("class {name}{bases}:\n    \"\"\"{name} is defined here.\n");
    for i in 0..36 {
        body.push_str(&format!(
            "    DOC_EXTRA {name} line {i} describes the type.\n"
        ));
    }
    body.push_str("    \"\"\"\n");
    for (sig, code) in methods {
        body.push_str(&format!("    def {sig}:\n        {code}\n"));
    }
    for i in 0..400 {
        body.push_str(&format!("    {pad}_{i} = {i}\n"));
    }
    body
}

/// The class named in the query is the one returned, trimmed when it is large.
/// A subclass of that class must not take its place.
#[test]
fn exact_class_name_returns_that_class_trimmed() {
    let base = large_class(
        "Animal",
        "",
        &[
            ("speak(self)", "return \"animal-sound\""),
            ("roam(self)", "return distance"),
        ],
        "padding_line",
    );
    let sub = large_class(
        "Dog",
        "(Animal)",
        &[
            ("bark(self)", "return \"dog-sound\""),
            ("fetch(self)", "return stick"),
        ],
        "puppy_pad",
    );
    let source = format!("{base}\n{sub}");
    let root = repo(&[("src/models.py", &source)]);

    let animal = get_context(&root, "Animal", 2000).unwrap();
    assert!(animal.used_tokens <= 2000, "used {}", animal.used_tokens);
    let animal_text = symbol_text(&animal, "Animal");
    assert!(
        animal_text.contains("class Animal:"),
        "missing the Animal definition: {animal_text}"
    );
    assert!(
        animal_text.contains("def speak(self)"),
        "trimmed class dropped a method signature: {animal_text}"
    );
    assert!(
        animal_text.contains("def roam(self)"),
        "trimmed class dropped a method signature: {animal_text}"
    );
    assert!(
        !animal_text.contains("DOC_EXTRA"),
        "extra docstring crowded out the class: {animal_text}"
    );
    assert!(
        !animal_text.contains("padding_line"),
        "class was not trimmed: {animal_text}"
    );
    assert!(
        !animal_text.contains("class Dog") && !animal_text.contains("def bark"),
        "subclass replaced the Animal definition: {animal_text}"
    );

    let dog = get_context(&root, "Dog", 2000).unwrap();
    assert!(dog.used_tokens <= 2000, "used {}", dog.used_tokens);
    let dog_text = symbol_text(&dog, "Dog");
    assert!(
        dog_text.contains("class Dog(Animal):"),
        "missing the Dog definition: {dog_text}"
    );
    assert!(
        dog_text.contains("def bark(self)") && dog_text.contains("def fetch(self)"),
        "trimmed subclass dropped its methods: {dog_text}"
    );
    assert!(!dog_text.contains("DOC_EXTRA"), "{dog_text}");
    assert!(!dog_text.contains("puppy_pad"), "{dog_text}");
    assert!(
        !dog_text.contains("def speak"),
        "base class replaced the Dog definition: {dog_text}"
    );
}

/// Matching method signatures and code lines survive a trim.
/// Extra docstring text does not.
#[test]
fn trim_keeps_matching_signatures_and_code_ahead_of_docstring() {
    let mut body = String::from(
        "def apply_discount(order):\n    \"\"\"Apply the discount to the order total.\n",
    );
    for i in 0..36 {
        body.push_str(&format!(
            "    DOC_FILLER line {i} repeats discount so the docstring matches.\n"
        ));
    }
    body.push_str(
        "    \"\"\"\n    def note_discount(order):\n        return order.amount - discount\n",
    );
    for _ in 0..800 {
        body.push_str("    padding_line = \"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\"\n");
    }
    body.push_str("    total = order.amount - discount\n");
    let root = repo(&[("src/billing.py", &body)]);
    let pkg = get_context(&root, "how does apply_discount apply the discount?", 2000).unwrap();
    assert!(pkg.used_tokens <= 2000, "used {}", pkg.used_tokens);
    let text = symbol_text(&pkg, "apply_discount");
    assert!(
        text.contains("def apply_discount"),
        "missing the function signature: {text}"
    );
    assert!(
        text.contains("def note_discount"),
        "matching method signature lost to the docstring: {text}"
    );
    assert!(
        text.contains("order.amount - discount"),
        "matching code line lost to the docstring: {text}"
    );
    assert!(
        !text.contains("DOC_FILLER"),
        "extra docstring text was kept ahead of the code: {text}"
    );
    assert!(!text.contains("padding_line"), "{text}");
}

/// A module span covers every line. It must not swallow a large class in the same file.
#[test]
fn file_span_does_not_absorb_a_large_class() {
    let class = large_class(
        "Ledger",
        "",
        &[("post(self)", "return entry")],
        "padding_line",
    );
    let source = format!(
        "def outside_helper():\n    return \"OUTSIDE_MARKER\"\n\n{class}\nkept = Ledger()\n"
    );
    let root = repo(&[("src/ledger.py", &source)]);
    let pkg = get_context(&root, "Ledger", 2000).unwrap();
    assert!(pkg.used_tokens <= 2000, "used {}", pkg.used_tokens);
    let text = symbol_text(&pkg, "Ledger");
    assert!(
        text.contains("class Ledger:"),
        "file span absorbed the class: symbols {:?}\n{text}",
        pkg.items
            .iter()
            .map(|item| item.symbol.clone())
            .collect::<Vec<_>>()
    );
    assert!(
        text.contains("def post(self)"),
        "class methods were lost: {text}"
    );
    assert!(
        !text.contains("OUTSIDE_MARKER"),
        "file span widened over the class: {text}"
    );
    assert!(!text.contains("padding_line"), "{text}");
}

/// Tests that outrank the implementation are not the source reserve.
#[test]
fn source_reserve_skips_tests_when_docs_and_tests_outrank_source() {
    let mut files: Vec<(String, String)> = Vec::new();
    for i in 0..10 {
        files.push((
            format!("docs/note_{i:02}.md"),
            "widget pipeline invoked\nwidget pipeline invoked\n".to_string(),
        ));
    }
    for i in 0..20 {
        files.push((
            format!("tests/test_pipeline_{i:02}.py"),
            "def test_flow():\n    \"\"\"widget pipeline invoked\"\"\"\n    return 1\n".to_string(),
        ));
    }
    let mut source = String::from(
        "def run_flow():\n    \"\"\"Run the widget pipeline invoked.\"\"\"\n    return 1\n",
    );
    for i in 0..800 {
        source.push_str(&format!("    unrelated_{i} = {i}\n"));
    }
    files.push(("src/pipeline.py".into(), source));
    let borrowed: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, c)| (p.as_str(), c.as_str()))
        .collect();
    let root = repo(&borrowed);
    let pkg = get_context(&root, "how is the widget pipeline invoked?", 3000).unwrap();
    let ps = paths(&pkg);
    assert!(
        ps.iter().any(|p| p == "src/pipeline.py"),
        "tests filled the source reserve: {ps:?}"
    );
}
