# Model routing

This folder covers how BioRouter helps choose the model a piece of work runs on:

- an optional pre-chat interview that produces a project brief;
- a session grader that scores finished public chats, with the user's own mark taking precedence;
- a router that ranks configured public models against the graded outcomes of chats with similar briefs;
- later, post-trained specialist models built from the user's own public sessions (deferred; a prototype of the flow with simulated training exists).

Everything here is a proposal except the specialists prototype, whose training is simulated. Read it before changing how a chat's first model is chosen or how sessions are graded. For the privacy rules that limit all of it, read [`docs/security/privacy-tiers.md`](../security/privacy-tiers.md).

| File | What it covers |
|---|---|
| [interview-routing.md](interview-routing.md) | The v1 design: interview and brief, session grading, router and picker, and the phased implementation plan. Status: Proposed. |
| [specialists-on-baseten.md](specialists-on-baseten.md) | Post-trained specialists on Baseten: why they were deferred, the gates before work restarts, and the constraints the restart must meet. Status: Deferred. |
| [specialists-prototype.md](specialists-prototype.md) | The Specialists page built ahead of those gates: create a specialist, assign public chats, and train a version on a simulated backend. Status: Current (prototype). |

## Related documentation

- [Privacy tiers](../security/privacy-tiers.md): why v1 is public-tier only.
- [Decision models](../agent-loop/decision-models.md): the service the session grader is built on.
- [Baseten provider](../providers/baseten.md): the provider specialists would be served through.
