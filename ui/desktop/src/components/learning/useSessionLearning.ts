import { useCallback, useEffect, useRef, useState } from 'react';
import type { LearningView } from '../../api/types.gen';
import { fetchLearning } from './learningApi';

/** How often the state is re-read while the panel is open. */
export const LEARNING_OPEN_POLL_MS = 1500;
/** …while it is closed but a step is queued, running, or awaiting its assessment. */
export const LEARNING_ACTIVE_POLL_MS = 3000;

/** Work the coordinator has not finished: the badge's dot, and the reason to keep polling. */
export function learningHasActiveWork(view: LearningView | null): boolean {
  if (!view?.enabled) return false;
  return view.counts.queued + view.counts.running > 0;
}

export interface SessionLearningState {
  view: LearningView | null;
  loading: boolean;
  error: string | null;
  refresh: () => void;
  /** Draw a view a write returned now, without waiting for the next read. */
  apply: (view: LearningView) => void;
}

/**
 * A chat's continuous-learning state (`GET /sessions/{id}/learning`).
 *
 * The training steps run in the daemon after the chat's turn has finished, so this cannot ride
 * the turn's stream: it reads once per chat, re-reads when a turn ends (a turn is what queues a
 * step), and polls while the panel is open or a step is still in flight. A failed read keeps the
 * last good view and says why. A reload rehydrates everything from the daemon's store.
 */
export function useSessionLearning(
  sessionId: string,
  { open, turnRunning }: { open: boolean; turnRunning: boolean }
): SessionLearningState {
  const [state, setState] = useState<{
    sessionId: string;
    view: LearningView | null;
    loading: boolean;
    error: string | null;
  }>({ sessionId: '', view: null, loading: false, error: null });
  const [tick, setTick] = useState(0);
  const current = state.sessionId === sessionId ? state : null;
  const view = current?.view ?? null;
  const active = learningHasActiveWork(view);

  // A turn that just ended may have queued a step: read again.
  const wasRunning = useRef(turnRunning);
  useEffect(() => {
    if (wasRunning.current && !turnRunning) setTick((value) => value + 1);
    wasRunning.current = turnRunning;
  }, [turnRunning]);

  useEffect(() => {
    if (!sessionId) return;
    const controller = new AbortController();
    let timer: ReturnType<typeof setTimeout> | undefined;
    setState((previous) =>
      previous.sessionId === sessionId
        ? previous
        : { sessionId, view: null, loading: true, error: null }
    );
    const read = async () => {
      try {
        const next = await fetchLearning(sessionId, controller.signal);
        if (controller.signal.aborted) return;
        setState({ sessionId, view: next, loading: false, error: null });
      } catch (error) {
        if (controller.signal.aborted) return;
        setState((previous) => ({
          sessionId,
          view: previous.sessionId === sessionId ? previous.view : null,
          loading: false,
          error: error instanceof Error ? error.message : String(error),
        }));
      }
      if (controller.signal.aborted) return;
      const interval = open ? LEARNING_OPEN_POLL_MS : active ? LEARNING_ACTIVE_POLL_MS : null;
      if (interval !== null) timer = setTimeout(read, interval);
    };
    void read();
    return () => {
      controller.abort();
      if (timer) clearTimeout(timer);
    };
  }, [sessionId, open, active, tick]);

  const refresh = useCallback(() => setTick((value) => value + 1), []);
  const apply = useCallback(
    (next: LearningView) => setState({ sessionId, view: next, loading: false, error: null }),
    [sessionId]
  );
  return {
    view,
    loading: current?.loading ?? !!sessionId,
    error: current?.error ?? null,
    refresh,
    apply,
  };
}
