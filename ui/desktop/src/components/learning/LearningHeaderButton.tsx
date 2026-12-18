import type { LearningView } from '../../api/types.gen';
import { cn } from '../../utils';
import { Brain } from '../icons/app-icons';
import { Button } from '../ui/button';
import { Tooltip, TooltipContent, TooltipTrigger } from '../ui/Tooltip';
import { learningHasActiveWork } from './useSessionLearning';
import './learning.css';

/** The accessible name says what the dot shows. */
export function learningButtonLabel(view: LearningView | null): string {
  if (!view?.enabled) return 'Continuous learning, off';
  const pending = view.counts.queued + view.counts.running;
  if (view.paused) return 'Continuous learning, paused';
  if (pending > 0)
    return `Continuous learning, ${pending} ${pending === 1 ? 'step' : 'steps'} in progress`;
  return 'Continuous learning, on';
}

/**
 * The chat header's Learning button. It opens the panel; a 6px accent dot marks a step queued or
 * running, and the button reads pressed while learning is on for this chat.
 */
export function LearningHeaderButton({
  view,
  open,
  onOpen,
}: {
  view: LearningView | null;
  open: boolean;
  onOpen: () => void;
}) {
  const label = learningButtonLabel(view);
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <Button
          type="button"
          variant="ghost"
          shape="round"
          onClick={onOpen}
          aria-label={label}
          aria-haspopup="dialog"
          aria-expanded={open}
          data-testid="learning-header-button"
          className={cn(
            'br-learning-button no-drag text-text-muted hover:text-text-default',
            (open || view?.enabled) && 'bg-background-fill-strong text-text-default'
          )}
        >
          <Brain />
          {learningHasActiveWork(view) && (
            <span className="br-learning-button-dot" aria-hidden="true" />
          )}
        </Button>
      </TooltipTrigger>
      <TooltipContent>{label}</TooltipContent>
    </Tooltip>
  );
}

export default LearningHeaderButton;
