import type { Session } from '../../api';
import { InfoTip } from '../ui/info-tip';
import { plural } from './copy';

/** What a chat started from a Ready version carries, as `serving.rs` writes it. */
export interface SpecialistChatBinding {
  specialist_id: string;
  version: number;
  name: string;
  model_ref: string;
  examples: number;
}

/** The binding on a chat, or null. Read defensively: `extension_data` is untyped JSON. */
export function specialistBindingOf(
  extensionData: Session['extension_data'] | null | undefined
): SpecialistChatBinding | null {
  const raw = (extensionData as Record<string, unknown> | null | undefined)?.['specialist.v1'];
  if (!raw || typeof raw !== 'object') return null;
  const binding = raw as Partial<SpecialistChatBinding>;
  if (typeof binding.name !== 'string' || typeof binding.version !== 'number') return null;
  return {
    specialist_id: String(binding.specialist_id ?? ''),
    version: binding.version,
    name: binding.name,
    model_ref: String(binding.model_ref ?? ''),
    examples: typeof binding.examples === 'number' ? binding.examples : 0,
  };
}

/**
 * The line above a chat with a specialist: "Specialist {name} v{n}", the kind muted and the name
 * in full ink, like a workflow chat's line. The InfoTip says what is really answering.
 */
export function SpecialistChatHeader({ binding }: { binding: SpecialistChatBinding }) {
  const help =
    `A stand-in until trained models can be served: this chat's model, shown ` +
    `${plural(binding.examples, 'example exchange')} from the version's training chats.`;
  return (
    <div
      className="flex h-8 min-w-0 items-center gap-1 text-secondary"
      data-testid="specialist-chat-header"
    >
      <span className="flex-none text-text-muted">Specialist</span>
      <span className="min-w-0 truncate text-text-default">{binding.name}</span>
      <span className="flex-none text-text-muted tabular-nums">v{binding.version}</span>
      <InfoTip label="this specialist chat" help={help} />
    </div>
  );
}
