import { useCallback, useState } from 'react';
import { useSearchParams } from 'react-router-dom';
import type { AssignedChat, SpecialistVersion, SpecialistView } from '../../api';
import { useExtensionsListIfProvided } from '../ConfigContext';
import { useNavigation } from '../../hooks/useNavigation';
import { MainPanelLayout } from '../Layout/MainPanelLayout';
import { PageHeader, PageHeaderMenu } from '../Layout/PageHeader';
import { ReadableContent } from '../Layout/ReadableContent';
import { ENTITY_ICONS } from '../icons/entity-icons';
import { ScrollArea } from '../ui/scroll-area';
import { Button } from '../ui/button';
import { CopyField } from '../ui/copy-field';
import { DangerousConfirmDialog } from '../ui/DangerousConfirmDialog';
import { EmptyState } from '../ui/empty-state';
import { InfoTip } from '../ui/info-tip';
import { Note } from '../ui/note';
import { Progress } from '../ui/progress';
import { RowActions, RowContextMenu, type RowActionItem } from '../ui/row-actions';
import { AssignChatsDialog } from './AssignChatsDialog';
import { LossChart } from './LossChart';
import { SpecialistFormDialog } from './SpecialistFormDialog';
import { STAGES, STATUS_WORDS, isActive, plural, specialistsCopy as copy } from './copy';
import {
  assignChats,
  cancelTraining,
  newSpecialist,
  removeSpecialist,
  renameSpecialist,
  startChatWithVersion,
  startTraining,
} from './specialistsApi';
import { useSpecialists } from './useSpecialists';
import './specialists.css';

const SpecialistIcon = ENTITY_ICONS.specialist;

function latestVersion(specialist: SpecialistView): SpecialistVersion | undefined {
  return specialist.versions[specialist.versions.length - 1];
}

/** The one line under a specialist's name in the list. */
function summaryLine(specialist: SpecialistView): string {
  const ready = [...specialist.versions].reverse().find((v) => v.status === 'ready');
  const parts = [plural(specialist.chats.length, 'chat')];
  parts.push(ready ? `v${ready.version} ready` : 'Not trained yet');
  return parts.join(' · ');
}

function StatusWord({ version }: { version: SpecialistVersion }) {
  return (
    <span className="br-specialist-status text-chip" data-status={version.status}>
      {STATUS_WORDS[version.status]}
    </span>
  );
}

function SectionHead({
  title,
  info,
  count,
  action,
}: {
  title: string;
  info?: string;
  count?: number;
  action?: React.ReactNode;
}) {
  return (
    <div className="br-specialist-section__head">
      <h2 className="text-caps text-text-muted">
        {title}
        {count !== undefined ? <span className="tabular-nums"> {count}</span> : null}
      </h2>
      {info ? <InfoTip label={title} help={info} /> : null}
      <span className="flex-1" />
      {action}
    </div>
  );
}

function StageLine({ version }: { version: SpecialistVersion }) {
  const reached = STAGES.findIndex((stage) => stage.status === version.status);
  const failedAt =
    version.status === 'failed' ||
    version.status === 'cancelled' ||
    version.status === 'interrupted';
  return (
    <ol className="br-specialist-stages text-supporting" aria-label="Stages">
      {STAGES.map((stage, index) => {
        const state =
          version.status === 'ready' || (reached !== -1 && index < reached)
            ? 'done'
            : index === reached
              ? 'current'
              : 'todo';
        return (
          <li key={stage.status} data-state={failedAt && state === 'todo' ? 'todo' : state}>
            {stage.label}
          </li>
        );
      })}
    </ol>
  );
}

function datasetLine(version: SpecialistVersion): string | null {
  const data = version.dataset;
  if (!data) return null;
  return [
    plural(data.sessions, 'chat'),
    plural(data.examples, 'example'),
    plural(data.target_messages, 'reply', 'replies'),
    `~${data.approx_tokens.toLocaleString()} tokens`,
  ].join(' · ');
}

function CurrentRun({
  specialist,
  version,
  onStop,
  onChat,
  stopping,
}: {
  specialist: SpecialistView;
  version: SpecialistVersion;
  onStop: () => void;
  onChat: () => void;
  stopping: boolean;
}) {
  const active = isActive(version.status);
  const line = datasetLine(version);
  const chatName = (id: string) =>
    specialist.chats.find((chat) => chat.session_id === id)?.name ?? 'A chat';
  return (
    <div className="br-specialist-run br-fill-surface" data-testid="specialist-current-run">
      <div className="br-specialist-run__head">
        <span className="text-label text-text-default">Version {version.version}</span>
        <StatusWord version={version} />
        <span className="flex-1" />
        {version.status === 'training' ? (
          <span className="text-supporting text-text-muted tabular-nums">
            Step {version.current_step} of {version.total_steps}
          </span>
        ) : null}
        {active ? (
          <Button size="sm" variant="secondary" onClick={onStop} disabled={stopping}>
            {copy.stop}
          </Button>
        ) : null}
        {version.status === 'ready' ? (
          <>
            <InfoTip label="chatting with a version" help={copy.standInInfo} />
            <Button
              size="sm"
              variant="secondary"
              onClick={onChat}
              disabled={stopping}
              data-testid="specialist-chat"
            >
              {stopping ? copy.startingChat : copy.chatWith(version.version)}
            </Button>
          </>
        ) : null}
      </div>
      <StageLine version={version} />
      {active ? (
        <Progress
          size="thin"
          label={`Version ${version.version} progress`}
          indeterminate={version.status !== 'training'}
          value={version.current_step}
          max={Math.max(version.total_steps, 1)}
        />
      ) : null}
      <LossChart
        metrics={version.metrics}
        totalSteps={version.total_steps}
        label={`Version ${version.version} loss`}
      />
      {line ? <p className="text-supporting text-text-muted tabular-nums">{line}</p> : null}
      {version.dataset?.excluded?.length ? (
        <Note tone="warning" testId="specialist-excluded">
          {plural(version.dataset.excluded.length, 'chat')} left out:{' '}
          {version.dataset.excluded
            .map((item) => `${chatName(item.session_id)} (${item.reason.replace(/\.$/, '')})`)
            .join('; ')}
          .
        </Note>
      ) : null}
      {version.error ? (
        <Note tone={version.status === 'failed' ? 'danger' : 'warning'} role="alert">
          {version.error}
        </Note>
      ) : null}
      {version.status === 'ready' ? (
        <CopyField label={copy.modelName} value={version.model_ref} size="code" />
      ) : null}
    </div>
  );
}

function VersionRow({
  version,
  onChat,
  busy,
}: {
  version: SpecialistVersion;
  onChat: () => void;
  busy: boolean;
}) {
  const last = version.metrics[version.metrics.length - 1];
  const meta = [
    version.dataset ? plural(version.dataset.examples, 'example') : null,
    last ? `final loss ${last.loss.toFixed(3)}` : null,
    new Date(version.created_at).toLocaleDateString(),
  ]
    .filter(Boolean)
    .join(' · ');
  return (
    <li className="br-specialist-row" data-testid={`specialist-version-${version.version}`}>
      <span className="text-secondary text-text-default tabular-nums">v{version.version}</span>
      <StatusWord version={version} />
      <span className="flex-1 truncate text-supporting text-text-muted tabular-nums">{meta}</span>
      {version.status === 'ready' ? (
        <Button
          size="sm"
          variant="ghost"
          onClick={onChat}
          disabled={busy}
          data-testid={`specialist-chat-${version.version}`}
        >
          {copy.chatWith(version.version)}
        </Button>
      ) : null}
    </li>
  );
}

function ChatRow({ chat, onRemove }: { chat: AssignedChat; onRemove: () => void }) {
  const menu: RowActionItem[] = [{ label: copy.removeChat, onSelect: onRemove }];
  const secondary =
    chat.state === 'private'
      ? 'Private now: left out of the next run'
      : chat.state === 'missing'
        ? 'Deleted: left out of the next run'
        : [
            chat.message_count != null ? plural(chat.message_count, 'message') : null,
            chat.updated_at ? new Date(chat.updated_at).toLocaleDateString() : null,
          ]
            .filter(Boolean)
            .join(' · ');
  return (
    <RowContextMenu items={menu}>
      <li className="br-specialist-row group" data-state={chat.state}>
        <span className="br-specialist-row__text">
          <span className="truncate text-secondary text-text-default">
            {chat.name ?? (chat.state === 'missing' ? 'Deleted chat' : 'Private chat')}
          </span>
          <span className="truncate text-supporting text-text-muted tabular-nums">{secondary}</span>
        </span>
        <RowActions menu={menu} size="xs" menuLabel={`Actions for ${chat.name ?? 'chat'}`} />
      </li>
    </RowContextMenu>
  );
}

function SpecialistDetail({
  specialist,
  onBack,
  onChanged,
  onDeleted,
}: {
  specialist: SpecialistView;
  onBack: () => void;
  onChanged: (view: SpecialistView) => void;
  onDeleted: () => void;
}) {
  const [actionError, setActionError] = useState<string | null>(null);
  const [assigning, setAssigning] = useState(false);
  const [renaming, setRenaming] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [busy, setBusy] = useState(false);
  const current = latestVersion(specialist);
  const running = current ? isActive(current.status) : false;
  const older = specialist.versions.slice(0, -1).reverse();

  const act = useCallback(async (work: () => Promise<void>) => {
    setBusy(true);
    setActionError(null);
    try {
      await work();
    } catch (error) {
      setActionError(error instanceof Error ? error.message : String(error));
    } finally {
      setBusy(false);
    }
  }, []);

  const train = () =>
    act(async () => {
      const version = await startTraining(specialist.id);
      onChanged({ ...specialist, versions: [...specialist.versions, version] });
    });

  const stop = () =>
    act(async () => {
      if (!current) return;
      const version = await cancelTraining(specialist.id, current.version);
      onChanged({
        ...specialist,
        versions: specialist.versions.map((v) => (v.version === version.version ? version : v)),
      });
    });

  const extensions = useExtensionsListIfProvided();
  const setView = useNavigation();
  const chatWith = (version: number) =>
    act(async () => {
      const sessionId = await startChatWithVersion(specialist.id, version, [...extensions]);
      setView('pair', { resumeSessionId: sessionId, disableAnimation: true });
    });

  const removeChat = (sessionId: string) =>
    act(async () => {
      onChanged(
        await assignChats(
          specialist.id,
          specialist.chats.map((c) => c.session_id).filter((id) => id !== sessionId)
        )
      );
    });

  const menu: RowActionItem[] = [
    { label: copy.rename, onSelect: () => setRenaming(true), testId: 'specialist-rename' },
    { kind: 'separator' },
    {
      label: copy.delete,
      onSelect: () => setDeleting(true),
      destructive: true,
      disabled: running,
      testId: 'specialist-delete',
    },
  ];

  const canTrain = specialist.usable_chats > 0 && !running;

  return (
    <div className="flex min-h-0 flex-1 flex-col" data-testid="specialist-detail">
      <PageHeader
        title={specialist.name}
        info={specialist.description || undefined}
        onBack={onBack}
        backLabel={copy.back}
        actions={
          <>
            <PageHeaderMenu items={menu} />
            <Button
              onClick={() => void train()}
              disabled={!canTrain || busy}
              data-testid="specialist-train"
            >
              {running ? copy.training : copy.train}
            </Button>
          </>
        }
      />
      <ScrollArea className="biorouter-scroll-fade-top flex-1" paddingX={1}>
        <ReadableContent size="chat" className="br-page-headroom px-6 pb-8">
          <div className="br-specialist-page">
            <Note tone="neutral" testId="specialist-simulated-note">
              {copy.simulatedNote}
            </Note>
            {actionError ? (
              <Note tone="danger" role="alert" testId="specialist-action-error">
                {actionError}
              </Note>
            ) : null}

            <section className="br-specialist-section" aria-label={copy.versionsSection}>
              <SectionHead title={copy.versionsSection} count={specialist.versions.length} />
              {current ? (
                <CurrentRun
                  specialist={specialist}
                  version={current}
                  onStop={() => void stop()}
                  onChat={() => void chatWith(current.version)}
                  stopping={busy}
                />
              ) : (
                <p className="text-body text-text-muted">{copy.noVersions}</p>
              )}
              {older.length ? (
                <ul className="br-specialist-rows br-rows-flat">
                  {older.map((version) => (
                    <VersionRow
                      key={version.version}
                      version={version}
                      busy={busy}
                      onChat={() => void chatWith(version.version)}
                    />
                  ))}
                </ul>
              ) : null}
            </section>

            <section className="br-specialist-section" aria-label={copy.chatsSection}>
              <SectionHead
                title={copy.chatsSection}
                info={copy.chatsInfo}
                count={specialist.chats.length}
                action={
                  <Button
                    size="sm"
                    variant="secondary"
                    onClick={() => setAssigning(true)}
                    data-testid="specialist-assign"
                  >
                    {copy.assignChats}
                  </Button>
                }
              />
              {specialist.chats.length > 0 &&
              specialist.usable_chats < specialist.recommended_min_chats ? (
                <Note tone="warning" testId="specialist-below-minimum">
                  {copy.belowMinimum(specialist.recommended_min_chats)}
                </Note>
              ) : null}
              {specialist.chats.length === 0 ? (
                <p className="text-body text-text-muted">{copy.noChats}</p>
              ) : (
                <ul className="br-specialist-rows br-rows-flat" data-testid="specialist-chats">
                  {specialist.chats.map((chat) => (
                    <ChatRow
                      key={chat.session_id}
                      chat={chat}
                      onRemove={() => void removeChat(chat.session_id)}
                    />
                  ))}
                </ul>
              )}
            </section>

            <section className="br-specialist-section" aria-label={copy.detailsSection}>
              <SectionHead title={copy.detailsSection} />
              <dl className="br-specialist-details text-secondary">
                <dt className="text-text-muted">{copy.baseModel}</dt>
                <dd className="text-text-default">{specialist.base_model}</dd>
                <dt className="text-text-muted">{copy.backend}</dt>
                <dd className="text-text-default">{copy.backendSimulated}</dd>
              </dl>
            </section>
          </div>
        </ReadableContent>
      </ScrollArea>

      <AssignChatsDialog
        open={assigning}
        initial={specialist.chats.map((chat) => chat.session_id)}
        onCancel={() => setAssigning(false)}
        onSave={async (ids) => {
          onChanged(await assignChats(specialist.id, ids));
          setAssigning(false);
        }}
      />
      <SpecialistFormDialog
        open={renaming}
        mode="rename"
        initialName={specialist.name}
        initialDescription={specialist.description}
        onCancel={() => setRenaming(false)}
        onSubmit={async (values) => {
          onChanged(await renameSpecialist(specialist.id, values));
          setRenaming(false);
        }}
      />
      <DangerousConfirmDialog
        open={deleting}
        title={copy.deleteTitle(specialist.name)}
        description={copy.deleteBody}
        confirmLabel={copy.deleteConfirm}
        busy={busy}
        onCancel={() => setDeleting(false)}
        onConfirm={() =>
          void act(async () => {
            await removeSpecialist(specialist.id);
            setDeleting(false);
            onDeleted();
          })
        }
      />
    </div>
  );
}

/**
 * The Specialists page (`/specialists`, under the sidebar's Components after Models): models
 * post-trained on chats the person assigns. The list, and a drill-in per specialist at
 * `?id=<id>`. Design: `docs/model-routing/specialists-prototype.md`.
 */
export default function SpecialistsView() {
  const { specialists, loadError, replace, drop } = useSpecialists();
  const [searchParams, setSearchParams] = useSearchParams();
  const [creating, setCreating] = useState(false);
  const selectedId = searchParams.get('id');
  const selected = specialists?.find((s) => s.id === selectedId) ?? null;

  const open = (id: string | null) => setSearchParams(id ? { id } : {}, { replace: false });

  return (
    <MainPanelLayout removeTopPadding>
      {selected ? (
        <SpecialistDetail
          specialist={selected}
          onBack={() => open(null)}
          onChanged={replace}
          onDeleted={() => {
            drop(selected.id);
            open(null);
          }}
        />
      ) : (
        <div className="flex min-h-0 flex-1 flex-col" data-testid="specialists-view">
          <PageHeader
            title={copy.title}
            info={copy.info}
            adornment={specialists?.length ? specialists.length : undefined}
            actions={
              <Button onClick={() => setCreating(true)} data-testid="specialists-new">
                {copy.newSpecialist}
              </Button>
            }
          />
          <ScrollArea className="biorouter-scroll-fade-top flex-1" paddingX={1}>
            <ReadableContent size="chat" className="br-page-headroom px-6 pb-8">
              {loadError ? (
                <Note tone="warning" className="mb-3" testId="specialists-load-error">
                  {copy.loadFailed(loadError)}
                </Note>
              ) : null}
              {specialists && specialists.length === 0 ? (
                <EmptyState
                  icon={SpecialistIcon as never}
                  title={copy.emptyTitle}
                  description={copy.emptyBody}
                  actions={
                    <Button variant="secondary" onClick={() => setCreating(true)}>
                      {copy.newSpecialist}
                    </Button>
                  }
                />
              ) : (
                <ul className="br-specialist-rows br-rows-flat" data-testid="specialists-list">
                  {(specialists ?? []).map((specialist) => {
                    const latest = latestVersion(specialist);
                    return (
                      <li key={specialist.id}>
                        <button
                          type="button"
                          className="br-specialist-row br-specialist-row--link"
                          onClick={() => open(specialist.id)}
                        >
                          <SpecialistIcon className="br-specialist-row__icon" />
                          <span className="br-specialist-row__text">
                            <span className="truncate text-label text-text-default">
                              {specialist.name}
                            </span>
                            <span className="truncate text-supporting text-text-muted tabular-nums">
                              {specialist.description || summaryLine(specialist)}
                            </span>
                          </span>
                          {specialist.description ? (
                            <span className="text-supporting text-text-muted tabular-nums">
                              {summaryLine(specialist)}
                            </span>
                          ) : null}
                          {latest && isActive(latest.status) ? (
                            <StatusWord version={latest} />
                          ) : null}
                        </button>
                      </li>
                    );
                  })}
                </ul>
              )}
            </ReadableContent>
          </ScrollArea>
        </div>
      )}
      <SpecialistFormDialog
        open={creating}
        mode="create"
        onCancel={() => setCreating(false)}
        onSubmit={async (values) => {
          const made = await newSpecialist(values);
          replace(made);
          setCreating(false);
          open(made.id);
        }}
      />
    </MainPanelLayout>
  );
}
