#!/usr/bin/env python3
"""Retrieval eval for Engram get-context against an indexed repository.

Usage:
  python3 scripts/eval.py --repo /path/to/indexed/repo [--bin path/to/engram]
                          [--budget 3000] [--json-out results.json] [--label name]

For each question it runs "engram get-context <q> --json --budget N" and records
the item count, the returned paths in order, whether an expected file is in the
top 5, and the output size in characters for both JSON and digest output.
"""
import argparse
import json
import os
import shutil
import subprocess
import sys

QUESTIONS = [
    ("where is authentication handled?",
     ["backend/app/api/routes/login.py", "backend/app/api/deps.py"]),
    ("how are passwords hashed?",
     ["backend/app/core/security.py"]),
    ("how does password recovery send email?",
     ["backend/app/api/routes/login.py"]),
    ("how is the database session created?",
     ["backend/app/core/db.py", "backend/app/api/deps.py"]),
    # frontend/src/main.tsx: handleApiError clears access_token and redirects to
    # /login when a query or mutation fails with HTTP 401/403 (expired token).
    ("how does the frontend handle an expired token?",
     ["frontend/src/main.tsx"]),
    ("what happens when a user is deleted?",
     ["backend/app/api/routes/users.py"]),
]


def run(binary, repo, args):
    proc = subprocess.run([binary, *args], cwd=repo, capture_output=True, text=True)
    if proc.returncode != 0:
        sys.exit(f"engram {' '.join(args)} failed ({proc.returncode}): {proc.stderr}")
    return proc.stdout


def mcp_compact(binary, repo, question, budget):
    """Compact text returned by the MCP get_context tool (its default format)."""
    req = {"jsonrpc": "2.0", "id": 1, "method": "tools/call",
           "params": {"name": "get_context",
                      "arguments": {"query": question, "budget_tokens": budget}}}
    proc = subprocess.run([binary, "mcp"], cwd=repo, input=json.dumps(req) + "\n",
                          capture_output=True, text=True)
    if proc.returncode != 0:
        sys.exit(f"engram mcp failed ({proc.returncode}): {proc.stderr}")
    resp = json.loads(proc.stdout.strip().splitlines()[0])
    return "\n".join(c["text"] for c in resp["result"]["content"])


def load_questions(path):
    with open(path) as f:
        data = json.load(f)
    if isinstance(data, dict):
        data = data["questions"]
    return [(row["question"], list(row["expected"])) for row in data]


def evaluate(binary, repo, budget, questions=None):
    rows = []
    for question, expected in questions or QUESTIONS:
        js = run(binary, repo, ["get-context", question, "--json", "--budget", str(budget)])
        digest = run(binary, repo, ["get-context", question, "--budget", str(budget)])
        pkg = json.loads(js)
        paths = [item["path"] for item in pkg["items"]]
        top5 = paths[:5]
        rows.append({
            "question": question,
            "expected": expected,
            "items": len(paths),
            "paths": paths,
            "hit_top5": any(p in top5 for p in expected),
            "hit_any": any(p in paths for p in expected),
            "rank": next((i + 1 for i, p in enumerate(paths) if p in expected), None),
            "used_tokens": pkg.get("used_tokens"),
            "json_chars": len(js),
            "digest_chars": len(digest),
            "compact_chars": len(mcp_compact(binary, repo, question, budget)),
        })
    return rows


def markdown(rows, budget, label):
    out = []
    if label:
        out.append(f"### {label} (budget {budget})\n")
    compact = "compact_chars" in rows[0]
    if compact:
        out.append("| # | Question | Expected | Items | Expected in top 5 | First expected rank | JSON chars (est. tokens) | Digest chars (est. tokens) | MCP compact chars (est. tokens) |")
        out.append("| --- | --- | --- | --- | --- | --- | --- | --- | --- |")
    else:
        out.append("| # | Question | Expected | Items | Expected in top 5 | First expected rank | JSON chars | Digest chars |")
        out.append("| --- | --- | --- | --- | --- | --- | --- | --- |")
    for i, r in enumerate(rows, 1):
        exp = " or ".join(f"§{e}§" for e in r["expected"])
        def ct(n):
            return f"{n} ({-(-n // 4)})"
        sizes = (f"{ct(r['json_chars'])} | {ct(r['digest_chars'])} | {ct(r['compact_chars'])} |"
                 if compact else f"{r['json_chars']} | {r['digest_chars']} |")
        out.append(
            f"| {i} | {r['question']} | {exp} | {r['items']} | "
            f"{'yes' if r['hit_top5'] else 'no'} | {r['rank'] or '-'} | "
            + sizes
        )
    hits = sum(r["hit_top5"] for r in rows)
    out.append("")
    out.append(f"Top-5 hits: {hits}/{len(rows)}. "
               f"Total JSON chars: {sum(r['json_chars'] for r in rows)}. "
               f"Total digest chars: {sum(r['digest_chars'] for r in rows)}.")
    out.append("")
    out.append("Returned paths in order:")
    out.append("")
    for i, r in enumerate(rows, 1):
        out.append(f"{i}. " + (", ".join(f"§{p}§" for p in r["paths"]) if r["paths"] else "(none)"))
    return "\n".join(out).replace("§", chr(96))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--repo", required=True)
    ap.add_argument("--bin", default=os.environ.get("ENGRAM_BIN") or shutil.which("engram") or "engram")
    ap.add_argument("--budget", type=int, default=3000)
    ap.add_argument("--json-out")
    ap.add_argument("--label", default="")
    ap.add_argument(
        "--questions",
        help="JSON file of {question, expected} rows. Default is the FastAPI template set.",
    )
    a = ap.parse_args()
    questions = load_questions(a.questions) if a.questions else None
    rows = evaluate(a.bin, a.repo, a.budget, questions)
    print(markdown(rows, a.budget, a.label))
    if a.json_out:
        with open(a.json_out, "w") as f:
            json.dump({"budget": a.budget, "rows": rows}, f, indent=2)


if __name__ == "__main__":
    main()
