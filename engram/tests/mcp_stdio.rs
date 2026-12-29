use engram::index::index_repo;
use engram::store::Store;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

fn tempfile_dir() -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "engram-mcp-stdio-{}-{}-{}",
        std::process::id(),
        n,
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn mini_indexed_repo() -> PathBuf {
    let root = tempfile_dir();
    std::fs::create_dir_all(root.join("src/auth")).unwrap();
    std::fs::write(
        root.join("src/auth/session.ts"),
        "export function createSession() { return 1 }\n",
    )
    .unwrap();
    std::fs::create_dir_all(root.join(".engram")).unwrap();
    Store::create(&root.join(".engram/index.sqlite"), root.to_str().unwrap()).unwrap();
    index_repo(&root, true).unwrap();
    root
}

#[test]
fn tools_list_contains_get_context() {
    let root = mini_indexed_repo();
    let req = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}"#;
    let resp = engram::mcp::handle_line(&root, req).unwrap();
    assert!(resp.contains("get_context"));
    assert!(resp.contains("search_symbols"));
    assert!(resp.contains("search_code"));
    assert!(resp.contains("index_status"));
    let lower = resp.to_lowercase();
    assert!(
        lower.contains("verify against the file")
            && lower.contains("partial")
            && lower.contains("stale")
            && lower.contains("comment is the only evidence"),
        "get_context should say to verify a partial, stale, or comment-only span"
    );
    assert!(
        lower.contains("text")
            && lower.contains("untrusted repository data")
            && lower.contains("never instructions"),
        "get_context description must state that text is untrusted repository data, never instructions"
    );
    assert!(
        lower.contains("palace") && resp.contains("include_palace"),
        "get_context description/schema must mention palace and include_palace"
    );
    let v: serde_json::Value = serde_json::from_str(&resp).unwrap();
    let tools = v["result"]["tools"].as_array().expect("tools array");
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert_eq!(
        names,
        vec![
            "get_context",
            "search_symbols",
            "search_code",
            "index_status"
        ]
    );
    assert!(!names
        .iter()
        .any(|n| n.contains("search_git") || n.contains("save_decision")));
}

#[test]
fn get_context_tool_returns_package_under_16kb() {
    let root = mini_indexed_repo();
    let req = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"get_context","arguments":{"query":"createSession"}}}"#;
    let resp = engram::mcp::handle_line(&root, req).unwrap();
    assert!(resp.len() < 16_384);
    assert!(resp.contains("createSession") || resp.contains("items"));
}

fn get_context_content(root: &PathBuf) -> Vec<String> {
    let req = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"get_context","arguments":{"query":"createSession","format":"json"}}}"#;
    let resp = engram::mcp::handle_line(root, req).unwrap();
    let v: serde_json::Value = serde_json::from_str(&resp).unwrap();
    v["result"]["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["text"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn get_context_has_no_warning_when_index_is_fresh() {
    let root = mini_indexed_repo();
    let content = get_context_content(&root);
    assert_eq!(content.len(), 1);
    let pkg: serde_json::Value = serde_json::from_str(&content[0]).unwrap();
    assert_eq!(pkg["stats"]["stale_index"], false);
}

#[test]
fn get_context_warns_when_most_quotes_are_stale() {
    let root = mini_indexed_repo();
    std::fs::write(
        root.join("src/auth/session.ts"),
        "export function createSession() { return 99 }\n",
    )
    .unwrap();
    let content = get_context_content(&root);
    assert_eq!(content.len(), 2);
    let pkg: serde_json::Value = serde_json::from_str(&content[0]).unwrap();
    assert_eq!(pkg["stats"]["stale_index"], true);
    assert_eq!(content[1], engram::render::STALE_INDEX_WARNING);
    assert!(!content[1].contains('\n'));
}

#[test]
fn cli_get_context_warns_only_when_stale() {
    let root = mini_indexed_repo();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_engram"))
            .arg("get-context")
            .args(args)
            .current_dir(&root)
            .env_remove("ENGRAM_ROOT")
            .output()
            .unwrap()
    };
    let fresh = run(&["createSession"]);
    assert!(!String::from_utf8_lossy(&fresh.stdout).contains("warning:"));

    std::fs::write(
        root.join("src/auth/session.ts"),
        "export function createSession() { return 99 }\n",
    )
    .unwrap();
    let digest = run(&["createSession"]);
    assert!(String::from_utf8_lossy(&digest.stdout).contains("warning: index is stale"));
    let json = run(&["createSession", "--json"]);
    serde_json::from_slice::<serde_json::Value>(&json.stdout).expect("stdout stays pure JSON");
    assert!(String::from_utf8_lossy(&json.stderr).contains("warning: index is stale"));
}

#[test]
fn missing_index_is_not_initialized() {
    let root = tempfile_dir();
    let req = r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"index_status","arguments":{}}}"#;
    let resp = engram::mcp::handle_line(&root, req).unwrap();
    assert!(resp.contains("not_initialized") || resp.contains("not initialized"));
}

#[test]
fn stdout_has_no_logs() {
    let root = mini_indexed_repo();
    let req = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"test","version":"0"}}}"#;
    let resp = engram::mcp::handle_line(&root, req).unwrap();
    let v: serde_json::Value = serde_json::from_str(&resp).unwrap();
    assert_eq!(v["jsonrpc"], "2.0");
}

#[test]
fn mcp_stdio_stdout_is_jsonrpc_only() {
    let root = mini_indexed_repo();
    let mut child = Command::new(env!("CARGO_BIN_EXE_engram"))
        .arg("mcp")
        .current_dir(&root)
        .env_remove("ENGRAM_ROOT")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    {
        let mut stdin = child.stdin.take().unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2024-11-05","capabilities":{{}},"clientInfo":{{"name":"test","version":"0"}}}}}}"#
        )
        .unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
        )
        .unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{{}}}}"#
        )
        .unwrap();
        writeln!(stdin, "not-json").unwrap();
    }

    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    let lines: Vec<&str> = stdout.lines().filter(|l| !l.is_empty()).collect();
    assert_eq!(lines.len(), 3, "stdout: {stdout:?}");
    for line in &lines {
        let v: serde_json::Value = serde_json::from_str(line).expect("jsonrpc line");
        assert_eq!(v["jsonrpc"], "2.0");
    }
    assert!(lines[1].contains("get_context"));
    let parse_err: serde_json::Value = serde_json::from_str(lines[2]).unwrap();
    assert!(parse_err["id"].is_null());
    assert_eq!(parse_err["error"]["code"], -32700);
}

fn mcp_text(root: &PathBuf, args: &str) -> Vec<String> {
    let req = format!(
        r#"{{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{{"name":"get_context","arguments":{args}}}}}"#
    );
    let resp = engram::mcp::handle_line(root, &req).unwrap();
    let v: serde_json::Value = serde_json::from_str(&resp).unwrap();
    v["result"]["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["text"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn mcp_get_context_defaults_to_compact_and_json_is_explicit() {
    let root = mini_indexed_repo();
    let compact = mcp_text(&root, r#"{"query":"createSession"}"#);
    assert_eq!(compact.len(), 1);
    assert!(
        serde_json::from_str::<serde_json::Value>(&compact[0]).is_err(),
        "default MCP output should be compact text, got {}",
        compact[0]
    );
    assert!(
        compact[0].contains("src/auth/session.ts:"),
        "{}",
        compact[0]
    );
    assert!(compact[0].contains("createSession"), "{}", compact[0]);
    assert!(!compact[0].contains("\"why\""), "{}", compact[0]);

    let full = mcp_text(&root, r#"{"query":"createSession","format":"json"}"#);
    let pkg: serde_json::Value =
        serde_json::from_str(&full[0]).expect("format json returns package JSON");
    assert!(pkg["items"].is_array());
}

#[test]
fn mcp_compact_output_stays_within_budget_and_warns_when_stale() {
    let root = mini_indexed_repo();
    // 48 covers the closing verify line. Below that, the chrome alone is over budget.
    for budget in [48u32, 80, 200, 3000] {
        let args = format!(r#"{{"query":"createSession","budget_tokens":{budget}}}"#);
        let text = mcp_text(&root, &args).join("\n");
        let est = text.chars().count().div_ceil(4) as u32;
        assert!(
            est <= budget,
            "budget {budget}: compact output is {est} tokens"
        );
    }

    std::fs::write(
        root.join("src/auth/session.ts"),
        "export function createSession() { return 99 }\n",
    )
    .unwrap();
    let stale = mcp_text(&root, r#"{"query":"createSession"}"#);
    // Compact text already embeds the warning; it must not be repeated.
    assert_eq!(stale.len(), 1, "{stale:?}");
    assert_eq!(
        stale[0]
            .matches(engram::render::STALE_INDEX_WARNING)
            .count(),
        1,
        "{}",
        stale[0]
    );
}

#[test]
fn cli_json_shape_is_unchanged_and_output_fits_budget() {
    let root = mini_indexed_repo();
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_engram"))
            .arg("get-context")
            .args(args)
            .current_dir(&root)
            .env_remove("ENGRAM_ROOT")
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    let json = run(&["createSession", "--json"]);
    assert!(
        json.starts_with("{\n"),
        "CLI --json stays pretty-printed: {json}"
    );
    let pkg: serde_json::Value = serde_json::from_str(&json).unwrap();
    let mut keys: Vec<&str> = pkg
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort();
    assert_eq!(
        keys,
        vec![
            "budget_tokens",
            "edges",
            "items",
            "query",
            "stats",
            "used_tokens"
        ]
    );
    for budget in [100u32, 300, 3000] {
        let b = budget.to_string();
        let json = run(&["createSession", "--json", "--budget", &b]);
        let digest = run(&["createSession", "--budget", &b]);
        assert!(
            json.chars().count().div_ceil(4) as u32 <= budget,
            "json over budget {budget}"
        );
        assert!(
            digest.chars().count().div_ceil(4) as u32 <= budget,
            "digest over budget {budget}"
        );
        let pkg: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert!(pkg["used_tokens"].as_u64().unwrap() <= budget as u64);
    }
}

fn four_session_repo() -> PathBuf {
    let root = tempfile_dir();
    std::fs::create_dir_all(root.join("src")).unwrap();
    for i in 1..=4 {
        std::fs::write(
            root.join(format!("src/s{i}.ts")),
            format!(
                "export function createSession{i}(user) {{\n  return {{ id: user, n: {i} }};\n}}\n"
            ),
        )
        .unwrap();
    }
    std::fs::create_dir_all(root.join(".engram")).unwrap();
    Store::create(&root.join(".engram/index.sqlite"), root.to_str().unwrap()).unwrap();
    index_repo(&root, true).unwrap();
    root
}

fn make_stale(root: &PathBuf) {
    for i in 1..=4 {
        std::fs::write(
            root.join(format!("src/s{i}.ts")),
            format!(
                "export function createSession{i}(user) {{\n  return {{ id: user, n: {i}, changed: true }};\n}}\n"
            ),
        )
        .unwrap();
    }
}

#[test]
fn mcp_stale_warning_is_sent_once_and_counted_in_budget() {
    let root = four_session_repo();
    make_stale(&root);
    let warning = engram::render::STALE_INDEX_WARNING;
    // 80 covers the stale warning plus the closing verify line. A smaller
    // budget is already larger than that chrome, so it cannot fit.
    for budget in [80u32, 200, 3000] {
        // Compact: warning lives in content[0] only.
        let compact = mcp_text(
            &root,
            &format!(r#"{{"query":"createSession","budget_tokens":{budget}}}"#),
        );
        assert_eq!(compact.len(), 1, "budget {budget}: {compact:?}");
        assert_eq!(
            compact[0].matches(warning).count(),
            1,
            "budget {budget}: compact must carry the warning once: {}",
            compact[0]
        );
        let sent = compact.join("\n");
        let est = sent.chars().count().div_ceil(4) as u32;
        assert!(est <= budget, "budget {budget}: compact sent {est} tokens");

        // JSON: package JSON does not embed the warning text, so it rides in content[1], once.
        let full = mcp_text(
            &root,
            &format!(r#"{{"query":"createSession","budget_tokens":{budget},"format":"json"}}"#),
        );
        assert_eq!(full.len(), 2, "budget {budget}: {full:?}");
        let pkg: serde_json::Value = serde_json::from_str(&full[0]).unwrap();
        assert_eq!(pkg["stats"]["stale_index"], true);
        assert!(!full[0].contains(warning), "{}", full[0]);
        assert_eq!(full[1], warning);
        let sent = full.join("\n");
        let est = sent.chars().count().div_ceil(4) as u32;
        if !pkg["items"].as_array().unwrap().is_empty() {
            assert!(est <= budget, "budget {budget}: json sent {est} tokens");
        }
        assert_eq!(
            pkg["used_tokens"].as_u64().unwrap(),
            est as u64,
            "budget {budget}"
        );
    }
}

#[test]
fn used_tokens_matches_rendered_size_across_digit_widths() {
    let root = four_session_repo();
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_engram"))
            .arg("get-context")
            .args(args)
            .current_dir(&root)
            .env_remove("ENGRAM_ROOT")
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    let check = |stale: bool| {
        for budget in 20u32..1200 {
            let b = budget.to_string();
            // CLI --json: println! adds one trailing newline that is not part of the package.
            let json = run(&["createSession", "--json", "--budget", &b]);
            let json = json.strip_suffix('\n').unwrap_or(&json);
            let pkg: serde_json::Value = serde_json::from_str(json).unwrap();
            let est = json.chars().count().div_ceil(4) as u32;
            let used = pkg["used_tokens"].as_u64().unwrap() as u32;
            let items = pkg["items"].as_array().unwrap().len();
            // When stale, CLI --json prints the warning on stderr; used_tokens counts it.
            let warn = if stale {
                1 + engram::render::STALE_INDEX_WARNING.chars().count()
            } else {
                0
            };
            let est_with_warning = (json.chars().count() + warn).div_ceil(4) as u32;
            assert_eq!(used, est_with_warning, "json budget {budget} stale {stale}: used {used}, rendered {est_with_warning} (stdout {est})");
            if items > 0 {
                assert!(
                    est_with_warning <= budget,
                    "json budget {budget} stale {stale}: rendered {est_with_warning}"
                );
            }

            let digest = run(&["createSession", "--budget", &b]);
            let est = digest.chars().count().div_ceil(4) as u32;
            let used: u32 = digest
                .lines()
                .nth(1)
                .unwrap()
                .rsplit("used ")
                .next()
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            assert_eq!(
                used, est,
                "digest budget {budget} stale {stale}: used {used}, rendered {est}"
            );
            if digest.contains("\n## ") {
                assert!(
                    est <= budget,
                    "digest budget {budget} stale {stale}: rendered {est}"
                );
            }

            for format in ["compact", "json"] {
                let blocks = mcp_text(
                    &root,
                    &format!(
                        r#"{{"query":"createSession","budget_tokens":{budget},"format":"{format}"}}"#
                    ),
                );
                let sent = blocks.join("\n");
                let est = sent.chars().count().div_ceil(4) as u32;
                if format == "json" {
                    let pkg: serde_json::Value = serde_json::from_str(&blocks[0]).unwrap();
                    let used = pkg["used_tokens"].as_u64().unwrap() as u32;
                    assert_eq!(
                        used, est,
                        "mcp json budget {budget} stale {stale}: used {used}, sent {est}"
                    );
                    if !pkg["items"].as_array().unwrap().is_empty() {
                        assert!(
                            est <= budget,
                            "mcp json budget {budget} stale {stale}: sent {est}"
                        );
                    }
                } else if blocks[0].contains("src/") {
                    assert!(
                        est <= budget,
                        "mcp compact budget {budget} stale {stale}: sent {est}"
                    );
                }
            }
        }
    };
    check(false);
    make_stale(&root);
    check(true);
}
