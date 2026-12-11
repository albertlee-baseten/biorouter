# Specialists on Baseten (deferred)

> **What this is.** The deferred design for post-trained "specialist" models: fine-tuned with Baseten Loops on the user's own public sessions, served on Baseten dedicated inference, and offered by the model router beside general models.
> **Status:** Deferred, 2026-12-10. Split out of the interview-routing design after review. Not to be implemented until the gates below are met; it then needs its own full design and review.
> **Audience:** whoever picks this up after [interview routing](interview-routing.md) ships.

A prototype of the person-facing flow, with simulated training, is described in [specialists-prototype.md](specialists-prototype.md). It does not meet or replace the gates below.

Author: Albert Lee.

## Why it was deferred

The review of the combined design found that specialists depend on things that do not exist yet:

- **Graded history.** Choosing training sessions and judging a new version both need many graded public sessions, which one user accumulates over months.
- **A checked grader.** The same score would select training data, judge replays and rank models. It has to be shown to agree with the user first.
- **Baseten's contract.** Most of the Baseten behaviour the design relied on was unverified: LoRA training for the base model, how a LoRA is served, the promotion API, promoting a scaled-to-zero deployment, cold-start time, the Sandboxes API and key scoping.

The specialist part was also about half the implementation and held the review's only security Blocker (below).

## Gates before design work restarts

1. **Routing shows value.** The routing-value check in [interview routing](interview-routing.md#measuring-whether-routing-helps) reads a higher mean effective score for routed chats than the baseline, with at least 50 graded chats in each group.
2. **The grader is trustworthy.** On at least 20 chats the user marked, the grader agrees within 0.25 on at least 70% of them.
3. **The Baseten spike is done**, and its findings are recorded as an API contract: Loops support and `max_seq_len` for the chosen base model; tool-call formatting and loss masking; run control; how a LoRA deployment is served and billed; the promotion API; cold-start time; scale-to-zero billing; the Sandboxes API and its network policy; whether keys can be scoped to inference on one deployment; and a way to read real GPU spend.

## Decisions already made

These were decided during the combined design and carry forward unless the restart revisits them:

- **Served on Baseten dedicated inference**, so specialists are public tier only and never serve private chats.
- **One Baseten model per specialist.** Each training run produces an immutable deployment, and an update promotes it to production.
- **A chat pins its version when it binds.** A reopened chat offers "Move to newest" and never changes version silently.
- **Scale to zero after an idle window** of at least 30 minutes.
- **Training runs Baseten's Loops cookbook** (`loops check`, then `loops run`) through `uv`, rather than a BioRouter training loop.
- **Served by extending the declarative Baseten provider** with `specialist:<id>@<version>` names sent to the pinned deployment URL.
- **SFT only**, no DPO, until something detects user corrections.
- **Before going live:** a hands-on trial, plus replay of generated scenarios with the real BioRouter CLI in Baseten Sandboxes.
- **Deleting a specialist** removes its Baseten artefacts and keeps registry tombstones and its chats.

## Constraints the restart must meet

From the review of the combined design:

- **No management key inside a replay sandbox.** The agent under test has a shell and can read any file the sandbox holds, so one `BASETEN_API_KEY` with deploy, promote and delete rights cannot be written there. Replay stays off until the spike confirms an inference-only key scoped to the candidate and base deployments, minted per replay and revoked when the sandbox is deleted. If no such key exists, drop replay and judge versions by held-out validation loss plus trial chats.
- **Budget in the request path.** A request to a scaled-to-zero deployment wakes it without passing an activation call, so the GPU budget must be checked where the provider sends requests. Active time must be measured from Baseten, not estimated from start events, and Baseten workspace budget enforcement should be the backstop.
- **Train on raw turns first.** Rewriting turns with a generator model can make tool calls disagree with the verbatim results that follow, and it teaches the generator's output rather than the user's. Start with the selected turns as they were, and set a minimum session and row count before a run is allowed.
- **Replay does not use the grader that selected the training data**, or the specialist is judged by the same preferences it was trained toward.
- **Pin `uv` inputs.** Pin the cookbook version and lock file, describe how Python 3.12+ and `uv` are provisioned, and sweep a crashed run's key file at the next start.
- **Specialist names survive the model catalog.** Append specialist entries after the live catalog merge in `register_declarative_providers`, and call `providers::refresh_custom_providers()` after each promote, rollback and delete; otherwise the catalog merge drops them.
- **Define the serving prompt.** Training rows and serving must use the same system prompt and tool set, sized to the trained `max_seq_len`, and the context window for `specialist:` names must be set.
- **Define retired versions.** A chat pinned to a version that was deactivated must open with a clear state and a "Move to newest" action.
- **Older binaries.** An older Baseten provider would send `specialist:` names to the Model APIs host; the downgrade notes must say so.

## Related documentation

- [Interview routing](interview-routing.md): the v1 design whose router and grading this would extend.
- [Specialists prototype](specialists-prototype.md): the page and routes built ahead of these gates, with simulated training.
- [Model routing index](README.md): what else lives in this folder.
- [Baseten provider](../providers/baseten.md): the provider specialists would be served through.
- [Privacy tiers](../security/privacy-tiers.md): why specialists are public tier only.
