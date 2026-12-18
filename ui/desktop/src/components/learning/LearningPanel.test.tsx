import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { LearningJobView, LearningView } from '../../api/types.gen';
import { TooltipProvider } from '../ui/Tooltip';
import { LearningPanel, learningCopy } from './LearningPanel';
import { LearningHeaderButton, learningButtonLabel } from './LearningHeaderButton';
import type { SessionLearningState } from './useSessionLearning';

const api = vi.hoisted(() => ({
  saveLearningSettings: vi.fn(),
  runLearningAction: vi.fn(),
  fetchLearning: vi.fn(),
}));
vi.mock('./learningApi', () => api);

const job = (overrides: Partial<LearningJobView> = {}): LearningJobView => ({
  turnId: 't1',
  ordinal: 1,
  status: 'succeeded',
  createdAt: 1,
  assessmentSource: 'driver',
  scenario: 'code-assistance',
  outcome: 'success',
  revisions: [
    { version: 1, outcome: 'success', rationale: 'Tests passed', revisedByTurn: 't1', at: 1 },
  ],
  objectiveInjected: false,
  objectiveSource: 'def objective(logprobs, targets, context): ...',
  objectiveHash: 'abc123',
  loss: 1.2345,
  metrics: { tokens: 12 },
  checkpointId: 'sim-code-0001-abc123',
  retryable: false,
  stages: [{ stage: 'validate_objective', at: 1, detail: 'objective abc123' }],
  toolCalls: 0,
  ...overrides,
});

const view = (overrides: Partial<LearningView> = {}): LearningView => ({
  enabled: true,
  paused: false,
  completedTurns: 2,
  nextRouteTurn: 11,
  routeEpochTurns: 10,
  baseModel: 'Qwen/Qwen3.8-27B',
  invalidObjectiveArmed: false,
  backend: {
    name: 'simulated',
    label: 'Simulated (local)',
    live: false,
    workerReady: true,
    isolationReady: true,
    notes: ['Simulated backend: nothing is billed.'],
  },
  driver: {
    effectiveTurn: 1,
    driver: 'baseten/glm',
    decidedBy: 'rule',
    rationale: 'Kept baseten/glm',
    candidates: [],
    decidedAt: 1,
  },
  routes: [],
  counts: { queued: 0, running: 0, succeeded: 1, failed: 1, uncertain: 0 },
  jobs: [
    job(),
    job({
      turnId: 't2',
      ordinal: 2,
      status: 'failed',
      retryable: true,
      checkpointId: null,
      loss: null,
      objectiveInjected: true,
      objectiveSummary: 'Test control: a constant loss',
      error: 'Objective rejected: Objective is disconnected from trainable log-probabilities',
    }),
  ],
  lineages: [
    {
      id: 'lin-code-assistance',
      scenario: 'code-assistance',
      description: 'Writing code',
      baseModel: 'Qwen/Qwen3.8-27B',
      createdAt: 1,
      steps: 1,
      latestCheckpoint: 'sim-code-0001-abc123',
      backend: 'simulated',
      turnsFromThisChat: 2,
      checkpoints: [],
    },
  ],
  resources: [],
  ...overrides,
});

const state = (current: LearningView | null): SessionLearningState => ({
  view: current,
  loading: false,
  error: null,
  refresh: vi.fn(),
  apply: vi.fn(),
});

function renderPanel(learning: SessionLearningState) {
  return render(
    <TooltipProvider>
      <LearningPanel open onOpenChange={() => {}} sessionId="s1" learning={learning} />
    </TooltipProvider>
  );
}

describe('LearningPanel', () => {
  beforeEach(() => {
    api.saveLearningSettings.mockReset();
    api.runLearningAction.mockReset();
  });

  it('lists turns newest first and shows a rejected objective as a visible failure', () => {
    renderPanel(state(view()));
    const rows = screen.getAllByTestId(/^learning-job-\d$/);
    expect(rows.map((row) => row.dataset.testid)).toEqual(['learning-job-2', 'learning-job-1']);
    expect(rows[0]).toHaveTextContent('Failed');
    expect(rows[0]).toHaveTextContent('Objective rejected');
    fireEvent.click(rows[0]);
    expect(screen.getByRole('alert')).toHaveTextContent('disconnected');
    expect(screen.getByText(/test control/)).toBeInTheDocument();
  });

  it('expands a trained turn to its objective, checkpoint and stages', () => {
    renderPanel(state(view()));
    fireEvent.click(screen.getByTestId('learning-job-1'));
    const detail = screen.getByTestId('learning-job-detail-1');
    expect(detail).toHaveTextContent('sim-code-0001-abc123');
    expect(detail).toHaveTextContent('def objective');
    expect(detail).toHaveTextContent('validate objective');
  });

  it('turns learning on through the daemon and draws the stored state', async () => {
    const stored = view({ enabled: true, jobs: [] });
    api.saveLearningSettings.mockResolvedValue(stored);
    const learning = state(view({ enabled: false, jobs: [], lineages: [] }));
    renderPanel(learning);
    expect(screen.getByText(learningCopy.offHint)).toBeInTheDocument();
    fireEvent.click(screen.getByTestId('learning-enabled'));
    await waitFor(() =>
      expect(api.saveLearningSettings).toHaveBeenCalledWith('s1', { enabled: true, paused: false })
    );
    await waitFor(() => expect(learning.apply).toHaveBeenCalledWith(stored));
  });

  it('shows the daemon’s refusal word for word', async () => {
    api.saveLearningSettings.mockRejectedValue(new Error('is the user’s decision'));
    renderPanel(state(view()));
    fireEvent.click(screen.getByTestId('learning-paused'));
    expect(await screen.findByRole('alert')).toHaveTextContent('is the user’s decision');
  });

  it('offers retry only when a failed step can be retried safely', async () => {
    api.runLearningAction.mockResolvedValue({ message: 'Requeued 1 step(s).', view: view() });
    renderPanel(state(view()));
    const retry = screen.getByRole('button', { name: learningCopy.retry });
    expect(retry).toBeEnabled();
    expect(screen.getByRole('button', { name: learningCopy.reconcile })).toBeDisabled();
    fireEvent.click(retry);
    await waitFor(() => expect(api.runLearningAction).toHaveBeenCalledWith('s1', 'retry_failed'));
    expect(await screen.findByText('Requeued 1 step(s).')).toBeInTheDocument();
  });
});

describe('LearningHeaderButton', () => {
  it('names its state, and dots only while a step is in flight', () => {
    expect(learningButtonLabel(null)).toBe('Continuous learning, off');
    const busy = view({ counts: { queued: 1, running: 1, succeeded: 0, failed: 0, uncertain: 0 } });
    expect(learningButtonLabel(busy)).toBe('Continuous learning, 2 steps in progress');
    const { container, rerender } = render(
      <TooltipProvider>
        <LearningHeaderButton view={busy} open={false} onOpen={() => {}} />
      </TooltipProvider>
    );
    expect(container.querySelector('.br-learning-button-dot')).not.toBeNull();
    rerender(
      <TooltipProvider>
        <LearningHeaderButton view={view()} open={false} onOpen={() => {}} />
      </TooltipProvider>
    );
    expect(container.querySelector('.br-learning-button-dot')).toBeNull();
  });
});
