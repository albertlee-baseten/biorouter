"""Default-deny Docker execution for untrusted objective source and its gradients."""

from __future__ import annotations

import json
import math
import os
import selectors
import subprocess
import time
import uuid

MAX_PAYLOAD = 4 * 1024 * 1024
MAX_OUTPUT = 4 * 1024 * 1024
DEFAULT_IMAGE = "biorouter-loops-objectives:dev"


def container_command(name: str, image: str) -> list[str]:
    return [
        "docker", "run", "--rm", "--pull=never", "--name", name, "-i",
        "--network=none", "--read-only", "--cap-drop=ALL",
        "--security-opt=no-new-privileges", "--pids-limit=32", "--memory=1g",
        "--cpus=1", "--user=65534:65534", "--ulimit=nofile=64:64",
        "--tmpfs=/tmp:rw,noexec,nosuid,size=64m", image,
    ]


def bounded_exchange(process, payload: bytes, timeout: float) -> tuple[bytes, bytes]:
    deadline = time.monotonic() + timeout
    buffers = {"stdout": bytearray(), "stderr": bytearray()}
    offset = 0
    with selectors.DefaultSelector() as selector:
        for stream, event, name in (
            (process.stdin, selectors.EVENT_WRITE, "stdin"),
            (process.stdout, selectors.EVENT_READ, "stdout"),
            (process.stderr, selectors.EVENT_READ, "stderr"),
        ):
            os.set_blocking(stream.fileno(), False)
            selector.register(stream, event, name)
        while selector.get_map():
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError("Objective container exceeded its wall-clock timeout")
            for key, _ in selector.select(min(remaining, 0.1)):
                stream, name = key.fileobj, key.data
                if name == "stdin":
                    try:
                        offset += os.write(stream.fileno(), payload[offset:offset + 8192])
                    except BrokenPipeError:
                        offset = len(payload)
                    if offset == len(payload):
                        selector.unregister(stream)
                        stream.close()
                else:
                    chunk = os.read(stream.fileno(), 8192)
                    if not chunk:
                        selector.unregister(stream)
                        stream.close()
                    else:
                        buffers[name].extend(chunk)
                        if len(buffers[name]) > MAX_OUTPUT:
                            raise ValueError("Objective container exceeded its output limit")
        process.wait(timeout=max(0.01, deadline - time.monotonic()))
    return bytes(buffers["stdout"]), bytes(buffers["stderr"])


def run_objective(program: str, logprobs: list, targets: list, context: dict, *,
                  timeout: float = 30, image: str = DEFAULT_IMAGE) -> dict:
    if not program.strip() or len(program.encode()) > 65536:
        raise ValueError("Objective source must contain 1 to 65536 bytes")
    payload = json.dumps({"program": program, "logprobs": logprobs,
                          "targets": targets, "context": context}, allow_nan=False).encode()
    if len(payload) > MAX_PAYLOAD:
        raise ValueError("Objective inputs exceed the isolation payload limit")
    name = f"biorouter-objective-{uuid.uuid4().hex}"
    process = None
    try:
        # Nothing from os.environ is passed with docker --env, and no host paths are mounted.
        process = subprocess.Popen(container_command(name, image), stdin=subprocess.PIPE,
                                   stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        stdout, stderr = bounded_exchange(process, payload, timeout)
        if process.returncode:
            raise RuntimeError(f"Objective container failed: {stderr.decode(errors='replace')[-2000:]}")
        result = json.loads(stdout)
        if set(result) != {"loss", "gradients", "metrics"}:
            raise ValueError("Objective result has an invalid envelope")
        # Validate untrusted container output independently before reconnecting to an SDK graph.
        from objectives import bridge_gradients
        import torch

        bridge_gradients([torch.tensor(values) for values in logprobs], result["loss"], result["gradients"])
        metrics = result["metrics"]
        if not isinstance(metrics, dict) or any(
            not isinstance(key, str) or isinstance(value, bool)
            or not isinstance(value, (float, int)) or not math.isfinite(value)
            for key, value in metrics.items()
        ):
            raise ValueError("Objective metrics are invalid")
        return result
    finally:
        cleanup_error = None
        try:
            cleanup = subprocess.run(["docker", "rm", "--force", name], capture_output=True, timeout=15)
            if cleanup.returncode and b"no such container" not in cleanup.stderr.lower():
                cleanup_error = RuntimeError(f"Objective container cleanup unconfirmed: {name}")
        except (OSError, subprocess.TimeoutExpired) as error:
            cleanup_error = RuntimeError(f"Objective container cleanup unconfirmed: {name}: {error}")
        finally:
            if process is not None:
                if process.poll() is None:
                    process.kill()
                    process.wait(timeout=5)
                for stream in (process.stdin, process.stdout, process.stderr):
                    if stream is not None:
                        stream.close()
        if cleanup_error is not None:
            raise cleanup_error
