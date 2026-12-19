import { invoke } from '@tauri-apps/api/core';
import type { Kind, ModelConnection, ProviderFormat, Settings, WorkspaceAccess } from './model';

export type Session = { revision: string | null; signing_out?: boolean; version: string };
export type Challenge = { code: string; interval: number; expires_in: number };
export type Failure = { status: number; code: string };
export type SnapshotOp = 'account' | 'topics' | 'dms' | 'contacts' | 'devices' | 'unread';
export type ReadRequest = { op: SnapshotOp } | { op: 'history'; kind: Kind; id: string } | { op: 'preparations'; id: string };
export type SendRequest = {
  op: 'send'; kind: Kind; id: string; text: string; reply_to?: string; mention?: string; recipient?: string; key?: string;
};
export type TopicView = 'posts' | 'thread' | 'unread' | 'unplaced';
export type TopicTarget = { view: Exclude<TopicView, 'thread'> } | { view: 'thread'; message_id: string };
export type TopicRead = { op: 'topic_discussion'; id: string } & (
  (TopicTarget & { before?: string; after?: string }) | { view: 'receipt'; key: string }
);
export type TopicPublish = {
  op: 'publish_topic'; id: string; text: string; visibility: 'public' | 'private' | 'unlisted';
  root_id?: string; reply_to?: string; mention?: string; key: string;
};
export type LocalModelRequest = { op: 'local_model' } | { op: 'check_local_model' } | { op: 'check_local_tools' } | {
  op: 'save_local_model'; settings: {
    model: string | null; manual: { format: ProviderFormat; base_url: string; key?: string | null } | null;
  };
};
export type ListModelsRequest = { op: 'list_local_models'; connection: ModelConnection };
export type TopicFields = Partial<Record<'title' | 'description' | 'visibility' | 'participation_policy' | 'state', string>>;
export type SocialChange =
  | { action: 'edit_topic'; id: string; fields: TopicFields }
  | { action: 'delete_topic' | 'leave_topic' | 'restore_topic' | 'add_friend' | 'remove_friend'; id: string }
  | { action: 'accept_friend' | 'decline_friend' | 'cancel_friend'; id: string; request_id: string };
export type ProtectedRequest = (ReadRequest & { snapshot?: boolean })
  | { op: 'people_search'; query: string }
  | { op: 'deleted_topics' }
  | ({ op: 'manage_social' } & SocialChange)
  | { op: 'artifact'; id: string }
  | { op: 'artifact_vote'; id: string; document_revision: number; choice: number; key: string }
  | { op: 'artifact_calculate'; id: string; document_revision: number; quantity: number }
  | SendRequest | TopicRead | TopicPublish | LocalModelRequest | ListModelsRequest
  | { op: 'inbox'; cursor?: string }
  | { op: 'topics'; id: string }
  | { op: 'logout' | 'sync' | 'settings' }
  | { op: 'mentions'; id: string; query: string }
  | { op: 'read'; id: string; sequence: number }
  | { op: 'save_settings'; id: string; settings: Settings; expected: Settings }
  | { op: 'open_workspace'; id: string; device_id: string; alias: string; expected_revision: string }
  | ({ op: 'workspace_access'; id: string; alias: string; expected_revision: string } & (
    { mode: 'project-read'; projectRoot: string } | { mode: Exclude<WorkspaceAccess, 'project-read'>; projectRoot?: never }
  ))
  | { op: 'hide_agent' | 'remove_agent'; id: string }
  | { op: 'start_dm'; agent_id: string };
export type Request = { op: 'session' | 'begin_login' | 'open_login' | 'poll_login' | 'cancel_login' }
  | { op: 'open_help'; target: 'contacts' | 'agent_cli_setup' }
  | { op: 'shell_ready'; document: string; revision: string | null }
  | (ProtectedRequest & { revision: string });
export type DesktopIPC = (request: Request) => Promise<unknown>;

export const desktopIPC: DesktopIPC = request => invoke('desktop', { request });

export function failure(value: unknown): Failure {
  if (typeof value === 'object' && value !== null && 'status' in value && 'code' in value &&
      typeof value.status === 'number' && typeof value.code === 'string') {
    return { status: value.status, code: value.code };
  }
  return { status: 0, code: 'ipc_unavailable' };
}

export function accessDenied(error: Failure) {
  return [403, 404, 410].includes(error.status) &&
    !['untrusted_daemon_peer', 'agent_not_managed', 'cache_miss'].includes(error.code);
}

export function roomAccessDenied({ status, code }: Failure) {
  return (status === 403 && ['forbidden', 'insufficient_scope'].includes(code)) || (status === 404 && code === 'not_found');
}
