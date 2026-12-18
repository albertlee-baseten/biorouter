# Baseten access preflight

Verified November 12, 2026 using read-only commands launched inside `conda run -n truss_env`. No inference requests, training runs, sampler creation, or GPU provisioning were performed.

## Verified

- `BASETEN_API_KEY` is present in the Truss environment; its value was not printed or saved.
- Baseten CLI version: `1.3.0`; authentication uses the environment API key.
- An authenticated organization lookup resolves to **Albert Lee Workspace**.
- The Model API catalog is accessible and returns 22 entries, including `decision-models/baseten-mammoth-27b-latest`.
- Both `loops/capabilities?use_case=sft` and `loops/capabilities?use_case=rl` succeed.
- Both capability responses list `Qwen/Qwen3.8-27B` with `enabled: true`, `serverless: false`, `max_enabled_seq_len: 131072`, and `max_seq_len: 262144`.

## Local dependencies

The existing Truss environment reports Python `3.14.6`, Truss `0.18.17`, and PyTorch `2.12.1`. The `baseten-loops` distribution is not installed in that environment. Establish a project-scoped worker environment and verify SDK/PyTorch/Python compatibility during implementation; do not mutate the shared Truss environment unnecessarily.

## Not yet verified

- Paid Model API or Mammoth inference permission and successful responses.
- Actual trainer quota, GPU availability, successful model provisioning, or training/sampling round trip.
- Custom-loss gradient execution inside the proposed isolation boundary.
- Checkpoint-pinned chat/tool/streaming behavior while a different checkpoint trains.

Catalog visibility and enabled capabilities are prerequisites, not proof of runtime inference or trainer availability. The next live verification is a minimal paid train/save/sample/resume/stop experiment with recorded remote resource ownership and explicit teardown.

## Execution note

Initial sandboxed requests could not resolve the Baseten API host. Repeating the read-only checks with approved network access succeeded. This was not an authentication failure.

## Implementation-time live checks

After approval to begin implementation, the following **paid** checks were performed:

- Hosted chat inference: `openai/gpt-oss-120b` returned HTTP 200 and `READY` for a synthetic prompt.
- Mammoth inference: the existing BioRouter System One format (`type: noul`, `instructions`) returned HTTP 200 with a probability. An earlier ad hoc probe with the wrong question format returned 422; this was a probe error, not an access failure.
- First Loops probe: a Qwen3.8-27B trainer became ready, then local tokenization failed before training because Transformers returned a `BatchEncoding` by default. The run was deactivated and confirmed inactive.
- The corrected probe explicitly sets `return_dict=False`. It completed `forward_backward`, one `optim_step`, `save_state`, sampling from published adapter weights, and `load_state_with_optimizer`. The generated completion was `ready<|im_end|>`. Its run and paired sampler were deactivated and confirmed inactive.

The isolated project environment pins Python 3.12 and `baseten-loops==0.35.0`; the shared Truss environment was not modified. The dedicated paired sampling client's `checkpoint_path` was `None` even after publishing. Do not use that property as proof of immutable epoch pinning; explicit checkpoint metadata and a standalone checkpoint sampler/deployment still need verification.

Raw probe reports remain in the git-ignored `tools/baseten-loops/.runs/` directory. They are operational evidence, not a model-quality benchmark. No real user conversation was submitted to these probes.
