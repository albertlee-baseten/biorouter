import { getLearning, postLearningAction, putLearning } from '../../api';
import type { LearningAction, LearningView } from '../../api/types.gen';
import { refusalText } from '../../utils/sessionDecisions';
import { userActionHeaders } from '../../utils/userAction';

/** A learning request the daemon refused or could not answer; `message` is its own sentence. */
export class LearningRequestError extends Error {
  constructor(
    message: string,
    readonly status: number | null
  ) {
    super(message);
    this.name = 'LearningRequestError';
  }
}

type ClientResult = { data?: unknown; error?: unknown; response?: Response };

function settle<T>(result: ClientResult, what: string): T {
  if (result.error !== undefined || result.data === undefined) {
    const status = result.response?.status ?? null;
    throw new LearningRequestError(refusalText(result.error) ?? `${what} unavailable`, status);
  }
  return result.data as T;
}

/**
 * `GET /sessions/{id}/learning`. `null` when the chat does not exist yet (a new chat before its
 * first send) or the daemon predates the route: there is nothing to show either way.
 */
export async function fetchLearning(
  sessionId: string,
  signal?: AbortSignal
): Promise<LearningView | null> {
  const result = (await getLearning({
    path: { session_id: sessionId },
    headers: await userActionHeaders(),
    signal,
  })) as ClientResult;
  if (result.response?.status === 404) return null;
  return settle<LearningView>(result, 'Learning');
}

/** `PUT /sessions/{id}/learning`: turn learning on or off, or pause it. Needs the person's proof. */
export async function saveLearningSettings(
  sessionId: string,
  settings: { enabled: boolean; paused: boolean }
): Promise<LearningView> {
  const result = (await putLearning({
    path: { session_id: sessionId },
    body: settings,
    headers: await userActionHeaders(),
  })) as ClientResult;
  return settle<LearningView>(result, 'Learning settings');
}

/** `POST /sessions/{id}/learning/actions`. */
export async function runLearningAction(
  sessionId: string,
  action: LearningAction
): Promise<{ message: string; view: LearningView }> {
  const result = (await postLearningAction({
    path: { session_id: sessionId },
    body: { action },
    headers: await userActionHeaders(),
  })) as ClientResult;
  return settle<{ message: string; view: LearningView }>(result, 'Learning action');
}
