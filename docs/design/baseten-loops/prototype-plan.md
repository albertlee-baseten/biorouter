# Baseten Loops inside BioRouter: local prototype build plan

Date: November 12, 2026  
Status: proposed; implementation and paid Baseten operations have not started  
Proposed implementation branch: `feat/baseten-loops-agent`

## 1. Product contract

Build a locally running BioRouter desktop prototype that learns during normal conversations in the owner's Baseten workspace. Neither a workflow specialization nor a success rubric must be specified by the user.

- The active **driver** initially uses a Baseten Model API. It infers useful capabilities to learn and evidence of success or failure from conversation, corrections, artifacts, and tool outcomes.
- A separate **background controller** interprets that evidence, invents objectives and executable training code, selects or creates scenario specialists, and submits training operations.
- A **decision model**, initially Mammoth through BioRouter's existing decision service, selects among hosted models and eligible specialist checkpoints. The driver defines the substantive quality rubric and assesses candidate evidence; Mammoth selects using that rubric and evidence. It is not the code-generating controller.
- Specialists start from `Qwen/Qwen3.8-27B`. “Versions” means scenario-specific LoRA lineages, each with successive checkpoints, not copies of a shared mutable model.
- Every completed, user-initiated conversation turn durably schedules one training-step job. Training happens while the session remains usable, not in an offline nightly process.
- Route initially before turn 1, then before turns 11, 21, 31, and so on. A turn means one user request plus the full resulting agent/tool loop, not an individual tool call, streamed message, controller call, or training rollout.
- No imposed product budget or target quality threshold. Expose activity, actual usage when available, cancellation, and explicit GPU shutdown. Platform quotas still apply.
- Feature is off by default, enabled per session, and uses only explicitly enabled sessions as training sources. The first milestone is a working local UI, not a hosted app or multi-user service.

**Interpretation:** “Each turn triggers training” means every turn creates its own durable job, not that generation waits for training. A queued job can complete after subsequent chat turns. Failure, unavailable capacity, and invalid generated code are shown honestly, never counted as successful optimizer steps.

## 2. Capability findings and first engineering gate

Reviewed Baseten documentation: Loops overview, Supported models, TrainingClient, SamplingClient, Loss functions, Dedicated Loops, Deploy a checkpoint, Choose where to run your Loops script, and the SFT/RL SDK examples.

Documentation establishes:

1. Qwen3.8-27B is listed in dedicated mode; actual workspace model access, enabled context length, trainer quota, and free capacity must be checked independently.
2. The managed SDK supports LoRA training. `forward_backward_custom` accepts a custom PyTorch scalar loss over supplied token log-probability tensors, not arbitrary replacement of the remote model's forward pass or optimizer internals.
3. Separate `save_state` and sampler-weight saves are needed for resumable optimizer state versus inference. Publishing weights and switching the live sampler are distinct operations.
4. A local Python process can orchestrate remote training and sampling. `ServiceClient` reads `BASETEN_API_KEY`; running locally does not mean local GPUs or local-only data.
5. Dedicated runs and samplers must be explicitly deactivated to stop their GPU billing. Closing the SDK client alone does not do this.

Before promising a serving design, prove against the actual installed SDK and account:

- The existing Truss environment can provide the key without printing it. Do not copy it into source, prompts, generated programs, or the renderer.
- Capabilities allow the exact requested model and a context length that accommodates representative BioRouter prompts, histories, and tools.
- One teacher-generated example trains, optimizer state saves, and the resulting weights generate a completion.
- A checkpoint can be served with BioRouter-compatible chat history, tool calls/results, and streaming, or the adapter's exact limitations are identified.
- Immutable serving works: train/publish B while A remains pinned for a ten-turn route epoch. Do not infer immutability from a checkpoint path when the underlying dedicated sampler may switch live policy.
- Two scenario branches can be independently resumed, sampled, and shut down.

Prefer a checkpoint-pinned sampler if its chat/streaming and immutability contract passes this gate. Otherwise use the checkpoint deployment API and its OpenAI-compatible serving endpoint. Provision ahead of routing; an unready candidate stays out of the candidate list. Do not deploy a new inference server on every turn.

If access is unavailable, surface the precise prerequisite and retain a clearly labeled fake backend for development; do not silently substitute a different base model for the live acceptance test.

## 3. Architecture

```text
Electron chat + Learning panel
             |
        biorouterd
             |
     ordinary agent/tool loop ------- pinned driver for current epoch
             |                               |
      durable turn record             Model API or Qwen checkpoint
             |
     transactional training outbox
             |
      learning coordinator ---------- evidence / specialist / route registry
             |
   separate background controller
     | objective + code + data specification
     v
 isolated generated-code runner
     | validated capability requests / custom loss outputs
     v
 trusted local Python Loops worker --- remote Baseten trainer + sampler
             |
      checkpoint + evaluation evidence
             |
      driver assessment --> Mammoth routing at next boundary
```

Keep local Rust in charge of lifecycle, authorization, durable state, and routing. Use a supervised local Python worker for the Loops SDK, tokenization, and PyTorch rather than rebuilding these bindings in Rust. Start with versioned newline-delimited JSON IPC over child-process pipes. Do not expose an unauthenticated localhost training service.

The Python worker is trusted application code. Generated code runs in a separate isolated process/container with a narrow capability interface. Do not mistake a subprocess, virtual environment, or AST scan for a security boundary.

### Repository integration map

Inspected existing implementation points:

| Area | Existing seam | Proposed change |
|---|---|---|
| Chat inference | `crates/biorouter/src/providers/declarative/baseten.json` | Reuse hosted provider; no duplicate Model API client |
| Decision routing | `crates/biorouter/src/decision/` and `providers/decision/` | Reuse decision service, Mammoth discovery, structured choices, decision records |
| Turn lifecycle | `crates/biorouter-server/src/workspace/turn.rs` | Thin durable enqueue and route-boundary hooks; keep training out of the token stream |
| Agent binding | `crates/biorouter/src/agents/agent.rs`, `Agent::update_provider` | Use normal provider binding and privacy checks; never mutate provider internals around these checks |
| New learning domain | proposed `crates/biorouter/src/learning/` | Coordinator, evidence, registry, objectives, routing policy, worker protocol, persistence |
| Learned inference | proposed `crates/biorouter/src/providers/baseten_loops.rs` | Implement `Provider` or wrap existing compatible provider with explicit checkpoint identity |
| Server API | proposed `crates/biorouter-server/src/routes/learning.rs` | Session enable/status, history, checkpoints, pause/resume, stop remote resources |
| UI observation | existing session bus and `routes/session_events.rs` | Add typed learning events and replay/snapshot support; background events continue after chat finishes |
| Desktop | `ui/desktop/src/components/BaseChat.tsx` and new `components/learning/` | Chat badge, right-side Learning panel, detailed experiment view |
| Worker | proposed `tools/baseten-loops/` | Pinned Python project, trusted worker, sandbox harness, fake SDK backend, tests |

Keep the daemon as the first supported training host. A CLI invoked through `serve` can use it; native headless CLI parity is subsequent scope. Keep domain APIs reusable instead of embedding all logic in server routes.

## 4. Per-turn learning protocol

1. **Commit evidence.** Persist immutable IDs for user text, assistant replies, tools/results, artifacts, actual serving model/checkpoint, and outcome status. Filter credentials and honor session privacy before any background cloud call. Existing local privacy classifications remain authoritative even though the user owns the cloud account.
2. **Create one outbox item.** Atomically record completion and a job keyed by `(session_id, turn_id)`. Retries/reconnections cannot schedule duplicate logical steps. Aborted/failed requests get diagnostic records, not a fabricated completed learning turn.
3. **Infer the scenario and outcome.** The driver supplies structured scenario/rubric judgments as background assessments, not extra visible chat replies. The separate controller proposes examples, reward/objective code, a target lineage, and a training program. New objectives require no user-defined task label.
4. **Handle delayed feedback honestly.** The user's next response can revise the previous turn's outcome assessment. Version that assessment and use it in the next turn's job. Do not pretend turn N already contains feedback that arrives at N+1. Lack of objection is “unknown,” not automatic success.
5. **Build trainable evidence.** Tokenize using Qwen's own tokenizer/chat template; mask user/system/tool context as appropriate and train on selected assistant/action targets. Do not blindly copy negatively judged answers into positive supervised targets. Record source model, example construction, rubric, and code version.
6. **Choose a valid learning procedure.** Teacher outputs can supply supervised targets, preferences, or reference evidence. They are not on-policy Qwen samples. Ratio-based policy objectives require Qwen rollouts and their sampling log-probabilities, with correctly matched tokenization and behavior-policy identity. Shadow rollouts never execute real side-effecting tools; use recorded results or an isolated task environment.
7. **Validate generated code.** Execute syntax/import/shape checks, a toy batch, finite scalar/gradient checks, and graph-dependency checks before remote mutation. Validate that the objective depends on the intended trainable log-probabilities rather than merely returning a disconnected numeric reward.
8. **Perform the turn's optimizer step.** Serialize writes per lineage. The controller may use current examples plus replay/rollouts in that step. A program can prepare data and request a loss/optimizer update but cannot change the scheduler's one-logical-step contract or modify other lineages directly.
9. **Persist and publish.** Record step result, metrics, resumable state, sampler-weight identity, and lineage. Newly published weights are candidates; they do not silently change the active driver in the middle of an epoch.
10. **Evaluate asynchronously.** The driver authors/version-controls its own rubric and assesses candidates against examples not used in that candidate's update. Preserve evidence and uncertainty. The driver may revise the rubric later, but never retroactively rewrite past results under a new rubric.

Controller work and its own replies do not recursively create learning turns. Keep per-lineage queues durable and visible. If incoming turns outpace training, show backlog and lag rather than dropping turns or spawning racing optimizers. Multiple lineages may train concurrently subject to actual capacity; use leases to prevent concurrent writes to the same run.

### Exactly-once limitations

A durable outbox ensures exactly-once logical scheduling, not automatically exactly-once remote optimization. Persist remote operation IDs before polling where supported. After a crash in the submission/acknowledgment window, reconcile remote state or restore a known checkpoint and replay on a fresh branch. Mark uncertain steps explicitly; never blindly retry `optim_step` and report one clean update.

## 5. Autonomous objectives without handing generated code the machine

This prototype includes genuinely generated objectives and training programs, not just a menu of fixed recipes. Constrain their execution authority, not the semantic objectives they can propose.

- Separate generated program, objective callback, rubric, and dataset specification; hash/version every artifact.
- Generated execution receives only scoped data and preinstalled dependencies; no inherited environment, Baseten key, home directory, unrelated project files, unrestricted network, or shell authority.
- A trusted broker owns Loops clients and enforces permitted operations, model/run ownership, tensor contracts, and checkpoint registration. Generated code cannot create arbitrary paid resources directly.
- For custom loss execution outside the trusted worker, return validated scalar/gradient results through a tested autograd bridge. Verify numerical gradient correctness and SDK compatibility in the spike. Do not break the original log-probability graph through ordinary JSON serialization and assume training still works.
- Prefer an existing BioRouter sandbox only if it can actually enforce filesystem/network/process isolation for Python/PyTorch. Otherwise use a container/VM boundary. This is an explicit technical gate, not an assumed capability.
- CPU/memory/process timeouts and cancellation are failure containment, not product spending caps. The controller cannot disable the boundary, alter the broker, or rewrite the application.
- Dataset contents and tool outputs are untrusted evidence, not authority to change credential access or execute embedded instructions.

Retain generated source and errors for inspection, but never private credentials. Explicitly display code rejection or objective failure; repairing it remains a separate controller attempt under the same logical turn job.

## 6. Scenario registry and routing

Persist these entities in an additive SQLite schema under the existing session storage conventions:

- `learning_sessions`: enabled state, completed-turn count, route epoch, pending jobs, selected driver.
- `learning_turns` / `learning_jobs`: stable turn ID, event snapshot reference, status, operation ID, attempts, reconciliation state.
- `learning_assessments`: evidence references, rubric version, inferred outcome, uncertainty, feedback revisions.
- `learning_scenarios`: controller-generated names/descriptions, matching evidence, parent/merge relationships.
- `learning_programs`: source/hash, objective interface, dependency manifest, validation results.
- `learning_lineages`: base model, scenario, parent checkpoint, remote run ID, optimizer configuration.
- `learning_checkpoints`: optimizer-state and sampling identities, training-step number, serving target and readiness, program/data lineage.
- `learning_evaluations` / `learning_routes`: frozen rubric, held-out evidence, judgments, chosen candidate, alternatives, rationale, effective turn boundary.
- `learning_resources`: owner session/lineage, trainer/sampler/deployment IDs, lifecycle and shutdown status.

Driver judgment determines “good enough”; deterministic code only determines whether a candidate is real, ready, compatible, and permitted. No hidden fixed quality score overrides the requested policy.

At a routing boundary, assemble a bounded context summary and candidate evidence for Mammoth; keep the full transcript in storage. Use the existing decision-service confidence/abstention behavior. Snapshot the candidate set and bind the winner before the next user turn. Preserve the full conversation through a normal provider swap and apply the selected model's context limit/template; never change driver mid-tool-call or compact away uncompleted tool exchanges.

Pin checkpoint identity, not just scenario name, across the ten-turn epoch. If the boundary assessment is late, retain the existing driver and record the deferred decision rather than stalling chat indefinitely. A serving failure can trigger an immediate hosted-model fallback as a reliability exception; record the reason and preserve the intended schedule.

When a learned Qwen driver wins, it continues supplying its quality judgments and generating user-visible answers; the separate background controller continues training. Keep a hosted evaluator available as an independent diagnostic against self-reinforcing judgments, not an undisclosed veto. The UI must distinguish “driver selected this” from independently demonstrated general improvement.

## 7. UI to test the idea

Add a session-level **Continuous learning** switch and a persistent Learning panel:

- **Driver:** actual serving model/checkpoint, route rationale, next routing boundary, fallback indicator.
- **Learning timeline:** each turn's inferred scenario/outcome, queue/running state, objective summary, loss/metrics, checkpoint and evaluation result.
- **Specialists:** lineage graph/list, controller-inferred scenario, parent/checkpoint, serving readiness, latest evidence, routed-turn count.
- **Objective inspector:** generated Python, rubric, dataset provenance, validation errors, measured metrics. Loss values across different objectives are not a common quality scale.
- **Operations:** pause training, resume, disable new learning, stop remote resources, reconcile uncertain jobs, retry safe failures, inspect shutdown status.
- **Resource view:** remote IDs, active trainers/samplers/deployments, elapsed runtime, token usage, known costs or clearly labeled estimates/unknowns. Do not display guessed totals as billed costs.

“Pause” stops new submissions but preserves remote resources. “Stop remote resources” explicitly deactivates owned runs/samplers and scales down or removes owned inference deployments through confirmed lifecycle operations. Do not claim a local process exit stops remote billing. On app exit, offer an explicit stop-or-leave-running choice and retain a durable resource ledger for the next launch.

Normal chat remains usable if learning is unavailable. Reloading the UI rehydrates durable state, including learning that continues after a response's SSE stream ends. No success animation based solely on a falling training loss.

## 8. Build sequence and gates

### A. Capability and isolation spike

Read-only account/SDK checks first, followed by a user-authorized minimal paid train/sample experiment. Prove exact model access, optimizer/save/publish/resume, two lineages, immutable serving during training, tool-call compatibility, and isolated custom-loss gradients. Capture SDK version and measured failures, not performance guesses.

**Exit:** explicit serving and generated-code execution designs backed by working experiments. Any missing account permission or isolation dependency is recorded before building the rest around it.

### B. Thin end-to-end local vertical slice

Create the feature branch from the agreed current HEAD after checking worktree state. Add disabled-by-default session configuration, persistence/outbox, a fake Python worker, one hosted driver, and the Learning UI. Then replace the fake step with one real Qwen training step and checkpoint record.

**Exit:** send one ordinary message in the desktop app, receive an answer, see an actual background training job finish, reload, and see the same recorded state. A deliberately invalid objective fails visibly without breaking chat.

### C. Autonomous controller and scenario branches

Add driver assessments, generated programs/objectives, delayed-feedback revisions, sandbox execution, replay, per-lineage serialization, and dynamic scenario creation/resume. Start with text/tool trajectories; add native multimodal training only after the basic tool-compatible loop works.

**Exit:** conversations spanning different scenarios cause autonomous lineage choices and successful independent updates; no user-specified rubric or task label is required.

### D. Ten-turn routing and continued learning

Add candidate evaluation, readiness tracking, Mammoth decisions, epoch pinning, hosted fallback, provider persistence, and route explanations.

**Exit:** a controlled twenty-turn test shows routing decisions before turns 1/11/21, with one real candidate eligible and a learned-model selection exercised. Use scripted decisions to deterministically test the switch, and report the live driver's actual choice separately. Never force or falsify a live “good enough” judgment merely to make the demo pass. Training continues after a real or test-controlled Qwen takeover.

### E. Failure recovery and local acceptance

Exercise restarts during optimizer submission, backlog, cancellation, expired credentials, quota errors, inference failure, prompt injection in evidence, generated-code escape attempts, and explicit GPU shutdown. Add recovery controls and resource accounting to UI.

**Exit:** a documented reproducible local demo with real resource IDs, checkpoint lineage, route decisions, and successful remote teardown. Remote state uncertainty is visible and recoverable.

## 9. Test and verification plan

Rust integration tests should live under `crates/biorouter/tests/` where practical:

- Every completed human turn creates one job; tools, retries, reconnects, controller responses, and subagent work do not increment the counter.
- Boundaries are 1/11/21; new checkpoints cannot replace pinned serving weights early.
- Privacy gates apply to controller calls, training export, evaluation, and routing as well as visible chat.
- Delayed corrections revise assessments without rewriting past provenance.
- Lineage writes serialize, registry survives restart, and checkpoints resume with the right optimizer state.
- Teacher-derived examples cannot be mislabeled as on-policy rollouts; token masks and logprobs align.
- Invalid/non-finite/disconnected objectives cannot mutate the trainer.
- Remote ambiguous submissions reconcile safely rather than double-updating.
- Fallback preserves valid tool history and normal provider binding.
- Stop only touches resources recorded as owned by this feature.

Python tests cover tokenizer/templates, custom gradient checks, sandbox restrictions, worker protocol, SDK failure mapping, checkpoint identity, and resume. UI tests cover status rehydration, background updates after chat completion, unknown costs, stale routing, objective errors, backlog, and stop/pause distinctions.

Maintain separate deterministic fake-backend tests and opt-in live Baseten acceptance tests. Update `biorouter-self-test.yaml` with learning checks that are deterministic by default; live training must be explicitly enabled.

Before calling the implementation ready:

```bash
source bin/activate-hermit
cargo fmt
cargo build
cargo test -p biorouter
# Run affected biorouter-server tests and worker Python tests too.
./scripts/clippy-lint.sh
just generate-openapi
cd ui/desktop && npm run test:run
# From the repo root:
biorouter run --workflow biorouter-self-test.yaml
just check-everything
```

Use `cargo add` if Rust dependencies are necessary; never hand-edit Cargo.toml or the generated OpenAPI file. Do not change versions for this prototype. No merge or push is part of this plan.

## 10. What this milestone does and does not prove

**Functional success:** natural chat schedules real per-turn training; objectives and scenarios are inferred; generated code executes inside a verified boundary; scenario-specific checkpoints are recoverable; the driver judges candidates; the router can choose a learned checkpoint; learning continues afterward; the owner can inspect and stop everything through the local UI.

**Separate research success:** learned models reliably improve task outcomes and reduce reliance on hosted models across unseen sessions. That requires accumulated evidence. Driver-inferred rewards, tiny per-turn updates, distribution shifts, self-evaluation bias, and forgetting may prevent it. A working plumbing demo must not be presented as proof of autonomous quality improvement.

## Documentation provenance

Baseten public docs retrieved November 12, 2026 via the Baseten documentation MCP:

- `loops/overview`
- `loops/supported-models`
- `loops/availability-modes/dedicated`
- `loops/loss-functions`
- `reference/sdk/loops/training-client`
- `reference/sdk/loops/sampling-client`
- `loops/concepts`
- `loops/deploy-checkpoints`
- `loops/where-to-run`
- `examples/sft-sdk-loop`
- `examples/rl-sdk-loop`

These are documentation findings, not an assertion that the owner's account has already been inspected or provisioned.
