import { useEffect, useState } from 'react';
import { ModalShell } from '../ModalShell';
import { Button } from '../ui/button';
import { Field } from '../ui/field';
import { Input } from '../ui/input';
import { Note } from '../ui/note';
import { Textarea } from '../ui/textarea';
import { specialistsCopy as copy } from './copy';

/** Name and purpose, for a new specialist or a rename. */
export function SpecialistFormDialog({
  open,
  mode,
  initialName = '',
  initialDescription = '',
  onCancel,
  onSubmit,
}: {
  open: boolean;
  mode: 'create' | 'rename';
  initialName?: string;
  initialDescription?: string;
  onCancel: () => void;
  onSubmit: (values: { name: string; description: string }) => Promise<void>;
}) {
  const [name, setName] = useState(initialName);
  const [description, setDescription] = useState(initialDescription);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (!open) return;
    setName(initialName);
    setDescription(initialDescription);
    setError(null);
  }, [open, initialName, initialDescription]);

  const submit = async (event?: React.FormEvent) => {
    event?.preventDefault();
    if (!name.trim()) return;
    setBusy(true);
    setError(null);
    try {
      await onSubmit({ name: name.trim(), description: description.trim() });
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure));
    } finally {
      setBusy(false);
    }
  };

  return (
    <ModalShell
      open={open}
      onOpenChange={(next) => !next && onCancel()}
      purpose="form"
      title={mode === 'create' ? copy.newTitle : copy.renameTitle}
      testId="specialist-form-dialog"
      footer={
        <>
          <Button variant="secondary" onClick={onCancel}>
            {copy.cancel}
          </Button>
          <Button
            type="submit"
            form="specialist-form"
            disabled={busy || !name.trim()}
            aria-busy={busy}
          >
            {mode === 'create' ? copy.create : copy.save}
          </Button>
        </>
      }
    >
      <form id="specialist-form" className="flex flex-col gap-4" onSubmit={(e) => void submit(e)}>
        <Field id="specialist-name" label={copy.nameLabel} required>
          <Input
            id="specialist-name"
            value={name}
            maxLength={64}
            placeholder={copy.namePlaceholder}
            onChange={(e) => setName(e.target.value)}
            autoFocus
          />
        </Field>
        <Field
          id="specialist-description"
          label={copy.descriptionLabel}
          info={copy.descriptionInfo}
        >
          <Textarea
            id="specialist-description"
            value={description}
            maxLength={1000}
            rows={3}
            placeholder={copy.descriptionPlaceholder}
            onChange={(e) => setDescription(e.target.value)}
          />
        </Field>
        {error ? (
          <Note tone="danger" role="alert" testId="specialist-form-error">
            {error}
          </Note>
        ) : null}
      </form>
    </ModalShell>
  );
}
