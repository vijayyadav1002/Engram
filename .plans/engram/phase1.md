# Phase 1: better matching

## Confirmed causes

- `file_fts` and `commit_fts` used `tokenize = 'unicode61'`, so "hashed" did not match "hash" and "passwords" did not match "password". Raw FTS on the baseline index: `passwords hashed` -> 0 rows, `password hash` -> 6 rows.
- `plan_query` joins the remaining words with spaces, which FTS5 treats as AND.
- STOPWORDS was only `the a an is in for of where how what`, so "are", "does", "when" were required terms.

## Changes

- Both FTS tables now use `tokenize = 'porter unicode61'`. `SCHEMA_VERSION` is 3. `engram index` opens the DB for writing and migrates: schema 1 -> 2 -> 3, schema 2 -> 3. The migration copies every `file_fts` and `commit_fts` row into rebuilt porter tables inside one transaction, so no forced reindex is needed and nothing is silently dropped. Queries open the DB read-only, so an old index keeps working with the old tokenizer until the next `engram index`.
- STOPWORDS extended with common English question and function words (are, does, do, when, which, who, why, can, ...).
- Strict AND first. If it returns fewer than 3 files and the query has 2+ terms, an OR query of the quoted terms is run (bm25 order) and new paths are appended after the strict hits. Those spans are tagged `fts_or`.
- Ranking tiers: exact symbol matches first; then strict matches; OR-fallback-only matches last. Within a tier the existing score order is unchanged.

## Tests

New `engram/tests/matching.rs` (written first, 5 of 7 failed before the change): stemming, stopwords, OR fallback, strict above OR, exact symbol above text, migrating a version 2 index (rows kept, porter applied, stemmed lookup works, incremental index afterwards still works), new indexes use porter. All 5 `ranking_golden` tests pass.

## Eval

### Before (baseline, budget 3000)

| # | Question | Expected | Items | Expected in top 5 | First expected rank | JSON chars | Digest chars |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | where is authentication handled? | `backend/app/api/routes/login.py` or `backend/app/api/deps.py` | 22 | no | 6 | 18532 | 13157 |
| 2 | how are passwords hashed? | `backend/app/core/security.py` | 0 | no | - | 387 | 47 |
| 3 | how does password recovery send email? | `backend/app/api/routes/login.py` | 3 | yes | 1 | 3502 | 2594 |
| 4 | how is the database session created? | `backend/app/core/db.py` or `backend/app/api/deps.py` | 1 | yes | 1 | 1818 | 1296 |
| 5 | how does the frontend handle an expired token? | `frontend/src/main.tsx` | 0 | no | - | 408 | 68 |
| 6 | what happens when a user is deleted? | `backend/app/api/routes/users.py` | 0 | no | - | 398 | 58 |

Top-5 hits: 2/6. Total JSON chars: 25045. Total digest chars: 17220.

Returned paths in order:

1. `backend/tests/utils/user.py`, `backend/tests/conftest.py`, `backend/app/crud.py`, `backend/app/crud.py`, `backend/tests/utils/user.py`, `backend/app/api/routes/login.py`, `backend/app/utils.py`, `frontend/src/client/core/auth.gen.ts`, `frontend/src/client/core/auth.gen.ts`, `frontend/src/client/sdk.gen.ts`, `frontend/src/client/types.gen.ts`, `frontend/src/client/types.gen.ts`, `README.md`, `backend/app/core/security.py`, `backend/app/models.py`, `backend/app/models.py`, `backend/app/utils.py`, `backend/tests/api/routes/test_login.py`, `backend/tests/api/routes/test_login.py`, `backend/tests/utils/utils.py`, `backend/tests/utils/utils.py`, `frontend/src/client/client/utils.gen.ts`
2. (none)
3. `backend/app/api/routes/login.py`, `backend/app/api/routes/login.py`, `backend/app/api/routes/login.py`
4. `backend/app/core/db.py`
5. (none)
6. (none)

### After phase 1 (budget 3000)

| # | Question | Expected | Items | Expected in top 5 | First expected rank | JSON chars | Digest chars |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | where is authentication handled? | `backend/app/api/routes/login.py` or `backend/app/api/deps.py` | 12 | no | - | 16290 | 13248 |
| 2 | how are passwords hashed? | `backend/app/core/security.py` | 11 | yes | 5 | 15952 | 13464 |
| 3 | how does password recovery send email? | `backend/app/api/routes/login.py` | 12 | yes | 1 | 13934 | 11418 |
| 4 | how is the database session created? | `backend/app/core/db.py` or `backend/app/api/deps.py` | 4 | yes | 1 | 10092 | 8999 |
| 5 | how does the frontend handle an expired token? | `frontend/src/main.tsx` | 24 | no | 18 | 18800 | 13997 |
| 6 | what happens when a user is deleted? | `backend/app/api/routes/users.py` | 11 | yes | 1 | 13970 | 11539 |

Top-5 hits: 4/6. Total JSON chars: 89038. Total digest chars: 72665.

Returned paths in order:

1. `backend/tests/utils/user.py`, `backend/tests/utils/user.py`, `deployment-docker-compose.md`, `backend/app/crud.py`, `backend/app/crud.py`, `backend/app/utils.py`, `frontend/src/client/core/auth.gen.ts`, `frontend/src/client/core/auth.gen.ts`, `frontend/src/client/sdk.gen.ts`, `frontend/src/client/types.gen.ts`, `frontend/src/client/types.gen.ts`, `release-notes.md`
2. `backend/tests/api/routes/test_login.py`, `git://fb874fea3542675d8e4815c5c5fb16972fda03c6`, `backend/app/crud.py`, `backend/tests/crud/test_user.py`, `backend/app/core/security.py`, `backend/app/api/routes/private.py`, `backend/app/api/routes/users.py`, `backend/app/alembic/versions/e2412789c190_initialize_models.py`, `backend/app/models.py`, `backend/tests/api/routes/test_users.py`, `README.md`
3. `backend/app/api/routes/login.py`, `backend/app/api/routes/login.py`, `backend/app/utils.py`, `backend/app/utils.py`, `release-notes.md`, `backend/app/api/routes/login.py`, `backend/app/utils.py`, `backend/app/utils.py`, `backend/app/utils.py`, `backend/app/utils.py`, `backend/app/utils.py`, `backend/app/utils.py`
4. `backend/app/core/db.py`, `backend/tests/crud/test_user.py`, `deployment-docker-compose.md`, `release-notes.md`
5. `backend/app/api/routes/login.py`, `backend/app/api/routes/login.py`, `backend/app/utils.py`, `backend/app/utils.py`, `backend/app/core/security.py`, `backend/tests/api/routes/test_login.py`, `backend/tests/api/routes/test_login.py`, `backend/tests/utils/utils.py`, `frontend/src/client/core/auth.gen.ts`, `frontend/src/client/core/auth.gen.ts`, `backend/tests/conftest.py`, `backend/tests/conftest.py`, `backend/tests/utils/user.py`, `frontend/src/client/types.gen.ts`, `frontend/src/client/types.gen.ts`, `backend/app/models.py`, `backend/app/models.py`, `frontend/src/main.tsx`, `frontend/src/client/sdk.gen.ts`, `frontend/src/client/sdk.gen.ts`, `backend/app/core/config.py`, `frontend/tests/reset-password.spec.ts`, `deployment-docker-compose.md`, `frontend/src/client/client/utils.gen.ts`
6. `backend/app/api/routes/users.py`, `backend/app/api/routes/users.py`, `frontend/src/components/Admin/DeleteUser.tsx`, `frontend/src/components/Admin/DeleteUser.tsx`, `backend/tests/api/routes/test_users.py`, `backend/tests/api/routes/test_users.py`, `backend/tests/conftest.py`, `backend/tests/conftest.py`, `frontend/src/client/sdk.gen.ts`, `frontend/src/client/sdk.gen.ts`, `frontend/src/components/Admin/EditUser.tsx`

Notes:

- Five of six questions now return the expected file; three return it in the top 5 (baseline: 2/6 in top 5, three returned nothing).
- "where is authentication handled?" regressed: login.py was 6th at baseline and is now absent. The strict AND query matches only two docs (deployment-docker-compose.md, release-notes.md), which become strict hits; release-notes.md alone is a 4,585-character span, and the 16 KB JSON cap then drops the later alias hit in login.py. The expected file is crowded out by large low-value spans, which phase 2 (noise ranking, per-file cap) targets. Recheck there.
- "how does the frontend handle an expired token?" now returns frontend/src/main.tsx, but at rank 18, behind backend and generated files.
- Output got larger: total pretty JSON went from 25,045 to 89,038 characters because questions that returned nothing now return packages.
