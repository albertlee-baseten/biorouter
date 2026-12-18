import { useState } from 'react';
import type {
  JobStatus,
  LearningAction,
  LearningJobView,
  LearningLineageView,
} from '../../api/types.gen';
import { AlertTriangle, ChevronDown, ChevronRight, Info } from '../icons/app-icons';
import { KnowledgePaneHeader } from '../knowledge/KnowledgePaneHeader';
import { Badge, type BadgeTone } from '../ui/badge';
import { Button } from '../ui/button';
import { InfoTip } from '../ui/info-tip';
import { Note } from '../ui/note';
import { SettingRow, SettingSection } from '../ui/setting-row';
import { Sheet, SheetContent, SheetTitle } from '../ui/sheet';
import { Spinner } from '../ui/spinner';
import { Switch } from '../ui/switch';
import { runLearningAction, saveLearningSettings } from './learningApi';
import type { SessionLearningState } from './useSessionLearning';
import './learning.css';

/** Every string the Learning panel shows. Tests import these. */
export const learningCopy = {
  title: 'Continuous learning',
  close: 'Close continuous learning',
  learn: 'Learn from this chat',
  learnHelp:
    'Each turn you send becomes one training step for a specialist model. Off by default, and only this chat is used.',
  pause: 'Pause new steps',
  pauseHelp: 'Turns are still recorded while paused; no new step starts until you resume.',
  offHint: 'Learning is off. Turn it on, then send a message.',
  driver: 'Driver',
  driverHelp:
    'The model answering this chat. Routing is decided before turns 1, 11, 21 and so on, and a specialist is only a candidate once its checkpoint can serve.',
  nextRoute: (turn: number) => `Next routing decision before turn ${turn}`,
  noRoute: 'No routing decision yet',
  timeline: 'Timeline',
  timelineHelp:
    'One row per turn you sent. Loss values from different objectives are not comparable, and a falling loss is not proof the model improved.',
  noJobs: 'No turns recorded yet.',
  specialists: 'Specialists',
  specialistsHelp:
    'Scenario lineages the driver inferred. Each successful step adds a checkpoint to its lineage.',
  noSpecialists: 'No specialist has trained yet.',
  operations: 'Operations',
  retry: 'Retry failed steps',
  reconcile: 'Reconcile uncertain steps',
  stop: 'Stop remote resources',
  invalid: 'Invalid objective on next step',
  invalidHelp:
    'Test control. The next step runs a loss that ignores the model, which validation must refuse.',
  resources: 'Remote resources',
  noResources: 'None owned',
  turn: (ordinal: number) => `Turn ${ordinal}`,
  pendingAssessment: 'Awaiting the driver’s assessment',
  status: {
    queued: 'Queued',
    running: 'Running',
    succeeded: 'Trained',
    failed: 'Failed',
    uncertain: 'Uncertain',
  } satisfies Record<JobStatus, string>,
};

const STATUS_TONE: Record<JobStatus, BadgeTone> = {
  queued: 'neutral',
  running: 'info',
  succeeded: 'success',
  failed: 'danger',
  uncertain: 'warning',
};

const OUTCOME_TONE: Record<string, BadgeTone> = {
  success: 'success',
  partial: 'warning',
  failure: 'danger',
  unknown: 'neutral',
};

function seconds(from?: number | null, to?: number | null): string | null {
  if (!from || !to || to < from) return null;
  return `${((to - from) / 1000).toFixed(1)}s`;
}

function time(ms?: number | null): string {
  return ms ? new Date(ms).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }) : '';
}

function Field({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="br-learning-field">
      <dt className="text-supporting text-text-muted">{label}</dt>
      <dd className="text-secondary text-text-default">{children}</dd>
    </div>
  );
}

function JobDetail({ job }: { job: LearningJobView }) {
  const metrics = Object.entries(job.metrics);
  return (
    <div className="br-learning-detail" data-testid={`learning-job-detail-${job.ordinal}`}>
      {job.error && (
        <Note
          tone={job.status === 'uncertain' ? 'warning' : 'danger'}
          icon={AlertTriangle}
          role="alert"
        >
          {job.error}
        </Note>
      )}
      {job.assessmentNote && (
        <Note tone="neutral" icon={Info}>
          {job.assessmentNote}
        </Note>
      )}
      <dl className="br-learning-fields">
        {job.requestPreview && <Field label="Request">{job.requestPreview}</Field>}
        <Field label="Served by">{job.servedBy || 'Unknown'}</Field>
        <Field label="Assessed by">
          {job.assessmentSource === 'pending' ? 'Pending' : job.assessmentSource}
          {job.assessmentInputTokens != null &&
            ` · ${job.assessmentInputTokens.toLocaleString()} in, ${(job.assessmentOutputTokens ?? 0).toLocaleString()} out`}
        </Field>
        {job.scenarioDescription && <Field label="Scenario">{job.scenarioDescription}</Field>}
        {job.rubric && <Field label="Rubric">{job.rubric}</Field>}
        {job.revisions.length > 0 && (
          <Field label="Outcome">
            <ol className="br-learning-revisions">
              {job.revisions.map((revision) => (
                <li key={revision.version}>
                  <Badge tone={OUTCOME_TONE[revision.outcome] ?? 'neutral'}>
                    {revision.outcome}
                  </Badge>{' '}
                  {revision.rationale}
                  {revision.revisedByTurn !== job.turnId && (
                    <span className="text-text-muted"> · revised by a later turn</span>
                  )}
                </li>
              ))}
            </ol>
          </Field>
        )}
        {job.objectiveSummary && (
          <Field label="Objective">
            {job.objectiveSummary}
            {job.objectiveInjected && <span className="text-text-warning"> · test control</span>}
          </Field>
        )}
        {job.lineageId && (
          <Field label="Lineage">
            {job.lineageId} · step {job.lineageStep}
          </Field>
        )}
        {job.loss != null && Number.isFinite(job.loss) && (
          <Field label="Loss">
            <span className="tabular-nums">{job.loss.toFixed(4)}</span>
          </Field>
        )}
        {metrics.length > 0 && (
          <Field label="Metrics">
            <span className="tabular-nums">
              {metrics.map(([key, value]) => `${key} ${Number(value.toPrecision(4))}`).join(' · ')}
            </span>
          </Field>
        )}
        {job.checkpointId && (
          <Field label="Checkpoint">
            <span className="font-mono">{job.checkpointId}</span>
          </Field>
        )}
      </dl>
      {job.stages.length > 0 && (
        <ol className="br-learning-stages text-supporting" aria-label="Stages">
          {job.stages.map((stage, index) => (
            <li key={`${stage.stage}-${index}`}>
              <span className="text-text-muted tabular-nums">{time(stage.at)}</span>{' '}
              <span className="text-text-default">{stage.stage.split('_').join(' ')}</span>
              {stage.detail && <span className="text-text-muted"> · {stage.detail}</span>}
            </li>
          ))}
        </ol>
      )}
      {job.objectiveSource && (
        <div className="br-md-code">
          <div className="br-md-code-head">
            <span className="br-md-code-lang text-supporting text-text-muted">
              objective {job.objectiveHash}
            </span>
          </div>
          <pre className="br-md-code-body br-learning-code" tabIndex={0}>
            {job.objectiveSource}
          </pre>
        </div>
      )}
    </div>
  );
}

function JobRow({ job }: { job: LearningJobView }) {
  const [open, setOpen] = useState(false);
  const Chevron = open ? ChevronDown : ChevronRight;
  const pending = job.assessmentSource === 'pending';
  const secondary = job.error
    ? job.error.split('\n')[0]
    : pending
      ? learningCopy.pendingAssessment
      : [
          job.loss != null && Number.isFinite(job.loss) ? `loss ${job.loss.toFixed(3)}` : null,
          job.checkpointId,
          seconds(job.startedAt, job.finishedAt),
        ]
          .filter(Boolean)
          .join(' · ') || job.requestPreview;
  return (
    <li className="br-learning-job" data-status={job.status}>
      <button
        type="button"
        className="br-learning-row"
        aria-expanded={open}
        onClick={() => setOpen(!open)}
        data-testid={`learning-job-${job.ordinal}`}
      >
        <Chevron className="br-learning-chevron" aria-hidden="true" />
        <span className="br-learning-row-text">
          <span className="br-learning-row-line">
            <span className="text-label text-text-default">{learningCopy.turn(job.ordinal)}</span>
            {job.scenario && <Badge variant="chip">{job.scenario}</Badge>}
            {job.outcome && (
              <Badge tone={OUTCOME_TONE[job.outcome] ?? 'neutral'}>
                {job.outcome}
                {job.revisions.length > 1 ? ' · revised' : ''}
              </Badge>
            )}
            <span className="br-learning-row-status">
              {job.status === 'running' && <Spinner size={14} />}
              <Badge tone={STATUS_TONE[job.status]}>{learningCopy.status[job.status]}</Badge>
            </span>
          </span>
          {secondary && (
            <span className="br-learning-row-meta text-supporting text-text-muted">
              {secondary}
            </span>
          )}
        </span>
      </button>
      {open && <JobDetail job={job} />}
    </li>
  );
}

function LineageRow({ lineage }: { lineage: LearningLineageView }) {
  const serving = lineage.checkpoints.some((checkpoint) => checkpoint.servingReady);
  return (
    <li className="br-learning-lineage">
      <span className="br-learning-row-line">
        <span className="text-label text-text-default">{lineage.scenario}</span>
        <Badge tone={serving ? 'success' : 'neutral'}>{serving ? 'Serving' : 'Not serving'}</Badge>
        <span className="br-learning-row-status text-supporting text-text-muted tabular-nums">
          {lineage.steps} {lineage.steps === 1 ? 'step' : 'steps'}
        </span>
      </span>
      <span className="text-supporting text-text-muted">
        {[
          lineage.description,
          lineage.latestCheckpoint,
          `${lineage.turnsFromThisChat} from this chat`,
        ]
          .filter(Boolean)
          .join(' · ')}
      </span>
    </li>
  );
}

function Stat({ label, value }: { label: string; value: number }) {
  return (
    <div className="br-learning-stat">
      <dt className="text-supporting text-text-muted">{label}</dt>
      <dd className="text-label text-text-default tabular-nums">{value}</dd>
    </div>
  );
}

export interface LearningPanelProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  sessionId: string;
  learning: SessionLearningState;
}

/**
 * The chat's Learning panel: the opt-in switch, the driver and its routing epoch, one row per
 * recorded turn (expandable to the assessment, the generated objective and the step's stages),
 * the specialists those steps trained, and the operations. Everything here is read back from the
 * daemon's store, so a reload shows the same state.
 */
export function LearningPanel({ open, onOpenChange, sessionId, learning }: LearningPanelProps) {
  const { view, error, apply } = learning;
  const [busy, setBusy] = useState<string | null>(null);
  const [message, setMessage] = useState<{ text: string; failed: boolean } | null>(null);

  const save = async (next: { enabled: boolean; paused: boolean }) => {
    setBusy('settings');
    setMessage(null);
    try {
      apply(await saveLearningSettings(sessionId, next));
    } catch (failure) {
      setMessage({ text: (failure as Error).message, failed: true });
    } finally {
      setBusy(null);
    }
  };
  const act = async (action: LearningAction) => {
    setBusy(action);
    setMessage(null);
    try {
      const result = await runLearningAction(sessionId, action);
      apply(result.view);
      setMessage({ text: result.message, failed: false });
    } catch (failure) {
      setMessage({ text: (failure as Error).message, failed: true });
    } finally {
      setBusy(null);
    }
  };

  const jobs = [...(view?.jobs ?? [])].reverse();
  const enabled = view?.enabled ?? false;
  const backend = view?.backend;
  const retryable = view?.jobs.some((job) => job.status === 'failed' && job.retryable) ?? false;

  return (
    <Sheet open={open} onOpenChange={onOpenChange}>
      <SheetContent
        side="right"
        aria-describedby={undefined}
        className="br-knowledge-drawer br-learning-sheet flex flex-col gap-0 p-0"
        data-testid="learning-panel"
      >
        <KnowledgePaneHeader
          sheet
          closeLabel={learningCopy.close}
          title={
            <SheetTitle className="min-w-0 truncate text-label">{learningCopy.title}</SheetTitle>
          }
          actions={
            backend ? (
              <span className="br-learning-backend">
                <Badge tone={backend.live ? 'accent' : 'neutral'}>{backend.label}</Badge>
              </span>
            ) : null
          }
        />
        <div className="br-learning-body">
          {!view && !error && (
            <div role="status" className="flex items-center gap-2 text-secondary text-text-muted">
              <Spinner /> Loading
            </div>
          )}
          {error && (
            <Note tone="danger" icon={AlertTriangle} role="alert">
              {error}
            </Note>
          )}
          {message && (
            <Note
              tone={message.failed ? 'danger' : 'neutral'}
              icon={message.failed ? AlertTriangle : Info}
              role={message.failed ? 'alert' : 'status'}
            >
              {message.text}
            </Note>
          )}

          {view && (
            <>
              <SettingSection title="This chat">
                <SettingRow label={learningCopy.learn} help={learningCopy.learnHelp}>
                  <Switch
                    checked={enabled}
                    disabled={busy === 'settings'}
                    onCheckedChange={(checked) => save({ enabled: checked, paused: view.paused })}
                    data-testid="learning-enabled"
                  />
                </SettingRow>
                {enabled && (
                  <SettingRow label={learningCopy.pause} help={learningCopy.pauseHelp}>
                    <Switch
                      checked={view.paused}
                      disabled={busy === 'settings'}
                      onCheckedChange={(checked) => save({ enabled: true, paused: checked })}
                      data-testid="learning-paused"
                    />
                  </SettingRow>
                )}
              </SettingSection>

              {backend && backend.notes.length > 0 && (
                <Note
                  tone={backend.workerReady && backend.isolationReady ? 'neutral' : 'warning'}
                  icon={backend.workerReady && backend.isolationReady ? Info : AlertTriangle}
                  role="status"
                >
                  {backend.notes.join(' ')}
                </Note>
              )}

              {!enabled && view.jobs.length === 0 ? (
                <p className="text-secondary text-text-muted">{learningCopy.offHint}</p>
              ) : (
                <>
                  <dl className="br-learning-stats" aria-label="Learning counts">
                    <Stat label="Turns" value={view.completedTurns} />
                    <Stat label="Queued" value={view.counts.queued + view.counts.running} />
                    <Stat label="Trained" value={view.counts.succeeded} />
                    <Stat label="Failed" value={view.counts.failed} />
                    <Stat label="Uncertain" value={view.counts.uncertain} />
                  </dl>

                  <SettingSection title={learningCopy.driver} help={learningCopy.driverHelp}>
                    <div className="br-learning-driver" data-testid="learning-driver">
                      <span className="text-label text-text-default">
                        {view.driver?.driver ?? learningCopy.noRoute}
                      </span>
                      {view.driver && (
                        <InfoTip label="Routing rationale" help={view.driver.rationale} />
                      )}
                      <span className="text-supporting text-text-muted">
                        {learningCopy.nextRoute(view.nextRouteTurn)} · base model {view.baseModel}
                      </span>
                    </div>
                  </SettingSection>

                  <SettingSection title={learningCopy.timeline} help={learningCopy.timelineHelp}>
                    {jobs.length === 0 ? (
                      <p className="text-secondary text-text-muted">{learningCopy.noJobs}</p>
                    ) : (
                      <ol className="br-learning-jobs" aria-label="Recorded turns">
                        {jobs.map((job) => (
                          <JobRow key={job.turnId} job={job} />
                        ))}
                      </ol>
                    )}
                  </SettingSection>

                  <SettingSection
                    title={learningCopy.specialists}
                    help={learningCopy.specialistsHelp}
                  >
                    {view.lineages.length === 0 ? (
                      <p className="text-secondary text-text-muted">{learningCopy.noSpecialists}</p>
                    ) : (
                      <ul className="br-learning-lineages">
                        {view.lineages.map((lineage) => (
                          <LineageRow key={lineage.id} lineage={lineage} />
                        ))}
                      </ul>
                    )}
                  </SettingSection>

                  <SettingSection title={learningCopy.operations}>
                    <SettingRow label={learningCopy.invalid} help={learningCopy.invalidHelp}>
                      <Switch
                        checked={view.invalidObjectiveArmed}
                        disabled={busy !== null}
                        onCheckedChange={(checked) =>
                          act(checked ? 'arm_invalid_objective' : 'disarm_invalid_objective')
                        }
                        data-testid="learning-invalid-objective"
                      />
                    </SettingRow>
                    <SettingRow
                      label={learningCopy.resources}
                      value={
                        view.resources.length === 0
                          ? learningCopy.noResources
                          : `${view.resources.length} active`
                      }
                    />
                    <div className="br-learning-actions">
                      <Button
                        type="button"
                        variant="secondary"
                        size="sm"
                        disabled={!retryable || busy !== null}
                        onClick={() => act('retry_failed')}
                      >
                        {learningCopy.retry}
                      </Button>
                      <Button
                        type="button"
                        variant="secondary"
                        size="sm"
                        disabled={view.counts.uncertain === 0 || busy !== null}
                        onClick={() => act('reconcile_uncertain')}
                      >
                        {learningCopy.reconcile}
                      </Button>
                      <Button
                        type="button"
                        variant="secondary"
                        size="sm"
                        disabled={busy !== null}
                        onClick={() => act('stop_remote_resources')}
                      >
                        {learningCopy.stop}
                      </Button>
                    </div>
                  </SettingSection>
                </>
              )}
            </>
          )}
        </div>
      </SheetContent>
    </Sheet>
  );
}

export default LearningPanel;
