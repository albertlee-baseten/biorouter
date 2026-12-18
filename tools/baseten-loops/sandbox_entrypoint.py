"""Runs only inside the no-network objective container; never import on the host."""

import contextlib
import json
from pathlib import Path
import sys

import torch

# Python -I deliberately removes the current directory from module search.
sys.path.insert(0, str(Path(__file__).parent))
from objectives import derive_gradients  # noqa: E402


def main():
    payload = json.loads(sys.stdin.buffer.read(4 * 1024 * 1024 + 1))
    tensors = [torch.tensor(values, dtype=torch.float64) for values in payload["logprobs"]]
    namespace = {"torch": torch}
    with contextlib.redirect_stdout(sys.stderr):
        exec(compile(payload["program"], "<generated-objective>", "exec"), namespace)
        value, gradients, metrics = derive_gradients(
            tensors,
            lambda leaves: namespace["objective"](leaves, payload["targets"], payload["context"]),
        )
    print(json.dumps({"loss": value, "gradients": gradients, "metrics": metrics}, allow_nan=False))


if __name__ == "__main__":
    main()
