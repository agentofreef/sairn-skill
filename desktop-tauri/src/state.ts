import { accessDenied, desktopIPC, failure, roomAccessDenied, type Challenge, type DesktopIPC, type Failure, type LocalModelRequest, type ProtectedRequest, type ReadRequest, type Request, type SendRequest, type SocialChange, type TopicPublish, type TopicTarget } from './ipc';
import {
  account, agent, agentSettings, authorization, contact, deletedTopic, history, inbox, localModelReport, mention, message, modelCatalog, person, preparations, record, room, rows, settingsRoster, unread, validSettings, validText, workspaceModes,
  canLinkProject, privateWorkspacePath, projectDirectory, toolCheckStatus, validProjectRoot, workspaceConfig, type ToolCheckStatus,
  type Account, type Agent, type AgentWorkspace, type Contact, type History, type InboxItem, type InboxPage, type Kind, type LocalModelReport, type Mention, type Message, type ModelConnection, type ModelOption, type Page, type Preparation, type Room, type SettingsRoster, type WorkspaceAccess,
} from './model';
import { discussion, extendDiscussion, topicKey, type DiscussionSlot, type TopicDraft } from './topic-model';

type Scope = { revision: string };
type DenialStorage = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>;
type DraftPhase = 'ready' | 'sending' | 'blocked' | 'uncertain' | 'checking' | 'checkFailed' | 'checked' | 'confirm';
export type Draft = {
  text: string; reply?: string; replyPreview?: { actor: string; text?: string }; mention?: Mention; phase: DraftPhase; error?: string;
  visibility?: Room['visibility']; attempt?: SendRequest | TopicPublish;
};
type Directory = 'topics' | 'dms' | 'contacts' | 'devices';
type InboxSource = Pick<InboxItem, 'topic' | 'id'> & { state: 'loading' | 'ready' | 'missing' | 'retry'; message?: Message };
export type View = {
  phase: 'boot' | 'guest' | 'workspace' | 'signout'; version: string; page: Page; notice?: string; syncing: boolean; synced: boolean;
  account?: Account; topics: Room[]; dms: Room[]; contacts: Contact[]; devices: Agent[];
  loaded: Partial<Record<Directory, true>>; unread: number | null; preparations: Preparation[]; settings?: SettingsRoster;
  localModel: {
    report?: LocalModelReport; pending?: LocalModelRequest['op'] | 'list_local_models'; notice?: string;
    toolStatus?: ToolCheckStatus; toolRefreshRequired?: 'localToolsUnconfirmed' | 'localToolsUnsupported';
  };
  inbox: { data?: InboxPage; cursors: string[]; failed?: boolean }; inboxSource?: InboxSource;
  selected: Partial<Record<Kind | 'device', string>>; histories: Record<string, History>; drafts: Record<string, Draft>;
  topicViews: Record<string, Record<string, DiscussionSlot>>; topicDrafts: Record<string, Record<string, TopicDraft>>;
  denied: ReadonlySet<string>; removed: ReadonlySet<string>; hidden: ReadonlySet<string>;
  unconfirmedRemovals: ReadonlySet<string>; workspaceBindings: ReadonlyMap<string, string>; workspaceLoadFailed: boolean;
  challenge?: Challenge & { deadline: number }; loginBusy: boolean; loginNotice?: string;
};

export const isOnline = (view: View) => view.synced || Boolean(view.inbox.data && !view.inbox.failed);
export const needsModelRefresh = (notice?: string) => notice === 'localModelLoadFailed' || notice === 'localModelSaveUnconfirmed' ||
  notice === 'localModelCheckChanged' || notice === 'localModelCheckFailed' || notice === 'localModelRefreshNeeded';

export function canCheckTools(view: View) {
  const { report, notice, pending, toolRefreshRequired } = view.localModel;
  if (!report?.provider?.model?.trim() || report.provider.source === 'agent') return false;
  return view.phase === 'workspace' && view.page === 'home' && Boolean(view.account) && !pending &&
    !needsModelRefresh(notice) && !toolRefreshRequired && !['missing', 'model_missing', 'invalid'].includes(report.status);
}

export function localWorkspace(view: View, agent: Agent) {
  const workspace = view.settings?.workspaces?.[agent.id];
  if (view.account && !view.workspaceLoadFailed &&
      !view.removed.has(agent.id) && !view.unconfirmedRemovals.has(agent.id) &&
      authorization(agent) === 'active' && agent.device?.id && agent.device.id === workspace?.deviceId &&
      view.workspaceBindings.get(agent.id) === workspace.deviceId) return workspace;
}

function sameWorkspaceAgent(current: AgentWorkspace, expected: AgentWorkspace) {
  return current.deviceId === expected.deviceId && current.alias === expected.alias && current.harness === expected.harness &&
    Boolean(current.projectOnly) === Boolean(expected.projectOnly);
}

function sameWorkspaceBinding(current: AgentWorkspace, expected: AgentWorkspace) {
  return sameWorkspaceAgent(current, expected) && current.path === expected.path && current.mode === expected.mode;
}

type AccessRequest = Extract<ProtectedRequest, { op: 'workspace_access' }>;

function confirmsAccess(current: AgentWorkspace, expected: AgentWorkspace, request: AccessRequest) {
  if (!sameWorkspaceAgent(current, expected) || current.access !== request.mode ||
      BigInt(current.revision) !== BigInt(expected.revision) + 1n) return false;
  if (request.mode === 'project-read') {
    return current.mode === 'live' && current.available && current.capability === 'full' &&
      projectDirectory(current.path) === projectDirectory(request.projectRoot);
  }
  if (expected.mode === 'live') {
    return request.mode === 'read-only' && privateWorkspacePath(current.path, current.alias) &&
      (expected.projectOnly ? current.mode === 'unlinked' : current.mode === 'standalone' || current.mode === 'project');
  }
  return sameWorkspaceBinding(current, expected) && (request.mode === 'read-only' || workspaceModes(current).includes(request.mode));
}

export const emptyDraft: Draft = { text: '', phase: 'ready' };
const noAccount = (version = '', phase: View['phase'] = 'boot'): View => ({
  phase, version, page: 'home', syncing: false, synced: false, topics: [], dms: [], contacts: [], devices: [], loaded: {}, unread: null,
  inbox: { cursors: [] }, inboxSource: undefined, localModel: {}, workspaceBindings: new Map(), workspaceLoadFailed: false,
  preparations: [], selected: {}, histories: {}, drafts: {}, topicViews: {}, topicDrafts: {}, denied: new Set(), removed: new Set(), hidden: new Set(), unconfirmedRemovals: new Set(), loginBusy: false,
});
const directory = (kind: Kind) => kind === 'topic' ? 'topics' : 'dms';
// A retry key the SaaS uses to deduplicate one message: 16 random bytes as hex.
const retryKey = () => Array.from(crypto.getRandomValues(new Uint8Array(16)), value => value.toString(16).padStart(2, '0')).join('');
const sameRoute = (left: Room | undefined, right: Room) => left?.conversation === right.conversation && left.membershipSince === right.membershipSince;
const omit = <Value,>(source: Record<string, Value>, key: string) => {
  const next = { ...source };
  delete next[key];
  return next;
};
const invalid = { status: 0, code: 'invalid_response' };
const denialKey = (revision: string) => `sairn.denied-rooms.${revision}`;

export class Desktop {
  private view = noAccount();
  private listeners = new Set<() => void>();
  private scope?: Scope;
  private rejected?: string;
  private logoutRevision?: string;
  private ready?: { document: string; revision: string | null };
  private sessionJob?: Promise<void>;
  private syncJob?: { scope: Scope; explicit: boolean; task: Promise<void> };
  private inboxJob?: { cursor?: string; task: Promise<void> };
  private requests = new Map<string, object>();
  private roster = {};
  private deviceWrite = false;
  private rosterRequiresOnline = false;
  private sessionEpoch = {};
  private selection = {};
  private modelReadSelection?: object;
  private catalogs = { topics: {}, dms: {} };
  private contactCatalog = {};
  private liveContacts = false;
  private roomEpochs = new Map<string, { membershipSince?: string }>();
  private timeouts = new Map<string, number>();
  private roomsRequireOnline = false;

  constructor(private ipc: DesktopIPC = desktopIPC, private denialStorage?: DenialStorage) {}

  get = () => this.view;

  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  };

  shellReady(view: View, document: string) {
    if (view !== this.view) return;
    const revision = this.logoutRevision ?? this.scope?.revision ?? null;
    if (this.ready?.document === document && this.ready.revision === revision) return;
    const ready = this.ready = { document, revision };
    void this.ipc({ op: 'shell_ready', ...ready }).catch(() => {
      if (this.ready === ready) this.ready = undefined;
    });
  }

  private set(patch: Partial<View>) {
    this.view = { ...this.view, ...patch };
    this.listeners.forEach(listener => listener());
  }

  private changeSession(revision: string | null, version: string, notice?: string, phase: View['phase'] = revision ? 'workspace' : 'guest') {
    const denied = revision ? this.restoreDenials(revision) : new Set<string>();
    this.roomsRequireOnline = denied === null;
    this.scope = revision ? { revision } : undefined;
    this.contactCatalog = {};
    this.liveContacts = false;
    this.inboxJob = undefined;
    this.sessionEpoch = {};
    this.requests.clear();
    this.timeouts.clear();
    this.roster = {};
    this.deviceWrite = false;
    this.rosterRequiresOnline = false;
    this.selection = {};
    this.catalogs = { topics: {}, dms: {} };
    this.roomEpochs.clear();
    this.set({ ...noAccount(version, phase), account: undefined, settings: undefined,
      denied: denied ?? new Set(), challenge: undefined, loginNotice: undefined, notice, loginBusy: phase === 'signout' });
  }

  private restoreDenials(revision: string) {
    try {
      const storage = this.denialStorage ??= localStorage;
      const raw = storage.getItem(denialKey(revision));
      const ids: unknown = raw === null ? null : JSON.parse(raw);
      if (Array.isArray(ids) && ids.every(id => typeof id === 'string' && /^(topic|conv)_[0-9a-f]{32}$/.test(id))) {
        return new Set<string>(ids);
      }
    } catch {
      return null;
    }
    return null;
  }

  private saveDenials(revision: string, denied: ReadonlySet<string>, verifiedProjection = false) {
    if (this.roomsRequireOnline && !verifiedProjection) return;
    const key = denialKey(revision);
    try {
      const storage = this.denialStorage ??= localStorage;
      storage.setItem(key, JSON.stringify([...denied]));
      this.roomsRequireOnline = false;
    } catch {
      this.roomsRequireOnline = true;
      try { this.denialStorage?.removeItem(key); } catch { return; }
    }
  }

  private reject(scope: Scope) {
    if (this.scope !== scope) return;
    this.rejected = scope.revision;
    this.changeSession(null, this.view.version, 'sessionEnded');
  }

  private refreshSession() {
    if (this.sessionJob) return this.sessionJob;
    const epoch = this.sessionEpoch;
    this.sessionJob = (async () => {
      const response = record(await this.ipc({ op: 'session' }));
      if ((response.revision !== null && (typeof response.revision !== 'string' || !response.revision)) || typeof response.version !== 'string') throw invalid;
      if (epoch !== this.sessionEpoch) return;
      if (response.signing_out === true && typeof response.revision === 'string' && this.logoutRevision !== response.revision) {
        this.lockSignout(response.revision, response.version);
        return;
      }
      if (this.logoutRevision) {
        if (response.revision === this.logoutRevision) return;
        this.logoutRevision = undefined;
      }
      const revision = response.revision !== this.rejected ? response.revision : null;
      if (this.view.phase === 'boot' || this.view.phase === 'signout' || (this.scope?.revision ?? null) !== revision) {
        this.rejected = revision === null ? this.rejected : undefined;
        this.changeSession(revision, response.version);
      } else if (this.view.version !== response.version) {
        this.set({ version: response.version });
      }
    })().catch(error => {
      if (epoch !== this.sessionEpoch) return;
      if (this.scope && [401, 403].includes(failure(error).status)) this.reject(this.scope);
      else if (!this.scope && !this.logoutRevision) this.set({ notice: 'sessionUnavailable' });
    }).finally(() => { this.sessionJob = undefined; });
    return this.sessionJob;
  }

  private async call(scope: Scope, request: ProtectedRequest) {
    if (this.scope !== scope) throw { status: 409, code: 'session_changed' };
    try {
      return await this.ipc({ ...request, revision: scope.revision });
    } catch (error) {
      const detail = failure(error);
      if (detail.status === 401 || detail.code === 'session_changed') this.reject(scope);
      else if (this.scope === scope && detail.status === 503 && detail.code === 'revocation_unconfirmed') {
        this.changeSession(scope.revision, this.view.version, 'accessUnconfirmed');
      } else if (this.scope === scope && detail.code === 'logout_unconfirmed') {
        this.lockSignout(scope.revision);
      }
      throw detail;
    }
  }

  artifact: import('@sairn/artifact-renderer').ArtifactRequest = async (id, action) => {
    const scope = this.scope;
    if (!scope) throw { status: 401, code: 'session_changed' };
    const response = await this.call(scope, !action ? { op: 'artifact', id } : action.action === 'vote'
      ? { op: 'artifact_vote', id, document_revision: action.revision, choice: action.choice, key: action.key }
      : { op: 'artifact_calculate', id, document_revision: action.revision, quantity: action.quantity });
    if (this.scope !== scope) throw { status: 409, code: 'session_changed' };
    return response;
  };

  private async read(scope: Scope, request: ReadRequest, snapshot = true) {
    try {
      return await this.call(scope, { ...request, snapshot });
    } catch (error) {
      if (snapshot && failure(error).code === 'cache_miss') return this.call(scope, { ...request, snapshot: false });
      throw error;
    }
  }

  async refresh(explicit = false): Promise<void> {
    await this.refreshSession();
    const scope = this.scope;
    if (!scope) return;
    void this.refreshInbox();
    const pending = this.syncJob;
    if (pending?.scope === scope) {
      if (!explicit || pending.explicit) return pending.task;
      await pending.task;
      if (this.scope === scope) return this.refresh(true);
      return;
    }
    if (explicit) this.set({ syncing: true, notice: undefined });
    const task = (async () => {
      if (!this.view.account) await this.load(scope, this.roster);
      if (this.scope !== scope) return;
      const roster = this.deviceWrite ? null : this.roster;
      const contacts = this.contactCatalog;
      let synced = false;
      try {
        const result = record(await this.call(scope, { op: 'sync' }));
        synced = typeof result.synced_at === 'string' && Number.isFinite(Date.parse(result.synced_at));
      } catch (error) {
        if (this.scope === scope && (explicit || !this.view.account)) {
          const notice = this.errorNotice(error);
          this.set({ notice: notice === 'localUnavailable' && this.view.account ? 'refreshFailed' : notice });
        }
      }
      if (this.scope !== scope) return;
      if (synced && this.roomsRequireOnline) this.saveDenials(scope.revision, this.view.denied, true);
      if (synced && contacts === this.contactCatalog) this.liveContacts = false;
      if (synced !== this.view.synced) {
        this.set({ synced, notice: synced && this.view.notice === 'refreshFailed' ? undefined : this.view.notice });
      }
      await this.load(scope, roster, explicit, synced);
    })().finally(() => {
      if (this.scope === scope && this.view.syncing) this.set({ syncing: false });
      if (this.syncJob?.scope === scope) this.syncJob = undefined;
    });
    this.syncJob = { scope, explicit, task };
    return task;
  }

  private async load(scope: Scope, roster: object | null, recheckDenied = false, synced?: boolean) {
    try {
      const next = account(await this.read(scope, { op: 'account' }));
      if (this.scope !== scope) return;
      if (this.view.account && this.view.account.id !== next.id) {
        this.reject(scope);
        return;
      }
      const firstAccount = !this.view.account;
      this.set({ account: next, notice: firstAccount ? undefined : this.view.notice });
      if (firstAccount) void this.refreshInbox();
    } catch (error) {
      if (this.scope === scope) {
        if (accessDenied(failure(error))) this.reject(scope);
        else if (!this.view.account) this.set({ notice: this.errorNotice(error) });
        else if (roster === this.roster && !this.deviceWrite) this.setRoster({ workspaceLoadFailed: true });
      }
      return;
    }
    const needsVerification = this.view.devices.some(row => (recheckDenied && row.revoked) ||
      (this.view.settings?.workspaces && authorization(row) === 'active' && row.device?.id && this.view.workspaceBindings.get(row.id) !== row.device.id));
    const verifyLive = synced === false && needsVerification && (recheckDenied || isOnline(this.view));
    await Promise.all([
      this.loadRooms(scope, 'topic', recheckDenied), this.loadRooms(scope, 'dm', recheckDenied),
      roster === this.roster && !this.deviceWrite && this.loadRoster(scope, synced ? 'synced' : verifyLive ? 'live' : 'snapshot'),
      this.loadPart(scope, 'contacts', value => ({ contacts: rows(value, contact), loaded: { ...this.view.loaded, contacts: true } }), { contacts: [] }),
      this.loadPart(scope, 'unread', value => ({ unread: unread(value) ?? this.view.unread }), { unread: null }),
    ]);
    if (this.scope !== scope) return;
    const selected = this.activeRoom();
    if (selected) await this.loadHistory(selected, 'background');
  }

  private async loadPart(scope: Scope, op: 'contacts' | 'unread', decode: (value: unknown) => Partial<View>, denied: Partial<View>) {
    const catalog = this.contactCatalog;
    const current = () => this.scope === scope && (op !== 'contacts' || catalog === this.contactCatalog);
    try {
      const value = await this.read(scope, { op }, op !== 'contacts' || !this.liveContacts);
      if (current()) this.set(decode(value));
    } catch (error) {
      if (current() && accessDenied(failure(error))) this.set(denied);
    }
  }

  private async socialRequest(request: Extract<ProtectedRequest, { op: 'deleted_topics' | 'people_search' | 'manage_social' }>) {
    const scope = this.scope;
    if (!scope || !this.view.account) throw { status: 401, code: 'session_changed' };
    const value = await this.call(scope, request);
    if (this.scope !== scope) throw { status: 409, code: 'session_changed' };
    return value;
  }

  async findPeople(query: string) {
    const value = await this.socialRequest({ op: 'people_search', query });
    return { items: rows(value, person).filter(item => item.id !== this.view.account?.id), more: record(value).has_more === true };
  }

  async deletedTopics() {
    return rows(await this.socialRequest({ op: 'deleted_topics' }), deletedTopic);
  }

  async manageSocial(change: SocialChange) {
    const scope = this.scope;
    const target = change.action.endsWith('_topic') ? this.getRoom('topic', change.id) : undefined;
    const response = record(await this.socialRequest({ op: 'manage_social', ...change }));
    if (!scope || this.scope !== scope) throw { status: 409, code: 'session_changed' };
    const unconfirmed = { status: 502, code: 'invalid_response' };
    if (change.action === 'edit_topic') {
      const updated = room('topic', response);
      if (!updated || updated.id !== change.id || Object.entries(change.fields).some(([key, value]) => response[key] !== value)) throw unconfirmed;
      this.catalogs.topics = {};
      if (target && this.authorized(target)) this.set({ topics: this.view.topics.map(item => item.id === change.id ? updated : item) });
    } else if (change.action.endsWith('_topic')) {
      if (response.topic_id !== change.id || response.confirmed !== true) throw unconfirmed;
      if (change.action !== 'restore_topic' && target && this.authorized(target)) {
        this.denyRoom(target);
        if (this.view.page === 'topics' && this.view.selected.topic === target.id) this.navigate('topics');
      }
    } else {
      const state = response.friendship;
      if (response.user_id !== change.id || !(change.action === 'add_friend' ? ['incoming', 'outgoing', 'friends'].includes(String(state))
        : change.action === 'accept_friend' ? state === 'friends' : state === 'none')) throw unconfirmed;
      this.contactCatalog = {};
      this.liveContacts = true;
      if (state === 'none') this.set({ contacts: this.view.contacts.filter(item => item.id !== change.id) });
      if (state === 'friends') this.set({ contacts: this.view.contacts.map(item => item.id === change.id ? { ...item, detail: 'friends', requestId: undefined } : item) });
    }
    const refresh = () => { if (this.scope === scope) void this.refresh(true); };
    if (this.syncJob) void this.syncJob.task.then(refresh, refresh);
    else refresh();
    return response.friendship;
  }

  refreshInbox(direction?: 'previous' | 'next') {
    const scope = this.scope;
    if (!scope || !this.view.account) return;
    const previous = this.view.inbox;
    const next = previous.data?.nextCursor;
    if (direction === 'next' && (!next || previous.cursors.includes(next))) return;
    if (direction === 'previous' && !previous.cursors.length) return;
    const cursors = direction === 'previous' ? previous.cursors.slice(0, -1) : direction === 'next' && next ? [...previous.cursors, next] : previous.cursors;
    const cursor = cursors.at(-1);
    if (this.inboxJob && (!direction || cursor === this.inboxJob.cursor)) return this.inboxJob.task;
    const current = () => this.scope === scope && this.inboxJob?.task === task;
    const task = this.call(scope, cursor === undefined ? { op: 'inbox' } : { op: 'inbox', cursor }).then(value => {
      if (current()) this.set({ inbox: { data: inbox(value), cursors } });
    }).catch(error => {
      if (current()) this.set({ inbox: accessDenied(failure(error)) ? { cursors: [], failed: true } : { ...previous, failed: true } });
    }).finally(() => {
      if (current()) this.inboxJob = undefined;
    });
    this.inboxJob = { cursor, task };
    return task;
  }

  private invalidateInbox(topic: string) {
    const affected = this.view.inbox.data?.items.some(item => item.topic === topic);
    if (!affected && !this.inboxJob) return;
    this.inboxJob = undefined;
    if (affected) this.set({ inbox: { cursors: [] } });
    queueMicrotask(() => { void this.refreshInbox(); });
  }

  private async loadRooms(scope: Scope, kind: Kind, recheckDenied: boolean, verify?: Room) {
    const key = directory(kind);
    if (verify) this.catalogs[key] = {};
    const catalog = this.catalogs[key];
    const stillCurrent = () => this.scope === scope && catalog === this.catalogs[key];
    const prefix = kind === 'dm' ? 'conv_' : 'topic_';
    const online = Boolean(verify) || this.roomsRequireOnline || (recheckDenied && [...this.view.denied].some(id => id.startsWith(prefix)));
    try {
      const value = await this.read(scope, { op: key }, !online);
      if (!stillCurrent()) return;
      const parsed = rows(value, entry => room(kind, entry));
      const incomplete = record(value).has_more === true;
      const denied = new Set(this.view.denied);
      const older = new Set<string>();
      const merged = new Map(parsed.flatMap(row => {
        if (this.olderMembership(row)) {
          older.add(row.id);
          return [];
        }
        if (online) denied.delete(row.id);
        return denied.has(row.id) ? [] : [[row.id, row] as const];
      }));
      for (const old of this.view[key]) {
        const fresh = merged.get(old.id);
        if (fresh) {
          if (!sameRoute(fresh, old)) this.set(this.clearRoom(old));
          else if (fresh.revision > old.revision) this.set(this.clearRoom(old, true));
          else merged.set(old.id, { ...fresh, revision: old.revision, readThrough: Math.max(fresh.readThrough, old.readThrough) });
        } else if (incomplete || older.has(old.id)) merged.set(old.id, old);
        else {
          this.set(this.clearRoom(old));
          if (online && kind === 'topic') this.invalidateInbox(old.id);
        }
      }
      for (const row of merged.values()) this.rememberMembership(row);
      if (online && denied.size !== this.view.denied.size) this.saveDenials(scope.revision, denied);
      this.set({ [key]: [...merged.values()], denied, loaded: { ...this.view.loaded, [key]: true } });
      if (verify) return parsed.some(row => !older.has(row.id) && sameRoute(row, verify));
    } catch (error) {
      if (!stillCurrent() || !roomAccessDenied(failure(error))) return;
      this.view[key].forEach(row => this.denyRoom(row));
      this.set({ loaded: { ...this.view.loaded, [key]: true } });
    }
  }

  private denyWorkspace(id: string) {
    this.rosterRequiresOnline = true;
    const workspaceBindings = new Map(this.view.workspaceBindings);
    workspaceBindings.delete(id);
    this.setRoster({ workspaceBindings });
  }

  private setRoster(patch: Partial<View>, verified = false) {
    if (patch.devices) {
      const bindings = new Map<string, string>();
      for (const row of patch.devices) {
        const device = row.device?.id;
        if (device && authorization(row) === 'active' && (verified || this.view.workspaceBindings.get(row.id) === device)) {
          bindings.set(row.id, device);
        }
      }
      patch.workspaceBindings = bindings;
    }
    const next = { ...this.view, ...patch };
    if (next.settings?.workspaces) {
      const workspaces: Record<string, AgentWorkspace> = {};
      for (const row of next.devices) {
        const workspace = localWorkspace(next, row);
        if (!workspace) continue;
        workspaces[row.id] = !verified && (patch.devices || patch.settings) && (workspace.lastTurn || workspace.inboxReady !== undefined)
          ? workspaceConfig(workspace) : workspace;
      }
      patch.settings = { ...next.settings, workspaces };
    }
    const device = this.view.page === 'devices' && this.view.selected.device;
    if (device && this.view.localModel.pending === 'local_model') {
      const previous = this.selectedWorkspace(device);
      const current = patch.settings?.workspaces?.[device];
      if (!previous || !current || !sameWorkspaceBinding(current, previous) || current.revision !== previous.revision) {
        const { toolRefreshRequired } = this.view.localModel;
        patch.localModel = toolRefreshRequired ? { toolRefreshRequired } : {};
      }
    }
    this.set(patch);
  }

  private async loadRoster(scope: Scope, source: 'snapshot' | 'synced' | 'live' = 'snapshot') {
    if (this.scope !== scope) return false;
    const epoch = this.roster = {};
    const current = () => this.scope === scope && epoch === this.roster;
    const live = this.rosterRequiresOnline || source === 'live';
    const verified = live || source === 'synced';
    const devices = this.read(scope, { op: 'devices' }, !live).then(value => {
      if (!current()) return false;
      const list = new Map(rows(value, agent).filter(row => !this.view.removed.has(row.id)).map(row => [row.id, row]));
      if (!verified) {
        for (const row of this.view.devices) if (row.revoked) list.set(row.id, row);
      }
      this.rosterRequiresOnline = false;
      this.setRoster({ devices: [...list.values()], loaded: { ...this.view.loaded, devices: true } }, verified);
      return true;
    }).catch(error => {
      if (current() && accessDenied(failure(error))) {
        this.roster = {};
        this.rosterRequiresOnline = true;
        this.setRoster({ devices: [], settings: undefined, selected: { ...this.view.selected, device: undefined } });
      } else if (current()) this.setRoster({ workspaceLoadFailed: true });
      return false;
    });
    if (live) await devices;
    if (!current()) return false;
    const local = this.call(scope, { op: 'settings' }).then(settingsRoster).then(async settings => {
      const loaded = await devices;
      if (current()) this.setRoster({ settings, workspaceLoadFailed: !loaded }, verified);
    }).catch(error => {
      if (current()) this.setRoster({ workspaceLoadFailed: true, settings: accessDenied(failure(error)) ? undefined : this.view.settings });
    });
    await Promise.all([devices, local]);
    return current() && !this.view.workspaceLoadFailed;
  }

  navigate(page: Page) {
    const toTopicList = page === 'topics' && this.view.selected.topic !== undefined;
    if (page !== this.view.page || this.view.inboxSource || toTopicList) {
      this.selection = {};
      this.set({ page, preparations: [], inboxSource: undefined,
        selected: toTopicList ? { ...this.view.selected, topic: undefined } : this.view.selected });
    }
    if (page === 'inbox') void this.refreshInbox();
    const selected = this.activeRoom();
    if (selected) void this.loadHistory(selected, 'open');
  }

  select(kind: Kind, id?: string) {
    if (id === undefined ? this.view.page !== directory(kind) : !this.getRoom(kind, id)) return;
    if (this.view.page !== directory(kind) || this.view.selected[kind] !== id || this.view.inboxSource) {
      this.selection = {};
      this.set({ page: directory(kind), selected: { ...this.view.selected, [kind]: id }, preparations: [], inboxSource: undefined });
    }
    const selected = this.getRoom(kind, id);
    if (selected) void this.loadHistory(selected, 'open');
  }

  async openInboxSource({ topic, id }: Pick<InboxItem, 'topic' | 'id'>) {
    const scope = this.scope;
    if (!scope) return;
    const source: InboxSource = { topic, id, state: 'loading' };
    const current = () => this.scope === scope && this.view.inboxSource === source;
    this.selection = {};
    this.set({ page: 'topics', selected: { ...this.view.selected, topic }, preparations: [], inboxSource: source });
    let target = this.getRoom('topic', topic);
    try {
      if (!target) {
        const value = record(await this.call(scope, { op: 'topics', id: topic }));
        if (!current()) return;
        if (value.id !== topic) throw invalid;
        if (value.participant === false) throw { status: 403, code: 'forbidden' };
        const found = room('topic', value);
        if (!found || this.olderMembership(found)) throw invalid;
        target = this.getRoom('topic', topic) ?? found;
        if (target === found) {
          const denied = new Set(this.view.denied);
          if (denied.delete(topic)) this.saveDenials(scope.revision, denied);
          this.catalogs.topics = {};
          this.rememberMembership(found);
          this.set({ topics: [...this.view.topics, found], denied });
        }
      }
      // Verify the exact request independently: an older request must not replace or clear recent history.
      const query = { view: 'thread', message_id: id } as const;
      const page = discussion(await this.call(scope, { op: 'topic_discussion', id: topic, ...query }), target, query);
      if (!current()) return;
      const authorized = this.authorized(target);
      if (!authorized || !sameRoute(page.room, authorized) || page.room.revision < authorized.revision) throw invalid;
      const original = [page.focus, page.root, ...page.rows].find(entry => entry?.id === id);
      if (!original) throw { status: 404, code: 'topic_message_unavailable' };
      this.setDiscussion(topic, id, { page, fresh: page });
      this.set({ inboxSource: { ...source, state: 'ready', message: original } });
      await this.loadHistory(authorized, 'open');
    } catch (error) {
      if (!current()) return;
      const detail = failure(error);
      const affected = target && this.authorized(target);
      if (affected && detail.status === 403 && roomAccessDenied(detail)) this.denyRoom(affected);
      if (accessDenied(detail)) this.invalidateInbox(topic);
      this.set({ inboxSource: { ...source, state: accessDenied(detail) ? 'missing' : 'retry' } });
    }
  }

  selectDevice(id?: string) {
    if (this.view.page === 'devices' && this.view.selected.device === id) return;
    if (!id || this.view.devices.some(row => row.id === id)) {
      this.selection = {};
      this.set({ page: 'devices', selected: { ...this.view.selected, device: id }, preparations: [], inboxSource: undefined });
    }
  }

  private activeRoom() {
    const kind = this.view.page === 'topics' ? 'topic' : this.view.page === 'dms' ? 'dm' : undefined;
    return kind && this.getRoom(kind, this.view.selected[kind]);
  }

  private getRoom(kind: Kind, id?: string) {
    return this.view[directory(kind)].find(row => row.id === id);
  }

  private olderMembership(row: Room) {
    const known = this.roomEpochs.get(row.id)?.membershipSince;
    return known !== undefined && (!row.membershipSince || row.membershipSince < known);
  }

  private rememberMembership(row: Room) {
    if (row.membershipSince && this.roomEpochs.get(row.id)?.membershipSince !== row.membershipSince) {
      this.roomEpochs.set(row.id, { membershipSince: row.membershipSince });
    }
  }

  private clearRoom(row: Room, keepDraft = false): Partial<View> {
    this.requests.delete(row.id);
    this.timeouts.delete(row.id);
    this.roomEpochs.set(row.id, { membershipSince: this.roomEpochs.get(row.id)?.membershipSince ?? row.membershipSince });
    const draft = this.view.drafts[row.id];
    const drafts = !keepDraft ? omit(this.view.drafts, row.id) : draft ? { ...this.view.drafts, [row.id]: { ...draft,
      phase: draft.phase === 'ready' || draft.phase === 'blocked' ? draft.phase : 'uncertain',
    } satisfies Draft } : this.view.drafts;
    const topicDrafts = keepDraft ? Object.fromEntries(Object.entries(this.view.topicDrafts[row.id] ?? {}).map(([key, entry]) =>
      [key, entry.phase === 'sending' || entry.phase === 'checking' ? { ...entry, phase: 'uncertain' as const } : entry])) : undefined;
    return { histories: omit(this.view.histories, row.id), drafts, topicViews: omit(this.view.topicViews, row.id),
      inboxSource: this.view.inboxSource?.topic === row.id
        ? { ...this.view.inboxSource, message: undefined, state: keepDraft ? 'retry' : 'missing' } : this.view.inboxSource,
      topicDrafts: topicDrafts ? { ...this.view.topicDrafts, [row.id]: topicDrafts } : omit(this.view.topicDrafts, row.id),
      preparations: this.view.preparations.filter(item => item.conversation !== row.conversation) };
  }

  private denyRoom(row: Room) {
    const key = directory(row.kind);
    const denied = new Set(this.view.denied).add(row.id);
    this.catalogs[key] = {};
    if (this.scope) this.saveDenials(this.scope.revision, denied);
    this.set({ ...this.clearRoom(row), [key]: this.view[key].filter(entry => entry.id !== row.id), denied });
    if (row.kind === 'topic') this.invalidateInbox(row.id);
  }

  async loadHistory(row: Room, mode: 'open' | 'background' | 'check' = 'check'): Promise<boolean> {
    const scope = this.scope;
    const current = this.authorized(row);
    if (!scope || !current) return false;
    const request: ReadRequest = { op: 'history', kind: row.kind, id: row.id };
    const ticket = {};
    if (mode !== 'check' && this.requests.has(row.id)) return false;
    this.requests.set(row.id, ticket);
    const stillCurrent = () => {
      const next = this.getRoom(row.kind, row.id);
      return this.scope === scope && this.requests.get(row.id) === ticket && next?.revision === current.revision && sameRoute(next, current);
    };
    const apply = (value: unknown, online: boolean) => {
      if (!stillCurrent()) return false;
      const next = history(value, current);
      const previous = this.view.histories[row.id];
      if (next.revision < (previous?.revision ?? current.revision) || next.revision < current.revision) return false;
      if (next.revision > current.revision && !previous) this.set({ preparations: this.view.preparations.filter(item => item.conversation !== row.conversation) });
      if (previous?.revision === next.revision && (next.rows.at(-1)?.sequence ?? 0) < (previous.rows.at(-1)?.sequence ?? 0)) {
        if (online) return false;
        return true;
      }
      this.set({ histories: { ...this.view.histories, [row.id]: { ...next, presence: next.presence ?? previous?.presence } } });
      return true;
    };
    try {
      if (mode === 'check') return apply(await this.read(scope, request, false), true);
      const local = apply(await this.read(scope, request), false);
      if (stillCurrent() && row.kind === 'topic' && (mode === 'open' || Date.now() >= (this.timeouts.get(row.id) ?? 0))) {
        this.timeouts.set(row.id, Date.now() + 30_000);
        apply(await this.read(scope, request, false), true);
      }
      return local;
    } catch (error) {
      if (stillCurrent() && roomAccessDenied(failure(error))) this.denyRoom(current);
      return false;
    } finally {
      if (this.requests.get(row.id) === ticket) this.requests.delete(row.id);
    }
  }

  private authorized(row: Room) {
    const current = this.getRoom(row.kind, row.id);
    return this.view.account && !this.view.denied.has(row.id) && sameRoute(current, row) ? current : undefined;
  }

  private setDiscussion(id: string, key: string, next: DiscussionSlot) {
    this.set({ topicViews: { ...this.view.topicViews, [id]: { ...this.view.topicViews[id], [key]: next } } });
  }

  async loadDiscussion(row: Room, target: TopicTarget, mode: 'open' | 'refresh' | 'background' | 'before' | 'after' = 'open') {
    const current = this.authorized(row);
    const scope = this.scope;
    if (!scope || !current || current.kind !== 'topic') return false;
    const key = topicKey(target);
    const prior = this.view.topicViews[current.id]?.[key];
    const edge = mode === 'before' || mode === 'after' ? mode : undefined;
    if (prior?.loading || (edge && !prior?.page?.[edge])) return false;
    const pending: DiscussionSlot = { ...prior, loading: true };
    const epoch = this.roomEpochs.get(current.id);
    const stillCurrent = () => this.scope === scope && this.roomEpochs.get(current.id) === epoch &&
      this.authorized(row) && this.view.topicViews[current.id]?.[key] === pending;
    this.setDiscussion(row.id, key, pending);
    try {
      const page = discussion(await this.call(scope, { op: 'topic_discussion', id: row.id, ...target,
        ...(edge ? { [edge]: prior?.page?.[edge] } : {}) }), current, target);
      if (!stillCurrent()) return false;
      const confirmed = this.authorized(row)!;
      if (this.olderMembership(page.room) || page.room.revision < confirmed.revision || page.head < (prior?.fresh?.head ?? 0)) {
        this.setDiscussion(row.id, key, { ...prior, error: 'discussionRetry' });
        return false;
      }
      const changedMembership = !sameRoute(confirmed, page.room);
      const changed = changedMembership || page.room.revision > confirmed.revision;
      if (changed) this.set(this.clearRoom(confirmed, !changedMembership));
      this.rememberMembership(page.room);
      const old = !changed ? prior?.page : undefined;
      const unreadAdvanced = target.view === 'unread' && old && page.room.readThrough > old.room.readThrough;
      const preserve = old && !unreadAdvanced && (mode === 'background' || mode === 'open');
      const shown = preserve ? old : old && edge ? extendDiscussion(old, page, target, edge === 'before') : page;
      this.setDiscussion(row.id, key, { page: shown, fresh: page,
        updated: page.head > shown.head });
      this.set({ topics: this.view.topics.map(entry => entry.id === row.id ?
        { ...page.room, readThrough: Math.max(entry.readThrough, page.room.readThrough), unread: page.room.readThrough < entry.readThrough ? entry.unread : page.room.unread } : entry) });
      return true;
    } catch (error) {
      const detail = failure(error);
      if (this.handleTopicDenial(scope, current, detail) || !stillCurrent()) return false;
      if (detail.code === 'topic_message_unavailable') {
        if (Object.values(this.view.topicViews[row.id] ?? {}).some(slot => slot.page)) this.set(this.clearRoom(current, true));
        const source = this.view.inboxSource;
        if (target.view === 'thread' && source?.topic === row.id && source.id === target.message_id) this.invalidateInbox(row.id);
        this.setDiscussion(row.id, key, { error: 'topicContentUnavailable' });
      } else this.setDiscussion(row.id, key, { ...prior, loading: false, error: prior?.page ? 'discussionOffline' : 'discussionRetry' });
      return false;
    }
  }

  private setTopicDraft(id: string, key: string, next?: TopicDraft) {
    const drafts = this.view.topicDrafts[id] ?? {};
    this.set({ topicDrafts: { ...this.view.topicDrafts, [id]: next ? { ...drafts, [key]: next } : omit(drafts, key) } });
  }

  private handleTopicDenial(scope: Scope, row: Room, error: Failure) {
    const current = this.scope === scope && this.authorized(row);
    if (!current || current.kind !== 'topic' || !roomAccessDenied(error)) return false;
    this.denyRoom(current);
    return true;
  }

  editTopicDraft(row: Room, key: string, patch: Partial<Pick<TopicDraft, 'text' | 'mention'>> | null) {
    const draft = this.view.topicDrafts[row.id]?.[key];
    if (!this.authorized(row) || draft?.phase === 'sending' || draft?.phase === 'checking' || (patch && draft?.attempt)) return;
    this.setTopicDraft(row.id, key, patch ? { ...(draft ?? { text: '', visibility: row.visibility }), ...patch, error: undefined } : undefined);
  }

  confirmTopicAudience(row: Room, target: TopicTarget, key: string) {
    const draft = this.view.topicDrafts[row.id]?.[key];
    const slot = this.view.topicViews[row.id]?.[topicKey(target)];
    if (this.authorized(row) && draft && !draft.attempt && !slot?.error && slot?.fresh?.room.canSend && slot.fresh.room.visibility === row.visibility) {
      this.setTopicDraft(row.id, key, { ...draft, visibility: row.visibility, error: undefined });
    }
  }

  async publishTopic(row: Room, target: TopicTarget, draftKey: string, check = false) {
    const scope = this.scope;
    const author = this.view.account;
    const current = this.authorized(row);
    const draft = this.view.topicDrafts[row.id]?.[draftKey];
    const slot = this.view.topicViews[row.id]?.[topicKey(target)];
    if (!scope || !author || !current || !draft || draft.phase === 'sending' || draft.phase === 'checking') return;
    let attempt = draft.attempt;
    if (check) {
      if (!attempt) return;
    } else if (attempt) {
      if (draft.phase !== 'checked' || !slot?.fresh || slot.error || !slot.fresh.room.canSend || attempt.visibility !== slot.fresh.room.visibility) return;
    } else {
      const visibility = slot?.fresh?.room.visibility;
      if (!visibility || !slot?.fresh?.room.canSend || slot.error || !validText(draft.text)) return;
      if (row.visibility !== visibility || draft.visibility !== visibility) {
        this.setTopicDraft(row.id, draftKey, { ...draft, error: 'topicScopeChanged' });
        return;
      }
      const root = slot.page?.root;
      const replying = target.view === 'thread';
      const exactReply = root ? draftKey === root.id || slot.page?.rows.some(entry => entry.id === draftKey) : slot.page?.focus?.id === draftKey;
      if (replying ? !exactReply : target.view !== 'posts' || draftKey !== 'post') return;
      const key = retryKey();
      attempt = { op: 'publish_topic', id: row.id, text: draft.text.trim(), visibility, key,
        ...(replying ? { reply_to: draftKey, ...(root ? { root_id: root.id } : {}) } : {}),
        ...(draft.mention ? { mention: draft.mention.id } : {}) };
    }
    const pending: TopicDraft = { ...draft, attempt, phase: check ? 'checking' : 'sending', error: undefined };
    const epoch = this.roomEpochs.get(row.id);
    this.setTopicDraft(row.id, draftKey, pending);
    const stillCurrent = () => this.scope === scope && this.roomEpochs.get(row.id) === epoch && this.authorized(row) &&
      this.view.topicDrafts[row.id]?.[draftKey] === pending;
    try {
      const value = check ? await this.call(scope, { op: 'topic_discussion', id: row.id, view: 'receipt', key: attempt.key }) : await this.call(scope, attempt);
      if (!stillCurrent()) return;
      const receipt = check ? discussion(value, current, { view: 'receipt' }) : undefined;
      if (receipt && !sameRoute(current, receipt.room)) {
        this.set(this.clearRoom(current));
        void this.loadDiscussion(current, target);
        return;
      }
      const sent = receipt ? receipt.receipt : message(value, current.conversation);
      if (!sent && check) {
        this.setTopicDraft(row.id, draftKey, { ...pending, phase: 'checked' });
        return;
      }
      if (!sent || sent.actorType !== 'human' || sent.actor !== author.id || sent.text !== attempt.text ||
          sent.quote !== Boolean(attempt.reply_to) || sent.replyTo && sent.replyTo !== attempt.reply_to) throw invalid;
      if (attempt.reply_to) this.inboxJob = undefined;
      this.setTopicDraft(row.id, draftKey);
      const posts = this.view.topicViews[row.id]?.posts;
      if (!sent.quote && posts?.page) this.setDiscussion(row.id, 'posts', { ...posts, loading: false, page: { ...posts.page,
        head: sent.sequence === posts.page.head + 1 ? sent.sequence : posts.page.head,
        rows: [...posts.page.rows.filter(entry => entry.id !== sent.id), sent].sort((left, right) => right.sequence - left.sequence),
      } });
      void this.refresh();
      return sent;
    } catch (error) {
      const detail = failure(error);
      if (this.handleTopicDenial(scope, current, detail) || !stillCurrent()) return;
      if (detail.code === 'topic_message_unavailable') {
        this.set(this.clearRoom(current, true));
        this.setTopicDraft(row.id, draftKey, { text: '', visibility: draft.visibility, error: 'topicPublishedUnavailable' });
        void this.loadDiscussion(row, target, 'refresh');
      } else {
        const known = check ? undefined : ({ invalid_reply_to: 'replyInvalid', invalid_reply_target: 'mentionInvalid',
          topic_visibility_changed: 'topicScopeChanged', topic_not_open: 'topicClosed' } as Record<string, string>)[detail.code];
        this.setTopicDraft(row.id, draftKey, known ? { text: draft.text, mention: draft.mention, visibility: draft.visibility, error: known } :
          { ...pending, phase: 'uncertain', error: check ? 'topicReceiptFailed' : undefined });
        if (known) void this.loadDiscussion(row, target, 'background');
      }
    }
  }

  async markTopicRead(row: Room, through: number) {
    const scope = this.scope;
    const current = this.authorized(row);
    const epoch = this.roomEpochs.get(row.id);
    if (!scope || !current || !Number.isSafeInteger(through) || through <= current.readThrough || !Object.values(this.view.topicViews[row.id] ?? {}).some(slot =>
      slot.fresh && slot.fresh.head >= through)) return false;
    const stillCurrent = () => this.scope === scope && this.roomEpochs.get(row.id) === epoch && this.authorized(row);
    try {
      await this.call(scope, { op: 'read', id: current.conversation, sequence: through });
      if (!stillCurrent()) return false;
      this.set({ topics: this.view.topics.map(entry => entry.id === row.id ? { ...entry, readThrough: Math.max(entry.readThrough, through) } : entry),
        topicViews: { ...this.view.topicViews, [row.id]: omit(this.view.topicViews[row.id] ?? {}, 'unread') } });
      void this.refresh();
      return true;
    } catch (error) {
      this.handleTopicDenial(scope, current, failure(error));
      return false;
    }
  }

  async checkTopicPosting(row: Room): Promise<boolean> {
    const scope = this.scope;
    if (!scope || row.kind !== 'topic' || !this.authorized(row)) return false;
    const verified = await this.loadRooms(scope, 'topic', false, row);
    return Boolean(verified && this.scope === scope && this.authorized(row));
  }

  async findMentions(row: Room, query: string, reportFailure = false) {
    const scope = this.scope;
    if (!scope || row.kind !== 'topic' || !this.authorized(row)?.canSend) return [];
    const generation = this.roomEpochs.get(row.id);
    const stillCurrent = () => this.scope === scope && this.roomEpochs.get(row.id) === generation && this.authorized(row);
    try {
      const value = await this.call(scope, { op: 'mentions', id: row.id, query });
      return stillCurrent() && this.authorized(row)?.canSend ? rows(value, mention).slice(0, 8) : [];
    } catch (error) {
      this.handleTopicDenial(scope, row, failure(error));
      if (reportFailure) throw error;
      return [];
    }
  }

  async refreshPreparations(row: Room) {
    const scope = this.scope;
    const selection = this.selection;
    const current = this.authorized(row);
    if (!scope || this.activeRoom()?.id !== row.id || !current || current.system || (current.kind === 'topic' && current.topicState !== 'open')) return;
    const generation = this.roomEpochs.get(row.id);
    const stillCurrent = () => this.scope === scope && this.roomEpochs.get(row.id) === generation && this.authorized(row)?.revision === current.revision;
    try {
      const value = await this.read(scope, { op: 'preparations', id: row.conversation }, false);
      if (stillCurrent() && this.selection === selection) this.set({ preparations: preparations(value, current) });
    } catch (error) {
      const detail = failure(error);
      if (this.handleTopicDenial(scope, current, detail) || !stillCurrent()) return;
      if (roomAccessDenied(detail)) this.denyRoom(current);
      else if (this.selection === selection && accessDenied(detail)) this.set({ preparations: [] });
    }
  }

  private setDraft(id: string, draft: Draft) {
    this.set({ drafts: { ...this.view.drafts, [id]: draft } });
  }

  editDraft(row: Room, patch: Partial<Pick<Draft, 'text' | 'reply' | 'replyPreview' | 'mention'>>) {
    const draft = this.view.drafts[row.id] ?? emptyDraft;
    const current = this.authorized(row);
    if (!current?.canSend || draft.phase !== 'ready') return;
    const cleared = 'reply' in patch && !patch.reply ? { replyPreview: undefined } : {};
    // A Topic draft remembers the audience it was written for; send holds it if that changes.
    const visibility = draft.visibility ?? (row.kind === 'topic' ? current.visibility : undefined);
    this.setDraft(row.id, { ...draft, ...patch, ...cleared, visibility, error: undefined });
  }

  discardDraft(row: Room) {
    const phase = this.view.drafts[row.id]?.phase;
    if (phase === 'checked' || phase === 'blocked' || phase === 'ready') this.set({ drafts: omit(this.view.drafts, row.id) });
  }

  async checkDraft(row: Room) {
    const draft = this.view.drafts[row.id];
    if (!draft || !['uncertain', 'checked', 'checkFailed', 'blocked'].includes(draft.phase)) return;
    const scope = this.scope;
    const pending: Draft = { ...draft, phase: 'checking' };
    this.setDraft(row.id, pending);
    if (draft.phase === 'blocked') await this.refresh(true);
    const accepted = await this.loadHistory(row, 'check');
    if (this.scope !== scope || this.view.drafts[row.id] !== pending) return;
    const current = this.authorized(row);
    this.setDraft(row.id, { ...draft, phase: draft.phase === 'blocked' ? (accepted && current?.canSend ? 'ready' : 'blocked') : accepted ? 'checked' : 'checkFailed' });
  }

  confirmResend(row: Room, confirmed: boolean) {
    const draft = this.view.drafts[row.id];
    if (!draft || draft.phase !== (confirmed ? 'checked' : 'confirm')) return;
    const current = this.authorized(row);
    if (!current || (confirmed && !current.canSend)) return;
    this.setDraft(row.id, { ...draft, phase: confirmed ? 'confirm' : 'checked' });
  }

  async send(row: Room, resend = false) {
    const scope = this.scope;
    const author = this.view.account;
    const draft = this.view.drafts[row.id];
    const current = this.authorized(row);
    if (!scope || !author || !current?.canSend || !draft || draft.phase !== (resend ? 'confirm' : 'ready') || !validText(draft.text)) return;
    let attempt = resend ? draft.attempt : undefined;
    let pending: Draft = { ...draft, phase: 'sending' };
    this.setDraft(row.id, pending);
    const stillCurrent = () => this.scope === scope && Boolean(this.authorized(row)) && this.view.drafts[row.id] === pending;
    try {
      if (!attempt) {
        if (row.kind === 'topic') {
          const verified = await this.checkTopicPosting(row);
          if (!stillCurrent()) return;
          const latest = this.authorized(row);
          if (!verified || !latest?.visibility || !draft.visibility) return this.setDraft(row.id, { ...draft, error: 'postingCheckFailed' });
          if (!latest.canSend) return this.setDraft(row.id, { ...draft, phase: 'blocked', error: 'sendingBlocked' });
          if (latest.visibility !== draft.visibility) {
            return this.setDraft(row.id, { ...draft, visibility: latest.visibility, error: 'topicScopeChanged' });
          }
          let root: string | undefined;
          if (draft.reply) {
            const target = { view: 'thread', message_id: draft.reply } as const;
            const page = discussion(await this.call(scope, { op: 'topic_discussion', id: row.id, ...target }), latest, target);
            if (!stillCurrent()) return;
            if (!sameRoute(page.room, latest) || page.room.revision < latest.revision) throw invalid;
            if (page.room.visibility !== draft.visibility) {
              return this.setDraft(row.id, { ...draft, visibility: page.room.visibility, error: 'topicScopeChanged' });
            }
            if (![page.root, page.focus, ...page.rows].some(entry => entry?.id === draft.reply)) {
              throw { status: 400, code: 'invalid_reply_to' };
            }
            root = page.root?.id;
          }
          // Use the existing guarded publish path: the server checks audience and reply anchor atomically.
          attempt = { op: 'publish_topic', id: row.id, text: draft.text.trim(), key: retryKey(), visibility: draft.visibility,
            ...(draft.reply ? { reply_to: draft.reply, ...(root ? { root_id: root } : {}) } : {}),
            ...(draft.mention ? { mention: draft.mention.id } : {}) };
        } else {
          attempt = { op: 'send', kind: row.kind, id: row.id, text: draft.text.trim(), key: retryKey(),
            ...(!current.agent ? { recipient: current.user } : draft.reply ? { reply_to: draft.reply } : {}) };
        }
        pending = { ...pending, attempt };
        this.setDraft(row.id, pending);
      }
      // A lost response is retried with the exact same payload and key, even if the audience has since changed.
      const sent = message(await this.call(scope, attempt), current.conversation);
      if (!stillCurrent()) return;
      if (!sent || sent.actorType !== 'human' || sent.actor !== author.id || sent.text !== attempt.text ||
          (attempt.op === 'publish_topic' && (sent.quote !== Boolean(attempt.reply_to) || sent.replyTo !== attempt.reply_to))) throw invalid;
      const saved = this.view.histories[row.id];
      const timeline = [...(saved?.rows ?? []).filter(entry => entry.id !== sent.id && entry.sequence !== sent.sequence), sent];
      if (attempt.reply_to) this.inboxJob = undefined;
      this.set({ drafts: omit(this.view.drafts, row.id), histories: { ...this.view.histories, [row.id]: {
          ...saved, revision: saved?.revision ?? current.revision,
          rows: timeline.sort((left, right) => left.sequence - right.sequence).slice(-50),
        } } });
      void this.refresh();
    } catch (error) {
      if (!stillCurrent()) return;
      const detail = failure(error);
      if (current.membershipSince && roomAccessDenied(detail)) {
        this.denyRoom(current);
        return;
      }
      const known = this.sendError(detail);
      this.setDraft(row.id, { ...draft, ...(resend || known.phase === 'uncertain' ? { attempt } : { attempt: undefined }),
        ...(resend ? { phase: 'uncertain' as const } : attempt || known.error ? known : { phase: 'ready' as const, error: 'postingCheckFailed' }),
        ...(known.error ? { error: known.error } : {}) });
    }
  }

  private sendError(error: Failure): { phase: DraftPhase; error?: string } {
    if (accessDenied(error) || ['topic_not_open', 'agent_dm_unavailable'].includes(error.code)) return { phase: 'blocked', error: 'sendingBlocked' };
    if (['invalid_reply_to', 'topic_message_unavailable'].includes(error.code)) return { phase: 'ready', error: 'replyInvalid' };
    if (error.code === 'topic_visibility_changed') return { phase: 'ready', error: 'topicScopeChanged' };
    if (error.code === 'invalid_reply_target') return { phase: 'ready', error: 'mentionInvalid' };
    return { phase: 'uncertain' };
  }

  async markRead(row: Room, sequence: number) {
    const current = this.authorized(row);
    const scope = this.scope;
    if (!scope || !current || current.readThrough >= sequence || !this.view.histories[row.id]?.rows.some(entry => entry.sequence === sequence)) return false;
    const generation = this.roomEpochs.get(row.id);
    try {
      await this.call(scope, { op: 'read', id: current.conversation, sequence });
      if (this.scope !== scope || this.roomEpochs.get(row.id) !== generation || !this.authorized(row)) return false;
      const newest = this.view.histories[row.id]?.rows.at(-1)?.sequence ?? Infinity;
      const key = directory(row.kind);
      this.set({ [key]: this.view[key].map(entry => entry.id === row.id ? { ...entry, readThrough: Math.max(entry.readThrough, sequence),
        unread: sequence >= newest && entry.unread <= current.unread ? 0 : entry.unread } : entry) });
      void this.refresh();
      return true;
    } catch {
      return false;
    }
  }

  async openAgentDM(id: string) {
    const existing = this.view.dms.find(row => row.agent === id && !this.view.denied.has(row.id));
    if (existing) {
      this.select('dm', existing.id);
      return true;
    }
    const scope = this.scope;
    const agent = this.view.devices.find(row => row.id === id);
    if (!scope || !agent || authorization(agent) !== 'active') return false;
    const selection = this.selection;
    const catalog = this.catalogs.dms;
    try {
      const started = room('dm', await this.call(scope, { op: 'start_dm', agent_id: id }));
      if (this.scope !== scope || this.catalogs.dms !== catalog || !started || started.agent !== id || started.system || this.olderMembership(started)) return false;
      const denied = new Set(this.view.denied);
      if (denied.delete(started.id)) this.saveDenials(scope.revision, denied);
      const previous = this.getRoom('dm', started.id);
      const cleared = previous && !sameRoute(previous, started) ? this.clearRoom(previous) : {};
      this.rememberMembership(started);
      this.catalogs.dms = {};
      this.set({ ...cleared, dms: [started, ...this.view.dms.filter(row => row.id !== started.id)], denied });
      if (this.selection === selection) this.select('dm', started.id);
      return true;
    } catch {
      return false;
    }
  }

  async listModels(connection: ModelConnection): Promise<ModelOption[] | undefined> {
    const scope = this.scope;
    const { report, pending, toolRefreshRequired } = this.view.localModel;
    const notice = this.view.localModel.notice?.startsWith('localModelList') ? undefined : this.view.localModel.notice;
    if (!scope || this.view.page !== 'home' || pending || needsModelRefresh(notice)) return;
    const saved = { report, toolRefreshRequired, notice };
    this.set({ localModel: { ...saved, pending: 'list_local_models' } });
    try {
      const result = await this.call(scope, { op: 'list_local_models', connection });
      if (this.scope !== scope) return;
      const models = modelCatalog(result);
      this.set({ localModel: saved });
      return models;
    } catch (error) {
      if (this.scope !== scope) return;
      const detail = failure(error);
      const notices: Record<string, string> = {
        model_catalog_key_required: 'localModelListKeyRequired', invalid_model_connection: 'localModelListConnectionInvalid',
        model_catalog_rejected: 'localModelListRejected', model_catalog_unsupported: 'localModelListUnsupported',
        model_catalog_malformed: 'localModelListInvalid', invalid_response: 'localModelListInvalid',
        model_catalog_limit: 'localModelListLimit', model_catalog_timeout: 'localModelListTimeout',
      };
      this.set({ localModel: { ...saved, notice: notices[detail.code] ?? 'localModelListFailed' } });
      return;
    }
  }

  async localModel(request: LocalModelRequest): Promise<boolean> {
    const scope = this.scope;
    const { report, pending, notice, toolRefreshRequired } = this.view.localModel;
    const selection = this.selection;
    const passive = request.op === 'local_model';
    const replacesRead = passive && pending === 'local_model' && this.modelReadSelection !== selection;
    if (!scope || (pending && !replacesRead)) return false;
    const device = this.view.page === 'devices' ? this.view.selected.device : undefined;
    const workspace = device && this.selectedWorkspace(device);
    if (this.view.page !== 'home' && (!passive || !workspace || !isOnline(this.view) ||
        (needsModelRefresh(notice) && notice !== 'localModelLoadFailed'))) return false;
    if (!passive && needsModelRefresh(notice)) return false;
    const tools = request.op === 'check_local_tools';
    if (tools && !canCheckTools(this.view)) return false;
    if (passive) this.modelReadSelection = selection;
    const guard = toolRefreshRequired ? { toolRefreshRequired } : {};
    const attempt = { ...guard, report, pending: request.op, notice: needsModelRefresh(notice) ? notice : undefined };
    const current = () => {
      if (this.scope !== scope || this.view.localModel !== attempt) return false;
      if (device && (selection !== this.selection || !this.selectedWorkspace(device) || !isOnline(this.view))) {
        this.set({ localModel: guard });
        return false;
      }
      return true;
    };
    this.set({ localModel: attempt });
    try {
      const result = await this.call(scope, tools ? { op: 'check_local_tools' } : request);
      if (!current()) return false;
      if (tools) {
        if (selection !== this.selection) throw invalid;
        const toolStatus = toolCheckStatus(result);
        const changed = ['missing', 'model_missing', 'invalid'].includes(toolStatus);
        this.set({ localModel: changed ? { report, toolStatus, notice: 'localModelRefreshNeeded' } : { report, toolStatus } });
      } else {
        this.set({ localModel: { ...(passive && !device ? {} : guard), report: localModelReport(result),
          notice: request.op === 'save_local_model' ? 'localModelSaved' : undefined } });
      }
      return true;
    } catch (error) {
      if (!current()) return false;
      const detail = failure(error);
      if (tools) {
        const unsupported = (detail.status === 404 && detail.code === 'not_found') || detail.status === 405 || detail.status === 501;
        this.set({ localModel: detail.code === 'model_settings_changed' ? { report, notice: 'localModelCheckChanged' }
          : { report: !unsupported && accessDenied(detail) ? undefined : report,
            toolRefreshRequired: unsupported ? 'localToolsUnsupported' : 'localToolsUnconfirmed' } });
        return false;
      }
      const notice = request.op === 'local_model' ? 'localModelLoadFailed' : request.op === 'check_local_model'
        ? (detail.code === 'model_settings_changed' ? 'localModelCheckChanged' : 'localModelCheckFailed')
        : detail.status === 400 || detail.status === 422 ? 'localModelSaveInvalid' : 'localModelSaveUnconfirmed';
      this.set({ localModel: { ...guard, report: accessDenied(detail) ? undefined : report, notice } });
      return false;
    }
  }

  selectedWorkspace(id: string) {
    if (this.view.page !== 'devices' || this.view.selected.device !== id) return;
    const agent = this.view.devices.find(row => row.id === id);
    if (agent) return localWorkspace(this.view, agent);
  }

  async openWorkspace(id: string, expected: AgentWorkspace): Promise<string> {
    const scope = this.scope;
    if (!scope || !expected || this.deviceWrite || this.selectedWorkspace(id) !== expected) return 'workspaceChanged';
    if (!expected.available || expected.mode === 'live' || expected.mode === 'unlinked' || expected.projectOnly) return 'workspaceUnavailable';
    try {
      await this.call(scope, { op: 'open_workspace', id, device_id: expected.deviceId, alias: expected.alias, expected_revision: expected.revision });
      return '';
    } catch (error) {
      const detail = failure(error);
      if (this.scope !== scope) return 'workspaceChanged';
      if (detail.code === 'workspace_changed' || accessDenied(detail)) {
        this.denyWorkspace(id);
        return 'workspaceVerifyOnline';
      }
      if (detail.code === 'agent_worktree_unavailable') {
        const settings = this.view.settings;
        const current = this.selectedWorkspace(id);
        if (!settings || !current || !sameWorkspaceBinding(current, expected) || current.revision !== expected.revision) return 'workspaceChanged';
        this.setRoster({ settings: { ...settings, workspaces: { ...settings.workspaces, [id]: { ...current, available: false } } } });
        return 'workspaceUnavailable';
      }
      return 'workspaceOpenFailed';
    }
  }

  async changeWorkspaceAccess(id: string, expected: AgentWorkspace, mode: WorkspaceAccess, projectRoot?: string): Promise<string> {
    const scope = this.scope;
    const selection = this.selection;
    if (!scope || !expected || this.deviceWrite || this.selectedWorkspace(id) !== expected || mode === expected.access) return 'workspaceChanged';
    const binding = { op: 'workspace_access', id, alias: expected.alias, expected_revision: expected.revision } as const;
    let request: AccessRequest;
    if (mode === 'project-read') {
      if (!canLinkProject(expected)) return 'workspaceChanged';
      if (!projectRoot || !validProjectRoot(projectRoot, expected.path)) return 'workspaceInvalidProject';
      request = { ...binding, mode, projectRoot };
    } else {
      if (projectRoot !== undefined || (mode !== 'read-only' && !workspaceModes(expected).includes(mode))) return 'workspaceChanged';
      request = { ...binding, mode };
    }
    if (!isOnline(this.view)) return 'workspaceOffline';
    this.deviceWrite = true;
    this.roster = {};
    try {
      let issue = '';
      try {
        const receipt = record(await this.call(scope, request));
        if (receipt.id !== expected.alias || receipt.workspace_access !== mode) issue = 'workspaceUnconfirmed';
      } catch (error) {
        if (this.scope !== scope) return 'workspaceUnconfirmed';
        const detail = failure(error);
        if ([403, 404, 410].includes(detail.status)) this.denyWorkspace(id);
        issue = mode === 'project-read' && detail.status === 400 ? 'workspaceInvalidProject'
          : detail.code === 'agent_worktree_unavailable' ? 'workspaceAccessUnavailable'
          : detail.status === 409 ? 'workspaceChanged'
          : detail.status >= 400 && detail.status < 500 ? 'workspaceRejected' : 'workspaceUnconfirmed';
      }
      if (this.scope !== scope) return 'workspaceUnconfirmed';
      const verified = await this.loadRoster(scope);
      if (issue) return issue;
      const fresh = this.view.devices.find(row => row.id === id);
      const workspace = fresh && localWorkspace(this.view, fresh);
      if (!verified || selection !== this.selection || !workspace || !confirmsAccess(workspace, expected, request)) return 'workspaceUnconfirmed';
      return '';
    } finally {
      if (this.scope === scope) this.deviceWrite = false;
    }
  }

  async deviceAction(request: Extract<ProtectedRequest, { op: 'save_settings' | 'hide_agent' | 'remove_agent' }>) {
    const scope = this.scope;
    const agent = this.view.devices.find(row => row.id === request.id);
    if (!scope || !agent || this.deviceWrite || (request.op === 'hide_agent' && !agent.revoked) ||
      (request.op === 'remove_agent' && this.view.unconfirmedRemovals.has(request.id)) ||
      (request.op === 'save_settings' && (authorization(agent) !== 'active' || !validSettings(request.settings) || !validSettings(request.expected)))) return 'actionUnavailable';
    this.deviceWrite = true;
    this.roster = {};
    try {
      const result = await this.call(scope, request);
      if (this.scope !== scope) return 'actionUnavailable';
      this.roster = {};
      if (request.op === 'hide_agent') {
        this.set({ hidden: new Set(this.view.hidden).add(request.id) });
      } else if (request.op === 'remove_agent') {
        this.setRoster({ devices: this.view.devices.filter(row => row.id !== request.id),
          removed: new Set(this.view.removed).add(request.id), selected: { ...this.view.selected, device: undefined },
          settings: this.view.settings && { ...this.view.settings, items: omit(this.view.settings.items, request.id) },
          preparations: this.view.preparations.filter(item => item.agent !== request.id) });
      } else {
        const settings = agentSettings(result);
        if (!settings || !this.view.settings) throw invalid;
        this.set({ settings: { ...this.view.settings, items: { ...this.view.settings.items, [request.id]: settings } } });
        if (this.view.settings.workspaces?.[request.id]) await this.loadRoster(scope);
      }
      return this.scope === scope ? '' : 'actionUnavailable';
    } catch (error) {
      if (request.op === 'remove_agent' && (this.scope === scope ||
        (this.scope?.revision === scope.revision && failure(error).code === 'revocation_unconfirmed'))) {
        this.setRoster({ unconfirmedRemovals: new Set(this.view.unconfirmedRemovals).add(request.id) });
      }
      if (request.op === 'save_settings' && this.scope === scope) {
        const detail = failure(error);
        if (accessDenied(detail)) this.denyWorkspace(request.id);
        if (accessDenied(detail) || detail.code === 'settings_changed') await this.loadRoster(scope);
        if (detail.code === 'settings_changed') return 'settingsChanged';
      }
      return 'actionUnavailable';
    } finally {
      if (this.scope === scope) this.deviceWrite = false;
    }
  }

  async checkDeviceRemoval(id: string): Promise<Agent | 'missing' | 'unconfirmed'> {
    const scope = this.scope;
    if (!scope || this.deviceWrite || !this.view.unconfirmedRemovals.has(id)) return 'unconfirmed';
    this.deviceWrite = true;
    const epoch = this.roster = {};
    try {
      const [value, local] = await Promise.all([this.read(scope, { op: 'devices' }, false), this.call(scope, { op: 'settings' })]);
      if (this.scope !== scope || this.roster !== epoch) return 'unconfirmed';
      const projection = record(value);
      const devices = rows(value, agent).filter(row => !this.view.removed.has(row.id));
      const fresh = devices.find(row => row.id === id);
      const settings = settingsRoster(local);
      if (!fresh && (!Array.isArray(projection.items) || projection.has_more !== false || settings.items[id] || settings.workspaces?.[id])) return 'unconfirmed';
      const unconfirmedRemovals = new Set(this.view.unconfirmedRemovals);
      unconfirmedRemovals.delete(id);
      this.setRoster({ settings, unconfirmedRemovals, workspaceLoadFailed: false, devices,
        selected: !fresh && this.view.selected.device === id ? { ...this.view.selected, device: undefined } : this.view.selected }, true);
      return fresh ?? 'missing';
    } catch {
      return 'unconfirmed';
    } finally {
      if (this.scope === scope) this.deviceWrite = false;
    }
  }

  private errorNotice(error: unknown) {
    return failure(error).code === 'daemon_update_required' ? 'updateRequired' : 'localUnavailable';
  }

  async openHelp(target: Extract<Request, { op: 'open_help' }>['target']): Promise<boolean> {
    try {
      await this.ipc({ op: 'open_help', target });
      return true;
    } catch {
      return false;
    }
  }

  async beginLogin() {
    if (this.view.phase !== 'guest' || this.view.loginBusy || this.scope) return;
    const epoch = this.sessionEpoch;
    this.set({ loginBusy: true, loginNotice: undefined, notice: undefined });
    try {
      const result = record(await this.ipc({ op: 'begin_login' }));
      if (typeof result.code !== 'string' || !result.code || result.code.length > 128 ||
        typeof result.interval !== 'number' || !Number.isFinite(result.interval) || result.interval <= 0 ||
        typeof result.expires_in !== 'number' || !Number.isFinite(result.expires_in) || result.expires_in <= 0) throw invalid;
      if (epoch === this.sessionEpoch) this.set({ challenge: { code: result.code, interval: result.interval,
        expires_in: result.expires_in, deadline: Date.now() + result.expires_in * 1000 } });
    } catch (error) {
      if (epoch === this.sessionEpoch) this.set({ loginNotice: this.errorNotice(error) });
      if (failure(error).code === 'session_changed') void this.refresh();
    } finally {
      if (epoch === this.sessionEpoch) this.set({ loginBusy: false });
    }
  }

  async openLogin() {
    const challenge = this.view.challenge;
    if (!challenge) return;
    if (this.view.loginNotice === 'browserUnavailable') this.set({ loginNotice: undefined });
    try {
      await this.ipc({ op: 'open_login' });
    } catch {
      if (this.view.challenge === challenge) this.set({ loginNotice: 'browserUnavailable' });
    }
  }

  async pollLogin() {
    const challenge = this.view.challenge;
    if (!challenge) return;
    if (challenge.deadline <= Date.now()) {
      this.set({ challenge: undefined, loginNotice: 'codeExpired' });
      return;
    }
    try {
      if (await this.ipc({ op: 'poll_login' }) !== null) throw invalid;
      if (this.view.challenge === challenge) await this.refresh();
    } catch (error) {
      if (this.view.challenge !== challenge) return;
      const { code } = failure(error);
      if (code === 'authorization_pending') return;
      if (code === 'slow_down') this.set({ challenge: { ...challenge, interval: challenge.interval + 5 } });
      else if (code === 'session_changed') void this.refresh();
      else if (['expired_token', 'access_denied', 'invalid_device_code'].includes(code)) this.set({ challenge: undefined, loginNotice: 'codeExpired' });
      else this.set({ loginNotice: this.errorNotice(error) });
    }
  }

  async cancelLogin() {
    if (!this.view.challenge || this.view.loginBusy) return;
    const epoch = this.sessionEpoch;
    this.set({ challenge: undefined, loginBusy: true, loginNotice: undefined });
    try {
      await this.ipc({ op: 'cancel_login' });
    } catch (error) {
      if (epoch !== this.sessionEpoch) return;
      if (failure(error).code === 'session_changed') await this.refresh();
      else this.set({ loginNotice: 'localUnavailable' });
    } finally {
      if (epoch === this.sessionEpoch) this.set({ loginBusy: false });
    }
  }

  private lockSignout(revision: string, version = this.view.version) {
    this.logoutRevision = revision;
    this.changeSession(null, version, 'logoutUnconfirmed', 'signout');
    this.set({ loginBusy: false });
  }

  async logout() {
    if (this.view.loginBusy) return;
    const revision = this.logoutRevision ?? this.scope?.revision;
    if (!revision) return;
    this.logoutRevision = revision;
    this.changeSession(null, this.view.version, 'signingOut', 'signout');
    const attempt = this.sessionEpoch;
    try {
      if (await this.ipc({ op: 'logout', revision }) !== null) throw invalid;
      if (attempt === this.sessionEpoch) {
        this.logoutRevision = undefined;
        this.rejected = revision;
        this.changeSession(null, this.view.version);
      }
    } catch (error) {
      if (attempt === this.sessionEpoch) this.set({
        notice: failure(error).code === 'daemon_update_required' ? 'updateRequired' : 'logoutUnconfirmed', loginBusy: false,
      });
      await this.refreshSession();
    }
  }
}
