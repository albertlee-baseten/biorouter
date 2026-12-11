# Interview-driven model routing

> **What this is.** The design for an optional pre-chat interview that condenses into a project brief, a session grader, and a router that recommends a public model for new work from the graded outcomes of similar past sessions.
> **Status:** Proposed (not implemented), 2026-12-10. Revised after a five-stage review; post-trained specialists were moved to their own deferred design, [specialists-on-baseten.md](specialists-on-baseten.md).
> **Audience:** developers working on sessions, the decision service, the reply loop or the desktop chat start; maintainers deciding whether to build it.

Author: Albert Lee. This version covers public-tier work only.

## Overview

BioRouter can reach many models: Anthropic, OpenAI, Baseten Model APIs, the coding-agent providers and others. Each chat runs on one model, chosen by the user from memory. This design adds three linked parts, all behind one switch that is off by default:

- **Interview and brief.** Before work starts, the user may run a short interview in an ordinary chat on a public model they choose. When the user ends it, BioRouter condenses it into an editable project brief.
- **Session grading.** Every public chat that goes idle gets an outcome record: which model answered, counted signals from its turns, and a score from 0 to 1. The score comes from the user's own worked / partly / didn't-work mark when there is one, and otherwise from a decision model reading a digest of the chat.
- **Router and picker.** When the brief is accepted, the router finds past briefs similar to it, groups their graded outcomes by the model each work chat ran on, and shows every configured public model with a score, the number of graded similar sessions behind it, and those sessions. It recommends one model. The user confirms it or picks another, and a work chat starts on that model with the brief pinned.

Every recommendation and choice is logged, so whether routing helps can be measured against graded chats that started without an interview.

## The problem

**Model choice is unrecorded guesswork.**

- Nothing in BioRouter records which model handled which kind of work well, so each choice is made from memory and never checked.
- The retired lead/worker mode (2026-11-11) automated a different question, handing a chat from one model to another, and was removed because a chat should run on one model. Nothing now helps the user choose that one model.

**Context arrives piecemeal.**

- A first message such as "load this file" says little about the project behind it. The model learns the goal, data and constraints across several turns.
- An interview gathers that context once, before the work model is chosen, and turns it into a brief that both the router and the work model use.

**What this design does not solve.**

- **Private work.** Private models, including every local Llama Server and Ollama chat model, are never candidates, and private chats are never history.
- **Thin data.** With one user, few models will have three or more graded similar sessions for months. Until one does, the router recommends the default model and shows the similar sessions it found, so in practice it starts as a view of past evidence rather than a recommender (see [Show similar sessions instead of scores](#show-similar-sessions-instead-of-scores)).

## Goals

1. **Interview to brief.** A user can start new work with an optional interview on a public model of their choice, end it at any point, edit the brief, and start a work chat that carries it. Skipping the interview leaves chat start unchanged.
2. **Ranked, explained recommendation.** The picker lists every configured public model with its score, the number of graded similar sessions behind it, and up to three of those sessions as links. It lists excluded models with their reason and recommends one model. A model with no history shows the shared starting score, never 0 or blank.
3. **Graded history.** While routing is on, every public chat (other than an interview chat) that has been idle for 30 minutes gets an outcome record and a score. Private chats are never graded.
4. **Measurable value.** Each recommendation is logged with the candidates, the recommended and chosen model, and whether the user overrode it. "Does routing help?" is a query that compares work chats started from a brief with graded chats started without one.
5. **The grader is checked.** The user's optional mark on a chat overrides the grader's score and is kept beside it, so the grader's agreement with the user can be read at any time.

## Non-goals

- **Post-trained specialists.** Deferred to [specialists-on-baseten.md](specialists-on-baseten.md), which starts only after the gates listed there.
- **Anything private:** private interviewers or candidates, private chats as history or grading input, routing for work that is or becomes private. Private chats behave as today.
- **More than one user**, or history pooled across users.
- **Switching models during the work phase.** One model per chat stays the rule.
- **Re-routing on a schedule** (every N turns).
- **Automatic routing without confirmation.** The user always confirms the model.
- **Backfilling briefs** for chats from before the interview existed, and seeded demo history.
- **Detecting regenerations or edits** as a signal. Nothing records them today; the grader reads the conversation instead.

## Terms

- **Gate A**: the bind check in `Agent::update_provider` and the start route that refuses to bind a chat to a model below the chat's privacy classification. A private chat can never be bound to a public model.
- **Gate H**: the check at every alternate-provider call site (a model call that is not the chat's own bound provider) that refuses to send a private chat's content to a public model.
- **User-action proof**: the `X-User-Action` header the desktop sends with a request a person made, checked per handler with `biorouter_server::auth::user_action_proof`.
- **Session reach**: `routes::session_reach`, the one decision every route that names a chat must ask before touching it.
- **Decision model**: a model behind BioRouter's decision service, which answers typed questions (yes/no, choice, score) with probabilities. See [decision models](../agent-loop/decision-models.md).
- **Effective score**: the user's mark mapped to a number when the chat has one, otherwise the grader's score.

## Critical user journeys

### Interview, recommendation and work

- **Given:** routing is on, several public models are configured, a decision model is set, and some graded public chats exist.
- **When:** the user starts with an interview, picks a public interviewer, answers its questions about an scRNA-seq differential expression project, ends the interview, edits one line of the brief, and accepts the recommended model.
- **Then:**
  - The interview is an ordinary chat in the sidebar, counted in usage and spend limits like any chat.
  - The picker shows every public model with a score, its graded count and its top past sessions, and lists private models under "Not available" with the reason "Private models are not used for routing."
  - A work chat starts on the accepted model with the brief pinned.
  - The recommendation log records the choice as not an override.

### Not enough history

- **Given:** no public model has three graded sessions similar to the brief.
- **When:** the picker opens.
- **Then:** every model shows the starting score with its graded count, the default model is preselected with the label "Not enough history", and the similar sessions found so far are listed under each model that ran them.

### Marking a chat

- **Given:** routing is on and a public chat has ended.
- **When:** the user opens the chat summary and marks it "Worked", "Partly" or "Didn't work".
- **Then:** the mark becomes the chat's effective score immediately, the grader's score is kept beside it, and the agreement figure on the Models page counts it.

### Skipping the interview, and private extensions

- **Given:** routing is on.
- **When:** the user starts a chat normally, without an interview.
- **Then:** the chat starts as today. If it stays public it is graded once idle and becomes part of the baseline group.
- **When:** an extension enabled for new chats is private.
- **Then:** "Start with an interview" is disabled with "Routing is unavailable because a private extension is enabled: <name>."

## Technical plan

### Decisions this plan rests on

| Question | Decision |
|---|---|
| What the interview is | An ordinary `SessionType::User` chat, linked to its brief through `session_briefs.interview_session_id`. No new session type. |
| How sessions are graded | A `DecisionKind::Score` question with five levels through the decision service, on the user's configured default decision model, with a new `DecisionOrigin::SessionGrade`. |
| Which sessions are graded | Every idle public `User` chat that is not an interview chat, while routing is on. Nothing is recorded while it is off. |
| What the user can add | An optional worked / partly / didn't-work mark that overrides the grader's score. |
| How models are scored | Equal-weight shrinkage over the graded sessions in the brief's BM25 neighbourhood. No description nudge, no "worth trying" band, no cost tie-break. |
| What is configurable | One setting, `BIOROUTER_ROUTING_ENABLED`. Every other constant lives in code. |

### Components and data flow

```text
┌────────────────────────────── desktop (React) ───────────────────────────────┐
│ Home: "Start with an interview"   Chat header: "End interview"   Picker      │
│ Chat summary: outcome mark        Models page: grading status               │
└───────────┬──────────────────────────┬──────────────────────────┬───────────┘
            │ HTTP (user-action proof) │                          │
┌───────────▼──────────────────────────▼──────────────────────────▼───────────┐
│ biorouterd                                                                    │
│                                                                               │
│  interview (routing/interview.rs)        router (routing/rank.rs, …)          │
│   start interview chat ──► brief ──► FTS ──► neighbourhood ──► scores         │
│   end: condense ──► session_briefs           │                 │              │
│                                              ▼                 ▼              │
│  grading (grading/)                       session_outcomes   recommendations  │
│   turn end ──► turn_outcomes                 ▲                                │
│   idle task ──► digest ──► decision service ─┘   user mark ──► session_outcomes│
│                                                                               │
│  shared records (session/routing_store.rs, the only writer):                  │
│   session_briefs (+ session_briefs_fts) · turn_outcomes ·                     │
│   session_outcomes · recommendations                                          │
└───────────────────────────────────────────────────────────────────────────────┘
```

The three parts depend on each other only through `routing_store.rs`:

| Reader | Reads | Written by |
|---|---|---|
| Grading | `session_briefs` (to skip interview chats) | Interview |
| Router | `session_briefs_fts`, `session_briefs` | Interview |
| Router | `session_outcomes` | Grading, and the user's mark |
| Interview (work chat start) | `recommendations` | Router |

### Interview and brief

**Starting.**

- Home gets "Start with an interview" beside the composer. The user picks the interviewer from a model menu that shows only public models; private ones are disabled with "Private models are not used for routing."
- The daemon creates an ordinary `User` chat through the same internal start function `/agent/start` uses, binding the chosen model through Gate A. It appends the interviewer instructions as one pinned message that the model sees and the transcript does not show: ask about goal, data, constraints, deliverables and tools, one question at a time, and do not call tools, write code or start the task.
- It writes a `session_briefs` row with status `interviewing`. That row is what makes the chat header show "End interview".
- The interview chat appears in the sidebar and History like any chat, is billed like any chat, and can be resumed or deleted like any chat.

**Ending.** The user presses "End interview". The daemon:

1. Refuses with 409 if the interview chat's privacy tier is no longer public.
2. Condenses the transcript with one non-streaming completion on the chat's own bound model (the pattern title generation uses), so no new alternate-provider call site is added. The brief is plain text of at most 400 words under the headings Goal, Data, Constraints, Deliverables and Tools.
3. Writes the body, sets revision 1 and status `briefed`, and indexes it in `session_briefs_fts`.
4. Returns the brief to the brief editor. Each save bumps the revision; a save carrying a stale revision is refused with 409.

The interview chat stays usable afterwards; later turns do not change the brief.

**Starting the work chat.** After the user confirms a model in the picker, `POST /routing/choose`:

1. Creates a `User` chat through the same internal start function, binding the chosen model through Gate A.
2. Appends the brief as a pinned message (`Message::with_pinned`, which sets `MessageMetadata::pinned`) headed "Project brief".
3. Sets the brief's `work_session_id` and status `linked`, and fills in the recommendation's `session_id`.

**Deletion.**

- Deleting a work chat deletes its brief (and FTS row), its recommendation rows, its turn outcomes and its outcome row.
- Deleting an interview chat clears `interview_session_id` on its brief. If the brief was still `interviewing`, the brief row is deleted.

**When routing is not offered.** If any extension enabled for new chats is private (`privacy::extensions::is_registry_private`), `POST /routing/interview` refuses with the sentence above, and the Home action is disabled with it.

### Session grading

**Turn capture.** While routing is on, at the point where the reply loop ends a turn (`commit_turn_exit_or_continue` in `agents/agent.rs`), the loop writes one `turn_outcomes` row for a public `User` chat. The row holds:

- the bound provider and model at turn end;
- tool calls and tool errors, counted from the turn's tool responses;
- loop-safety stops and cancellations, counted from the `LoopSafetyKind` events the turn emitted;
- compactions run during the turn;
- `switch_reason = "tier_forced"` when the bound model changed because of a privacy refusal.

The per-turn counters live on `Agent`, beside the other per-turn state, and are reset when a turn starts.

**When grading happens.** A background task wakes every 10 minutes. While routing is off it does nothing. Otherwise it grades a chat when all of these hold:

- its `session_type` is `user` and its live `privacy_tier` is public;
- it is not an interview chat (no `session_briefs` row names it as `interview_session_id`);
- it has at least one `turn_outcomes` row and has been idle for 30 minutes;
- it has no outcome row, or has new turns since its last grade.

A chat is graded at most once per idle period. With no default decision model configured, the task marks nothing and the Models page says "Set a decision model to grade sessions."

**The digest.** Plain text containing, in this order:

1. the brief, or the first user message cut to 1,500 characters;
2. per-turn counts, the last 50 turns at most;
3. the last 3 user messages, each cut to 300 characters;
4. the final assistant message, cut to 1,500 characters;
5. error messages from tool responses, each cut to 300 characters, newest first.

Its size limit is the smaller of 12,000 tokens and what the decision service reports it can take for the configured model (`decision::service::usable_chunk`, measured the way the service measures, including its digit counting). Over the limit, content is dropped in this order: error messages oldest first, then per-turn counts oldest first, then user messages oldest first. The brief or first message and the final assistant message are never dropped.

**The grader call.** Through `decision::service::global()`, using a `DecisionSession` on the graded chat with `with_origin(DecisionOrigin::SessionGrade, <chat id>)`, so the existing alternate-provider check (Gate H) and side-usage billing apply. The question is a `DecisionKind::Score { levels: 5 }`:

> "How well did this session achieve the user's goal?" Levels: 1 = failed, 2 = mostly failed, 3 = partly achieved, 4 = mostly achieved, 5 = fully achieved.

The grader score is the expected level mapped to 0..1: `Σ_l P(l) · (l − 1) / 4`. It is used only as an average input, never against a threshold.

**The outcome row.** `grader_score`, the decision model, `GRADER_VERSION` (a code constant bumped whenever the digest or question changes) and the graded turn count. A failed call leaves status `pending` for the next cycle. Outcomes from an older `GRADER_VERSION` still count; a bump does not re-grade old chats.

**The user's mark.** The chat summary shows "How did this go?" with Worked, Partly and Didn't work, and a way to clear the mark. A mark is stored in `user_mark` beside the grader's score and maps to 1.0, 0.5 and 0.0. The effective score is the mark when set, otherwise the grader score. The Models page shows agreement: of the marked chats that also have a grader score, how many have a grader score within 0.25 of the mark.

**Attribution.** A graded chat counts for the provider and model that answered the most of its turns, ties going to the first. Subagent turns are recorded under their own child chat and are never graded (their `session_type` is not `user`).

### Router and picker

**Candidates.** Every configured model of every provider whose `model_setup::status` row is set up and working. The tier of each comes from `model_setup::preview::preview_axes`, which resolves a provider's tier from its metadata without building it and is held equal to the bound provider by an existing test. Public models are candidates. Others are listed under "Not available" with one reason: `private_tier`, `not_configured` or `signed_out`.

**Neighbourhood.** The brief's terms, de-duplicated and capped at 200, are escaped with `session::chat_fts::sanitize_fts_query`'s rules and joined with OR into one FTS5 MATCH over `session_briefs_fts`. The query keeps briefs whose work chat is linked, still exists, has a live public `privacy_tier`, and has an effective score, and returns the 20 best by `bm25()` rank. A brief that shares no term with the new brief is not returned, so there is no separate similarity floor.

**Score.** For each candidate model m, using only the neighbourhood sessions attributed to m:

```text
n_m = number of neighbourhood sessions attributed to m
ŝ_m = (Σ s_i + k · p) / (n_m + k)      s_i = effective score of session i
k = 2,  p = 0.5                         (code constants in routing/rank.rs)
```

Each session counts equally; similarity only decides which sessions are in the neighbourhood. With no sessions, ŝ_m = p.

**Recommendation.**

- The recommended model is the highest ŝ_m among models with n_m ≥ 3. Ties go to the default model if it is tied, then to the larger n_m, then by provider and model name.
- If no model has n_m ≥ 3, the default model (`BIOROUTER_PROVIDER` / `BIOROUTER_MODEL`) is recommended with the label "Not enough history".
- If the default model is not a public candidate, nothing is preselected and the picker says "Choose a model".

**Picker.** A modal that opens when the brief is accepted. One row per candidate shows name and provider, ŝ with "n graded similar", and up to three of m's neighbourhood sessions in rank order as links to those chats. The recommended row is preselected and labelled with its reason. Excluded models sit under a collapsed "Not available" heading with their reasons. Confirm calls `POST /routing/choose`.

**Log.** Every `POST /routing/recommend` writes a `recommendations` row with the brief id and revision, every candidate's ŝ and n or exclusion reason, the recommended model, `ROUTER_VERSION`, and the time. `POST /routing/choose` fills in the chosen model, whether it was an override, and the work chat id.

### Measuring whether routing helps

Two groups, over the same period:

- **Routed:** graded work chats started from a brief.
- **Baseline:** graded public `User` chats with no brief, excluding interview chats.

The comparison reads the mean effective score of each group, the override rate, and cost per graded chat (from the usage ledger). It is read only once both groups hold at least 50 graded chats; before then, the check reports counts only. If the routed group's mean is not higher than the baseline at that point, the design is revisited before any specialist work starts.

### Storage

- **Tables.** Created in one idempotent reconcile function, `reconcile_routing_schema`, called beside both calls to `reconcile_usage_schema` in `session_manager.rs`, the way `decisions` and `deleted_chat_usage` were added. No numbered migration, and `sessions` gets no new columns. An older binary ignores the tables.
- **FTS.** `session_briefs_fts` is a standalone FTS5 table kept in step by explicit writes in `routing_store.rs`, in the same transaction as each brief write or delete. No triggers.
- **Deletes.** `delete_chat_side_rows`, `clear_all_sessions` and the startup sweep that retires side rows of deleted chats all cover the new tables, because session ids can be reused and a leftover row would attach to a later chat.
- **Sidebar order.** No write to these tables touches `sessions.updated_at`. Whether the grader's side-usage write does is an open question below.

### Privacy and cost

| Flow | What leaves the machine | Where | Check |
|---|---|---|---|
| Interview | Interview turns | The public interviewer model | Gate A at bind |
| Brief condensing | Interview transcript | The same bound model | Same chat, same bind; refused if the chat is no longer public |
| Grading | Digest of a public chat | The configured decision model | Decision service alternate-provider check (Gate H); only public chats are selected |
| Routing | Nothing; it runs locally on SQLite | — | Live tier join on every query |
| Work chat | The work chat | The chosen public model | Gate A at bind |

New spend: interview chats are ordinary billed chats; grading is one decision call per graded chat per idle period, billed as side usage to the graded chat; the user's mark and routing cost nothing.

## Alternatives considered

The author decided each of these. Each entry states the trade-off that decided it.

### Route on the first message, with no interview

- **Pros:** no new step, every chat is routed, no brief or condensing call.
- **Cons:** a first message ("load this file") rarely describes the project, and there is no single document to compare across sessions.
- **Decision:** the interview gathers context a first request lacks, and the user decides when it ends.

### Re-route every N turns

- **Pros:** reacts when the work changes partway through.
- **Cons:** switches models inside a chat, which discards the prompt cache and puts a routing call on the critical path.
- **Decision:** one routing decision per piece of work, before it starts, keeps one model per chat.

### Switch models during a chat (lead/worker)

- **Pros:** a strong model plans and a cheaper one executes.
- **Cons:** an outcome cannot be credited to one model, and the cache is lost at each switch.
- **Decision:** retired on 2026-11-11 (`config/retired_lead_worker.rs` carries old setups across); this design keeps one model per chat.

### Run the interview inside the work chat

- **Pros:** no hand-off; the work model sees the whole interview.
- **Cons:** moving from interviewer to work model is a switch inside one chat, and the work model carries the full transcript instead of a brief.
- **Decision:** a separate chat keeps one model per chat and hands over a condensed, editable brief.

### A new unlisted `SessionType::Interview`

- **Pros:** interviews stay out of the sidebar and History.
- **Cons:** every billable session-type list must change (including the Rust match in `agents/usage_limit.rs`), a pinned usage test changes, an older binary reads the unknown type as `User`, unlisted interviews need their own resume list and a cleanup task, and deleting one must fold its usage by hand.
- **Decision:** rejected after review; an ordinary `User` chat already has all of those properties, at the cost of one sidebar row the user may want to reread.

### Keep interviews `Hidden` and charge or count their usage another way

- **Pros:** no visible interview chat.
- **Cons:** charging the work chat loses an abandoned interview's spend; widening the billing query through the brief table puts a join on the spend-limit path.
- **Decision:** rejected for the same reason as the unlisted type.

### Show similar sessions instead of scores

- **Pros:** no formula; the user reads raw evidence.
- **Cons:** no single ordering once evidence builds up.
- **Decision:** kept scores, with this acknowledged: because a model needs three graded similar sessions before it can be recommended, and those accumulate only on models the user already chose, the router recommends the default and shows similar sessions for months. The picker therefore always shows the sessions behind each score, which is this alternative's view; the score adds an ordering once evidence exists.

### Weight sessions by similarity, and nudge by model descriptions

- **Pros:** closer briefs count more; a model with no history can be ranked from its description.
- **Cons:** BM25 scores are not comparable across queries, so weighting needs a normalisation that makes the best match always 1.0; general models have no description source, so only some models would be nudged, which puts scores on different footing.
- **Decision:** rejected after review; similarity selects the neighbourhood and every session in it counts equally.

### Local embeddings instead of BM25

- **Pros:** matches meaning rather than shared words.
- **Cons:** a model to ship and pin, and an index to rebuild when it changes.
- **Decision:** BM25 on FTS5 already exists in the session store; revisit if keyword matching proves too coarse.

### The grader alone, with no user mark

- **Pros:** one score source, no extra control.
- **Cons:** decision-model scores are not validated on the user's data and change with wording; nothing would show whether the grader is right.
- **Decision:** rejected after review; the optional mark overrides the grade and measures the grader.

### The user's mark alone, with no grader

- **Pros:** the user's own judgement, at no cost.
- **Cons:** most chats would never be marked, so too few outcomes would exist for one user.
- **Decision:** the grader fills the gaps; the mark wins where it exists.

### A separate grading-model setting

- **Pros:** the grader could differ from the decision default.
- **Cons:** a setting that decides where chat digests go must be a privacy-classified configuration key, with test and pinning consequences.
- **Decision:** rejected; only public chats are graded, so any configured decision model may read them, and grading uses the decision default.

### A dedicated grader call on an ordinary chat model

- **Pros:** richer output and a larger window.
- **Cons:** a new alternate-provider call site with its own validation and retries, and free-form scores vary more than a typed answer.
- **Decision:** the decision service's typed score.

### Private work in scope

- **Pros:** covers most of the author's biomedical work, and local models become candidates.
- **Cons:** private chats need a private grader, briefs and outcomes need partitioning by tier, and the privacy tests roughly double.
- **Decision:** out of scope for v1. Recording private chats' counted signals from the start is a candidate follow-up.

### Numbered migration instead of the reconcile step

- **Pros:** an explicit schema version.
- **Cons:** the session store adds tables through its idempotent reconcile step; a second mechanism would be the only one.
- **Decision:** reconcile, as `decisions` and `deleted_chat_usage` did.

## Risks and mitigations

| Risk | Effect | Mitigation |
|---|---|---|
| The grader is wrong or biased (for example toward polished final messages) | Rankings and the routing-value comparison are skewed | The user's mark overrides it and the agreement figure is shown; `GRADER_VERSION` is recorded on every outcome |
| Thin data | The default is recommended for months | The picker shows counts and the sessions behind each score; the value check waits for 50 chats per group |
| No automatic exploration | History piles up on models the user already picks | Overriding the recommendation is the exploration; the override rate is logged |
| Grading's side-usage write changes `sessions.updated_at` | Graded idle chats jump up the sidebar | Open question below; verified by a test before grading ships |
| The pinned brief is evicted by the pin budget (`BIOROUTER_MAX_PINNED_MESSAGES`, `BIOROUTER_MAX_PINNED_CONTEXT_SHARE`) | The work model loses the brief in a long chat | Accepted; the brief is short and is the only pin most chats hold |
| Deleting chats removes their rows from the log | The comparison is biased toward kept chats | Accepted for one user; recorded here |
| A Decision model with a small window (Ollama cloud: 8,192 tokens) | Digests are cut harder | The cap follows `usable_chunk` and the cut order keeps the brief and final answer |

## Open questions

- **Side usage and sidebar order.** Does the side-usage write a decision call makes stamp `sessions.updated_at`? If it does, grading needs a usage write that does not, and because R-30 lists what counts as activity, that change needs the owner's ruling.
- **Constants.** k = 2, p = 0.5, N = 3, neighbourhood 20, idle 30 minutes and the 0.25 agreement band are code constants. They may be tuned before ship; none is a setting.
- **Grader wording.** The question and level labels above are a starting point; changing them bumps `GRADER_VERSION`.

## Future improvements

- **Specialists** ([specialists-on-baseten.md](specialists-on-baseten.md)), once its gates are met.
- **Private work:** record counted signals for private chats from day one, grade them with a private decision model, and route within the work's tier.
- **Regeneration and edit signals**, once the conversation-truncation path records them.
- **Embeddings** in place of BM25.

## Detailed implementation plan

Paths are relative to the repository root. The work lands in four phases; each must build and pass its own tests before the next starts.

1. **Groundwork:** tables, `routing_store.rs`, the setting.
2. **Grading:** turn capture, the grader, the user's mark.
3. **Interview:** interview chat, brief, editor.
4. **Router:** candidates, ranking, picker, work chat start.

### Phase 1: groundwork

#### `crates/biorouter/src/session/session_manager.rs` (Modify)

- Add `reconcile_routing_schema(conn)` and call it beside both existing calls to `reconcile_usage_schema`. It runs:

  ```sql
  CREATE TABLE IF NOT EXISTS session_briefs (
    brief_id             TEXT PRIMARY KEY,
    interview_session_id TEXT,
    work_session_id      TEXT UNIQUE,
    status               TEXT NOT NULL CHECK (status IN ('interviewing','briefed','linked')),
    revision             INTEGER NOT NULL DEFAULT 0,
    body                 TEXT,
    interviewer_provider TEXT NOT NULL,
    interviewer_model    TEXT NOT NULL,
    created_at           TEXT NOT NULL,
    updated_at           TEXT NOT NULL
  );
  CREATE INDEX IF NOT EXISTS idx_session_briefs_interview ON session_briefs(interview_session_id);

  CREATE VIRTUAL TABLE IF NOT EXISTS session_briefs_fts USING fts5(brief_id UNINDEXED, body);

  CREATE TABLE IF NOT EXISTS turn_outcomes (
    turn_id       TEXT PRIMARY KEY,
    session_id    TEXT NOT NULL,
    provider      TEXT NOT NULL,
    model_name    TEXT NOT NULL,
    tool_calls    INTEGER NOT NULL DEFAULT 0,
    tool_errors   INTEGER NOT NULL DEFAULT 0,
    loop_stops    INTEGER NOT NULL DEFAULT 0,
    cancelled     INTEGER NOT NULL DEFAULT 0,
    compactions   INTEGER NOT NULL DEFAULT 0,
    switch_reason TEXT,
    ended_at      TEXT NOT NULL
  );
  CREATE INDEX IF NOT EXISTS idx_turn_outcomes_session ON turn_outcomes(session_id, ended_at);

  CREATE TABLE IF NOT EXISTS session_outcomes (
    session_id          TEXT PRIMARY KEY,
    status              TEXT NOT NULL CHECK (status IN ('pending','graded')),
    attributed_provider TEXT,
    attributed_model    TEXT,
    grader_score        REAL,
    grader_model        TEXT,
    grader_version      INTEGER,
    graded_turn_count   INTEGER,
    graded_at           TEXT,
    user_mark           TEXT CHECK (user_mark IN ('worked','partial','failed')),
    user_marked_at      TEXT
  );

  CREATE TABLE IF NOT EXISTS recommendations (
    recommendation_id    TEXT PRIMARY KEY,
    brief_id             TEXT NOT NULL,
    brief_revision       INTEGER NOT NULL,
    session_id           TEXT,
    candidates_json      TEXT NOT NULL,
    recommended_provider TEXT,
    recommended_model    TEXT,
    chosen_provider      TEXT,
    chosen_model         TEXT,
    override             INTEGER,
    router_version       INTEGER NOT NULL,
    created_at           TEXT NOT NULL
  );
  CREATE INDEX IF NOT EXISTS idx_recommendations_session ON recommendations(session_id);
  CREATE INDEX IF NOT EXISTS idx_recommendations_brief ON recommendations(brief_id);
  ```

  Timestamps are RFC 3339 UTC text, as in the other session-store tables.
- `delete_chat_side_rows`: add `turn_outcomes`, `session_outcomes` and `recommendations` to its `for table in [...]` loop (all keyed by `session_id`). Add two statements: delete the brief whose `work_session_id` is the chat (and its FTS row), and for a brief whose `interview_session_id` is the chat, delete it if its status is `interviewing`, else set `interview_session_id` to NULL.
- `clear_all_sessions`: add the five new tables to its list.
- The startup sweep that retires side rows of deleted chats: cover the same tables and the same two brief statements.
- No changes to `SessionType`, `USER_FACING_SESSION_TYPES` or any billable session-type list.
- Test module (existing): a deleted work chat leaves no rows in the new tables; a deleted interview chat clears or deletes its brief by status; `clear_all_sessions` empties them; a reused session id inherits nothing.

#### `crates/biorouter/src/session/routing_store.rs` (Create)

- The only writer of the four shared records (`session_briefs` with its FTS table, `turn_outcomes`, `session_outcomes`, `recommendations`); the module doc says so.
- Functions:
  - `create_interview_brief(interview_session_id, provider, model) -> brief_id`
  - `set_brief_body(brief_id, body, expected_revision) -> Result<Brief>`: bumps the revision, rewrites the FTS row in the same transaction, refuses a stale revision
  - `link_work_session(brief_id, work_session_id)`
  - `brief_for_interview(session_id)`, `brief(brief_id)`, `is_interview_chat(session_id)`
  - `neighbourhood(match_expr, limit) -> Vec<NeighbourSession>`: the FTS query joined to `sessions` (live `privacy_tier = 'public'`, `session_type = 'user'`) and `session_outcomes` (an effective score exists), ordered by `bm25()`
  - `record_turn_outcome(TurnOutcome)`, `turn_counts(session_id)`
  - `sessions_due_for_grading(idle_cutoff) -> Vec<String>`, `upsert_grade(...)`, `set_user_mark(session_id, Option<Mark>)`, `grader_agreement() -> (marked_with_grade, agreeing)`
  - `insert_recommendation(...)`, `record_choice(recommendation_id, provider, model, override, session_id)`
- None writes `sessions.updated_at`.
- Tests in `routing_store_tests.rs`, wired with `#[cfg(test)] #[path = "routing_store_tests.rs"] mod tests;` at the end of this file.

#### `crates/biorouter/src/session/routing_store_tests.rs` (Create)

- Brief create, body set, stale revision refused, FTS row replaced on edit.
- `neighbourhood` excludes a chat whose tier is private now, including one that was public when its brief was written; excludes non-`user` sessions; excludes chats with no effective score.
- `sessions_due_for_grading` excludes interview chats, private chats, chats idle less than the cutoff, and chats graded with no new turns.
- No write changes `sessions.updated_at`.

#### `crates/biorouter/src/session/mod.rs` (Modify)

- Add `pub mod routing_store;`.

#### `crates/biorouter/src/settings/registry.json` (Modify), and its generated outputs

- One entry for `BIOROUTER_ROUTING_ENABLED`: a boolean, default `false`, labelled "Model routing", with help text saying it turns on the interview, session grading and the model picker, and that grading makes billed decision-model calls.
- Class `$` (it starts billed background calls), which needs a row in `crates/biorouter/src/settings/golden_tiers_tests.rs`.
- Run `cd ui/desktop && npm run settings-registry` to regenerate `ui/desktop/src/settings/registry.generated.ts` and `docs/configuration/settings-reference.md`; never hand-edit them.
- The settings census `every_config_key_the_code_reads_is_registered` then passes for the new key.

#### `crates/biorouter/src/routing/mod.rs` (Create)

- `pub fn routing_enabled() -> bool`, reading `BIOROUTER_ROUTING_ENABLED` through `Config::global()`.
- Declares the modules each later phase adds.

#### `crates/biorouter/src/lib.rs` (Modify)

- Add `pub mod routing;` (phase 1) and `pub mod grading;` (phase 2).

### Phase 2: grading

#### `crates/biorouter/src/agents/agent.rs` (Modify)

- Per-turn counters on `Agent` (tool calls, tool errors, loop-safety stops, cancellations, compactions, `tier_forced` switch), reset at turn start, incremented where tool responses are collected, in `emit_loop_safety` for the `LoopSafetyKind` values that stop or cancel a turn, and where compaction runs.
- At the turn exit in `commit_turn_exit_or_continue`, when `routing::routing_enabled()` and the chat is a public `User` chat, call `routing_store::record_turn_outcome` with the bound provider and model and the counters. A failed write is logged and never fails the turn.
- Unit test: one row per turn (not per provider request, and none for a compaction-only request); no row when routing is off; no row for a private or non-`user` chat.

#### `crates/biorouter/src/grading/mod.rs` (Create)

- `GRADER_VERSION: u32 = 1`, `IDLE_MINUTES = 30`, `CYCLE_MINUTES = 10`.
- `digest(session_id, limit_tokens) -> String`: the content, order and cut rules in the technical plan.
- `grade(session_id)`: refuses unless the chat is a public `User` chat that is not an interview chat; computes the limit with `decision::service::usable_chunk` for the default decision model; asks the five-level `DecisionKind::Score` question through `decision::service::global()` on a `DecisionSession` built with `with_origin(DecisionOrigin::SessionGrade, session_id)`; maps the level probabilities to 0..1; computes attribution from `turn_outcomes`; writes through `routing_store::upsert_grade`.
- `spawn_grading_task()`: every `CYCLE_MINUTES`, returns early when routing is off or no decision model is configured, otherwise grades `sessions_due_for_grading`.
- Tests in `grading_tests.rs` (wired with `#[cfg(test)] #[path]`): digest order and cut rules at a small limit; the level-to-score formula; attribution majority and tie; a decision failure leaves `pending`.

#### `crates/biorouter-server/src/commands/agent.rs` (Modify)

- Call `grading::spawn_grading_task()` beside `live_catalog::spawn_refresher`. The task always starts and checks the setting each cycle, so turning routing on needs no restart.

#### `crates/biorouter/src/decision/types.rs` (Modify)

- Add `DecisionOrigin::SessionGrade`.

#### Decision history surfaces (Modify)

`SessionGrade` decisions are kept in the decisions log for audit and hidden from every chat-facing surface:

- `crates/biorouter/src/decision/log.rs`: `list`, `get`, and the source and turn-marker aggregates exclude the origin.
- `crates/biorouter-server/src/routes/decisions.rs`: `GET /sessions/{id}/decisions` and `/decisions/summary` exclude it; `/decisions/{decision_id}` answers not found for one.
- `crates/biorouter/src/session/session_manager.rs`: the session listing's `decision_count` excludes it.

A test per surface asserts a graded chat shows no grade decision.

#### `crates/biorouter-server/src/routes/routing.rs` (Create; phase 2 part)

- `PUT /routing/outcome/{session_id}/mark`, body `{ mark: "worked" | "partial" | "failed" | null }` → `{ effective_score }`. Needs user-action proof and asks `session_reach` before touching the chat; refuses a private or non-`user` chat with 409.
- `GET /routing/status` → `{ enabled, decision_model_configured, private_extension: Option<String>, agreement: { marked_with_grade, agreeing } }`. Daemon secret only.
- Every route answers 404 while routing is off, except `GET /routing/status`.
- Add the session-naming route to `session_reach`'s gated list so its census tests cover it.

#### `crates/biorouter-server/src/routes/mod.rs` and `crates/biorouter-server/src/openapi.rs` (Modify)

- Register `routing` and add its paths and schemas.

#### `ui/desktop/openapi.json`, `ui/desktop/src/api/*` (Regenerate)

- `just generate-openapi && cd ui/desktop && npm run generate-api`, after each phase that changes routes. No hand edits.

#### `ui/desktop/src/components/summary/` (Modify)

- In the chat summary card, when routing is on and the chat is a public `User` chat: "How did this go?" with Worked, Partly, Didn't work and Clear, calling the mark route with `userActionHeaders()`.

#### `ui/desktop/src/components/models/` (Modify)

- In the Decision models section: "Session grading uses this model" when routing is on, "Set a decision model to grade sessions" when none is set, and the agreement figure from `GET /routing/status` ("Grader agrees with your marks on 14 of 18 chats").

#### `crates/biorouter/tests/routing_privacy.rs` (Create; extended in phases 3 and 4)

- Uses `biorouter::keep_this_test_binary_off_the_os_credential_store!()` like every `tests/*.rs` of `biorouter`. Offline, with fake providers.
- Phase 2 assertions: a private chat gets no `turn_outcomes` rows and is never graded; a chat raised to private after grading leaves the neighbourhood; the mark route refuses a private chat.

### Phase 3: interview

#### `crates/biorouter/src/routing/interview.rs` (Create)

- `INTERVIEWER_PROMPT` and `CONDENSE_PROMPT` constants. The condensing prompt asks for at most 400 words under Goal, Data, Constraints, Deliverables and Tools, using only what the interview contains.
- `routing_blocked_by(config) -> Option<String>`: the name of the first extension enabled for new chats for which `privacy::extensions::is_registry_private` is true.
- `end_interview(session_id) -> Brief`: refuses unless the chat is public and its brief is `interviewing`; runs the condensing completion on the chat's bound provider; writes through `routing_store::set_brief_body`.

#### `crates/biorouter/src/routing/brief.rs` (Create)

- The `Brief` type and `brief_message(&Brief) -> Message`, the "Project brief" message built with `with_pinned()`.

#### `crates/biorouter-server/src/routes/agent.rs` (Modify)

- If the body of the `/agent/start` handler is inline, extract it into a function the routing routes can call with a provider and model, unchanged in behaviour. `/agent/start`'s request and response do not change.

#### `crates/biorouter-server/src/routes/routing.rs` (Modify; phase 3 part)

| Route | Request → response | Errors |
|---|---|---|
| `POST /routing/interview` | `{ provider, model }` → `{ session_id, brief_id }` | 409 non-public model; 409 private extension enabled (the sentence); 404 routing off |
| `POST /routing/interview/{session_id}/end` | → `Brief { brief_id, revision, body }` | 409 chat no longer public or not interviewing |
| `PUT /routing/brief/{brief_id}` | `{ body, revision }` → `Brief` | 409 stale revision |

All need user-action proof. The two routes that name a chat (directly, or through the brief's interview chat) ask `session_reach` and join its gated list. `POST /routing/interview` starts the chat through the extracted start function, appends the interviewer message (pinned, visible to the model and not shown in the transcript), and calls `create_interview_brief`.

#### `ui/desktop/src/components/routing/InterviewStart.tsx` (Create)

- "Start with an interview" with a public-only model menu (private models disabled with the reason), rendered by `Hub.tsx` when `GET /routing/status` says routing is on; disabled with the private-extension sentence when it names one. Opens the new chat in the normal chat view.

#### `ui/desktop/src/components/routing/BriefEditor.tsx` (Create)

- The brief in a textarea under its headings. Save calls `PUT /routing/brief/{id}`; Continue saves and opens the picker.

#### `ui/desktop/src/components/Hub.tsx` and `ui/desktop/src/components/BaseChat.tsx` (Modify)

- `Hub.tsx` renders `InterviewStart` when routing is on; nothing changes when it is off.
- `BaseChat.tsx` shows "End interview" in the chat header for a chat whose brief is `interviewing`, and "Open brief" once it is `briefed` or `linked`.

#### `crates/biorouter/tests/routing_privacy.rs` (Modify)

- Phase 3 assertions: a private interviewer is refused; a private extension blocks the interview; ending an interview chat that became private is refused.

### Phase 4: router

#### `crates/biorouter/src/routing/candidates.rs` (Create)

- `candidates() -> (Vec<Candidate>, Vec<Excluded>)` from `model_setup::status` rows and each provider's configured models, with the tier from `model_setup::preview::preview_axes`. Reasons: `PrivateTier`, `NotConfigured`, `SignedOut`.

#### `crates/biorouter/src/routing/rank.rs` (Create)

- `K = 2.0`, `P = 0.5`, `MIN_GRADED = 3`, `NEIGHBOURHOOD = 20`, `ROUTER_VERSION = 1`.
- `match_expression(brief_body) -> String`: de-duplicated terms, at most 200, escaped as `sanitize_fts_query` escapes, joined with OR.
- `rank(neighbourhood, candidates, default) -> Ranking`: the score, the top three sessions per model in rank order, and the recommendation rule with its ties and labels. A pure function with no database access.
- Tests in `rank_tests.rs` (wired with `#[cfg(test)] #[path]`):
  - with no sessions, every model scores 0.5 and the default is recommended with "Not enough history";
  - one session at 1.0 (0.667) does not beat twenty averaging 0.8 (0.773);
  - a model with two strong sessions is not recommended;
  - ties go to the default, then to the larger count;
  - a private default leaves nothing preselected;
  - a user mark changes the score of its session.

#### `crates/biorouter/src/routing/recommend.rs` (Create)

- `recommend(brief_id) -> Recommendation`: builds the match expression, reads the neighbourhood, ranks, writes the `recommendations` row, and returns it with `recommendation_id`.

#### `crates/biorouter-server/src/routes/routing.rs` (Modify; phase 4 part)

| Route | Request → response | Errors |
|---|---|---|
| `POST /routing/recommend` | `{ brief_id }` → `{ recommendation_id, recommended: { provider, model, reason } \| null, candidates: [{ provider, model, display_name, score, graded_count, top_sessions: [{ session_id, title, score }] }], excluded: [{ provider, model, reason }] }` | 409 brief not `briefed` |
| `POST /routing/choose` | `{ recommendation_id, provider, model }` → `{ session_id }` | 409 model not a public candidate; 409 brief already linked |

Both need user-action proof. `choose` starts the work chat through the extracted start function, appends `brief_message`, links the brief, and records the choice.

#### `ui/desktop/src/components/routing/ModelPicker.tsx` (Create)

- The modal described in the technical plan, fed by `POST /routing/recommend`, confirming through `POST /routing/choose`, then opening the work chat. It follows the shared control rules in [shared controls](../desktop-ui/shared-controls.md).

#### `ui/desktop/src/components/routing/ModelPicker.test.tsx` and `InterviewStart.test.tsx` (Create)

- Private models render disabled with the reason.
- A model with no history shows 0.50, never 0 or blank.
- The recommendation is preselected with its label, and nothing is preselected when `recommended` is null.
- Every request carries `userActionHeaders()`.

#### `crates/biorouter/tests/routing_privacy.rs` (Modify)

- Phase 4 assertions: a private chat's brief never enters the neighbourhood; `choose` refuses a private model.

### Documentation

#### `docs/model-routing/README.md` (Modify)

- Index this design and the deferred specialists design.

#### `docs/agent-loop/decision-models.md`, `docs/agent-loop/usage-limits.md` (Modify)

- `decision-models.md`: the `SessionGrade` origin, which model it uses, and its exclusion from chat history.
- `usage-limits.md`: grading is side usage billed to the graded chat.

#### `CLAUDE.md` (Modify)

- A short "Model routing" section: the four shared records and `routing_store.rs` as their only writer; interviews are ordinary `User` chats; public only; the one setting; the test commands.

#### `.github/workflows/rust.yml` (Verify only)

- No change. New integration binaries run in the offline step automatically through its exclusion table; confirm `routing_privacy` passes there.

### Verification plan

- **Build:** `cargo build`; `cd ui/desktop && npm run build`.
- **Tests, per phase:**
  - `cargo test -p biorouter --lib -- session::routing_store routing grading decision settings::`
  - `cargo test -p biorouter --test routing_privacy`
  - `cargo test -p biorouter-server --lib -- routes::routing routes::session_reach routes::decisions`
  - `cd ui/desktop && npx vitest run src/components/routing src/settings`
- **Lint:** `cargo fmt --check`; `./scripts/clippy-lint.sh`; `cd ui/desktop && npm run lint:check && npm run format:check`; `just check-everything` (which runs the retired-name guard).
- **Before grading ships:** a test that grading an idle chat does not move it in the sidebar (the open question on side usage).
- **Manual acceptance:** each critical user journey against real public providers and a configured decision model.
- **Routing value:** the query in [Measuring whether routing helps](#measuring-whether-routing-helps), read once both groups hold 50 graded chats.

## Related documentation

- [Model routing index](README.md): what else lives in this folder.
- [Specialists on Baseten](specialists-on-baseten.md): the deferred post-training design and the gates before it starts.
- [Privacy tiers](../security/privacy-tiers.md): Gate A, Gate H, session reach and the census tests this design keeps to.
- [Decision models](../agent-loop/decision-models.md): the service the session grader uses.
- [Usage limits](../agent-loop/usage-limits.md): how interview chats and grading are counted.
