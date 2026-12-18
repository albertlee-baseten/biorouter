"""Explicitly opted-in train/save/sample/resume probe with owned-resource teardown."""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import signal
import sys
import time
import uuid

BASE_MODEL = "Qwen/Qwen3.8-27B"


class Journal:
    def __init__(self, path: Path):
        if path.exists():
            raise FileExistsError("Choose a fresh report path to preserve prior probe evidence")
        path.parent.mkdir(parents=True, exist_ok=True)
        self.path = path
        self.record: dict = {"base_model": BASE_MODEL, "events": [], "cleanup": []}
        self.save()

    def save(self):
        temporary = self.path.with_suffix(".tmp")
        with temporary.open("w") as stream:
            json.dump(self.record, stream, indent=2, allow_nan=False)
            stream.flush()
            os.fsync(stream.fileno())
        temporary.replace(self.path)

    def event(self, stage: str, **fields):
        event = {"stage": stage, "time": time.time(), **fields}
        self.record["events"].append(event)
        self.save()
        print(json.dumps(event, allow_nan=False), flush=True)


def clean_error(error: BaseException) -> str:
    text = str(error)
    key = os.environ.get("BASETEN_API_KEY")
    return text.replace(key, "[REDACTED]") if key else text


def cleanup_event(journal: Journal, stage: str, **fields):
    try:
        journal.event(stage, **fields)
    except (OSError, ValueError, TypeError) as error:
        print(json.dumps({"stage": stage, **fields, "journal_error": clean_error(error)}),
              file=sys.stderr, flush=True)


def teardown(service, journal: Journal) -> bool:
    """Discover only this session's resources, including lost create responses."""
    success = True
    runs = []
    try:
        runs = service.list_runs()
    except Exception as error:
        success = False
        cleanup_event(journal, "cleanup_discovery_failed", kind="run", error=clean_error(error))
    run_ids = {run.id for run in runs}
    if journal.record.get("run_id"):
        run_ids.add(journal.record["run_id"])
    for identifier in sorted(run_ids):
        try:
            service.deactivate_run(identifier)
            journal.record["cleanup"].append({"kind": "run", "id": identifier, "ok": True})
            cleanup_event(journal, "deactivated", kind="run", id=identifier)
        except Exception as error:
            success = False
            journal.record["cleanup"].append({"kind": "run", "id": identifier, "ok": False})
            cleanup_event(journal, "deactivation_failed", kind="run", id=identifier, error=clean_error(error))
    paired = {run.sampler.id for run in runs if run.sampler is not None}
    try:
        samplers = service.list_samplers()
    except Exception as error:
        cleanup_event(journal, "cleanup_discovery_failed", kind="sampler", error=clean_error(error))
        return False
    for sampler in samplers:
        if sampler.id in paired:
            continue
        try:
            service.deactivate_sampler(sampler.id)
            journal.record["cleanup"].append({"kind": "sampler", "id": sampler.id, "ok": True})
            cleanup_event(journal, "deactivated", kind="sampler", id=sampler.id)
        except Exception as error:
            success = False
            journal.record["cleanup"].append({"kind": "sampler", "id": sampler.id, "ok": False})
            cleanup_event(journal, "deactivation_failed", kind="sampler", id=sampler.id, error=clean_error(error))
    return success


def verify_stopped(service, journal: Journal, timeout: float = 180) -> bool:
    deadline = time.monotonic() + timeout
    while True:
        try:
            resources = service.list_runs() + service.list_samplers()
            active = [resource.id for resource in resources if not resource.is_inactive]
        except Exception as error:
            cleanup_event(journal, "shutdown_verification_failed", error=clean_error(error))
            return False
        if not active:
            cleanup_event(journal, "shutdown_verified")
            return True
        if time.monotonic() >= deadline:
            cleanup_event(journal, "shutdown_unconfirmed", resource_ids=active)
            return False
        time.sleep(3)


def supervised_tokens(tokenizer) -> tuple[list[int], list[int]]:
    prompt = tokenizer.apply_chat_template(
        [{"role": "user", "content": "Reply with the word ready only."}],
        tokenize=True,
        add_generation_prompt=True,
        enable_thinking=False,
        return_dict=False,
    )
    completion = tokenizer.encode("ready", add_special_tokens=False)
    if not prompt or not completion:
        raise ValueError("Tokenizer produced an empty probe prompt or completion")
    tokens = prompt + completion
    return tokens[:-1], [-100] * (len(prompt) - 1) + completion


def run_probe(service_factory, journal: Journal) -> bool:
    service = None
    try:
        # A reused trainer would not be owned by this probe and must never be stopped.
        for name in ("LOOPS_REUSE_FROM_RUN_ID", "LOOPS_REUSE_FROM_SESSION_ID"):
            if os.environ.get(name):
                raise ValueError(f"Unset {name}: the probe only owns fresh sessions")
        from baseten.loops import AdamParams, Datum, ModelInput, SamplingParams, TensorData

        service = service_factory()
        journal.record["session_id"] = service.session_id
        journal.event("session_created", session_id=service.session_id)
        journal.event("trainer_requested")
        trainer = service.create_lora_training_client(
            base_model=BASE_MODEL,
            rank=8,
            max_seq_len=1024,
            scope="deployment",
            ready_timeout=1200,
            timeout=600,
            name=f"biorouter-probe-{uuid.uuid4().hex[:8]}",
        )
        journal.record["run_id"] = trainer.run_id
        journal.event("trainer_ready", run_id=trainer.run_id)
        tokenizer = trainer.get_tokenizer()
        inputs, targets = supervised_tokens(tokenizer)
        datum = Datum(
            model_input=ModelInput.from_ints(inputs),
            loss_fn_inputs={
                "target_tokens": TensorData(data=targets, dtype="int64", shape=[len(targets)])
            },
        )
        journal.event("forward_backward_requested", tokens=len(inputs))
        result = trainer.forward_backward([datum], loss_fn="cross_entropy").result(timeout=600)
        journal.event("forward_backward_finished", metrics=result.metrics)
        journal.event("optimizer_requested")
        trainer.optim_step(AdamParams(learning_rate=2e-5)).result(timeout=600)
        journal.event("optimizer_finished")
        state = trainer.save_state(name="probe-step-1").result(timeout=600)
        journal.event("state_saved", path=state.path)
        sampler = trainer.save_weights_and_get_sampling_client("probe-step-1")
        journal.event("sampler_ready", checkpoint_path=sampler.checkpoint_path)
        prompt_ids = tokenizer.apply_chat_template(
            [{"role": "user", "content": "Reply with the word ready only."}],
            tokenize=True,
            add_generation_prompt=True,
            enable_thinking=False,
            return_dict=False,
        )
        reply = sampler.sample(
            ModelInput.from_ints(prompt_ids),
            num_samples=1,
            sampling_params=SamplingParams(max_tokens=16, temperature=0),
        )
        journal.event("sample_finished", text=tokenizer.decode(reply.sequences[0].tokens))
        trainer.load_state_with_optimizer(state.path).result(timeout=600)
        journal.event("state_restored", path=state.path)
        journal.record["round_trip_ok"] = True
        return True
    except BaseException as error:
        journal.event("probe_failed", error=clean_error(error), error_type=type(error).__name__)
        return False
    finally:
        if service is not None:
            stopped = teardown(service, journal)
            journal.record["cleanup_ok"] = verify_stopped(service, journal) and stopped
            journal.save()


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--live", action="store_true", help="Authorize paid dedicated training/sampling")
    parser.add_argument("--report", type=Path, default=Path(".runs") / f"probe-{uuid.uuid4().hex}.json")
    args = parser.parse_args()
    if not args.live:
        parser.error("No remote operations performed. Pass --live to authorize paid GPU use.")
    if not os.environ.get("BASETEN_API_KEY"):
        parser.error("BASETEN_API_KEY is missing")
    signal.signal(signal.SIGTERM, lambda *_: (_ for _ in ()).throw(KeyboardInterrupt()))
    from baseten.loops import ServiceClient

    journal = Journal(args.report)
    succeeded = run_probe(ServiceClient, journal)
    return 0 if succeeded and journal.record.get("cleanup_ok") else 1


if __name__ == "__main__":
    sys.exit(main())
