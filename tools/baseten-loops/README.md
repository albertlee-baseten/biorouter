# BioRouter Loops worker and engineering probe

Two programs share this pinned environment:

- `worker.py`, the daemon's learning worker. One training step per process,
  newline-delimited JSON protocol v1 on stdin/stdout (one `train_step` request
  in; `stage` events and exactly one `result` out). The daemon starts it with
  an empty environment plus what Docker needs, so no API key reaches it. Only
  the `simulated` backend exists: it runs the step's generated objective for
  real inside the isolation container (`sandbox.py`) on a stand-in batch built
  from the turn's text, then records a local checkpoint id. It never calls
  Baseten and nothing is billed. Any other backend is refused.
- `probe.py`, the explicitly opted-in paid probe described below. No user chat
  data is submitted by it; its only training example is a synthetic prompt.

The daemon finds this directory through `BIOROUTER_LEARNING_WORKER_DIR`, or,
in a dev build, at `tools/baseten-loops` beside the crates.

## Setup

```bash
uv sync --locked --project tools/baseten-loops --python 3.12
```

The lockfile pins the SDK and PyTorch independently of the shared Truss environment.

## Offline verification

```bash
tools/baseten-loops/.venv/bin/python -m pytest tools/baseten-loops/tests -q
source bin/activate-hermit
cargo test -p biorouter --test learning_queue
# The whole simulated step through the real worker and container (needs Docker):
BIOROUTER_PATH_ROOT=$(mktemp -d) cargo test -p biorouter --test learning_worker_live -- --ignored
```

`objectives.py` verifies a scalar/gradient contract. Generated objective code runs
only through `sandbox.py` inside the dedicated Docker image, not in the credentialed
worker. The existing general shell Seatbelt profile permits full filesystem reads
and is not sufficient for this use.

Build the isolation image explicitly (network downloads are required during build):

```bash
docker build -t biorouter-loops-objectives:dev -f tools/baseten-loops/Dockerfile.objectives tools/baseten-loops
BIOROUTER_TEST_OBJECTIVE_DOCKER=1 tools/baseten-loops/.venv/bin/python -m pytest tools/baseten-loops/tests/test_sandbox.py -q
```

At execution time the runner uses `--pull=never`, no host mounts, no injected
credentials, no network, non-root UID, a read-only root, and resource/output/time
limits. It explicitly removes its own container on every exit path. The objective
interface is `objective(logprobs, targets, context) -> (scalar_loss, numeric_metrics)`.
Host-side validation rejects invalid gradients independently of container output.
This is a local engineering component, not a wired autonomous controller.

## Explicit paid live probe

Run only after account capability verification and explicit approval for dedicated
GPU use. From this directory, with the workspace key already in the environment:

```bash
.venv/bin/python -u probe.py --live
```

Without `--live`, the command refuses before constructing any remote SDK client.
It requests the exact Qwen3.8-27B model, performs one SFT update, saves resumable
state and sampling weights, samples, restores optimizer state, and deactivates its
own resources. It refuses inherited trainer-reuse settings so cleanup cannot stop
another run's reused trainer.

Reports under `.runs/` are ignored by git. They contain session/run/checkpoint IDs,
progress stages, errors with the configured API key redacted, and shutdown results.
`round_trip_ok` and `cleanup_ok` are separate: a passed training step never implies
that paid resources have stopped. SIGTERM attempts cleanup, but SIGKILL, machine
shutdown, and network outages can prevent it. Save the recorded IDs and inspect or
deactivate these exact resources through Baseten if shutdown cannot be confirmed.

The probe never deletes saved checkpoints. It never lists or stops another SDK
session's resources. A full implementation still needs a durable resource ledger,
crash reconciliation, and user-facing stop controls.
