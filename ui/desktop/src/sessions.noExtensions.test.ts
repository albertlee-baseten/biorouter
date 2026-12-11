import { beforeEach, describe, expect, it, vi } from 'vitest';
import { createSession } from './sessions';

/**
 * `noExtensions` sends an EMPTY override list. The daemon reads `[]` as "no extensions" and an
 * absent list as "the configured defaults", so dropping the empty list (which `extensionConfigs`
 * does) would silently start the chat with every default extension.
 */

const mocks = vi.hoisted(() => ({ startAgent: vi.fn() }));

vi.mock('./api', async (importOriginal) => ({
  ...(await importOriginal<typeof import('./api')>()),
  startAgent: mocks.startAgent,
}));
vi.mock('./utils/userAction', () => ({ userActionHeaders: async () => ({}) }));

describe('createSession with noExtensions', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mocks.startAgent.mockResolvedValue({ data: { id: 'new-session' } });
  });

  it('sends an empty override list', async () => {
    await createSession('/tmp/workspace', { noExtensions: true });
    expect(mocks.startAgent.mock.calls[0][0].body).toEqual({
      working_dir: '/tmp/workspace',
      extension_overrides: [],
    });
  });

  it('wins over extension configs', async () => {
    await createSession('/tmp/workspace', {
      noExtensions: true,
      extensionConfigs: [{ type: 'builtin', name: 'developer' } as never],
    });
    expect(mocks.startAgent.mock.calls[0][0].body.extension_overrides).toEqual([]);
  });

  it('sends no override list by default', async () => {
    await createSession('/tmp/workspace', { extensionConfigs: [] });
    expect(mocks.startAgent.mock.calls[0][0].body).not.toHaveProperty('extension_overrides');
  });
});
