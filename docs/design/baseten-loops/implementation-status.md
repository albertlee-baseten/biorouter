# Implementation status

> **What this is.** Where the Baseten Loops continuous-learning prototype stands against
> [`prototype-plan.md`](prototype-plan.md): what runs, what is simulated, and how to demo it.
> **Status:** Current (2026-11-13). Branch `feat/baseten-loops-agent`, uncommitted.
> **Audience:** Engineers continuing the prototype, and anyone running the demo.

## Summary

The plan's milestone B ("thin end-to-end local vertical slice") now works with a **simulated
training backend**. You can turn learning on for a chat in the desktop app and send a message.
The finished turn becomes a durable job, the chat's own model assesses it and writes an
objective, and that objective really runs in the Docker isolation container. The step then
lands as a checkpoint record, all visible in a Learning panel that survives a reload. A
deliberately invalid objective fails visibly without affecting chat.

What is simulated, and therefore **not** a claim of training: no Baseten trainer is called,
the batch uses a stand-in tokenizer and stand-in log-probabilities instead of Qwen's, and
checkpoints are local ids with no weights behind them. Every surface says "Simulated (local)".

## What runs

| Piece | Where | Notes |
|---|---|---|
| Durable outbox and evidence | `crates/biorouter/src/learning/mod.rs` | One job per completed, user-driven turn (`TurnKind::Interactive`, no terminal error, not cancelled), keyed by the server turn id. The job stores an evidence snapshot (role, text capped at 4 KB, tool names) and the model that served the turn. |
| Turn hook | `crates/biorouter-server/src/workspace/turn.rs` (`finish_turn` → `spawn_learning_record`) | Detached from the turn, so it never delays `TurnFinished`. A no-op unless the chat opted in. |
| Driver assessment | `learning/assessment.rs` | The provider that served the turn returns JSON with scenario, rubric, outcome, a revision of the previous turn's outcome, and objective code. No new privacy crossing: it is the same model on the same content. On any failure a keyword heuristic stands in, labelled `heuristic` with a note. It never claims an outcome. |
| Delayed feedback | `learning_outcome_revisions` | A later turn's revision appends a version; nothing is rewritten. The panel shows "revised by a later turn". |
| Coordinator | `learning/coordinator.rs`, started by `biorouterd agent` | One step at a time per daemon. It claims a job only once its assessment has landed. Jobs left `running` by a crash become `uncertain` at start-up and are never replayed. An assessment missing after 150 s is replaced by the heuristic. |
| Worker | `tools/baseten-loops/worker.py` | NDJSON v1. Started with `python -I` and an empty environment plus `PATH`/`HOME`/`DOCKER_*`, so no API key is inherited. |
| Objective isolation | `tools/baseten-loops/sandbox.py` (existing) | The generated objective runs in the no-network, read-only, non-root container. Gradients are validated on the host before anything is recorded. |
| Lineages and checkpoints | `learning_lineages`, `learning_checkpoints` | A scenario maps to lineage `lin-<scenario>`; each success adds one step and checkpoint. `serving_ready` is always false for simulated checkpoints. |
| Routing | `LearningStore::decide_route` | Decided before turn 1 (when learning is turned on) and before turns 11, 21, ... The hosted driver is kept **by rule** while no specialist can serve, and the rationale says the decision model was not consulted. |
| HTTP | `crates/biorouter-server/src/routes/learning.rs` | `GET/PUT /sessions/{id}/learning`, `POST …/learning/actions`. All three ask `session_reach` first. Writes also need the person's user-action proof, and a subagent chat is refused. |
| Desktop | `ui/desktop/src/components/learning/` | A Brain button in the chat header (an accent dot while a step is queued or running) opens a right-side sheet: the opt-in and pause switches, backend notes, counts, driver and next routing turn, a timeline whose rows expand to the assessment, revisions, generated objective, metrics, stages and checkpoint, the specialists, and the operations. |

Operations in the panel: **Retry failed steps** (only steps that failed before anything could
train), **Reconcile uncertain steps** (settles them as failed, never replays), **Invalid
objective on next step** (test control), and **Stop remote resources**. The simulated backend
owns none, and the action says so rather than pretending.

## How to demo

Prerequisites: Docker running, the isolation image, and the worker environment.

```bash
uv sync --locked --project tools/baseten-loops --python 3.12
docker build -t biorouter-loops-objectives:dev -f tools/baseten-loops/Dockerfile.objectives tools/baseten-loops
source bin/activate-hermit && just run-dev
```

1. Open a chat and click the Brain button in the chat header. Turn on **Learn from this chat**.
   The driver section shows the routing decision for turns 1 to 10.
2. Send an ordinary request. When the reply finishes, the turn appears as **Queued**. It moves
   to **Running** once the driver's assessment lands, then **Trained** within a few seconds.
   Expand it to see the inferred scenario, outcome, generated objective, stages and checkpoint.
3. Reply with feedback ("that was wrong"). The new turn's assessment can revise the previous
   turn's outcome, which shows as a second version.
4. Switch on **Invalid objective on next step** and send another message. That step fails with
   "Objective rejected: … disconnected from trainable log-probabilities", and chat is unaffected.
   **Retry failed steps** requeues it with the driver's real objective.
5. Reload the window (or restart the app). The panel shows the same state, read from the store.

The assessment costs one extra call to the chat's own model per turn. Nothing else is billed.

## Verification (2026-11-13)

- `cargo test -p biorouter --test learning_queue`: 15 passed (11 original, 4 new pipeline tests).
- `cargo test -p biorouter --lib learning::`: 4 passed.
- `BIOROUTER_PATH_ROOT=$(mktemp -d) cargo test -p biorouter --test learning_worker_live -- --ignored`:
  1 passed in 3.8 s, through the real worker and the real container. Ignored by default, so CI's
  offline integration run skips it.
- `cargo test -p biorouter-server --lib -- workspace::turn routes::session_reach routes::learning openapi`:
  109 passed.
- `./scripts/clippy-lint.sh`: passed, including the baseline checks.
- Python: 31 passed, 4 Docker-gated skipped. With `BIOROUTER_TEST_OBJECTIVE_DOCKER=1`, the
  worker's real-container test also passed.
- Desktop: `npm run lint:check` passed. The 6 new tests in `components/learning/` passed, as did
  73 related suites (1206 tests: BaseChat, summary, style and source guards).
- A real `biorouterd` on the end-to-end store was checked over HTTP:
  - The GET rehydrated both steps.
  - A PUT without the user-action proof got a 403 with the refusal sentence.
  - `retry_failed` requeued the rejected step, and the daemon's own coordinator trained it
    (lineage step 2).
- `just check-openapi-schema` fails only because the regenerated spec is not committed yet. The
  diff is purely additive: 16 schemas and 2 paths.

Not verified: the panel has not been inspected in the running Electron app (layout in all
three theme families, light and dark), and no live driver assessment has run through the
desktop. The driver path is covered by unit tests of its parser, not by a recorded model answer.

## Not implemented, still required by the plan

- A live backend: a long-lived worker that owns a Baseten run per lineage, real Qwen
  tokenization and masks, `forward_backward_custom` through the existing gradient bridge,
  `save_state`, and remote-ID persistence before polling. `probe.py` proves the SDK calls;
  none of it is wired to the coordinator.
- A durable remote-resource ledger, real Stop, and the exit-time stop-or-leave choice.
- Immutable checkpoint serving and a Loops chat provider. Until then no specialist can be
  routed to, so routing is rule-only and Mammoth is never consulted.
- Independent branches and two-lineage capacity checks.
- Privacy for a live backend: a private chat must not reach a public trainer. Today nothing
  leaves the machine except the driver call, which uses the chat's own model.
- Typed learning events on the session bus. The panel polls: every 1.5 s while open, every 3 s
  while a step is in flight, and once when a turn ends.
- Native CLI parity and a packaged worker (dev builds find `tools/baseten-loops` beside the crates).

## Related documentation

- [`prototype-plan.md`](prototype-plan.md): the plan this status is measured against.
- [`access-preflight.md`](access-preflight.md): account checks and the paid probe results.
- [`tools/baseten-loops/README.md`](../../../tools/baseten-loops/README.md): the worker, the
  isolation image and the probe.
