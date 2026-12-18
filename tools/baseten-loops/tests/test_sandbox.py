import os
import subprocess
import sys

import pytest

from sandbox import bounded_exchange, container_command, run_objective


def test_container_has_no_credentials_network_host_mounts_or_runtime_pulls():
    command = container_command("owned-name", "owned-image")
    for flag in ["--network=none", "--read-only", "--cap-drop=ALL", "--pull=never", "--security-opt=no-new-privileges"]:
        assert flag in command
    assert "--env" not in command
    assert "--mount" not in command
    assert "--volume" not in command
    assert command[-1] == "owned-image"


def test_payload_rejected_before_starting_docker():
    with pytest.raises(ValueError, match="source"):
        run_objective(" ", [], [], {})


def test_unbounded_output_is_stopped_without_collecting_it(monkeypatch):
    monkeypatch.setattr("sandbox.MAX_OUTPUT", 1024)
    process = subprocess.Popen([sys.executable, "-c", "import sys; sys.stdout.write('a'*65536)"],
                               stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    try:
        with pytest.raises(ValueError, match="output limit"):
            bounded_exchange(process, b"{}", 5)
    finally:
        process.kill()
        process.wait()


def test_infinite_execution_times_out():
    process = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(30)"],
                               stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    try:
        with pytest.raises(TimeoutError):
            bounded_exchange(process, b"{}", 0.1)
    finally:
        process.kill()
        process.wait()


@pytest.mark.skipif(os.environ.get("BIOROUTER_TEST_OBJECTIVE_DOCKER") != "1", reason="Opt-in Docker test")
def test_actual_isolation_and_gradients(monkeypatch, tmp_path):
    secret = tmp_path / "host-secret"
    secret.write_text("must-not-cross")
    monkeypatch.setenv("BASETEN_API_KEY", "must-not-cross")
    program = f'''
import os, socket
assert "BASETEN_API_KEY" not in os.environ
try:
    open({str(secret)!r}).read()
except OSError:
    pass
else:
    raise RuntimeError("Host files are readable")
try:
    socket.create_connection(("1.1.1.1", 443), timeout=1)
except OSError:
    pass
else:
    raise RuntimeError("Network escaped")
def objective(logprobs, targets, context):
    return -logprobs[0].mean(), {{"checked": 1}}
'''
    result = run_objective(program, [[-0.2, -0.8]], [[1, 2]], {})
    assert result["loss"] == pytest.approx(0.5)
    assert result["gradients"] == [[-0.5, -0.5]]


@pytest.mark.skipif(os.environ.get("BIOROUTER_TEST_OBJECTIVE_DOCKER") != "1", reason="Opt-in Docker test")
def test_timed_out_container_is_removed(monkeypatch):
    import sandbox

    original = sandbox.container_command
    names = []

    def capture_name(name, image):
        names.append(name)
        return original(name, image)

    monkeypatch.setattr(sandbox, "container_command", capture_name)
    with pytest.raises(TimeoutError):
        run_objective("while True: pass", [[-1.0]], [[1]], {}, timeout=2)
    check = subprocess.run(["docker", "inspect", names[0]], capture_output=True)
    assert check.returncode != 0
    assert b"no such object" in check.stderr.lower()


@pytest.mark.skipif(os.environ.get("BIOROUTER_TEST_OBJECTIVE_DOCKER") != "1", reason="Opt-in Docker test")
def test_generated_code_cannot_write_container_root():
    program = '''
try:
    open("/runner/untrusted-write", "w").write("bad")
except OSError:
    pass
else:
    raise RuntimeError("Root filesystem is writable")
def objective(logprobs, targets, context):
    return -logprobs[0].mean(), {}
'''
    assert run_objective(program, [[-1.0]], [[1]], {})["loss"] == 1.0
