from types import SimpleNamespace

import pytest

from probe import Journal, clean_error, supervised_tokens, teardown


class FakeService:
    def __init__(self):
        self.stopped = []

    def list_runs(self):
        return [SimpleNamespace(id="owned-run", sampler=SimpleNamespace(id="paired"))]

    def list_samplers(self):
        return [
            SimpleNamespace(id="paired"),
            SimpleNamespace(id="standalone"),
        ]

    def deactivate_run(self, identifier):
        self.stopped.append(identifier)

    def deactivate_sampler(self, identifier):
        self.stopped.append(identifier)


def test_teardown_only_stops_session_resources_and_not_paired_sampler_twice(tmp_path):
    service = FakeService()
    journal = Journal(tmp_path / "probe.json")
    assert teardown(service, journal)
    assert service.stopped == ["owned-run", "standalone"]


def test_cleanup_failure_does_not_prevent_other_resources_stopping(tmp_path):
    service = FakeService()
    service.deactivate_run = lambda _: (_ for _ in ()).throw(RuntimeError("failed"))
    journal = Journal(tmp_path / "probe.json")
    assert not teardown(service, journal)
    assert service.stopped == ["standalone"]
    assert journal.record["cleanup"][0]["ok"] is False


def test_unknown_resource_inventory_is_not_reported_as_success(tmp_path):
    service = FakeService()
    service.list_runs = lambda: (_ for _ in ()).throw(RuntimeError("offline"))
    assert not teardown(service, Journal(tmp_path / "probe.json"))


def test_error_redacts_environment_key(monkeypatch):
    monkeypatch.setenv("BASETEN_API_KEY", "secret-value")
    assert clean_error(RuntimeError("failed secret-value")) == "failed [REDACTED]"


def test_supervised_tokens_mask_context_and_keep_target_alignment():
    class Tokenizer:
        def apply_chat_template(self, *args, **kwargs):
            assert kwargs["enable_thinking"] is False
            assert kwargs["return_dict"] is False
            return [10, 11, 12]

        def encode(self, *args, **kwargs):
            return [20, 21]

    inputs, targets = supervised_tokens(Tokenizer())
    assert inputs == [10, 11, 12, 20]
    assert targets == [-100, -100, 20, 21]


def test_empty_target_is_rejected():
    tokenizer = SimpleNamespace(apply_chat_template=lambda *a, **kw: [1], encode=lambda *a, **kw: [])
    with pytest.raises(ValueError):
        supervised_tokens(tokenizer)


def test_report_cannot_overwrite_an_earlier_probe(tmp_path):
    path = tmp_path / "probe.json"
    Journal(path)
    with pytest.raises(FileExistsError):
        Journal(path)


def test_cleanup_continues_when_the_report_disk_is_unwritable(tmp_path, monkeypatch):
    service = FakeService()
    journal = Journal(tmp_path / "probe.json")
    monkeypatch.setattr(journal, "event", lambda *a, **kw: (_ for _ in ()).throw(OSError("disk full")))
    assert teardown(service, journal)
    assert service.stopped == ["owned-run", "standalone"]


def test_shutdown_requires_inactive_resources_not_just_deactivation_ack(tmp_path):
    from probe import verify_stopped

    service = FakeService()
    service.list_runs = lambda: [SimpleNamespace(id="still-running", is_inactive=False)]
    service.list_samplers = lambda: []
    assert not verify_stopped(service, Journal(tmp_path / "probe.json"), timeout=0)


def test_shutdown_cannot_be_confirmed_during_a_network_failure(tmp_path):
    from probe import verify_stopped

    service = FakeService()
    service.list_runs = lambda: (_ for _ in ()).throw(RuntimeError("offline"))
    assert not verify_stopped(service, Journal(tmp_path / "probe.json"), timeout=0)
