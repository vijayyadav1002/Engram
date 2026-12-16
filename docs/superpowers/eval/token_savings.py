#!/usr/bin/env python3
"""Token-savings benchmark: naive rg + file reading vs Engram get_context.

Runs both sides against a snapshot of the committed Engram tree (git archive of
HEAD, so untracked files and this benchmark's own output cannot skew results),
indexes the snapshot with the Engram CLI, and writes a markdown report.

Usage (from anywhere):
    python3 docs/superpowers/eval/token_savings.py            # print + write report
    python3 docs/superpowers/eval/token_savings.py --stdout    # print only

Environment:
    ENGRAM_BIN   path to the engram binary (default: engram/target/release/engram,
                 built with cargo build --release if missing)

Requires: Python 3 stdlib, git, ripgrep (rg), and a Rust toolchain to build engram.
"""

from __future__ import annotations

import argparse
import json
import math
import os
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path

# Pinned queries: each question is sent unchanged to both sides.
QUERIES = [
    "how does incremental indexing skip unchanged files",
    "where is the MCP server implemented",
    "how does token_cost estimate tokens",
    "how does find_repo_root locate the repository root",
    "markdown heading extraction",
    "how does engram init write harness config",
    "call edges typescript",
    "stale index warning",
    "GraphQL extractor fragments operations",
    "JSON YAML outline keys",
]

BUDGET = 3000  # Engram default get_context budget
TOP_FILES = 3  # files the grep-side agent reads in full

# Question words dropped when turning a query into rg key terms.
STOPWORDS = frozenset(
    """a an the and or of to in on for is are was were be been do does did how what
    where when why which who whom with by from at as it its this that these those
    into""".split()
)

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
REPORT = HERE / "token-savings.md"
BT = "`"


def tokens(text: str) -> int:
    """One token-counting method for both sides: ceil(characters / 4)."""
    return math.ceil(len(text) / 4)


def run(cmd, cwd=None, input_text=None, check=True):
    proc = subprocess.run(
        cmd, cwd=cwd, input=input_text, capture_output=True, text=True, timeout=600
    )
    if check and proc.returncode != 0:
        sys.exit(
            f"command failed ({proc.returncode}): {' '.join(map(str, cmd))}\n{proc.stderr}"
        )
    return proc


def engram_bin() -> Path:
    env = os.environ.get("ENGRAM_BIN")
    if env:
        return Path(env).resolve()
    binary = REPO / "engram" / "target" / "release" / "engram"
    if not binary.exists():
        print("building engram (cargo build --release)...", file=sys.stderr)
        run(["cargo", "build", "--release", "--quiet"], cwd=REPO / "engram")
    return binary


def make_snapshot(dest: Path) -> str:
    """Extract HEAD's committed tree into dest and give it the repo's git history."""
    sha = run(["git", "rev-parse", "HEAD"], cwd=REPO).stdout.strip()
    archive = dest.parent / "snapshot.tar"
    run(["git", "archive", "--format=tar", "-o", str(archive), sha], cwd=REPO)
    dest.mkdir()
    with tarfile.open(archive) as tar:
        tar.extractall(dest, filter="data")
    # Commit messages are indexed (kind=commit), so carry the history over.
    shutil.copytree(REPO / ".git", dest / ".git")
    # The benchmark must not measure itself: drop its own files if committed.
    for own in (HERE / "token_savings.py", REPORT):
        target = dest / own.relative_to(REPO)
        if target.exists():
            target.unlink()
    return sha


def key_terms(query: str) -> list[str]:
    terms: list[str] = []
    for t in re.findall(r"[A-Za-z0-9_]+", query.lower()):
        if len(t) > 1 and t not in STOPWORDS and t not in terms:
            terms.append(t)
    return terms


def grep_side(snapshot: Path, query: str) -> dict:
    """rg for the key terms (OR), then read the TOP_FILES files with most matching lines."""
    terms = key_terms(query)
    cmd = ["rg", "-n", "-i", "-F", "--no-heading", "--color=never"]
    for t in terms:
        cmd += ["-e", t]
    cmd.append(".")
    proc = run(cmd, cwd=snapshot, check=False)
    if proc.returncode not in (0, 1):
        sys.exit(f"rg failed: {proc.stderr}")
    rg_out = proc.stdout

    counts: dict[str, int] = {}
    for line in rg_out.splitlines():
        path = line.split(":", 1)[0]
        counts[path] = counts.get(path, 0) + 1
    top = sorted(counts, key=lambda p: (-counts[p], p))[:TOP_FILES]
    files_text = "".join(
        (snapshot / p).read_text(encoding="utf-8", errors="replace") for p in top
    )
    return {
        "terms": terms,
        "rg_tokens": tokens(rg_out),
        "files": [(p[2:] if p.startswith("./") else p, counts[p]) for p in top],
        "files_tokens": tokens(files_text),
        "total": tokens(rg_out) + tokens(files_text),
    }


class McpClient:
    """Minimal MCP stdio client: one engram mcp process per query."""

    def __init__(self, binary: Path, snapshot: Path):
        self.binary = binary
        self.snapshot = snapshot

    def get_context(self, query: str) -> tuple[str, dict]:
        reqs = [
            {
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": {},
                    "clientInfo": {"name": "token-savings-bench", "version": "0"},
                },
            },
            {"jsonrpc": "2.0", "method": "notifications/initialized"},
            {
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "get_context",
                    "arguments": {"query": query, "budget_tokens": BUDGET},
                },
            },
        ]
        proc = run(
            [str(self.binary), "mcp"],
            cwd=self.snapshot,
            input_text="".join(json.dumps(r) + "\n" for r in reqs),
        )
        for line in proc.stdout.splitlines():
            msg = json.loads(line)
            if msg.get("id") == 2:
                if "error" in msg or msg["result"].get("isError"):
                    sys.exit(f"get_context failed for {query!r}: {line}")
                content = msg["result"]["content"]
                # Everything the tool hands back, including a stale-index note.
                text = "".join(c.get("text", "") for c in content)
                return text, json.loads(content[0]["text"])
        sys.exit(f"no get_context response for {query!r}")


def pct(grep: int, engram: int) -> float:
    return 100.0 * (grep - engram) / grep if grep else 0.0


def render(rows: list[dict], sha: str, versions: dict) -> str:
    g_total = sum(r["grep"]["total"] for r in rows)
    e_total = sum(r["engram_tokens"] for r in rows)
    out: list[str] = []
    out.append("# Token savings: rg + file reading vs Engram get_context\n")
    out.append(
        "Generated by [token_savings.py](token_savings.py). Do not edit by hand; "
        "rerun the script to regenerate.\n"
    )
    out.append(f"- Engram commit measured: {sha} (snapshot of that commit's tree)")
    out.append(f"- Engram binary: {versions['engram']}; ripgrep: {versions['rg']}")
    out.append(
        "- Token counting (both sides): ceil(characters / 4) of the exact text the "
        "agent would receive. Engram's own used_tokens (whitespace words + 2 per span) "
        "is not used, because it is not comparable with raw rg output."
    )
    out.append(
        f"- Engram side: MCP get_context over stdio with budget_tokens: {BUDGET} "
        "(the default). Counted text is every content[].text in the tool result, "
        "i.e. the compact package JSON (plus the stale-index note if one is returned)."
    )
    out.append(
        "- Invocation: the MCP server over stdio was easy to drive from Python with "
        "newline-delimited JSON-RPC, so no wrapper or Rust test was needed."
    )
    out.append(
        "- Corpus: a git archive snapshot of the commit above, with the repo's .git "
        "copied in so commit messages are indexed. Untracked files and build output "
        "are excluded. The benchmark script and report are removed from the snapshot "
        "if committed, so adding them does not change the numbers.\n"
    )
    out.append("## Grep-side procedure (identical for every query)\n")
    out.append(
        "1. Key terms = the query lowercased, split into [A-Za-z0-9_]+ words, with "
        "question words removed (fixed stopword list in the script) and duplicates dropped."
    )
    out.append(
        "2. Run rg -n -i -F --no-heading --color=never -e <term1> -e <term2> ... . "
        "from the snapshot root (terms OR-ed, fixed-string, case-insensitive; rg "
        "defaults apply: respects .gitignore, skips hidden files)."
    )
    out.append(
        f"3. Rank files by number of matching lines (ties broken by path) and read the "
        f"top {TOP_FILES} in full."
    )
    out.append(
        "4. Grep-side tokens = tokens(rg output) + tokens(full contents of those files). "
        "The per-query breakdown is below.\n"
    )
    out.append("## Results\n")
    out.append("| Query | Grep-side tokens | get_context tokens | Savings % |")
    out.append("|---|---:|---:|---:|")
    for r in rows:
        out.append(
            f"| {r['query']} | {r['grep']['total']:,} | {r['engram_tokens']:,} | "
            f"{pct(r['grep']['total'], r['engram_tokens']):.1f}% |"
        )
    out.append(
        f"| **Total ({len(rows)} queries)** | **{g_total:,}** | **{e_total:,}** | "
        f"**{pct(g_total, e_total):.1f}%** |"
    )
    out.append("")
    out.append("## Per-query detail\n")
    out.append(
        "| Query | rg terms | rg output tokens | Top files read (matching lines) | "
        "Files tokens | get_context items | get_context used_tokens |"
    )
    out.append("|---|---|---:|---|---:|---:|---:|")
    for r in rows:
        g = r["grep"]
        files = "<br>".join(f"{p} ({n})" for p, n in g["files"]) or "(none)"
        out.append(
            f"| {r['query']} | {', '.join(g['terms'])} | {g['rg_tokens']:,} | {files} | "
            f"{g['files_tokens']:,} | {r['items']} | {r['used_tokens']} |"
        )
    out.append("")
    out.append("## What get_context returned\n")
    out.append(
        "Spans in each package (path:start-end), so savings can be read alongside "
        "whether the package contains the relevant code.\n"
    )
    for r in rows:
        spans = ", ".join(f"{BT}{p}{BT}" for p in r["paths"]) or "(empty package)"
        out.append(f"- {r['query']}: {spans}")
    out.append("")
    out.append("## Caveats\n")
    out.append(
        "- This measures token volume only, not answer quality. A smaller package "
        "that misses the relevant span still counts as a saving. Check the "
        "spans listed above before reading savings as usefulness."
    )
    out.append(
        "- The grep side is a fixed, mechanical procedure. A careful agent might narrow "
        "rg (for example -l, --type, or a subdirectory) and read only parts of files, "
        "which would shrink the grep side. Conversely, an agent often runs several greps "
        "and opens more than three files, which would grow it. Full rg output with line "
        "text is a large share of the grep side for broad terms."
    )
    out.append(
        "- Ranking the top files by raw matching-line count favours large files and "
        "common words; it is not relevance ranking."
    )
    out.append(
        "- On this Rust-heavy repo, get_context mostly returns the first ~40 lines of "
        "each matched file. For some queries the package does not contain the "
        "implementation being asked about: for example, token_cost is defined at "
        "engram/src/compile.rs line 1452, but the returned compile.rs span is lines "
        "1-40, and the incremental-indexing query returns only docs. See the spans "
        "listed above."
    )
    out.append(
        "- Engram is mostly Rust, which this version indexes as plain file text without "
        "a symbol graph, so these numbers are specific to this repo and query set."
    )
    out.append(
        "- Numbers depend on the commit, the rg version, and the pinned queries. "
        "Rerun after changing any of them.\n"
    )
    out.append("## Rerun\n")
    out.append("`" * 3 + "bash")
    out.append("cargo build --release --manifest-path engram/Cargo.toml")
    out.append("python3 docs/superpowers/eval/token_savings.py")
    out.append("`" * 3)
    return "\n".join(out) + "\n"


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--stdout", action="store_true", help="print the report, do not write it")
    args = ap.parse_args()

    if shutil.which("rg") is None:
        sys.exit("ripgrep (rg) is required")
    binary = engram_bin()

    with tempfile.TemporaryDirectory(prefix="engram-token-savings-") as tmp:
        snapshot = Path(tmp) / "repo"
        sha = make_snapshot(snapshot)
        run([str(binary), "init"], cwd=snapshot)
        run([str(binary), "index"], cwd=snapshot)
        client = McpClient(binary, snapshot)
        rows = []
        for query in QUERIES:
            text, pkg = client.get_context(query)
            rows.append(
                {
                    "query": query,
                    "grep": grep_side(snapshot, query),
                    "engram_tokens": tokens(text),
                    "items": len(pkg.get("items", [])),
                    "paths": [
                        f"{i['path']}:{i['start_line']}-{i['end_line']}"
                        for i in pkg.get("items", [])
                    ],
                    "used_tokens": pkg.get("used_tokens", 0),
                }
            )

    versions = {
        "engram": run([str(binary), "--version"]).stdout.strip(),
        "rg": run(["rg", "--version"]).stdout.splitlines()[0].replace("ripgrep ", ""),
    }
    report = render(rows, sha, versions)
    sys.stdout.write(report)
    if not args.stdout:
        REPORT.write_text(report, encoding="utf-8")
        print(f"wrote {REPORT.relative_to(REPO)}", file=sys.stderr)


if __name__ == "__main__":
    main()
