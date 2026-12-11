import type { StepMetric } from '../../api';

const WIDTH = 600;
const HEIGHT = 96;
const PAD = 4;

/**
 * Training loss by step: one neutral line, the planned step count as the x extent, so a run in
 * progress grows left to right instead of rescaling. Ink, never coral (coral marks state).
 */
export function LossChart({
  metrics,
  totalSteps,
  label,
}: {
  metrics: ReadonlyArray<StepMetric>;
  totalSteps: number;
  label: string;
}) {
  if (metrics.length < 2) return null;
  const losses = metrics.map((m) => m.loss);
  const max = Math.max(...losses);
  const min = Math.min(...losses);
  const span = Math.max(max - min, 1e-6);
  const steps = Math.max(totalSteps, metrics[metrics.length - 1].step);
  const x = (step: number) => PAD + ((step - 1) / Math.max(steps - 1, 1)) * (WIDTH - 2 * PAD);
  const y = (loss: number) => PAD + (1 - (loss - min) / span) * (HEIGHT - 2 * PAD);
  const points = metrics.map((m) => `${x(m.step).toFixed(1)},${y(m.loss).toFixed(1)}`).join(' ');
  const first = metrics[0];
  const last = metrics[metrics.length - 1];

  return (
    <figure className="br-loss-chart" data-testid="specialist-loss-chart">
      <svg
        viewBox={`0 0 ${WIDTH} ${HEIGHT}`}
        preserveAspectRatio="none"
        role="img"
        aria-label={`${label}: loss ${first.loss.toFixed(3)} at step ${first.step}, ${last.loss.toFixed(3)} at step ${last.step}`}
      >
        <polyline
          className="br-loss-chart__line"
          points={points}
          vectorEffect="non-scaling-stroke"
        />
      </svg>
      <figcaption className="br-loss-chart__caption text-supporting text-text-muted">
        <span>Loss</span>
        <span className="tabular-nums">
          {first.loss.toFixed(3)} → {last.loss.toFixed(3)}
        </span>
      </figcaption>
    </figure>
  );
}
