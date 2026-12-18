"""Tensor contract for isolated loss execution; no generated code executes here."""

from __future__ import annotations

import math

import torch


def derive_gradients(logprobs: list[torch.Tensor], objective):
    """Executed inside the isolation boundary, never with remote credentials."""
    leaves = [tensor.detach().clone().requires_grad_(True) for tensor in logprobs]
    loss, metrics = objective(leaves)
    if not isinstance(loss, torch.Tensor) or loss.ndim != 0 or not torch.isfinite(loss):
        raise ValueError("Objective must return a finite scalar tensor")
    if not loss.requires_grad:
        raise ValueError("Objective is disconnected from trainable log-probabilities")
    gradients = torch.autograd.grad(loss, leaves, allow_unused=False)
    if not all(torch.isfinite(gradient).all() for gradient in gradients):
        raise ValueError("Objective produced non-finite gradients")
    if not isinstance(metrics, dict) or any(
        not isinstance(name, str)
        or isinstance(value, bool)
        or not isinstance(value, (int, float))
        or not math.isfinite(value)
        for name, value in metrics.items()
    ):
        raise ValueError("Objective metrics must be named finite numbers")
    return loss.detach().item(), [gradient.detach().tolist() for gradient in gradients], metrics


def bridge_gradients(
    logprobs: list[torch.Tensor], loss_value: float, gradient_values: list
) -> torch.Tensor:
    """Reconnect validated isolated gradients to the SDK's original graph."""
    if not logprobs or len(logprobs) != len(gradient_values):
        raise ValueError("Objective must supply one gradient per datum")
    if isinstance(loss_value, bool) or not math.isfinite(loss_value):
        raise ValueError("Objective loss must be finite")
    terms = []
    for logprob, values in zip(logprobs, gradient_values, strict=True):
        gradient = torch.as_tensor(values, dtype=logprob.dtype, device=logprob.device)
        if gradient.shape != logprob.shape or not torch.isfinite(gradient).all():
            raise ValueError("Objective gradient shape or values are invalid")
        terms.append((logprob * gradient).sum())
    surrogate = torch.stack(terms).sum()
    return surrogate - surrogate.detach() + loss_value
