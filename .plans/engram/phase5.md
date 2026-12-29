# Phase 5: A/B test

Round 1, below, missed the bar. Round 3, after the retrieval change, meets it on the same tasks and the same scorer. The round 3 section is at the end. Round 1's rows stay in `ab-results.csv`.

Decision for this sample, round 1: cut code retrieval. It misses the keep bar. The why tasks alone also miss that bar.

The bar from the plan: keep code retrieval only if it costs at least 20% less and correctness does not drop. Here Engram cost more, not less. Correctness did not drop.

The sample is too small for a general claim. Ten tasks, one repo, one model (`grok-4.7`, high reasoning), one or two runs each. Four tasks were repeated because the first pair was within 20% on cost. The hardest why question hit an 18-turn cap. Treat the numbers below as this run, not as a stable effect size.

## Setup

Repo: `fastapi/full-stack-fastapi-template` at `7578e890e346fad139e34ce8900fd6b72ef7ccb1`. The answer key was written first in `.plans/engram/ab-tasks.md`.

Both arms used the same prompts, model, turn cap, and flags: no web search, no subagents, no cross-session memory, always-approve. The Engram arm had `engram init --harness grok --skill --write-agents`, a fresh index from this branch's release binary, the project MCP server, the reindex hook, and `AGENTS.md`. The other arm had none of those, and `engram` was not on `PATH`. Global plugins stayed on for both.

`seconds` is wall-clock time. The result event did not include `duration_ms`. `cached_tokens` is cache reads plus cache writes. `cost` is `total_cost_usd`. Rows are in `.plans/engram/ab-results.csv`. Raw streams are in `.plans/engram/ab-logs/`.

Engram's `get_context` ran on 7 of 14 Engram-arm runs: every why run, both `how-recovery` runs, `where-auth`, and the second `how-session` run. On the other runs the agent used grep and file reads, which is what the phase 4 routing rules tell it to do for a known file or a small edit.

## By task

Cost is the median of the runs for that arm. A task is a miss when the answer never met the rule in `ab-tasks.md`. `why-cascade` exits of 1 are "max turns reached"; the captured answer did not yet say cascade.

| Task | Type | None | Engram | Cost delta | Correct (none) | Correct (Engram) | Engram called |
| --- | --- | --- | --- | --- | --- | --- | --- |
| where-auth | where | $0.0291 | $0.0461 | +59% | 1/1 | 1/1 | yes |
| how-hash | where | $0.0417 | $0.0552 | +32% | 1/1 | 1/1 | no |
| how-recovery | where | $0.0429 | $0.0398 | -7% | 2/2 | 2/2 | yes |
| how-session | where | $0.0226 | $0.0305 | +35% | 2/2 | 2/2 | second run only |
| why-dummy-hash | why | $0.0186 | $0.0401 | +116% | 1/1 | 1/1 | yes |
| why-bcrypt | why | $0.0655 | $0.0504 | -23% | 1/1 | 1/1 | yes |
| why-cascade | why | $0.1571 | $0.1486 | -5% | 0/2 | 1/2 | yes |
| change-token-ttl | change | $0.0341 | $0.0270 | -21% | 1/1 | 1/1 | no |
| change-redirect | change | $0.0271 | $0.0271 | -0.2% | 2/2 | 2/2 | no |
| change-min-length | change | $0.0598 | $0.0835 | +39% | 1/1 | 1/1 | no |

Median of the ten cost deltas: Engram is 16% more expensive (the middle of -23, -21, -7, -5, -0.2, +32, +35, +39, +59, +116).

Sum of the per-task median costs: none $0.499, Engram $0.548, Engram 10% higher. Adding every row, including repeats, is $0.748 versus $0.794, Engram 6% higher. A 20% reduction would have put the median-cost sum at or under $0.399.

Across all 14 runs per arm: none 12/14 correct, Engram 13/14 correct. The only miss for Engram is the first `why-cascade` run, which stopped at the turn cap. The no-Engram arm never finished that question inside 18 turns.

## By type

| Type | Tasks | Sum of median costs, none | Engram | Delta | Correct runs, none | Engram |
| --- | --- | --- | --- | --- | --- | --- |
| where | 4 | $0.136 | $0.172 | +26% | 6/6 | 6/6 |
| why | 3 | $0.241 | $0.239 | -0.8% | 2/4 | 3/4 |
| change | 3 | $0.121 | $0.138 | +14% | 4/4 | 4/4 |

Where-questions are where Engram costs the most and adds nothing on correctness. Both arms already found the file. On `where-auth` Engram called `get_context` and then still read files (14 tool calls versus 9).

Edits were a wash. `change-token-ttl` was 21% cheaper with Engram, and that run never called Engram. `change-min-length` was 39% more expensive, also without calling Engram. That spread is run-to-run noise plus the extra instruction text, not retrieval.

## Where Engram did worse

Same correctness, higher median cost:

- `where-auth` (+59%, and it called `get_context` and then grepped)
- `how-hash` (+32%, no Engram call)
- `how-session` (+35%)
- `why-dummy-hash` (+116%)
- `change-min-length` (+39%, no Engram call)

`why-dummy-hash` is the clearest loss. The reason is a comment on `DUMMY_HASH` in `backend/app/crud.py`. The no-Engram arm grepped twice and read the file (3 tool calls, $0.019, 10 seconds). The Engram arm searched for the tool, called `get_context`, then grepped and read the file anyway (8 tool calls, $0.040, 25 seconds).

Engram was cheaper on `why-bcrypt` (-23%, 11 tools versus 19, 37 seconds versus 86) and on `change-token-ttl` (-21%, no Engram call). `how-recovery` was 7% cheaper. `why-cascade` was 5% cheaper and is the one task where Engram produced a correct answer and the other arm did not.

## Why tasks and the decisions layer

The three why tasks together cost $0.239 with Engram and $0.241 without, about 1% less, far from 20% less.

One of them justifies the history index on its own facts. `why-bcrypt` (Argon2 by default, bcrypt kept so old hashes verify and get upgraded, commit `730c6e9`) was cheaper, faster, and correct. The other two do not. `why-dummy-hash` is answered by the comment next to the code, and Engram doubled the cost. `why-cascade` is a real relationship question (`cascade_delete` on `User.items`). Engram's second run named `models.py` and the cascade. Both of its first runs, and both no-Engram runs, died at 18 turns while still reading git history. That is one success against a turn cap, not a cost win.

This sample does not justify keeping the decisions and memory layer on the plan's bar. A later test that only asks questions whose answer is in a commit or an ADR, with a higher turn cap, would be the one that could change that.

## What this does not show

- It does not show that Engram never helps. `why-bcrypt` was a real saving, and `why-cascade` was the only time an arm finished the hard question.
- It does not separate index quality from the instruction to call Engram and then keep reading. Several Engram runs paid for `get_context` and a full grep afterward.
- Five Engram-arm runs never called Engram. Their cost gaps are variance.
- Web search was off, so neither arm could look the public template up. Subagents were off. Both choices apply to both arms.

## Round 2

Same harness, before the retrieval change in this round. Rows are in `ab-results-round2.csv`. Sum of the ten per-task median costs: none $0.4920, Engram $0.5529, Engram 12% higher. Correct runs: none 9/11, Engram 11/11. That run missed the bar. It is not folded into the round 3 numbers.

## Round 3

This run meets the keep bar. Sum of the ten per-task median costs: none $0.4797, Engram $0.3391, Engram 29% lower. A 20% reduction is a sum at or under $0.3837. The median of the ten cost deltas is 23% lower (the middle of −76, −55, −40, −35, −32, −13, +2, +13, +26, +62). Correct runs: none 12/13, Engram 12/13.

The release binary is the one exercised here. Question runs called `engram__get_context` once and stopped. Edit runs did not call Engram. Three tasks were repeated because the first pair was within 20% on cost: `how-recovery`, `how-session`, and `why-dummy-hash`. Logs are in `ab-logs-round3/`.

| Task | Type | None | Engram | Cost delta | Correct (none) | Correct (Engram) | Engram called |
| --- | --- | --- | --- | --- | --- | --- | --- |
| where-auth | where | $0.0345 | $0.0223 | −35% | 1/1 | 1/1 | yes |
| how-hash | where | $0.0511 | $0.0227 | −55% | 1/1 | 1/1 | yes |
| how-recovery | where | $0.0271 | $0.0235 | −13% | 2/2 | 2/2 | yes |
| how-session | where | $0.0217 | $0.0222 | +2% | 2/2 | 2/2 | yes |
| why-dummy-hash | why | $0.0199 | $0.0225 | +13% | 2/2 | 1/2 | yes |
| why-bcrypt | why | $0.0403 | $0.0241 | −40% | 1/1 | 1/1 | yes |
| why-cascade | why | $0.1592 | $0.0381 | −76% | 0/1 | 1/1 | yes |
| change-token-ttl | change | $0.0220 | $0.0277 | +26% | 1/1 | 1/1 | no |
| change-redirect | change | $0.0341 | $0.0232 | −32% | 1/1 | 1/1 | no |
| change-min-length | change | $0.0698 | $0.1128 | +62% | 1/1 | 1/1 | no |

| Type | Tasks | Sum of median costs, none | Engram | Delta | Correct runs, none | Engram |
| --- | --- | --- | --- | --- | --- | --- |
| where | 4 | $0.1343 | $0.0907 | −32% | 6/6 | 6/6 |
| why | 3 | $0.2195 | $0.0847 | −61% | 3/4 | 3/4 |
| change | 3 | $0.1259 | $0.1636 | +30% | 3/3 | 3/3 |

Where-questions clear 20% on their own, and every where-run is correct. Edit tasks cost more with Engram. `change-min-length` is the large one (+62%, 31 tool calls versus 19), and that run never called Engram.

`why-cascade` is $0.121 of the $0.141 gap between the two sums. The no-Engram run used 38 tools, hit the 18-turn cap, and scored false. The Engram run used 2 tools and scored true. The other nine tasks together are 6% lower ($0.3009 versus $0.3205), which is under 20%. The recorded bar uses the full ten-task sum, and that sum clears it. The margin is this one task.

`why-dummy-hash` run 2 is the Engram miss. The answer names `authenticate`, `DUMMY_HASH`, and the missing-user path, and it says a skipped check would reveal the account by how long the request takes. The frozen scorer requires one of `timing`, `constant-time`, `constant time`, or `enumeration`. That answer has none of those strings, so it stays false. The scorer was not changed.
