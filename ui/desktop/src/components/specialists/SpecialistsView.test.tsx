import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { SessionSummary, SpecialistVersion, SpecialistView } from '../../api';
import SpecialistsView from './SpecialistsView';
import { specialistsCopy } from './copy';

/**
 * The Specialists page. The daemon's `/specialists` routes and the sidebar listing are the
 * generated client's functions, mocked, so the page's own wiring is what is tested: the list,
 * the drill-in, the visible simulated-training disclosure, assigning chats (a private chat cannot
 * be picked), and starting a run.
 */

const PROOF = { 'X-User-Action': 'proof-of-a-person' };

const mocks = vi.hoisted(() => ({
  listSpecialists: vi.fn(),
  createSpecialist: vi.fn(),
  setSpecialistChats: vi.fn(),
  startSpecialistTraining: vi.fn(),
  cancelSpecialistTraining: vi.fn(),
  listSidebarSessions: vi.fn(),
  startSpecialistChat: vi.fn(),
  deleteSession: vi.fn(),
}));

const chatMocks = vi.hoisted(() => ({
  createSession: vi.fn(),
  setView: vi.fn(),
}));

vi.mock('../../sessions', () => ({ createSession: chatMocks.createSession }));
vi.mock('../../hooks/useNavigation', () => ({ useNavigation: () => chatMocks.setView }));
vi.mock('../../utils/workingDir', () => ({ getInitialWorkingDir: () => '/work' }));

vi.mock('../../api', async (importOriginal) => ({
  ...(await importOriginal<Record<string, unknown>>()),
  ...mocks,
}));

vi.mock('../../utils/userAction', () => ({ userActionHeaders: async () => PROOF }));

function version(overrides: Partial<SpecialistVersion> = {}): SpecialistVersion {
  return {
    version: 1,
    status: 'training',
    backend: 'simulated',
    created_at: '2026-12-10T10:00:00Z',
    session_ids: ['s1'],
    config: { lora_rank: 16, learning_rate: 1e-4, epochs: 3, batch_size: 4, max_seq_len: 32768 },
    total_steps: 40,
    current_step: 3,
    metrics: [
      { step: 1, loss: 1.9 },
      { step: 2, loss: 1.7 },
      { step: 3, loss: 1.5 },
    ],
    model_ref: 'specialist:sp-1@v1',
    dataset: {
      sessions: 1,
      examples: 4,
      target_messages: 9,
      approx_tokens: 1200,
      truncated_examples: 0,
      excluded: [],
    },
    ...overrides,
  };
}

function specialist(overrides: Partial<SpecialistView> = {}): SpecialistView {
  return {
    id: 'sp-1',
    name: 'Variant triage',
    description: 'ACMG calls',
    base_model: 'Qwen/Qwen3.8-27B',
    backend: 'simulated',
    created_at: '2026-12-10T10:00:00Z',
    updated_at: '2026-12-10T10:00:00Z',
    sessions: [],
    versions: [],
    chats: [],
    usable_chats: 0,
    recommended_min_chats: 3,
    ...overrides,
  };
}

function chat(id: string, name: string, privacy_tier: 'public' | 'private'): SessionSummary {
  return {
    id,
    name,
    privacy_tier,
    message_count: 6,
    created_at: '2026-12-01T10:00:00Z',
    updated_at: '2026-12-02T10:00:00Z',
    working_dir: '/tmp',
    session_type: 'user',
  } as SessionSummary;
}

function renderAt(path = '/specialists') {
  return render(
    <MemoryRouter initialEntries={[path]}>
      <SpecialistsView />
    </MemoryRouter>
  );
}

beforeEach(() => {
  for (const mock of Object.values(mocks)) mock.mockReset();
  for (const mock of Object.values(chatMocks)) mock.mockReset();
});

afterEach(() => vi.useRealTimers());

describe('SpecialistsView', () => {
  it('shows the empty state with a way to make the first one', async () => {
    mocks.listSpecialists.mockResolvedValue({ data: [] });
    renderAt();
    expect(await screen.findByText(specialistsCopy.emptyTitle)).toBeInTheDocument();
    expect(mocks.listSpecialists).toHaveBeenCalledWith({ headers: PROOF });
  });

  it('creates a specialist and opens it', async () => {
    mocks.listSpecialists.mockResolvedValue({ data: [] });
    mocks.createSpecialist.mockResolvedValue({ data: specialist() });
    renderAt();
    fireEvent.click(await screen.findByTestId('specialists-new'));
    fireEvent.change(screen.getByLabelText(/Name/), { target: { value: 'Variant triage' } });
    fireEvent.click(screen.getByRole('button', { name: specialistsCopy.create }));
    await waitFor(() =>
      expect(mocks.createSpecialist).toHaveBeenCalledWith({
        body: { name: 'Variant triage', description: '' },
        headers: PROOF,
      })
    );
    expect(await screen.findByTestId('specialist-detail')).toBeInTheDocument();
    // Training is simulated, and the page says so where the person is about to train.
    expect(screen.getByTestId('specialist-simulated-note')).toHaveTextContent(/simulated/);
    // No chats: nothing to train on yet.
    expect(screen.getByTestId('specialist-train')).toBeDisabled();
  });

  it('assigns public chats and never offers a private one', async () => {
    mocks.listSpecialists.mockResolvedValue({ data: [specialist()] });
    mocks.listSidebarSessions.mockResolvedValue({
      data: {
        has_more: false,
        sessions: [chat('s1', 'Cohort query', 'public'), chat('s2', 'Patient notes', 'private')],
      },
    });
    mocks.setSpecialistChats.mockResolvedValue({
      data: specialist({
        sessions: [{ session_id: 's1', added_at: '2026-12-10T10:00:00Z' }],
        chats: [
          {
            session_id: 's1',
            added_at: '2026-12-10T10:00:00Z',
            state: 'usable',
            name: 'Cohort query',
            message_count: 6,
          },
        ],
        usable_chats: 1,
      }),
    });
    renderAt('/specialists?id=sp-1');
    fireEvent.click(await screen.findByTestId('specialist-assign'));
    const dialog = await screen.findByTestId('specialist-assign-dialog');
    await within(dialog).findByText('Cohort query');
    const boxes = within(dialog).getAllByRole('checkbox');
    expect(boxes[1]).toBeDisabled();
    expect(within(dialog).getByText(specialistsCopy.privateChat)).toBeInTheDocument();
    fireEvent.click(boxes[0]);
    fireEvent.click(within(dialog).getByRole('button', { name: 'Assign 1 chat' }));
    await waitFor(() =>
      expect(mocks.setSpecialistChats).toHaveBeenCalledWith({
        path: { id: 'sp-1' },
        body: { session_ids: ['s1'] },
        headers: PROOF,
      })
    );
    expect(await screen.findByTestId('specialist-chats')).toHaveTextContent('Cohort query');
    // One chat is below the recommended minimum: allowed, and said.
    expect(screen.getByTestId('specialist-below-minimum')).toBeInTheDocument();
    expect(screen.getByTestId('specialist-train')).toBeEnabled();
  });

  it('starts a run and shows its progress', async () => {
    const ready = specialist({
      sessions: [{ session_id: 's1', added_at: '2026-12-10T10:00:00Z' }],
      chats: [
        {
          session_id: 's1',
          added_at: '2026-12-10T10:00:00Z',
          state: 'usable',
          name: 'Cohort query',
        },
      ],
      usable_chats: 1,
    });
    mocks.listSpecialists.mockResolvedValue({ data: [ready] });
    mocks.startSpecialistTraining.mockResolvedValue({ data: version() });
    renderAt('/specialists?id=sp-1');
    fireEvent.click(await screen.findByTestId('specialist-train'));
    await waitFor(() =>
      expect(mocks.startSpecialistTraining).toHaveBeenCalledWith({
        path: { id: 'sp-1' },
        body: { backend: 'simulated' },
        headers: PROOF,
      })
    );
    const run = await screen.findByTestId('specialist-current-run');
    expect(run).toHaveTextContent('Step 3 of 40');
    expect(within(run).getByTestId('specialist-loss-chart')).toBeInTheDocument();
    expect(screen.getByTestId('specialist-train')).toBeDisabled();
  });

  it('shows a refusal from the daemon in words', async () => {
    mocks.listSpecialists.mockResolvedValue({
      data: [
        specialist({
          sessions: [{ session_id: 's1', added_at: '2026-12-10T10:00:00Z' }],
          chats: [{ session_id: 's1', added_at: '2026-12-10T10:00:00Z', state: 'usable' }],
          usable_chats: 1,
        }),
      ],
    });
    mocks.startSpecialistTraining.mockResolvedValue({
      error: { message: 'Only you can change a specialist.' },
    });
    renderAt('/specialists?id=sp-1');
    fireEvent.click(await screen.findByTestId('specialist-train'));
    expect(await screen.findByTestId('specialist-action-error')).toHaveTextContent(
      'Only you can change a specialist.'
    );
  });

  it('marks a ready version with the model name to copy', async () => {
    mocks.listSpecialists.mockResolvedValue({
      data: [specialist({ versions: [version({ status: 'ready', current_step: 40 })] })],
    });
    renderAt('/specialists?id=sp-1');
    const run = await screen.findByTestId('specialist-current-run');
    expect(run).toHaveTextContent('Ready');
    expect(run).toHaveTextContent('specialist:sp-1@v1');
  });

  it('starts a chat with a ready version and opens it', async () => {
    mocks.listSpecialists.mockResolvedValue({
      data: [specialist({ versions: [version({ status: 'ready', current_step: 40 })] })],
    });
    chatMocks.createSession.mockResolvedValue({ id: 'chat-9' });
    mocks.startSpecialistChat.mockResolvedValue({ data: { examples: 3 } });
    renderAt('/specialists?id=sp-1');
    fireEvent.click(await screen.findByTestId('specialist-chat'));
    await waitFor(() =>
      expect(chatMocks.setView).toHaveBeenCalledWith('pair', {
        resumeSessionId: 'chat-9',
        disableAnimation: true,
      })
    );
    expect(chatMocks.createSession).toHaveBeenCalledWith('/work', { noExtensions: true });
    expect(mocks.startSpecialistChat).toHaveBeenCalledWith({
      path: { id: 'sp-1', version: 1 },
      body: { session_id: 'chat-9' },
      headers: PROOF,
    });
    expect(mocks.deleteSession).not.toHaveBeenCalled();
  });

  it('deletes the empty chat when the version refuses to bind', async () => {
    mocks.listSpecialists.mockResolvedValue({
      data: [specialist({ versions: [version({ status: 'ready', current_step: 40 })] })],
    });
    chatMocks.createSession.mockResolvedValue({ id: 'chat-9' });
    mocks.startSpecialistChat.mockResolvedValue({
      error: { message: 'Version 1 is not ready.' },
    });
    mocks.deleteSession.mockResolvedValue({});
    renderAt('/specialists?id=sp-1');
    fireEvent.click(await screen.findByTestId('specialist-chat'));
    expect(await screen.findByTestId('specialist-action-error')).toHaveTextContent(
      'Version 1 is not ready.'
    );
    expect(mocks.deleteSession).toHaveBeenCalledWith({
      path: { session_id: 'chat-9' },
      headers: PROOF,
    });
    expect(chatMocks.setView).not.toHaveBeenCalled();
  });

  it('offers no chat for a version that is not ready', async () => {
    mocks.listSpecialists.mockResolvedValue({ data: [specialist({ versions: [version()] })] });
    renderAt('/specialists?id=sp-1');
    await screen.findByTestId('specialist-current-run');
    expect(screen.queryByTestId('specialist-chat')).toBeNull();
  });
});
