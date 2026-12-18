/**
 * Remote apps (`apps_v1`): the paired desktop's app catalogue and the
 * self-contained page bundle its app runtime hands back.
 */
export interface RemoteAppSummary {
  id: string;
  title: string;
  description?: string | null;
  icon?: string | null;
  hasBackend: boolean;
  pinned: boolean;
  status: "ok" | "invalid" | "backendError";
  error?: string | null;
  lastOpened?: number | null;
  draft?: boolean;
}

export interface RemoteAppSnapshot {
  apps: RemoteAppSummary[];
  serverRunning: boolean;
  error?: string | null;
}

export interface RemoteAppBundle {
  appId: string;
  title: string;
  token: string;
  html: string;
}

export interface RemoteAppHttpRequest {
  method: string;
  path: string;
  headers?: Record<string, string>;
  /** Base64url-encoded request body. */
  body?: string;
}

export interface RemoteAppHttpResponse {
  status: number;
  headers: Record<string, string>;
  /** Base64url-encoded response body. */
  body: string;
}

/** Fields the remote edit form writes to `app.json` (`apps_edit_v1`). */
export interface RemoteAppMetaInput {
  title: string;
  description?: string;
}

/** Where a remote in-app modification should be sent, resolved by the host. */
export interface RemoteAppModifyTarget {
  workspace: {
    id: string;
    name: string;
    path: string;
    description?: string | null;
    pinned?: boolean;
    archived?: boolean;
  };
  sessionId?: string | null;
  threadId?: string | null;
}
