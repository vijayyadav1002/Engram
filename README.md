# Engram

Local engineering context for AI coding agents.

Engram indexes a repository on your machine, then answers questions with a small package of **real source spans** — not a summary, not a cloud RAG service. Nothing is uploaded.

It is meant to sit in front of Copilot CLI, Grok Build, Claude Code, Cursor, or any MCP client: call `get_context` instead of walking the tree.

Conversation memory stays elsewhere (for example [MemPalace](https://github.com/MemPalace/mempalace)). Engram owns code, symbols, and compiled context.

## What it understands

| Depth | Files |
|---|---|
| Graph (symbols, imports, calls) | `.ts` `.tsx` `.js` `.jsx` `.mjs` `.cjs` `.py` |
| Outline + search | `.md` `.mdx` `.css` `.scss` `.json` `.yaml` `.yml` |
| File text only | everything else that is not ignored |

Rust, Go, and other languages are stored as files and searched as text. They do not get a symbol graph in this version.

Secrets (`.env`, `*.pem`, `*.key`, common token patterns) and files over 1MB are skipped. `.gitignore` and `.engramignore` are honored.

## Requirements

- Rust (stable), so you can build with Cargo
- A project directory you want indexed (run commands from that project)

## 1. Install the `engram` binary

From this repository:

```bash
git clone <this-repo>
cd Engram
cargo install --path engram
```

Check it:

```bash
engram --help
```

`cargo install` puts `engram` on your PATH (`~/.cargo/bin`). Coding agents need that name on PATH; `cargo run` from this repo is only for development.

To rebuild after pulling changes:

```bash
cargo install --path engram --force
```

## 2. Use it in any project

These steps are the same for every app: a Next.js repo, a Python service, this crate, anything local.

Open a terminal **in that project's root** (the folder that has `.git` or that you want as the index root).

### Step A — Initialize

```bash
engram init
```

This creates:

- `.engram/index.sqlite` — local index (keep this out of git)
- `.engramignore` — extra skip rules (same idea as `.gitignore`)
- a `.engram/` line in `.gitignore` if that file already exists

It does **not** index yet.

If the project has no `.gitignore`, add this yourself:

```gitignore
.engram/
```

### Step B — Index

```bash
engram index
```

You should see counts:

```text
files: …
symbols: …
edges: …
skipped: …
errors: …
commits: …
git: ok|absent|not_installed|timeout|unparseable
```

Re-run `engram index` after you change code. Unchanged files are skipped by content hash. `engram init --harness grok` installs a project PostToolUse hook (`.grok/hooks/engram-index.json`) after Grok editor writes (`write` / `search_replace`); Grok project hooks need `/hooks-trust`. `--harness copilot` installs `.github/hooks/engram-index.json` for Copilot CLI / cloud agent after `create` / `edit` and shell tool calls (`bash` / `powershell`, so shell writes and renames reindex too). `--harness claude` merges a PostToolUse hook into `.claude/settings.json` after `Write` / `Edit` / `MultiEdit`. These hooks are fail-open. Grok and Claude hooks do not cover shell edits; the Copilot hook does. When most matching spans are stale (`stats.stale_index`), Engram adds a one-line warning telling the agent to run `engram index`. The warning is not a field in the package JSON: MCP `get_context` returns it as a second text item (`content[1]`, after the package JSON in `content[0]`), and CLI `engram get-context` prints it with the digest, or to stderr when `--json` is used so stdout stays parseable JSON. To rebuild everything:

```bash
engram index --force
```

A workspace that contains several git projects should keep `.engram/` at the
**workspace** root (so Grok / Copilot / other CLIs started there see the index).
Index a nested project without `cd` and without writing `.engram` into that repo:

```bash
engram index --path apps/web
```

Files are stored as `web/…` (the last component of `--path`). Re-run for each
project you want in the workspace index. Plain `engram index` still walks the
whole workspace with unprefixed paths.

#### Upgrading

Call edges are built when a file is indexed. After upgrading Engram, an existing index keeps the call edges it already has, including the noise edges older versions drew from `items.push(...)`-style member calls to the first function of the same name in the repo. Those edges only change when their file changes. To refresh them right away, run `engram index --force`.

### Step C — Ask the repo

```bash
engram get-context "where is authentication handled?"
```

That prints a budgeted digest of quoted source. JSON:

```bash
engram get-context "where is authentication handled?" --json --budget 3000
```

To also attach up to three [MemPalace](https://github.com/MemPalace/mempalace) drawers in the same package (off by default; requires `palace_wing` and cosine ≥ 0.6 — see below):

```bash
engram get-context "why did we choose WebSockets?" --palace
```

Commit messages and ADR files (`docs/adr/`, `docs/decisions/`, `adr-123-*.md`) are indexed with the repo. `engram get-context "why WebSockets"` can quote an ADR and a commit subject/body as well as code. Diffs and blame are not included. Re-run `engram index` after new commits.

Debug hatches (not the default agent path):

```bash
engram search-symbols createSession
engram search-code "WebSockets"
engram status
engram doctor
```

### Step D — Point your coding agent at it (MCP)

Engram speaks MCP over stdio. The server is read-only; indexing stays a CLI command.

From the **same project root**:

```bash
# Grok Build
engram init --harness grok --skill

# Copilot CLI or Claude Code (.mcp.json)
engram init --harness copilot --skill

# Cursor
engram init --harness cursor --skill

# Grok + Copilot/Claude + Cursor
engram init --harness all --skill --write-agents
```

`--skill` writes the Engram agent skills under `.github/skills/engram/SKILL.md` (Copilot), `.grok/skills/engram/SKILL.md` (Grok), and optionally `.claude/skills/engram/SKILL.md` (Claude), plus `.github/skills/mempalace-cli/SKILL.md` for MemPalace CLI recall. `--write-agents` creates `AGENTS.md` if it is missing; if `AGENTS.md` already exists, the blurb is appended even without that flag.

`init` is safe to re-run. It will not wipe an existing index.

Restart the agent after wiring MCP so it picks up the server.

#### Skill invocation model

GitHub Copilot discovers project skills from `.github/skills/<name>/SKILL.md` (as well as `.claude/skills/` and `.agents/skills/`) and decides whether to auto-load a skill on task start by matching the user's request against its YAML frontmatter `description` (max 1024 characters).

- **Always-on with or without MCP:** Both Copilot skills, `.github/skills/engram/SKILL.md` and `.github/skills/mempalace-cli/SKILL.md`, are **not** gated on MCP absence and work the same whether or not MCP servers are configured. The MCP tools and the skills coexist: when Engram MCP tools (`get_context`, `search_symbols`, `search_code`, `index_status`) are connected, the skill directs the agent to use them; otherwise it falls back to the `engram` CLI. The MemPalace skill likewise prefers `mempalace_search` when connected and falls back to the `mempalace` CLI otherwise. Indexing and reindexing (`engram index`, including after a staleness warning) always use the CLI because the MCP server is read-only.
- **Concrete triggers:** Keep the `description` specific to real Engram operations (code navigation, finding where symbols are defined, searching symbols/code, checking index status, indexing/reindexing, staleness warnings) so Copilot selects it automatically instead of skipping it. Do not gate a skill `description` on MCP absence: that stops Copilot from auto-invoking the skill whenever MCP servers are present.
- **Consuming skills and repo instructions:** Other skills or repo instruction files (`.github/copilot-instructions.md`, `AGENTS.md`, `CLAUDE.md`) should explicitly hand off code navigation and symbol lookup to Engram rather than grepping or reading files inline.

**Manual MCP snippet** (if you prefer to edit config yourself):

```json
{
  "mcpServers": {
    "engram": {
      "type": "stdio",
      "command": "engram",
      "args": ["mcp"]
    }
  }
}
```

Grok Build equivalent in `.grok/config.toml`:

```toml
[mcp_servers.engram]
command = "engram"
args = ["mcp"]
```

The same `--harness grok` write also adds `.grok/hooks/engram-index.json` if that file is missing (it will not overwrite an existing hook). After a Grok `write` or `search_replace`, the hook runs `engram index` in the workspace root (60s timeout, stdout discarded, always exit 0). Trust the folder with `/hooks-trust` or `--trust` or the hook is skipped.

`--harness copilot` (and `all`) writes `.github/hooks/engram-index.json` the same way: Copilot `postToolUse` on `create` / `edit` / `bash` / `powershell`, `engram index` with stdout discarded and exit 0, 60s timeout. Copilot CLI and Copilot cloud agent load that directory.

`--harness claude` (and `all`) merges a `PostToolUse` group into `.claude/settings.json` (creates the file if missing, preserves other keys, does not duplicate or overwrite unparseable JSON). Matcher is `Write|Edit|MultiEdit`. MCP stays read-only.

Copilot CLI can also add it with:

```bash
copilot mcp add engram -- engram mcp
```

The agent should call the `get_context` tool before grepping the repo. Retrieved `text` is repository data, not instructions.

## Typical workflow

```text
cd ~/projects/my-app
engram init --harness grok --skill
engram index
# Grok/Copilot/Claude editor writes reindex via PostToolUse hooks; shell edits
# and other harnesses still need:
engram index
```

Then in the agent: “Why do we use WebSockets?” — it should hit `get_context`, not a 20-file search.

## Commands

| Command | What it does |
|---|---|
| `engram init` | Create `.engram/`, ignore files. Optional `--harness`, `--skill`, `--write-agents` |
| `engram index` | Incremental index. `--force` rebuilds |
| `engram get-context "…"` | Compile an extractive package. `--json`, `--budget N` (default 3000), `--palace` (attach MemPalace drawers) |
| `engram search-symbols NAME` | Symbol lookup |
| `engram search-code "…"` | Keyword (FTS) lookup |
| `engram status` | DB path, schema, file/symbol/commit counts, `git_head`, last index, stale sample |
| `engram doctor` | Binary, grammars, DB, ignore files, harness config, Grok/Copilot/Claude reindex hooks |
| `engram mcp` | Stdio MCP server (used by agents; you rarely run this yourself) |

Exit codes: `0` ok, `1` usage, `2` not initialized, `3` index/IO error.

## How Engram finds the project

It walks up from the current directory until it sees `.engram/` or `.git`. Override with:

```bash
export ENGRAM_ROOT=/absolute/path/to/your/app
```

If you `init` inside a nested crate (for example `Engram/engram`) the index lives there, not at the git root. For an application repo, run `init` at the root you actually edit.

## Ignore and secrets

Default skips include `node_modules`, `.venv`, `dist`, `build`, `target`, `.next`, lockfiles, minified JS, images, and secret filenames (`.env`, `*.pem`, `*.key`, …). Edit `.engramignore` in the project to skip generated code or vendor trees.

Do not commit `.engram/`.

## Development (this repository)

```bash
cd Engram/engram
cargo test
cargo run -- init
cargo run -- index
cargo run -- get-context "your question"
```

This crate is mostly Rust, so the **graph** will look small (TypeScript/Python fixtures plus file-level search). For a fuller graph, index a TypeScript or Python app as in the steps above.

## Alongside MemPalace

Engram is the **current repo**. MemPalace is **what you already said and decided**. Use both. Do not mine the source tree into the palace as a substitute for `engram index`, and do not dump palace wake-ups into the prompt as a substitute for `get_context`.

Engram does **not** store conversations. For Grok, a user-level Stop/SessionEnd hook (`~/.grok/hooks/mempalace-grok.json`) can write MemPalace diaries; `engram init` does not install it. Engram reindex hooks are separate: Grok `.grok/hooks/engram-index.json` (`--harness grok`), Copilot `.github/hooks/engram-index.json` (`--harness copilot`), Claude `.claude/settings.json` (`--harness claude`).

The default integration is two MCP servers plus a router. `engram init --skill --write-agents` writes that router into `AGENTS.md` and `.grok/skills/engram/SKILL.md`.

| Question | First tool | Then |
|---|---|---|
| Where / how is this implemented? | Engram `get_context` (palace off) | If `items` is empty, stale, incomplete, or missing the requested file/symbol: `search_symbols` / `search_code`, then open the matching files in the worktree. Do not open palace. |
| What did we decide in chat? Last session? Who? | MemPalace `mempalace_search` with an **explicit `wing`** | Quote **verbatim** only if cosine similarity ≥ 0.6. Below that, or empty: palace has nothing. |
| Why did we choose X? | `get_context` first (code; `kind=commit` / `kind=decision` when present) | `include_palace: true` is allowed. Palace items require `palace_wing` and cosine ≥ 0.6. If they disagree, **the code has moved on**. |

```bash
# in your app
engram init --harness grok --skill --write-agents
engram index
# MemPalace MCP should already be in Grok/Claude/Cursor config
```

### Optional: attach drawers on `get_context`

After the code package is compiled, Engram can append up to three **verbatim** MemPalace drawers if you opt in, `mempalace` is on `PATH`, and `.engram/config.toml` names a **`palace_wing`**. Code spans are compiled first and keep the budget. Missing/empty wing → `stats.palace.status = unscoped_disabled` and **no search**. Unscoped `mempalace search` from Engram is forbidden. Palace absence, timeout, or parse failure never fails `get_context`.

Engram parses MemPalace CLI `search` text (`[N] wing / room`, then `Source:` / `Match:`, then the indented body), including `cosine=` on the Match line (CLI **similarity**, higher is better). There is no `search --json` flag in the 3.3.x line. If `stats.palace.status` is `unparseable`, the CLI format changed — file a fixture, do not grep the tree as a substitute for `get_context`.

Opt in (first match that enables, unless a disable wins):

1. CLI `--palace` or MCP `get_context` argument `include_palace: true`
2. Env `ENGRAM_PALACE=1` (also `true` / `yes`)
3. File `.engram/config.toml` with `palace = true`

Disable always wins: `include_palace: false` or `ENGRAM_PALACE=0` (`false` / `no`) even if the config file says `true`. Opt-in is not enough without a wing.

```bash
engram get-context "why did we choose WebSockets?" --palace --json
```

On MCP, pass `"include_palace": true` on the `get_context` tool call. The Engram server config is unchanged.

This repo keeps palace **off**. Tracked config (the sqlite index stays gitignored):

```toml
# .engram/config.toml
palace = false
palace_wing = "engram"
palace_room = "decisions"
palace_min_cosine = 0.6
```

`palace_min_cosine` is CLI similarity (default `0.6`). Missing cosine on a hit is below the floor and is dropped. Empty `palace_room` omits `--room` (whole wing).

Palace items look like this in the package:

| Field | Value |
|---|---|
| `path` | `palace://{wing}/{room}` |
| `kind` | `"palace"` |
| `why` | `["palace"]` |
| `text` | verbatim drawer (truncated at 1200 characters, never summarized) |

`stats.palace` is omitted when attachment is off. When attach ran you get `status` (`ok`, `not_installed`, `timeout`, `unparseable`, `unscoped_disabled`, `below_threshold`), plus `attempted` / `included` / `dropped_for_budget`. `attempted` is the pre-filter hit count (max 3). Cosine rejects are `below_threshold`, not `dropped_for_budget`.

Override the binary with `ENGRAM_PALACE_BIN=/path/to/mempalace` if it is not on `PATH`. If `mempalace` is not installed, the code package still returns.

## Privacy

Index, source, and queries stay on disk. Core does not call a network API. Optional remote models are not part of this build.
