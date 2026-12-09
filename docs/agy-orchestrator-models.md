# agy's Orchestrator mode: two models, two caches

An investigation record (2026-12-09). It started from the TUI's new
"cache lost" mark, which the owner found on turns where it looked absurd:
a conversation that lost its cache between 14:00 and 14:05. Everything
below was measured on the owner's own agy transcripts (682 conversations,
`~/.gemini/antigravity-cli/brain/*/.system_generated/logs/transcript_full.jsonl`)
unless it says otherwise.

## What Orchestrator mode is

The owner's agy is set to `"model": "Orchestrator (Neon)"` in
`~/.gemini/antigravity-cli/settings.json`. agy's own release notes, read
from the strings of the `agy` binary (not published anywhere we found),
describe it as plan-and-execute with two models:

- "pick both its `Planner` and `Executor` models and each one's thinking
  `Effort` (saved under `"orchestrator"` in `settings.json`)";
- "picking the same model and thinking `Effort` for both `Planner` and
  `Executor` runs single-agent directly on that model";
- "`/btw` side questions in conversations using `Orchestrator` dropping
  plan-and-execute instead of inheriting your configured `Planner` and
  `Executor` models".

The binary also carries the roles each model may take:
`"enable-orchestrator-model-selection": true` and
`orchestrators: gemini-4-neon, gemini-4-carbon, gemini-4-argon, claude-opus-5-5`,
`executors: gemini-4-hydrogen, gemini-4-neon, claude-sonnet-5-5`.
The owner's settings have no `"orchestrator"` block, so the planner is
Neon and the executor is agy's default; the transcripts show it is
Hydrogen.

So a conversation switching between Neon and Hydrogen is by design, not
random. Every `PLANNER_RESPONSE` step records the model that answered it
(`"model": "gemini-4-neon-high"`); transcripts older than about 11-26 do not.

## How the two models share a turn

25 of the 401 conversations that record a model used more than one: 22
Neon + Hydrogen, 3 `gemini-pro-orchestrator` + `gemini-flash-worker-agy`
(an older naming). The other 376 used one model, among them 52 Neon-only
since 11-27 — short questions the planner answered itself. Over the 435
turns of the Neon + Hydrogen conversations:

- 388 turns start on Neon, 47 on Hydrogen;
- a typical turn is a few Neon steps, then a long run of Hydrogen tool
  calls, sometimes back to Neon: `NNNNNHHHh`, `NNNNNNNHHHH…HHNNHHh`;
- the last reply text of a turn — the summary the person reads — was
  written by Neon 195 times and by Hydrogen 170 times.

So which model wrote the answer cannot be guessed from the mode; it has
to be read off the step. That is why the TUI now shows it on the turn's
edge.

## Each model has a cache of its own

In the 14:00–14:05 conversation, Neon's request at 14:00:54 read back
488,329 tokens — its own request at 13:59:38 sent 488,331 — after two
Hydrogen requests in between. Judging a request against the request just
before it, whatever its model, is therefore wrong: a Hydrogen request was
compared with a Neon one. Over all conversations that made 46 of 516
marks.

## How long each model's cache lasts

Misses after a request on the same model that did read its cache, by the
time since that request (misses / requests):

| model | < 1 m | 1–5 m | 5–10 m | 10–30 m | 30–60 m | > 1 h |
|---|---|---|---|---|---|---|
| Neon | 5/922 | 14/193 | 7/81 | 10/51 | 2/11 | 24/27 |
| Hydrogen | 65/1555 | 34/117 | 36/43 | 55/58 | 11/11 | 30/30 |
| Carbon | 1/930 | 21/139 | 9/18 | 13/16 | 4/4 | 3/3 |
| Argon | 0/200 | 2/23 | 3/3 | – | – | – |

Hydrogen's cache is effectively gone after five minutes, and even within
a minute it drops one request in 24 (4.2%, against 0.5% for Neon). The two
marks in the owner's 14:05 turn are those: Hydrogen requests 15 s and 18 s
after a Hydrogen request that read 436k and 453k, each reading back only
19,017 tokens — the system prompt.

What this costs in Orchestrator mode: the executor is Hydrogen, so a
person who comes back after five minutes or more pays Hydrogen's whole
context (about 400k in that conversation) at full price on the first
executor step, even when Neon's cache is still warm.

## Is Orchestrator cheaper than Neon alone?

List prices per million tokens, as three or more third-party price sites
agree (not checked against Google's own page): Neon $3 input, $0.15 cache
read, $15 output; Hydrogen $1.50, $0.075, $7.50. Over the 22 Neon +
Hydrogen conversations (1,174 Neon and 1,965 Hydrogen requests):

- what the requests cost as recorded: $296.48;
- the same requests all on Neon, with Neon's own measured misses by the
  time since the request before (one cache for the whole conversation)
  and each request's real new tokens: about $294;
- what Hydrogen's misses cost, as full-price input that should have been
  read from the cache: $77.88 over 216 misses within an hour of its own
  last request, and $10.38 over 31 after a longer pause.

So at list price Orchestrator saved nothing here: Hydrogen's half price
was spent again on its lost caches. Had Hydrogen kept its cache like Neon,
the same work would have cost roughly a quarter less. Inferred, not
measured: Neon would take the same steps and write as many tokens as
Hydrogen did, and the owner's plan bills quota, not these prices.

## What changed in attache-cli because of this

- A request is judged against the last request on the same model, and
  the hour's grace (`CACHE_KEPT_MS`) runs from that model's last request.
- Each turn carries `reply_model`, the model of its last step that wrote
  text for the person, and the TUI draws it on the turn's edge.
- A compaction starts every model's chain again. agy's is a `CHECKPOINT`
  step ("# Resuming from a compaction"); each of the 47 on this machine is
  followed by a request that read 0 of 14k–26k, and several small "first
  turn" losses counted earlier were these. Claude Code's is a
  `compact_boundary` record: the first request after one, 58 minutes after
  the last, read back the 15k system prompt — the cache was alive — and
  wrote the 37k summary.

## Still open

- Why Hydrogen drops its cache within seconds. A different server per
  request is a guess; nothing in the transcript says.
- Hydrogen's prompt is shorter than Neon's in the same conversation
  (419k against 472k at 12:41): the executor is sent a different context.
  Not looked into.
- agy's published documentation for Orchestrator mode has not been
  searched for yet; the release notes above are the only description read.
