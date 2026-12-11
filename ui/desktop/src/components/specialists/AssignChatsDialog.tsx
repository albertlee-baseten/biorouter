import { useEffect, useMemo, useState } from 'react';
import type { SessionSummary } from '../../api';
import { ModalShell } from '../ModalShell';
import { Button } from '../ui/button';
import { Checkbox } from '../ui/Checkbox';
import { FilterInput } from '../ui/filter-input';
import { Note } from '../ui/note';
import { specialistsCopy as copy, plural } from './copy';
import { fetchChatsForPicker } from './specialistsApi';

/**
 * Pick the chats a specialist learns from. Private chats are listed (so the person is not left
 * wondering where one went) but cannot be checked: specialists train and run on Baseten, a public
 * host. The daemon refuses one anyway.
 */
export function AssignChatsDialog({
  open,
  initial,
  onCancel,
  onSave,
}: {
  open: boolean;
  initial: ReadonlyArray<string>;
  onCancel: () => void;
  onSave: (sessionIds: string[]) => Promise<void>;
}) {
  const [chats, setChats] = useState<SessionSummary[] | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [filter, setFilter] = useState('');
  const [chosen, setChosen] = useState<Set<string>>(() => new Set(initial));

  useEffect(() => {
    if (!open) return;
    setChosen(new Set(initial));
    setFilter('');
    setSaveError(null);
    let live = true;
    fetchChatsForPicker()
      .then((rows) => live && setChats(rows))
      .catch((error: Error) => live && setLoadError(error.message));
    return () => {
      live = false;
    };
    // `initial` is read when the dialog opens, not on every parent render.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  const shown = useMemo(() => {
    const needle = filter.trim().toLowerCase();
    return (chats ?? []).filter((chat) => !needle || chat.name.toLowerCase().includes(needle));
  }, [chats, filter]);

  const toggle = (id: string) =>
    setChosen((current) => {
      const next = new Set(current);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });

  const save = async () => {
    setSaving(true);
    setSaveError(null);
    try {
      // Keep chats already assigned that the picker does not list (deleted or now private), so
      // saving never silently drops them; the page shows their state and a remove action.
      const listed = new Set((chats ?? []).map((chat) => chat.id));
      const kept = initial.filter((id) => !listed.has(id));
      await onSave([...kept, ...Array.from(chosen).filter((id) => listed.has(id))]);
    } catch (error) {
      setSaveError(error instanceof Error ? error.message : String(error));
    } finally {
      setSaving(false);
    }
  };

  const count = Array.from(chosen).filter((id) =>
    (chats ?? []).some((chat) => chat.id === id)
  ).length;

  return (
    <ModalShell
      open={open}
      onOpenChange={(next) => !next && onCancel()}
      size="lg"
      purpose="form"
      title={copy.assignTitle}
      subtitle={copy.assignSubtitle}
      scrollBody
      testId="specialist-assign-dialog"
      footer={
        <>
          <Button variant="secondary" onClick={onCancel}>
            {copy.cancel}
          </Button>
          <Button
            onClick={() => void save()}
            disabled={saving || chats === null}
            aria-busy={saving}
          >
            {copy.assignSave(count)}
          </Button>
        </>
      }
    >
      <div className="flex flex-col gap-3">
        <FilterInput
          value={filter}
          onValueChange={setFilter}
          label="Filter chats"
          findShortcut={false}
        />
        {loadError ? (
          <Note tone="warning" role="alert">
            {loadError}
          </Note>
        ) : null}
        {saveError ? (
          <Note tone="danger" role="alert" testId="specialist-assign-error">
            {saveError}
          </Note>
        ) : null}
        {chats === null && !loadError ? (
          <p className="text-supporting text-text-muted">{copy.chatsLoading}</p>
        ) : chats && chats.length === 0 ? (
          <p className="text-body text-text-muted">{copy.assignEmpty}</p>
        ) : shown.length === 0 && chats ? (
          <p className="text-body text-text-muted">{copy.assignNoMatch}</p>
        ) : (
          <ul className="br-specialist-picker br-rows-flat" aria-label="Chats">
            {shown.map((chat) => {
              const isPrivate = chat.privacy_tier === 'private';
              const id = `specialist-chat-${chat.id}`;
              return (
                <li
                  key={chat.id}
                  className="br-specialist-picker__row"
                  data-private={isPrivate || undefined}
                >
                  <Checkbox
                    id={id}
                    checked={chosen.has(chat.id) && !isPrivate}
                    disabled={isPrivate}
                    onChange={() => toggle(chat.id)}
                  />
                  <label htmlFor={id} className="br-specialist-picker__text">
                    <span className="truncate text-secondary text-text-default">{chat.name}</span>
                    <span className="text-supporting text-text-muted tabular-nums">
                      {isPrivate
                        ? copy.privateChat
                        : `${plural(chat.message_count, 'message')} · ${new Date(
                            chat.updated_at
                          ).toLocaleDateString()}`}
                    </span>
                  </label>
                </li>
              );
            })}
          </ul>
        )}
      </div>
    </ModalShell>
  );
}
