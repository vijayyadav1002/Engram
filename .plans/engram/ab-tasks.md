# Phase 5 task list

Written before any agent run. Repo: fastapi/full-stack-fastapi-template at `7578e890e346fad139e34ce8900fd6b72ef7ccb1`.

Both arms get the same prompt, the same model (`grok-4.7`, reasoning effort `high`), and the same limits (`--max-turns 18`, no web search, no subagents, no cross-session memory, always-approve). The Engram arm has `engram init --harness grok --skill --write-agents`, an index, the project MCP server, the reindex hook, and `AGENTS.md`. The other arm has none of those, and `engram` is not on `PATH`.

`correct` is scored only against the rules below. Question tasks are scored from the final answer text. Change tasks are scored from the working tree.

## Where or how

### where-auth

Prompt: Where is user authentication handled in this repository? Name the files and the functions that check credentials or the access token.

Correct when the answer names at least one of `backend/app/api/routes/login.py`, `backend/app/api/deps.py`, or `backend/app/crud.py`, and it mentions a credential check or a token check (`authenticate`, `access token` / `access_token`, `get_current_user`, or `password`).

Answer: `login_access_token` in `backend/app/api/routes/login.py` calls `crud.authenticate`. Later requests go through `get_current_user` in `backend/app/api/deps.py`, which decodes the JWT.

### how-hash

Prompt: How are user passwords hashed? Name the file and the algorithm used for new passwords.

Correct when the answer names `security.py` and says new passwords use Argon2.

Answer: `get_password_hash` in `backend/app/core/security.py` uses pwdlib `PasswordHash` with `Argon2Hasher` first. `BcryptHasher` is also configured, for old hashes.

### how-recovery

Prompt: How does password recovery send email? Name the route and the functions involved, and what happens if the email is not registered.

Correct when the answer mentions sending mail (`send_email` or "send email"), names `login.py` or `utils.py`, and says a message is sent only when the user exists or that the response does not reveal whether the address is registered.

Answer: `recover_password` in `backend/app/api/routes/login.py` looks the user up. If the user exists it builds a token with `generate_password_reset_token`, builds the body with `generate_reset_password_email`, and sends it with `send_email` (both in `backend/app/utils.py`). The HTTP response is the same either way.

### how-session

Prompt: How is the database session created for a request? Name the function and the file.

Correct when the answer names `get_db` and `deps.py`, and mentions a session.

Answer: `get_db` in `backend/app/api/deps.py` opens `Session(engine)` and yields it. `SessionDep` injects that into routes. The engine is created in `backend/app/core/db.py`. `init_db` only seeds the first superuser. That is not the request session.

## Why

### why-dummy-hash

Prompt: Why does authentication still verify a password hash when the email address is not registered?

Correct when the answer gives a timing or enumeration reason (timing, constant-time, or enumeration) and mentions the dummy hash (`dummy` or `DUMMY_HASH`).

Answer: `crud.authenticate` in `backend/app/crud.py` calls `verify_password` on `DUMMY_HASH` when no user row exists, so the response time does not reveal whether the email is registered. Commit `689d710` ("Ensure authentication takes constant time, to avoid enumeration attacks").

### why-bcrypt

Prompt: Why does password hashing still accept bcrypt when new passwords use Argon2?

Correct when the answer mentions both bcrypt and Argon2, and says old or existing bcrypt hashes still verify and are upgraded, updated, or migrated (including `verify_and_update`).

Answer: Commit `730c6e9` switched new hashes to pwdlib Argon2 and kept bcrypt so old hashes still verify. `verify_and_update` returns a new Argon2 hash, and `authenticate` stores it on successful login.

### why-cascade

Prompt: Why does deleting the current user (`delete_user_me`) not delete that user's items in application code?

Correct when the answer mentions cascade and items, and mentions `models.py` or a relationship.

Answer: `User.items` in `backend/app/models.py` is `Relationship(..., cascade_delete=True)`, and `Item.owner_id` is `ondelete="CASCADE"`. `delete_user_me` only deletes the user row. Commits `269040d` and `15f41f7` added the cascade and removed a redundant item-delete path. The admin `delete_user` route still deletes items itself.

## Small code changes

### change-token-ttl

Prompt: Change the access token lifetime from 8 days to 1 day. Update the setting that defines it. Do not commit.

Correct when `ACCESS_TOKEN_EXPIRE_MINUTES` in `backend/app/core/config.py` evaluates to 1440. The right-hand side may only contain digits, spaces, `+`, `*`, and parentheses.

Answer before the edit: `ACCESS_TOKEN_EXPIRE_MINUTES: int = 60 * 24 * 8` (11520 minutes).

### change-redirect

Prompt: In the frontend handler that treats an expired or forbidden API response as a logged-out user, change the redirect destination from `/login` to `/session-expired`. Do not change which status codes are treated that way. Do not commit.

Correct when `frontend/src/main.tsx` assigns `window.location.href` to `/session-expired` and still checks both 401 and 403.

Answer before the edit: `handleApiError` removes `access_token` and sets `window.location.href` to `/login` on HTTP 401 or 403.

### change-min-length

Prompt: Raise the minimum password length from 8 to 12 on every backend user-password field. Do not change the minimum length of item titles. Do not commit.

Correct when every `password` field line in `backend/app/models.py` that sets `min_length` uses 12, none of those lines still use 8, and item title fields still use `min_length=1`.

Answer before the edit: six password fields in `backend/app/models.py` use `min_length=8`. Item titles use `min_length=1`.
