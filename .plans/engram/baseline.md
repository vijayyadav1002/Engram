# Engram baseline (phase 0)

- Engram base: `ebb7c1c5a07ee8e244b94655d5c2dce166a8e466` (origin/main). Engram PR #4 (skill auto-invoke) is still open, not merged.
- Toolchain: rustc 1.100.1.
- `cargo test` in `engram/`: 219 passed, 0 failed (134 unit + 85 integration).
- Eval repo: https://github.com/fastapi/full-stack-fastapi-template at `7578e890e346fad139e34ce8900fd6b72ef7ccb1`, indexed with the release binary (`engram init`, `engram index`: 200 files, 1310 symbols, 1366 edges, 1567 commits).
- Command: `python3 scripts/eval.py --repo <template> --bin engram/target/release/engram`, which runs `engram get-context "<q>" --json --budget 3000`.

Expired-token question: chose `frontend/src/main.tsx`. Its `handleApiError` is registered on the React Query query and mutation caches; when a request fails with HTTP 401 or 403 it removes `access_token` from localStorage and redirects to `/login`.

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

## Observations

- Three of six questions return zero items: "how are passwords hashed?", "how does the frontend handle an expired token?", "what happens when a user is deleted?".
- "where is authentication handled?" returns 22 items; the expected login.py is 6th, behind test files (backend/tests/utils/user.py, backend/tests/conftest.py). Generated client files (*.gen.ts) also appear. The package is marked truncated.
- JSON output is much larger than the digest. For question 1 the pretty JSON is 18,532 characters although used_tokens is 1024 of a 3000 budget.
