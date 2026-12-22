/**
 * Remote apps (`apps_v1`): the paired desktop's app catalogue and the
 * self-contained page bundle its app runtime hands back.
 */
export interface RemoteAppActionSummary {
  id: string;
  title?: string | null;
  description?: string | null;
  method: string;
  path: string;
}

export interface RemoteAppActionResult {
  app: string;
  action: RemoteAppActionSummary;
  status: number;
  ok: boolean;
  body: string;
}

export interface RemoteAppSummary {
  id: string;
  title: string;
  description?: string | null;
  icon?: string | null;
  hasBackend: boolean;
  /** The manifest declares a card `widget` summary route. */
  hasWidget: boolean;
  pinned: boolean;
  status: "ok" | "invalid" | "backendError";
  error?: string | null;
  lastOpened?: number | null;
  draft?: boolean;
  /** Manifest-declared actions that can run without opening the app. */
  actions?: RemoteAppActionSummary[];
  /** Present for a declarative lite app: rendered natively, never in a WebView. */
  lite?: LiteApp | null;
}

/** A read-only GET route on the app's own backend that feeds a lite component. */
export interface LiteSource {
  /** App-local read-only route, starting with `/api/`. */
  api: string;
  /** Optional dot-separated selection inside the JSON response. */
  path?: string | null;
}

export interface LiteMetricComponent {
  type: "metric";
  label: string;
  unit?: string | null;
  hint?: string | null;
  value?: string | number | boolean;
  source?: LiteSource | null;
}

export interface LiteTextComponent {
  type: "text";
  title?: string | null;
  text?: string;
  source?: LiteSource | null;
}

export interface LiteListComponent {
  type: "list";
  title?: string | null;
  items?: string[];
  source?: LiteSource | null;
}

export interface LiteTableComponent {
  type: "table";
  title?: string | null;
  columns: string[];
  rows?: (string | number | boolean | null)[][];
  source?: LiteSource | null;
}

export interface LiteBarItem {
  label: string;
  value: number;
}

export interface LiteBarComponent {
  type: "bar";
  title?: string | null;
  items?: LiteBarItem[];
  source?: LiteSource | null;
}

export interface LiteLineComponent {
  type: "line";
  title?: string | null;
  points?: number[];
  source?: LiteSource | null;
}

export type LiteComponent
  = | LiteMetricComponent
    | LiteTextComponent
    | LiteListComponent
    | LiteTableComponent
    | LiteBarComponent
    | LiteLineComponent;

/** Declarative app rendered natively by `LiteAppView` (no WebView or JS). */
export interface LiteApp {
  title?: string | null;
  /** Auto-refresh interval in seconds (5–3600); absent means manual only. */
  refreshSeconds?: number | null;
  components: LiteComponent[];
}

export interface RemoteAppSnapshot {
  /** Shared apps repository. Older hosts omit this; null means setup failed. */
  workspaceId?: string | null;
  apps: RemoteAppSummary[];
  serverRunning: boolean;
  error?: string | null;
}

export interface AppWidgetMetric {
  label: string;
  value: string;
}

/** One app's read-only card summary, fetched by the host without a WebView. */
export interface AppWidgetSummary {
  appId: string;
  metrics: AppWidgetMetric[];
  text?: string | null;
  /** Recent numeric points for a compact trend sparkline, when declared. */
  series?: number[];
  /** Epoch ms reported by the backend, when the widget declares it. */
  updatedAt?: number | null;
  /** Epoch ms when the host fetched (or cached) the summary. */
  fetchedAt: number;
}

/** One app's summary or the reason it could not be read. */
export interface AppWidgetEntry {
  appId: string;
  summary?: AppWidgetSummary | null;
  error?: string | null;
}

export interface RemoteAppBundle {
  appId: string;
  title: string;
  token: string;
  html: string;
}

export interface RemoteAppResource {
  /** App-relative logical path (`_shared/...` for shared files). */
  path: string;
  /** SHA-256 hex of the resource bytes. */
  hash: string;
  size: number;
  mime: string;
  url: string;
}

export interface RemoteAppManifest {
  appId: string;
  title: string;
  theme: string;
  revision: string;
  entry: string;
  resources: RemoteAppResource[];
  /** Content hashes not covered by the client's `have` set. */
  missing: string[];
  unchanged: number;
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
