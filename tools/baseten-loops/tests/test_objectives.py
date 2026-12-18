import math

import pytest
import torch

from objectives import bridge_gradients, derive_gradients


def test_bridge_preserves_scalar_and_exact_multi_datum_gradients():
    originals = [torch.tensor([-0.2, -1.1], requires_grad=True), torch.tensor([[-0.5, -0.7]], requires_grad=True)]

    def objective(tensors):
        loss = tensors[0].square().mean() + tensors[1].exp().sum()
        return loss, {"objective": loss.detach().item()}

    value, gradients, metrics = derive_gradients(originals, objective)
    bridged = bridge_gradients(originals, value, gradients)
    expected_loss, _ = objective(originals)
    assert bridged.item() == pytest.approx(expected_loss.item())
    expected_gradients = torch.autograd.grad(expected_loss, originals)
    actual_gradients = torch.autograd.grad(bridged, originals)
    for actual, expected in zip(actual_gradients, expected_gradients, strict=True):
        torch.testing.assert_close(actual, expected)
    assert math.isfinite(metrics["objective"])


def test_numerical_gradient_agrees_with_finite_differences():
    tensor = torch.tensor([-0.2, -1.1], dtype=torch.float64)
    objective = lambda values: (values[0].square().mean(), {})
    _, gradients, _ = derive_gradients([tensor], objective)
    epsilon = 1e-5
    for index, gradient in enumerate(gradients[0]):
        plus, minus = tensor.clone(), tensor.clone()
        plus[index] += epsilon
        minus[index] -= epsilon
        numerical = (objective([plus])[0] - objective([minus])[0]) / (2 * epsilon)
        assert gradient == pytest.approx(numerical.item())


def test_disconnected_datum_is_rejected():
    with pytest.raises(RuntimeError):
        derive_gradients([torch.tensor([1.0]), torch.tensor([2.0])], lambda xs: (xs[0].sum(), {}))


@pytest.mark.parametrize("value", [float("nan"), float("inf")])
def test_nonfinite_loss_rejected(value):
    with pytest.raises(ValueError):
        derive_gradients([torch.tensor([1.0])], lambda xs: (xs[0].sum() * value, {}))


def test_detached_loss_rejected():
    with pytest.raises(ValueError, match="disconnected"):
        derive_gradients([torch.tensor([1.0])], lambda xs: (xs[0].sum().detach(), {}))


@pytest.mark.parametrize("gradients", [[], [[1.0, 2.0]], [[float("nan")]]])
def test_invalid_gradient_payload_rejected(gradients):
    with pytest.raises(ValueError):
        bridge_gradients([torch.tensor([1.0], requires_grad=True)], 1.0, gradients)


def test_nonnumeric_metrics_rejected():
    with pytest.raises(ValueError, match="metrics"):
        derive_gradients([torch.tensor([1.0])], lambda xs: (xs[0].sum(), {"secret": "not a metric"}))
