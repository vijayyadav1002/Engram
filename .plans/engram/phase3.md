# Phase 3: honest budget

## Changes

- The budget is now counted against the output actually sent, as estimated tokens (characters / 4, rounded up). The count includes the query line, paths, headers, metadata, stats, edges, palace items, and the stale-index warning where that output carries it. Candidates are collected without the old source-text budget, then the lowest-ranked items are dropped from the end until the rendered output fits. `used_tokens` is the estimated size of the rendered output.
- Each caller is measured in the format it receives: CLI digest (library default), CLI `--json` (pretty JSON plus the stderr warning), MCP compact, MCP JSON.
- New compact format (`path:start-end symbol`, then source). It is the default for MCP `get_context`. MCP `format: "json"` returns the full package JSON. CLI `--json` keeps its pretty-printed package shape.
- The stale-index warning stays visible in both MCP formats (inline in the compact text and as `content[1]`) and in the CLI (digest, or stderr with `--json`).
- Palace drawers are also checked against the rendered size.
- Default budget lowered from 3000 to 2000: at 2000 every expected file that is found at 3000 is still found (see below). README, both Engram skill files, and the init test that checks the skill were updated. `AGENTS.md` still says `--budget 3000`; phase 4 rewrites that file.

## Tests

Updated: `mcp_stdio` JSON checks now request `format: "json"`; new tests cover the compact default, explicit JSON, compact output within budget, the stale warning in compact output, and CLI JSON shape plus budget fit. `alias_hit_survives_a_tiny_budget` used budgets 20 and 40, which cannot fit even the digest header under honest counting; it now uses 60 and 80. The palace budget test now estimates drawer cost from rendered characters.

## Eval

### After phase 2 (budget 3000, source-text budget)

### After phase 2

| # | Question | Expected | Items | Expected in top 5 | First expected rank | JSON chars | Digest chars |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | where is authentication handled? | `backend/app/api/routes/login.py` or `backend/app/api/deps.py` | 15 | no | - | 16725 | 13772 |
| 2 | how are passwords hashed? | `backend/app/core/security.py` | 9 | yes | 3 | 15960 | 13882 |
| 3 | how does password recovery send email? | `backend/app/api/routes/login.py` | 7 | yes | 1 | 10323 | 8701 |
| 4 | how is the database session created? | `backend/app/core/db.py` or `backend/app/api/deps.py` | 4 | yes | 1 | 10092 | 8999 |
| 5 | how does the frontend handle an expired token? | `frontend/src/main.tsx` | 17 | no | 9 | 16587 | 12899 |
| 6 | what happens when a user is deleted? | `backend/app/api/routes/users.py` | 14 | yes | 1 | 17696 | 14651 |

Top-5 hits: 4/6. Total JSON chars: 87383. Total digest chars: 72904.

### After phase 3, budget 3000

| # | Question | Expected | Items | Expected in top 5 | First expected rank | JSON chars (est. tokens) | Digest chars (est. tokens) | MCP compact chars (est. tokens) |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | where is authentication handled? | `backend/app/api/routes/login.py` or `backend/app/api/deps.py` | 11 | no | - | 11273 (2819) | 10135 (2534) | 9816 (2454) |
| 2 | how are passwords hashed? | `backend/app/core/security.py` | 8 | yes | 3 | 11147 (2787) | 9256 (2314) | 9081 (2271) |
| 3 | how does password recovery send email? | `backend/app/api/routes/login.py` | 7 | yes | 1 | 10324 (2581) | 8702 (2176) | 8459 (2115) |
| 4 | how is the database session created? | `backend/app/core/db.py` or `backend/app/api/deps.py` | 4 | yes | 1 | 10093 (2524) | 9000 (2250) | 8910 (2228) |
| 5 | how does the frontend handle an expired token? | `frontend/src/main.tsx` | 13 | no | 9 | 11147 (2787) | 11708 (2927) | 11133 (2784) |
| 6 | what happens when a user is deleted? | `backend/app/api/routes/users.py` | 7 | yes | 1 | 11899 (2975) | 10749 (2688) | 11619 (2905) |

Top-5 hits: 4/6. Total JSON chars: 65883. Total digest chars: 59550.

Returned paths in order:

1. `deployment-docker-compose.md`, `backend/app/crud.py`, `backend/app/crud.py`, `backend/app/utils.py`, `release-notes.md`, `README.md`, `backend/app/core/security.py`, `backend/app/models.py`, `backend/app/models.py`, `backend/app/utils.py`, `frontend/src/components/Common/AuthLayout.tsx`
2. `git://fb874fea3542675d8e4815c5c5fb16972fda03c6`, `backend/app/crud.py`, `backend/app/core/security.py`, `backend/app/api/routes/private.py`, `backend/app/api/routes/users.py`, `backend/app/alembic/versions/e2412789c190_initialize_models.py`, `backend/app/models.py`, `README.md`
3. `backend/app/api/routes/login.py`, `backend/app/api/routes/login.py`, `backend/app/utils.py`, `backend/app/utils.py`, `release-notes.md`, `backend/app/api/routes/login.py`, `backend/app/utils.py`
4. `backend/app/core/db.py`, `deployment-docker-compose.md`, `release-notes.md`, `backend/tests/crud/test_user.py`
5. `backend/app/api/routes/login.py`, `backend/app/api/routes/login.py`, `backend/app/utils.py`, `backend/app/utils.py`, `backend/app/core/security.py`, `frontend/src/client/types.gen.ts`, `backend/app/models.py`, `backend/app/models.py`, `frontend/src/main.tsx`, `backend/app/core/config.py`, `deployment-docker-compose.md`, `packages/react-email/emails/reset_password.tsx`, `development.md`
6. `backend/app/api/routes/users.py`, `backend/app/api/routes/users.py`, `frontend/src/components/Admin/DeleteUser.tsx`, `frontend/src/components/Admin/DeleteUser.tsx`, `frontend/src/components/Admin/EditUser.tsx`, `frontend/src/components/Admin/EditUser.tsx`, `backend/app/models.py`

### After phase 3, budget 2000 (new default)

| # | Question | Expected | Items | Expected in top 5 | First expected rank | JSON chars (est. tokens) | Digest chars (est. tokens) | MCP compact chars (est. tokens) |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | where is authentication handled? | `backend/app/api/routes/login.py` or `backend/app/api/deps.py` | 4 | no | - | 3971 (993) | 7651 (1913) | 7958 (1990) |
| 2 | how are passwords hashed? | `backend/app/core/security.py` | 6 | yes | 3 | 7523 (1881) | 7211 (1803) | 7053 (1764) |
| 3 | how does password recovery send email? | `backend/app/api/routes/login.py` | 4 | yes | 1 | 3383 (846) | 7736 (1934) | 7527 (1882) |
| 4 | how is the database session created? | `backend/app/core/db.py` or `backend/app/api/deps.py` | 2 | yes | 1 | 3633 (909) | 7543 (1886) | 7470 (1868) |
| 5 | how does the frontend handle an expired token? | `frontend/src/main.tsx` | 10 | no | 9 | 6632 (1658) | 7477 (1870) | 7860 (1965) |
| 6 | what happens when a user is deleted? | `backend/app/api/routes/users.py` | 5 | yes | 1 | 5180 (1295) | 3902 (976) | 3711 (928) |

Top-5 hits: 4/6. Total JSON chars: 30322. Total digest chars: 41520.

Returned paths in order:

1. `deployment-docker-compose.md`, `backend/app/crud.py`, `backend/app/crud.py`, `backend/app/utils.py`
2. `git://fb874fea3542675d8e4815c5c5fb16972fda03c6`, `backend/app/crud.py`, `backend/app/core/security.py`, `backend/app/api/routes/private.py`, `backend/app/api/routes/users.py`, `backend/app/alembic/versions/e2412789c190_initialize_models.py`
3. `backend/app/api/routes/login.py`, `backend/app/api/routes/login.py`, `backend/app/utils.py`, `backend/app/utils.py`
4. `backend/app/core/db.py`, `deployment-docker-compose.md`
5. `backend/app/api/routes/login.py`, `backend/app/api/routes/login.py`, `backend/app/utils.py`, `backend/app/utils.py`, `backend/app/core/security.py`, `frontend/src/client/types.gen.ts`, `backend/app/models.py`, `backend/app/models.py`, `frontend/src/main.tsx`, `backend/app/core/config.py`
6. `backend/app/api/routes/users.py`, `backend/app/api/routes/users.py`, `frontend/src/components/Admin/DeleteUser.tsx`, `frontend/src/components/Admin/DeleteUser.tsx`, `frontend/src/components/Admin/EditUser.tsx`

Notes:

- Every output is now within its budget. Before phase 3, pretty JSON for budget 3000 reached 18,532 characters (about 4,633 estimated tokens) at baseline for question 1.
- At budget 2000 the top-5 result is the same as at 3000 (4/6), and the same five questions return their expected file somewhere in the package. Question 1 still returns neither expected file.
- Question 5 returns frontend/src/main.tsx at rank 9 at both budgets.
