"""Trusted local learning worker: one training step per process, NDJSON v1.

The daemon writes one request line to stdin; the worker writes `stage` events
and exactly one `result` event to stdout. The worker never executes generated
code itself: the step's objective runs only through `sandbox.run_objective`,
inside the no-network Docker image, and its output is validated here.

Only the `simulated` backend exists. It runs the generated objective for real
on a toy batch built from the turn's text (a stand-in tokenizer and stand-in
log-probabilities, not Qwen's), then records a local checkpoint id instead of
calling a Baseten trainer. Nothing remote is created or billed.
"""

from __future__ import annotations

import hashlib
import json
import math
from pathlib import Path
import sys
import time

# `python -I` drops the script directory from the module path.
sys.path.insert(0, str(Path(__file__).parent))

PROTOCOL = 1
MAX_DATA = 4
MAX_TOKENS = 64
VOCAB = 151_936
# How much each datum counts, by the assessed outcome. A failed answer is
# never a positive target.
OUTCOME_WEIGHTS = {"success": 1.0, "partial": 0.5, "unknown": 0.25, "failure": 0.0}


def _digest(*parts: object) -> int:
    text = "\x1f".join(str(part) for part in parts)
    return int(hashlib.sha256(text.encode()).hexdigest()[:12], 16)


def toy_batch(examples: list[dict], outcome: str, seed: str):
    """Assistant text as stand-in tokens with deterministic stand-in log-probabilities."""
    texts = [e.get("text", "") for e in examples if e.get("role") == "assistant" and e.get("text", "").strip()]
    if not texts:
        texts = [e.get("text", "") for e in examples if e.get("text", "").strip()]
    logprobs, targets = [], []
    for text in texts[:MAX_DATA]:
        tokens = text.split()[:MAX_TOKENS]
        if not tokens:
            continue
        targets.append([_digest("tok", token) % VOCAB for token in tokens])
        logprobs.append([-(0.05 + (_digest(seed, i, token) % 3000) / 1000.0) for i, token in enumerate(tokens)])
    weight = OUTCOME_WEIGHTS.get(outcome, OUTCOME_WEIGHTS["unknown"])
    context = {"outcome": outcome, "weights": [weight] * len(logprobs)}
    return logprobs, targets, context


def _short(text: str, limit: int = 1500) -> str:
    return text if len(text) <= limit else text[:limit] + "…"


def _reason(error: BaseException) -> str:
    """The exception's own sentence: a container failure carries a whole traceback, whose
    last line is the reason (`ValueError: Objective is disconnected ...`)."""
    lines = [line.strip() for line in str(error).strip().splitlines() if line.strip()]
    if len(lines) <= 1:
        return str(error).strip()
    head = lines[0].split(":", 1)[0]
    return f"{head}: {lines[-1]}"


def _isolation_failure(error: BaseException) -> bool:
    text = str(error).lower()
    return isinstance(error, FileNotFoundError) or "cannot connect to the docker daemon" in text \
        or "no such image" in text or "unable to find image" in text


def handle(request: dict, emit, run_objective=None, sleep=time.sleep) -> None:
    def stage(name: str, detail: str | None = None):
        emit({"v": PROTOCOL, "type": "stage", "stage": name, **({"detail": detail} if detail else {})})

    def fail(error: str, at: str, mutated: bool = False):
        emit({"v": PROTOCOL, "type": "result", "ok": False, "error": _short(error), "stage": at, "mutated": mutated})

    if request.get("v") != PROTOCOL or request.get("type") != "train_step":
        return fail(f"Unsupported request (v={request.get('v')!r}, type={request.get('type')!r})", "protocol")
    backend = request.get("backend")
    if backend != "simulated":
        return fail(f"The {backend!r} backend is not wired in this prototype; only 'simulated' is.", "protocol")

    lineage = str(request.get("lineage_id", "lineage"))
    step = int(request.get("lineage_step", 0))
    outcome = str(request.get("outcome", "unknown"))
    objective = request.get("objective") or {}
    program = objective.get("source", "")

    logprobs, targets, context = toy_batch(request.get("examples") or [], outcome, f"{lineage}:{step}")
    if not logprobs:
        return fail("The turn has no assistant text to build a training example from.", "tokenize")
    tokens = sum(len(row) for row in logprobs)
    stage("tokenize", f"{len(logprobs)} datum(s), {tokens} tokens · stand-in tokenizer, not Qwen's")

    stage("validate_objective", f"objective {objective.get('hash', '?')} in the isolation container")
    if run_objective is None:
        from sandbox import DEFAULT_IMAGE, run_objective
    else:
        DEFAULT_IMAGE = "test-image"
    try:
        result = run_objective(program, logprobs, targets, context, timeout=90,
                               image=request.get("image") or DEFAULT_IMAGE)
    except Exception as error:  # noqa: BLE001 - every failure is reported, none is retried here
        if _isolation_failure(error):
            return fail(f"Isolation runtime unavailable, so the objective was not run: {_reason(error)}", "validate_objective")
        return fail(f"Objective rejected: {_reason(error)}", "validate_objective")

    loss = float(result["loss"])
    norm = math.sqrt(sum(value * value for row in result["gradients"] for value in row))
    stage("forward_backward", f"loss {loss:.4f}, gradient norm {norm:.3g} · stand-in log-probabilities")
    stage("optim_step", "simulated: no remote trainer was called")
    sleep(0.6)
    checkpoint = f"sim-{lineage.removeprefix('lin-')}-{step:04d}-{objective.get('hash', '')[:6]}"
    stage("save_state", checkpoint)
    metrics = {key: float(value) for key, value in result["metrics"].items()}
    metrics.update({"gradient_norm": norm, "tokens": float(tokens), "outcome_weight": context["weights"][0]})
    emit({"v": PROTOCOL, "type": "result", "ok": True, "loss": loss, "metrics": metrics, "checkpoint_id": checkpoint})


def main() -> int:
    def emit(event: dict):
        print(json.dumps(event, allow_nan=False), flush=True)

    line = sys.stdin.readline(4 * 1024 * 1024)
    try:
        request = json.loads(line)
    except json.JSONDecodeError as error:
        emit({"v": PROTOCOL, "type": "result", "ok": False, "error": f"Malformed request: {error}",
              "stage": "protocol", "mutated": False})
        return 1
    handle(request, emit)
    return 0


if __name__ == "__main__":
    sys.exit(main())
