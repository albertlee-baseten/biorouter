/**
 * The Specialists page's calls to `/specialists`. Every call carries the user-action proof:
 * writes need it (assigning chats chooses what leaves for a trainer), and reads need it to show
 * the names of assigned chats that have since become private.
 */
import {
  cancelSpecialistTraining,
  createSpecialist,
  deleteSession,
  deleteSpecialist,
  listSidebarSessions,
  listSpecialists,
  setSpecialistChats,
  specialistOptions,
  startSpecialistChat,
  startSpecialistTraining,
  updateSpecialist,
  type SessionSummary,
  type SpecialistOptions,
  type SpecialistVersion,
  type SpecialistView,
} from '../../api';
import { createSession } from '../../sessions';
import { userActionHeaders } from '../../utils/userAction';
import { getInitialWorkingDir } from '../../utils/workingDir';

/** The daemon's refusal sentence, or a fallback. Errors are `{ message }` or plain text. */
export function errorMessage(error: unknown, fallback: string): string {
  if (typeof error === 'string' && error.trim()) return error;
  if (error && typeof error === 'object') {
    const message = (error as { message?: unknown }).message;
    if (typeof message === 'string' && message.trim()) return message;
  }
  return fallback;
}

async function unwrap<T>(call: Promise<{ data?: T; error?: unknown }>, fallback: string) {
  const { data, error } = await call;
  if (error !== undefined || data === undefined) throw new Error(errorMessage(error, fallback));
  return data;
}

export async function fetchSpecialists(): Promise<SpecialistView[]> {
  return unwrap(
    listSpecialists({ headers: await userActionHeaders() }),
    'Specialists could not be loaded.'
  );
}

export async function fetchSpecialistOptions(): Promise<SpecialistOptions> {
  return unwrap(specialistOptions(), 'Training options could not be loaded.');
}

export async function newSpecialist(body: {
  name: string;
  description: string;
  base_model?: string;
  session_ids?: string[];
}): Promise<SpecialistView> {
  return unwrap(
    createSpecialist({ body, headers: await userActionHeaders() }),
    'The specialist could not be created.'
  );
}

export async function renameSpecialist(
  id: string,
  body: { name?: string; description?: string }
): Promise<SpecialistView> {
  return unwrap(
    updateSpecialist({ path: { id }, body, headers: await userActionHeaders() }),
    'The specialist could not be saved.'
  );
}

export async function removeSpecialist(id: string): Promise<void> {
  const { error } = await deleteSpecialist({ path: { id }, headers: await userActionHeaders() });
  if (error !== undefined)
    throw new Error(errorMessage(error, 'The specialist could not be deleted.'));
}

export async function assignChats(id: string, sessionIds: string[]): Promise<SpecialistView> {
  return unwrap(
    setSpecialistChats({
      path: { id },
      body: { session_ids: sessionIds },
      headers: await userActionHeaders(),
    }),
    'The chats could not be assigned.'
  );
}

export async function startTraining(id: string): Promise<SpecialistVersion> {
  return unwrap(
    startSpecialistTraining({
      path: { id },
      body: { backend: 'simulated' },
      headers: await userActionHeaders(),
    }),
    'Training could not start.'
  );
}

export async function cancelTraining(id: string, version: number): Promise<SpecialistVersion> {
  return unwrap(
    cancelSpecialistTraining({ path: { id, version }, headers: await userActionHeaders() }),
    'The run could not be stopped.'
  );
}

/** The person's chats for the picker: the same listing the sidebar reads, newest first. */
export async function fetchChatsForPicker(): Promise<SessionSummary[]> {
  const page = await unwrap(
    listSidebarSessions({ query: { limit: 500 }, headers: await userActionHeaders() }),
    'Your chats could not be loaded.'
  );
  return page.sessions.filter((chat) => !chat.session_type || chat.session_type === 'user');
}

/**
 * Start a chat with a Ready version: a new chat on the person's current model (the ordinary
 * start, with all of its gates), then the stand-in block frozen onto it. When the second step is
 * refused, the empty chat is deleted again, so a failed start leaves nothing in the sidebar.
 *
 * The chat starts with no extensions. A trained specialist answers from what it learned, and a
 * stand-in holding the web and shell tools went researching instead of answering the way its
 * examples do. The person can still turn extensions on from the composer.
 */
export async function startChatWithVersion(id: string, version: number): Promise<string> {
  const session = await createSession(getInitialWorkingDir(), { noExtensions: true });
  try {
    await unwrap(
      startSpecialistChat({
        path: { id, version },
        body: { session_id: session.id },
        headers: await userActionHeaders(),
      }),
      'The specialist chat could not be started.'
    );
  } catch (error) {
    await deleteSession({
      path: { session_id: session.id },
      headers: await userActionHeaders(),
    }).catch(() => undefined);
    throw error;
  }
  return session.id;
}
