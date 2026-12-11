# Specialists prototype

> **What this is.** What the Specialists page and the `/specialists` routes do in this build, what is simulated, and how to demo the flow.
> **Status:** Current (prototype), 2026-12-10. Branch `feat/specialists`, off `docs/model-routing`. Training is **simulated**; nothing is sent to Baseten.
> **Audience:** developers working on model routing and specialists, and anyone running the demo.

[Specialists on Baseten](specialists-on-baseten.md) defers post-trained specialists until routing and grading have produced enough history. This prototype builds the person-facing half ahead of those gates, so the flow can be seen and argued about with no training data and no Baseten spend. The flow: create a specialist, assign the chats it learns from, train a version, and watch the run. It follows that design's decisions where they apply (public chats only, one immutable version per run, raw turns, SFT only), and stops where its gates begin.

## What runs

| Piece | Where | Real or simulated |
|---|---|---|
| Registry | `crates/biorouter/src/specialists/mod.rs`, `<data dir>/specialists/registry.json` | Real. One JSON document, written atomically on every change. A run in flight when the daemon stops becomes **Interrupted** at the next start and is never resumed. |
| Chat assignment | `PUT /specialists/{id}/chats` | Real, with the privacy checks below. |
| Training data | `specialists/dataset.rs`, `<data dir>/specialists/<id>/v<n>/train.jsonl` | Real. Each row is OpenAI chat format (`{"messages": [...]}`), produced by the same `format_messages` the OpenAI-compatible providers send. Rows hold whole turns of one chat that fit `max_seq_len`; a longer chat is split at the person's turns. Messages the model never saw, thinking, notifications and images are left out. |
| Run description | `<data dir>/specialists/<id>/v<n>/loops-job.json` | Real file, describing the Loops SFT run the version stands in for: base model, LoRA rank, learning rate, epochs, batch size, `max_seq_len`, planned steps. Marked `"backend": "simulated"`. Nothing reads it yet. |
| Training | `specialists/trainer.rs` | **Simulated.** Walks Data, Train, Save and Deploy, and records a deterministic falling loss curve, one point per planned step. No model is trained, and the checkpoint is a `simulated://` id with no weights behind it. |
| Serving | `specialists/serving.rs`, `POST /specialists/{id}/versions/{v}/chat` | **Stand-in.** **Chat with v<n>** starts an ordinary chat on the person's current model and freezes a system-prompt block onto it: the specialist's name and purpose, a line saying it is a stand-in, and up to six example exchanges (a request and the final reply) taken round-robin from the version's training chats. The block is stored in the chat's `extension_data` (`specialist.v1`) and added on every turn by `prepare_turn`. The chat starts with no extensions, because with the web and shell tools the stand-in researched instead of answering the way its examples do; the person can turn extensions on from the composer. The chat shows a "Specialist {name} v{n}" line above the transcript, or above the composer before the first message. The model name `specialist:<id>@v<n>` is still not a provider model. |
| Desktop | `ui/desktop/src/components/specialists/` | The Specialists page, under the sidebar's Components after Models. |

## Privacy

Specialists train and run on Baseten, a public host, so the prototype enforces the rule the real backend will need:

- **Only public chats can be assigned.** `admit_chats` asks `session_reach` for each newly assigned chat, then refuses a private chat (409, naming it) and anything that is not a chat the person had (sub-agent, scheduled, hidden).
- **The tier is checked again when a run freezes its chats.** A chat that became private after it was assigned is left out of the dataset and named in the version's `excluded` list. The classification is a ratchet, so this second check is the one that matters.
- **Reads redact.** A chat that became private shows as "Private chat", with no name, size or date, to a caller without the user-action proof (`HttpCaller::lists_session`).
- **Every write needs the user-action proof:** create, rename, delete, assign, train and stop. A model holding only the daemon secret gets a 403.

- **Serving rechecks too.** Example exchanges come only from training chats that are still public, ordinary chats; a chat made private since training contributes nothing. The examples are copied into the new chat when it starts, so they travel with it (export, sharing) as part of its record. Starting needs the proof and `session_reach` on the new chat, and only an empty chat can be bound.

The routes are counted in `crates/biorouter/tests/privacy_guard_wiring.rs` (`session_reach`, `http_caller`, `lists_session`).

## How to demo

Walked through end to end in the dev GUI on 2026-12-11, against local Qwen3.8 27B on Ollama.

**Before you start**

- Have a chat model set up (**Models**). Chatting with a version uses the model new chats use, and on a fresh profile with nothing set up the app sends you to Models.
- Have two or three ordinary public chats that show the kind of answer you want, for example short variant calls that name their ACMG criteria. Any model can have written them. A chat run on a private model, such as a local one, is private and cannot be assigned.
- Launch with `BIOROUTER_SPECIALIST_SIM_STEP_MS=60` so a run takes a few seconds; the default is 220 ms per step (about 5 to 30 seconds): `source bin/activate-hermit && BIOROUTER_SPECIALIST_SIM_STEP_MS=60 just run-dev`. To keep the demo off your real chats, also set `BIOROUTER_PATH_ROOT` to a throwaway folder.

**Steps**

1. Open **Components → Specialists**, then **New specialist**. Name it and say what it is for.
2. **Assign chats…**: private chats are listed but cannot be checked. Under three chats, a note says the data is too thin to mean much, but training is allowed.
3. **Train new version**: the run shows its stages, step count and loss curve, then **Ready** with the model name to copy. **Stop run** settles it as Stopped.
4. **Chat with v1** opens a new chat. "Specialist {name} v1" shows above the composer, and above the transcript once the chat has messages; its info tip says the chat is a stand-in.
5. Ask one short question like the training chats. The reply follows their shape (on Qwen3.8 27B, a verdict and the criteria in one line, about 2.5 minutes for a cold first reply).
6. Optional: open an older Ready version's row for its own **Chat with v<n>**, or make an assigned chat private (send it a message on a private model) and train again: the new version names it as left out.

The training rows are in `~/.local/share/biorouter/specialists/<id>/v<n>/train.jsonl` (the data directory on macOS and Linux).

**What to say about it**

- **The answer is not checked.** The stand-in copies the examples' style; it does not know more than the model under it. In the walkthrough it called MLH1 c.1852_1854del, a 3-bp in-frame deletion, a frameshift and applied PVS1. Use a question whose answer you have checked, or present the reply as the style a specialist learns rather than a correct call.
- **It starts with no extensions.** With the web and shell tools, the stand-in spent minutes researching ClinVar and filled its context window instead of answering. You can turn extensions on from the composer, but expect that behaviour if you do.
- **On a local model the chat becomes private.** The examples move from public chats into a private one, which is the safe direction.
- **Nothing is trained or deployed.** Training is simulated and the model name `specialist:<id>@v<n>` is not a model any provider serves.

## What is still needed for a real run

In the order the [deferred design](specialists-on-baseten.md#gates-before-design-work-restarts) gates them:

- **The Baseten spike**: the Loops SFT contract for `Qwen/Qwen3.8-27B` (`max_seq_len`, tool-call formatting and loss masking), and how a LoRA deployment is served, promoted and billed. The `baseten_loops` backend is declared and refused until then.
- **A live trainer** that submits `loops-job.json` plus `train.jsonl` through the pinned `uv` cookbook, records remote ids before polling, and stops remote resources on Stop.
- **The serving prompt**: training rows and serving must share one system prompt and tool set. Today's rows carry no system message.
- **Serving**: `specialist:<id>@v<n>` names in the declarative Baseten provider, appended after the live catalog merge, with a pinned version per chat. The stand-in's binding (`specialist.v1` on the chat) already pins the version, so a real backend replaces the prompt block with a provider bind.
- **Data gates**: a minimum chat and row count before a live run, and selection by graded outcome once [interview routing](interview-routing.md) grades sessions.

## Tests

- `cargo test -p biorouter --lib specialists::`: the registry, dataset splitting and the simulated curve.
- `cargo test -p biorouter --test specialists_pipeline`: a version end to end on real session storage, including private, empty and deleted chats being left out, Stop, and binding a chat to a Ready version (a chat made private since training gives no examples; a chat with messages cannot be bound).
- `cargo test -p biorouter --test privacy_guard_wiring`: the route's gate counts.
- `cd ui/desktop && npx vitest run src/components/specialists src/components/BioRouterSidebar/AppSidebar.test.tsx`.

## Related documentation

- [Specialists on Baseten](specialists-on-baseten.md): the deferred design this prototype previews, and its gates.
- [Interview routing](interview-routing.md): the grading and routing that will choose training chats and offer specialists.
- [Privacy tiers](../security/privacy-tiers.md): why only public chats may train a specialist.
- [Baseten provider](../providers/baseten.md): the provider specialists would be served through.
