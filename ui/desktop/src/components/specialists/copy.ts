import type { VersionStatus } from '../../api';

/** Every visible word on the Specialists page, in one place. */
export const specialistsCopy = {
  title: 'Specialists',
  info: 'Models post-trained on your own chats. Create one, assign the chats it should learn from, and train a version.',
  newSpecialist: 'New specialist',
  emptyTitle: 'No specialists yet',
  emptyBody: 'A specialist is a model fine-tuned on chats you choose, for work you do often.',
  simulatedNote:
    'Training is simulated in this build. Each run builds the real training data from your chats, then walks the Baseten Loops stages without training or deploying a model.',
  loadFailed: (message: string) => `Specialists could not be loaded. ${message}`,
  back: 'All specialists',
  chatsSection: 'Chats',
  chatsInfo:
    'Only public chats can be assigned, because specialists train and run on Baseten, a public host. Each run uses the chats assigned when it starts.',
  assignChats: 'Assign chats…',
  noChats: 'No chats assigned. Assign the chats this specialist should learn from.',
  removeChat: 'Remove from specialist',
  belowMinimum: (min: number) =>
    `Fewer than ${min} chats. A run will work, but this is too little data to teach a model much.`,
  versionsSection: 'Versions',
  noVersions: 'No versions yet. Train one once chats are assigned.',
  train: 'Train new version',
  training: 'Training…',
  stop: 'Stop run',
  detailsSection: 'Details',
  baseModel: 'Base model',
  backend: 'Training',
  backendSimulated: 'Simulated (this computer)',
  modelName: 'Model name',
  rename: 'Rename…',
  delete: 'Delete specialist…',
  deleteTitle: (name: string) => `Delete ${name}?`,
  deleteBody:
    'Its versions and training data on this computer are removed. Your chats are not changed.',
  deleteConfirm: 'Delete',
  // Dialogs
  newTitle: 'New specialist',
  nameLabel: 'Name',
  namePlaceholder: 'Variant triage',
  descriptionLabel: 'What it is for',
  descriptionPlaceholder: 'Classifying variants against ACMG criteria from our lab notes',
  descriptionInfo: 'For you and for the model router. It is not added to the training data.',
  create: 'Create',
  cancel: 'Cancel',
  save: 'Save',
  renameTitle: 'Rename specialist',
  assignTitle: 'Assign chats',
  assignSubtitle: 'Choose the chats this specialist learns from.',
  assignSave: (count: number) => `Assign ${count} ${count === 1 ? 'chat' : 'chats'}`,
  assignEmpty: 'You have no chats yet.',
  assignNoMatch: 'No chats match.',
  privateChat: 'Private: cannot be used',
  chatsLoading: 'Loading chats…',
  chatWith: (version: number) => `Chat with v${version}`,
  startingChat: 'Starting chat…',
  standInInfo:
    'A stand-in until real training exists: your current model, shown examples from this version’s training chats. It starts with no extensions.',
} as const;

export const STATUS_WORDS: Record<VersionStatus, string> = {
  queued: 'Queued',
  preparing_data: 'Preparing data',
  training: 'Training',
  saving: 'Saving checkpoint',
  deploying: 'Deploying',
  ready: 'Ready',
  failed: 'Failed',
  cancelled: 'Stopped',
  interrupted: 'Interrupted',
};

/** The stages a run walks, in order, for the stage line. */
export const STAGES: ReadonlyArray<{ status: VersionStatus; label: string }> = [
  { status: 'preparing_data', label: 'Data' },
  { status: 'training', label: 'Train' },
  { status: 'saving', label: 'Save' },
  { status: 'deploying', label: 'Deploy' },
  { status: 'ready', label: 'Ready' },
];

export function isActive(status: VersionStatus): boolean {
  return (
    status === 'queued' ||
    status === 'preparing_data' ||
    status === 'training' ||
    status === 'saving' ||
    status === 'deploying'
  );
}

export function plural(count: number, one: string, many = `${one}s`): string {
  return `${count.toLocaleString()} ${count === 1 ? one : many}`;
}
