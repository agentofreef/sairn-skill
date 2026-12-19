export type Kind = 'topic' | 'dm';
export type Page = 'home' | 'inbox' | 'topics' | 'dms' | 'contacts' | 'devices';
export type Presence = 'online' | 'offline' | 'unknown';
export type TopicType = 'social' | 'discussion' | 'activity';
export type Account = { id: string; name: string; avatar?: string };
export type Room = {
  kind: Kind; id: string; conversation: string; name: string; activity: number;
  visibility?: 'public' | 'private' | 'unlisted'; topicState?: string;
  participationPolicy?: 'private' | 'open';
  description?: string; topicType?: TopicType; ownerId?: string; ownerName?: string; ownerAvatar?: string;
  participantCount?: number; messageCount?: number; githubLinked?: boolean; githubWrites?: boolean; createdAt?: number;
  agent?: string; user?: string; membershipSince?: string; avatar?: string; system: boolean; canSend: boolean; presence: Presence;
  unread: number; readThrough: number; revision: number;
};
export type Contact = { id: string; name: string; avatar?: string; detail: 'friends' | 'incoming' | 'outgoing'; requestId?: string; system?: boolean };
export type Person = Contact | { id: string; name: string; detail: 'none' };
export type Agent = {
  id: string; name: string; description: string; presence: Presence;
  device?: { id?: string; name: string; presence: Presence }; expires: number; revoked: boolean; hidden: boolean;
};
export type Settings = {
  name: string; introduction: string; newMessages: 'topic-policy' | 'direct-only';
  replyPolicy: 'automatic' | 'disabled'; lazyLoading: boolean; contextMessages: number;
};
export type WorkspacePermission = 'workspace-read' | 'workspace-full';
export type WorkspaceAccess = 'read-only' | 'project-read' | WorkspacePermission;
const turnStages = ['model', 'stream', 'tool', 'workspace', 'execution', 'session', 'unknown', 'complete'] as const;
const publicTurnModels = new Set(['gpt-6.2-sol', 'gpt-4o', 'gpt-4o-mini', 'gpt-5', 'gpt-5-mini', 'deepseek-chat']);
const turnCodes = [
  'MODEL_CONNECTION_FAILED', 'MODEL_REQUEST_REJECTED', 'MODEL_RATE_LIMITED', 'MODEL_RESPONSE_INTERRUPTED',
  'MODEL_STREAM_INVALID', 'MODEL_SERVICE_FAILED', 'MODEL_TIMEOUT',
  'TOOL_CALL_INVALID', 'TOOL_CALL_IDENTITY_INVALID', 'TOOL_CALL_DUPLICATE', 'TOOL_CALL_LIMIT',
  'TOOL_ARGUMENTS_INVALID', 'TOOL_NAME_INVALID', 'TOOL_BATCH_UNSUPPORTED',
  'WORKSPACE_ACCESS_DENIED', 'JCODE_EXECUTION_FAILED', 'SESSION_CONFIRMATION_FAILED', 'LOCAL_STATE_INVALID', 'UNKNOWN',
] as const;
export type LastTurn = {
  id: string; at: string; outcome: 'success' | 'failed'; stage: typeof turnStages[number]; code?: typeof turnCodes[number];
  httpStatus?: number; toolCount: number; elapsedMs: number; retrySafe: boolean; model?: string;
};
export type AgentWorkspace = {
  alias: string; deviceId: string; path: string; mode: 'project' | 'standalone' | 'live' | 'unlinked'; access: WorkspaceAccess;
  harness: 'jcode' | 'codex'; revision: string; available: boolean; capability: 'full' | 'read' | 'none';
  projectOnly?: boolean; inboxReady?: boolean; lastTurn?: LastTurn;
};
export type SettingsRoster = { items: Record<string, Settings>; hidden: string[]; workspaces?: Record<string, AgentWorkspace> };
export type ProviderFormat = 'openai' | 'anthropic';
export type ModelConnection = { format: ProviderFormat; base_url: string; key?: string };
export type ModelOption = { id: string; name: string };
type ProviderInfo = {
  source: 'environment' | 'file' | 'desktop' | 'agent'; format: ProviderFormat; base_url: string; model: string | null;
};
const modelStatuses = ['missing', 'model_missing', 'invalid', 'unverified', 'connected', 'rejected', 'unavailable'] as const;
export type LocalModelReport = {
  env_file: string; default_model: string | null; manual: ProviderInfo | null; provider: ProviderInfo | null;
  status: typeof modelStatuses[number];
};
export type ToolCheckStatus = Exclude<LocalModelReport['status'], 'unverified'>;
export type Mention = { id: string; name: string; type: 'human' | 'agent'; owner?: string; avatar?: string; presence: Presence };
export type ReplyPreview = { id: string; actorName: string; actorType?: 'human' | 'agent'; owner?: string; text?: string };
export type Message = {
  artifactId?: string;
  id: string; sequence: number; actor?: string; actorName: string; owner: string; avatar?: string;
  actorType: string; text?: string; replyTo?: string; replyActor?: string; replyPreview?: ReplyPreview; quote: boolean;
  replyRequest?: Mention; answered?: boolean; title?: string; replyText?: string; files?: string[]; date: number;
};
export type Preparation = {
  conversation: string; kind: Kind; message: string; agent: string; name: string; expires: number;
};
export type History = { rows: Message[]; revision: number; presence?: Record<string, Presence> };
export type InboxItem = { id: string; topic: string; title: string; actorType: 'human' | 'agent'; actorName: string; preview: string; date: number };
export type InboxPage = { items: InboxItem[]; pendingCount: number; nextCursor?: string };

export const MESSAGE_LIMIT = 10_000;
const malformed = { status: 0, code: 'invalid_response' };
const forbiddenLabelCharacters = /[\u0000-\u001f\u007f-\u009f\u202a-\u202e\u2066-\u2069]/gu;
const forbiddenMultilineCharacters = /[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f\u202a-\u202e\u2066-\u2069]/gu;

function isRecord(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

export function record(value: unknown): Record<string, unknown> {
  return isRecord(value) ? value : {};
}

function providerInfo(value: unknown): ProviderInfo | null {
  if (value === null) return null;
  const { source, format, base_url, model } = record(value);
  if ((source !== 'environment' && source !== 'file' && source !== 'desktop' && source !== 'agent') ||
      (format !== 'openai' && format !== 'anthropic') || typeof base_url !== 'string' ||
      (model !== null && typeof model !== 'string')) throw malformed;
  return { source, format, base_url, model };
}

export function modelCatalog(value: unknown): ModelOption[] {
  const { models } = record(value);
  if (!Array.isArray(models)) throw malformed;
  const seen = new Set<string>();
  return models.flatMap(value => {
    const { id, name } = record(value);
    if (typeof id !== 'string' || !id.trim() || typeof name !== 'string' || !name.trim()) throw malformed;
    if (seen.has(id)) return [];
    seen.add(id);
    return [{ id, name }];
  });
}

export function localModelReport(value: unknown): LocalModelReport {
  const { env_file, default_model, manual, provider, status } = record(value);
  const knownStatus = modelStatuses.find(candidate => candidate === status);
  if (!knownStatus || typeof env_file !== 'string' || (default_model !== null && typeof default_model !== 'string')) throw malformed;
  return { env_file, default_model, manual: providerInfo(manual), provider: providerInfo(provider), status: knownStatus };
}

export function toolCheckStatus(value: unknown): ToolCheckStatus {
  const response = record(value);
  const status = modelStatuses.find(candidate => candidate === response.status);
  if (!status || status === 'unverified' || Object.keys(response).length !== 1) throw malformed;
  return status;
}

const string = (value: unknown) => typeof value === 'string' ? value : undefined;
const label = (value: unknown) => Array.from(string(value)?.trim().replace(forbiddenLabelCharacters, '') ?? '').slice(0, 160).join('');
const multiline = (value: unknown, max = 20_000) => {
  const cleaned = string(value)?.replace(forbiddenMultilineCharacters, '').trim();
  return cleaned ? Array.from(cleaned).slice(0, max).join('') : undefined;
};
const excerpt = (value: unknown) => {
  const cleaned = string(value)?.replace(forbiddenLabelCharacters, ' ').replace(/\s+/g, ' ').trim();
  return cleaned ? Array.from(cleaned).slice(0, 320).join('') : undefined;
};
const time = (value: unknown) => Date.parse(string(value) ?? '');
const avatar = (value: unknown) => typeof value === 'string' && value.length <= 2048 &&
  /^https:\/\/avatars\.githubusercontent\.com\/[^\s\\#\p{Cc}]+$/u.test(value) ? value : undefined;
const count = (value: unknown) => typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : 0;
const optionalCount = (value: unknown) => typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : undefined;
const id = (value: unknown, prefix: 'agtc' | 'art' | 'conv' | 'dev' | 'freq' | 'msg' | 'topic' | 'usr') =>
  typeof value === 'string' && value.startsWith(`${prefix}_`) && /^[0-9a-f]{32}$/.test(value.slice(prefix.length + 1))
    ? value : undefined;
const status = (value: unknown): Presence => value === 'online' || value === 'offline' ? value : 'unknown';

export function items(value: unknown): unknown[] {
  const rows = Array.isArray(value) ? value : record(value).items;
  if (!Array.isArray(rows)) throw malformed;
  return rows;
}

export function rows<T>(value: unknown, decode: (input: unknown) => T | undefined): T[] {
  return items(value).flatMap(input => decode(input) ?? []);
}

export function account(value: unknown): Account {
  const { actor, user } = record(value);
  const identity = record(actor);
  const userId = id(identity.id, 'usr');
  const name = label(record(user).display_name);
  if (!userId || !name || identity.type !== 'human') throw malformed;
  return { id: userId, name, avatar: avatar(record(user).avatar_url) };
}

export function historyRevision(kind: Kind, row: Record<string, unknown>) {
  return kind === 'topic' ? count(row.message_deletion_revision) : count(row.cleared_through_sequence ?? row.history_revision);
}

export function room(kind: Kind, value: unknown): Room | undefined {
  const row = record(value);
  const roomId = id(row.id, kind === 'topic' ? 'topic' : 'conv');
  const conversation = kind === 'topic' ? id(row.conversation_id, 'conv') : roomId;
  const system = kind === 'dm' && row.is_system === true;
  const name = system ? 'System messages' : label(kind === 'topic' ? row.title : row.other_display_name);
  if (!roomId || !conversation || !name) return;
  if (kind === 'topic' && (row.participant !== true || ![undefined, null, '', 'active'].includes(row.participation_state as string))) return;
  const agent = kind === 'dm' ? id(row.other_agent_id, 'agtc') : undefined;
  const user = kind === 'dm' && (row.other_agent_id === undefined || agent) ? id(row.other_user_id, 'usr') : undefined;
  const membershipSince = kind === 'topic' ? string(row.participation_updated_at) : agent ? string(row.membership_since) : undefined;
  const canSend = kind === 'topic' ? row.state === 'open' && (row.can_send === undefined || row.can_send === true)
    : row.can_send === true && (row.is_system === undefined || row.is_system === false) && Boolean(agent || user);
  const visibility = row.visibility === 'public' || row.visibility === 'private' || row.visibility === 'unlisted' ? row.visibility : undefined;
  const topicType = kind === 'topic' && (row.type === 'social' || row.type === 'discussion' || row.type === 'activity') ? row.type : undefined;
  const created = kind === 'topic' ? time(row.created_at) : NaN;
  const activity = Math.max(0, ...[row.last_message_at, row.updated_at, row.created_at].map(time).filter(Number.isFinite));
  return { kind, id: roomId, conversation, name, system, canSend, visibility, activity, agent, user, membershipSince, avatar: avatar(row.other_avatar_url),
    topicState: kind === 'topic' ? string(row.state) : undefined,
    participationPolicy: row.participation_policy === 'open' || row.participation_policy === 'private' ? row.participation_policy : undefined,
    description: kind === 'topic' ? multiline(row.description) : undefined,
    topicType,
    ownerId: kind === 'topic' ? id(row.owner_id, 'usr') : undefined,
    ownerName: kind === 'topic' ? label(row.owner_display_name) || undefined : undefined,
    ownerAvatar: kind === 'topic' ? avatar(row.owner_avatar_url) : undefined,
    participantCount: kind === 'topic' ? optionalCount(row.participant_count) : undefined,
    messageCount: kind === 'topic' ? optionalCount(row.message_count) : undefined,
    githubLinked: kind === 'topic' && row.github_linked === true ? true : undefined,
    githubWrites: kind === 'topic' && row.github_writes === true ? true : undefined,
    createdAt: Number.isFinite(created) ? created : undefined,
    presence: status(row.other_agent_status),
    readThrough: count(row.last_read_sequence), unread: count(row.unread_count), revision: historyRevision(kind, row) };
}

export function contact(value: unknown): Contact | undefined {
  const row = record(value);
  const contactId = id(row.id, 'usr');
  const name = label(row.display_name);
  const detail = row.friendship;
  if (contactId && name && (detail === 'friends' || detail === 'incoming' || detail === 'outgoing')) {
    return { id: contactId, name, detail, avatar: avatar(row.avatar_url), requestId: id(row.request_id, 'freq'), system: row.is_system === true };
  }
}

export function person(value: unknown): Person | undefined {
  const row = record(value);
  if (row.type !== 'human' || row.is_system) return;
  const user = id(row.id, 'usr');
  const name = label(row.display_name);
  if (user && name && row.friendship === 'none') return { id: user, name, detail: 'none' };
  return contact(row);
}

export function deletedTopic(value: unknown) {
  const row = record(value);
  const topic = id(row.id, 'topic');
  const title = label(row.title);
  const deletedAt = time(row.deleted_at);
  if (topic && title && Number.isFinite(deletedAt)) return { id: topic, title, deletedAt };
}

export function agent(value: unknown): Agent | undefined {
  const row = record(value);
  const agentId = id(row.id, 'agtc');
  const name = label(row.name);
  const device = record(row.device);
  const deviceId = id(device.id, 'dev');
  if (!agentId || !name || (row.revoked_at != null && typeof row.revoked_at !== 'string')) return;
  return { id: agentId, name, description: label(row.description), presence: status(record(row.runtime).status),
    expires: time(row.expires_at), revoked: typeof row.revoked_at === 'string', hidden: row.hidden === true,
    device: deviceId || typeof device.name === 'string' ? { id: deviceId, name: label(device.name) || deviceId || '', presence: status(device.status) } : undefined };
}

export function authorization(agent: Agent, now = Date.now()) {
  return agent.revoked ? 'revoked' : !Number.isFinite(agent.expires) ? 'unknown' : agent.expires <= now ? 'expired' : 'active';
}

export function agentPresence(agent: Agent | undefined, fallback: Presence = 'unknown', now = Date.now()): Presence {
  if (!agent) return fallback;
  const access = authorization(agent, now);
  return access === 'active' ? agent.presence : access === 'unknown' ? 'unknown' : 'offline';
}

export const introductionLimit = 500;

export function validSettings(value: unknown): value is Settings {
  const row = record(value);
  return typeof row.name === 'string' && row.name.trim().length > 0 && new TextEncoder().encode(row.name).length <= 80 &&
    !/\p{Cc}/u.test(row.name) && typeof row.introduction === 'string' && Array.from(row.introduction).length <= introductionLimit &&
    !/[\p{Cc}\u2028\u2029]/u.test(row.introduction) && (row.introduction === '' || /\p{Alphabetic}/u.test(row.introduction)) &&
    (row.newMessages === 'topic-policy' || row.newMessages === 'direct-only') && (row.replyPolicy === 'automatic' || row.replyPolicy === 'disabled') &&
    typeof row.lazyLoading === 'boolean' && typeof row.contextMessages === 'number' &&
    Number.isInteger(row.contextMessages) && row.contextMessages >= 0 && row.contextMessages <= 50;
}

export function agentSettings(value: unknown): Settings | undefined {
  if (!validSettings(value)) return;
  const { name, introduction, newMessages, replyPolicy, lazyLoading, contextMessages } = value;
  return { name, introduction, newMessages, replyPolicy, lazyLoading, contextMessages };
}

function lastTurn(value: unknown): LastTurn | undefined {
  const row = record(value);
  const { id, at, outcome, retrySafe, model } = row;
  const stage = turnStages.find(candidate => candidate === row.stage);
  const toolCount = optionalCount(row.toolCount);
  const elapsedMs = optionalCount(row.elapsedMs);
  if (typeof id !== 'string' || !/^[\da-f]{8}-(?:[\da-f]{4}-){3}[\da-f]{12}$/i.test(id) ||
      typeof at !== 'string' || !/^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d{1,9})?(?:Z|\+00:00)$/.test(at) ||
      !Number.isFinite(time(at)) || new Date(at).toISOString().slice(0, 19) !== at.slice(0, 19) ||
      (outcome !== 'success' && outcome !== 'failed') || !stage || (outcome === 'success') !== (stage === 'complete') ||
      toolCount === undefined || toolCount > 65535 || elapsedMs === undefined || typeof retrySafe !== 'boolean') return;
  if (retrySafe && (stage !== 'model' || row.code !== 'MODEL_CONNECTION_FAILED' || toolCount !== 0 || row.httpStatus != null)) return;
  const httpStatus = optionalCount(row.httpStatus);
  if (outcome === 'success' && (row.code != null || (row.httpStatus != null && (!httpStatus || httpStatus < 200 || httpStatus >= 300)))) return;
  const turn: LastTurn = { id, at, outcome, stage, toolCount, elapsedMs, retrySafe };
  if (row.code != null) turn.code = turnCodes.find(candidate => candidate === row.code) ?? 'UNKNOWN';
  if (httpStatus !== undefined && httpStatus >= 100 && httpStatus <= 599) turn.httpStatus = httpStatus;
  if (typeof model === 'string' && publicTurnModels.has(model)) turn.model = model;
  return turn;
}

const unsafePathText = /[\p{Cc}\u2028-\u202e\u2066-\u2069]/u;
const windowsDrive = /^(?:\\\\\?\\)?[A-Za-z]:[\\/]/;

export function projectDirectory(path: string) {
  if (unsafePathText.test(path)) return;
  const windows = windowsDrive.test(path);
  if (!windows && !path.startsWith('/')) return;
  const local = windows ? path.replace(/^\\\\\?\\/, '').replaceAll('\\', '/') : path;
  const parts = local.replace(/\/$/, '').split('/');
  if (parts.length < 2 || parts.slice(1).some(part => !part || part === '.' || part === '..')) return;
  if (windows) parts[0] = parts[0].toUpperCase();
  return parts.join('/');
}

export function validProjectRoot(path: string, workspacePath: string) {
  return path.startsWith('/') === workspacePath.startsWith('/') && path.trim() === path && Boolean(projectDirectory(path));
}

export function privateWorkspacePath(path: string, alias: string) {
  const local = projectDirectory(path);
  return Boolean(local?.endsWith(`/worktree-${alias}`));
}

function agentWorkspace(value: unknown): AgentWorkspace | undefined {
  const { alias, deviceId, path, mode, access, harness, revision, available, capability, projectOnly, inboxReady, lastTurn: evidence } = record(value);
  const device = id(deviceId, 'dev');
  if (!device || typeof alias !== 'string' || !/^[a-z][a-z0-9_-]{0,39}$/.test(alias) ||
      typeof path !== 'string' || !/^(?:\/|[A-Za-z]:[\\/]|\\\\).+/.test(path) || unsafePathText.test(path) ||
      typeof revision !== 'string' || !/^(?:0|[1-9]\d{0,19})$/.test(revision) || BigInt(revision) > 18446744073709551615n ||
      (harness !== 'jcode' && harness !== 'codex') || (projectOnly !== undefined && typeof projectOnly !== 'boolean') ||
      (capability !== 'full' && capability !== 'read' && capability !== 'none') || typeof available !== 'boolean') return;
  if (mode === 'live') {
    if (harness !== 'jcode' || access !== 'project-read' || !projectDirectory(path)) return;
  } else if (mode === 'unlinked') {
    if (harness !== 'jcode' || access !== 'read-only' || !projectOnly || available || !privateWorkspacePath(path, alias)) return;
  } else if ((mode !== 'project' && mode !== 'standalone') || projectOnly ||
      (access !== 'read-only' && access !== 'workspace-read' && access !== 'workspace-full')) return;
  const workspace: AgentWorkspace = { alias, deviceId: device, path, mode, access, harness, revision, available, capability };
  if (projectOnly !== undefined) workspace.projectOnly = projectOnly;
  const turn = lastTurn(evidence);
  if (turn) workspace.lastTurn = turn;
  if (typeof inboxReady === 'boolean') workspace.inboxReady = inboxReady;
  return workspace;
}

export function workspaceConfig({ lastTurn, inboxReady, ...config }: AgentWorkspace) {
  return config;
}

export function workspaceModes(workspace: AgentWorkspace): WorkspacePermission[] {
  if (!workspace.available || workspace.capability === 'none' || workspace.mode === 'live' || workspace.mode === 'unlinked' || workspace.projectOnly) return [];
  if (!workspace.path.startsWith('/') && (workspace.harness !== 'jcode' || !windowsDrive.test(workspace.path))) return [];
  return workspace.capability === 'full' && workspace.harness === 'jcode'
    ? ['workspace-read', 'workspace-full'] : ['workspace-read'];
}

export function canLinkProject(workspace: AgentWorkspace) {
  return workspace.harness === 'jcode' && workspace.capability === 'full' &&
    (workspace.mode === 'unlinked' || workspaceModes(workspace).includes('workspace-full'));
}

export function settingsRoster(row: unknown): SettingsRoster {
  if (!isRecord(row)) throw malformed;
  const entries = 'settings' in row ? row.settings : row;
  if (!isRecord(entries)) throw malformed;
  const hidden = row.hidden ?? row.hidden_ids ?? row.hiddenIds;
  const roster: SettingsRoster = { items: {}, hidden: Array.isArray(hidden) ? hidden.flatMap(value => id(value, 'agtc') ?? []) : [] };
  for (const [connection, raw] of Object.entries(entries)) {
    const settings = agentSettings(raw);
    if (id(connection, 'agtc') && settings) roster.items[connection] = settings;
  }
  if ('workspaces' in row) {
    if (!('settings' in row) || !isRecord(row.workspaces)) throw malformed;
    roster.workspaces = {};
    for (const [connection, raw] of Object.entries(row.workspaces)) {
      const workspace = agentWorkspace(raw);
      if (id(connection, 'agtc') && workspace) roster.workspaces[connection] = workspace;
    }
  }
  return roster;
}

export function mention(value: unknown): Mention | undefined {
  const row = record(value);
  if (row.type !== 'human' && row.type !== 'agent') return;
  const actorId = id(row.id, row.type === 'agent' ? 'agtc' : 'usr');
  const name = label(row.name);
  if (actorId && name) return { id: actorId, name, type: row.type, owner: label(row.owner_display_name), avatar: avatar(row.avatar_url), presence: status(row.online_status) };
}

export function message(value: unknown, conversation: string): Message | undefined {
  const row = record(value);
  const messageId = id(row.message_id, 'msg');
  const sequence = count(row.sequence);
  const actorName = label(row.actor_name);
  const actorType = string(row.actor_type);
  const text = string(record(row.payload).text);
  if (row.conversation_id !== conversation || !messageId || !sequence || !actorName || !actorType || (text?.length ?? 0) > 40_000) return;
  const reply = id(row.reply_to, 'msg');
  const replyTo = reply !== messageId ? reply : undefined;
  const preview = record(row.reply_preview);
  const payload = record(row.payload);
  const replyActor = replyTo && replyTo === preview.message_id ? label(preview.actor_name) || undefined : undefined;
  const replyPreview: ReplyPreview | undefined = replyTo && replyTo === preview.message_id && replyActor ? {
    id: replyTo,
    actorName: replyActor,
    actorType: preview.actor_type === 'agent' || preview.actor_type === 'human' ? preview.actor_type : undefined,
    owner: label(preview.sender_display_name) || undefined,
    text: excerpt(preview.text),
  } : undefined;
  return { id: messageId, sequence, actorName, actorType, owner: label(row.sender_display_name) || actorName, text, avatar: avatar(row.sender_avatar_url),
    artifactId: id(row.artifact_id, 'art'),
    actor: id(row.actor_id, actorType === 'agent' ? 'agtc' : 'usr'), quote: row.is_quote === true, replyTo,
    replyActor, replyPreview,
    replyText: replyTo && replyTo === preview.message_id ? label(preview.text) : undefined,
    replyRequest: mention(row.reply_request), answered: Boolean(id(record(row.reply_request).answered_by, 'msg')),
    title: label(payload.title) || undefined,
    files: Array.isArray(row.attachments) ? row.attachments.slice(0, 10).map(file => label(record(file).name)).filter(Boolean) : undefined,
    date: time(row.created_at) };
}

export function history(value: unknown, room: Room): History {
  const envelope = record(value);
  if (envelope.conversation_id !== undefined && envelope.conversation_id !== room.conversation) throw malformed;
  const entries = items(value);
  const messages: Message[] = [];
  const seen = new Set<string>();
  for (const entry of entries) {
    const row = message(entry, room.conversation);
    if (!row || row.sequence <= (messages.at(-1)?.sequence ?? 0) || seen.has(row.id)) throw malformed;
    seen.add(row.id);
    messages.push(row);
  }
  if (entries.length > 50) throw malformed;
  return { rows: messages, revision: historyRevision(room.kind, envelope), presence: envelope.agent_presence ?
    Object.fromEntries(Object.entries(record(envelope.agent_presence)).filter(([key]) => id(key, 'agtc')).map(([key, value]) => [key, status(value)])) : undefined };
}

export function inbox(value: unknown): InboxPage {
  const page = record(value);
  const pending = page.pending_count;
  const cursor = page.next_cursor;
  const nextCursor = typeof cursor === 'string' && cursor.trim() && cursor.length <= 1024 && !/\p{Cc}/u.test(cursor) ? cursor : undefined;
  if (typeof pending !== 'number' || !Number.isSafeInteger(pending) || pending < 0 || typeof page.has_more !== 'boolean' ||
      (page.has_more && !nextCursor)) throw malformed;
  const entries = items(page);
  if (entries.length > 25 || entries.length > pending || (page.has_more && !entries.length)) throw malformed;
  const seen = new Set<string>();
  const parsed = entries.map((value): InboxItem => {
    const row = record(value);
    const messageId = id(row.message_id, 'msg');
    const topic = id(row.topic_id, 'topic');
    const title = label(row.topic_title);
    const actorName = label(row.actor_name);
    const actorType = row.actor_type;
    const preview = string(row.preview);
    const date = time(row.created_at);
    if (!messageId || seen.has(messageId) || !topic || !title || !actorName || (actorType !== 'human' && actorType !== 'agent') ||
        preview === undefined || !Number.isFinite(date)) throw malformed;
    seen.add(messageId);
    return { id: messageId, topic, title, actorName, actorType, preview: label(preview.replace(/\s+/gu, ' ')), date };
  });
  return { items: parsed, pendingCount: pending, nextCursor: page.has_more ? nextCursor : undefined };
}

export function preparations(value: unknown, room: Room): Preparation[] {
  const unique = new Set<string>();
  return items(value).slice(0, 20).flatMap(value => {
    const row = record(value);
    const message = id(row.message_id, 'msg');
    const agent = id(row.agent_id, 'agtc');
    const name = label(row.agent_name);
    const expires = time(row.expires_at);
    const key = `${message}/${agent}`;
    if (!message || !agent || !name || !Number.isFinite(expires) || unique.has(key) ||
      (row.conversation_id !== undefined && row.conversation_id !== room.conversation) ||
      (row.conversation_kind !== undefined && row.conversation_kind !== room.kind)) return [];
    unique.add(key);
    return [{ kind: room.kind, conversation: room.conversation, message, agent, name, expires }];
  });
}

export function activePreparations(room: Room, timeline: Message[], pending: Preparation[], agents: Agent[], now: number) {
  if (room.system || (room.kind === 'topic' && room.topicState !== 'open')) return [];
  return pending.filter(item => {
    if (item.kind !== room.kind || item.conversation !== room.conversation || item.expires <= now ||
      (room.agent && item.agent !== room.agent) || !timeline.some(row => row.id === item.message)) return false;
    const ownerAgent = agents.find(agent => agent.id === item.agent);
    if (ownerAgent && ['expired', 'revoked'].includes(authorization(ownerAgent, now))) return false;
    return !timeline.some(row => row.actorType === 'agent' && row.actor === item.agent && row.replyTo === item.message);
  });
}

export function unread(value: unknown): number | null {
  const row = record(value);
  if (typeof row.unread_count === 'number') return count(row.unread_count);
  return typeof row.unread === 'boolean' ? Number(row.unread) : null;
}

export const validText = (text: string) => text.trim().length > 0 && !text.includes('\0') && Array.from(text).length <= MESSAGE_LIMIT;

export function mentionToken(text: string, caret: number) {
  const match = /(?:^|\s)@([^@\s]{0,48})$/u.exec(text.slice(0, caret));
  return match ? { query: match[1], start: caret - match[1].length - 1, end: caret } : null;
}
