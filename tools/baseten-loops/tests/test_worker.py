"""Worker protocol tests. No Docker: the isolation runner is replaced by a fake,
except in the opt-in test that runs the real container."""

import json
import os
import subprocess
import sys
from pathlib import Path

import pytest

import worker

ROOT = Path(__file__).resolve().parents[1]
GOOD = "def objective(logprobs, targets, context):\n    return -logprobs[0].sum(), {'n': 1.0}\n"
BAD = "def objective(logprobs, targets, context):\n    return torch.tensor(1.0), {}\n"


def request(**overrides):
    base = {
        "v": 1, "type": "train_step", "backend": "simulated", "session_id": "s", "turn_id": "t",
        "lineage_id": "lin-code", "lineage_step": 3, "base_model": "Qwen/Qwen3.8-27B",
        "outcome": "success", "image": "img",
        "examples": [{"role": "user", "text": "fix it"}, {"role": "assistant", "text": "Here is the fix"}],
        "objective": {"source": GOOD, "hash": "abcdef0123"},
    }
    base.update(overrides)
    return base


def run(req, run_objective):
    events = []
    worker.handle(req, events.append, run_objective=run_objective, sleep=lambda _s: None)
    return events


def fake_runner(program, logprobs, targets, context, *, timeout, image):
    assert image == "img" and timeout == 90
    return {"loss": 1.5, "gradients": [[-1.0] * len(row) for row in logprobs], "metrics": {"n": 1.0}}


def test_a_step_reports_stages_then_one_result():
    events = run(request(), fake_runner)
    assert [e["type"] for e in events].count("result") == 1
    assert events[-1]["type"] == "result" and events[-1]["ok"] is True
    stages = [e["stage"] for e in events if e["type"] == "stage"]
    assert stages == ["tokenize", "validate_objective", "forward_backward", "optim_step", "save_state"]
    assert events[-1]["checkpoint_id"] == "sim-code-0003-abcdef"
    assert events[-1]["metrics"]["outcome_weight"] == 1.0
    assert all(e["v"] == 1 for e in events)


def test_a_rejected_objective_fails_before_any_optimizer_stage():
    def rejecting(*_args, **_kwargs):
        raise ValueError("Objective is disconnected from trainable log-probabilities")

    events = run(request(), rejecting)
    result = events[-1]
    assert result == {"v": 1, "type": "result", "ok": False, "stage": "validate_objective", "mutated": False,
                      "error": "Objective rejected: Objective is disconnected from trainable log-probabilities"}
    assert "optim_step" not in [e.get("stage") for e in events]


def test_an_unavailable_isolation_runtime_is_named_as_such():
    def missing(*_args, **_kwargs):
        raise FileNotFoundError("docker")

    assert "Isolation runtime unavailable" in run(request(), missing)[-1]["error"]


def test_a_container_traceback_is_reported_as_its_last_line():
    def traceback(*_args, **_kwargs):
        raise RuntimeError("Objective container failed: Traceback (most recent call last):\n"
                           "  File \"/usr/local/lib/python3.12/x.py\", line 1\n"
                           "ValueError: Objective is disconnected from trainable log-probabilities\n")

    assert run(request(), traceback)[-1]["error"] == (
        "Objective rejected: Objective container failed: ValueError: "
        "Objective is disconnected from trainable log-probabilities")


def test_failed_answers_are_never_positive_targets():
    _, _, context = worker.toy_batch(request()["examples"], "failure", "seed")
    assert context["weights"] == [0.0]


def test_unknown_backends_and_versions_are_refused():
    assert "not wired" in run(request(backend="baseten"), fake_runner)[-1]["error"]
    assert run(request(v=2), fake_runner)[-1]["stage"] == "protocol"


def test_the_process_speaks_one_line_in_and_ndjson_out():
    completed = subprocess.run([sys.executable, "-I", str(ROOT / "worker.py")], input="not json\n",
                               capture_output=True, text=True, timeout=30, env={})
    event = json.loads(completed.stdout.strip().splitlines()[-1])
    assert event["ok"] is False and event["stage"] == "protocol"


@pytest.mark.skipif(os.environ.get("BIOROUTER_TEST_OBJECTIVE_DOCKER") != "1",
                    reason="set BIOROUTER_TEST_OBJECTIVE_DOCKER=1 to run the real isolation container")
def test_the_real_container_accepts_a_good_objective_and_refuses_a_disconnected_one():
    good = run(request(image="biorouter-loops-objectives:dev"), None)
    assert good[-1]["ok"] is True, good[-1]
    bad = run(request(image="biorouter-loops-objectives:dev", objective={"source": BAD, "hash": "bad"}), None)
    assert bad[-1]["ok"] is False and "disconnected" in bad[-1]["error"], bad[-1]
