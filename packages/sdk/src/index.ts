/**
 * Server-side client for the crdt-store HTTP API.
 *
 * Holds the server token, so use it only on trusted backends (e.g. React Router loaders and
 * actions), never in the browser. Browsers get short-lived per-document tokens minted with
 * {@link CrdtStore.createToken} and connect with `@crdt-store/client`.
 */

export type Permission = "read" | "write";

export interface DocInfo {
  id: string;
  tier: "hot" | "cold";
  /** Highest update sequence number assigned (0 if never written). */
  lastSeq: number;
  /** Milliseconds since the Unix epoch. */
  createdAt: number;
  updatedAt: number;
}

export interface DocPage {
  docs: DocInfo[];
  /** Pass as `after` to get the next page; null on the last page. */
  next: string | null;
}

export interface ClientToken {
  doc: string;
  perm: Permission;
  token: string;
  /** Seconds since the Unix epoch. */
  expiresAt: number;
}

/** A stored version of a document (a history snapshot or an archive). */
export interface Snapshot {
  /** The version covers every update up to this sequence number. */
  seq: number;
  /** Size in bytes. */
  size: number;
  /** Milliseconds since the Unix epoch. */
  createdAt: number;
}

export interface CrdtStoreOptions {
  /** Base URL of the crdt-store server, e.g. `http://localhost:8080`. */
  url: string;
  serverToken: string;
  /** Override for tests or runtimes without a global fetch. */
  fetch?: typeof fetch;
}

export class CrdtStoreError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
  ) {
    super(message);
    this.name = "CrdtStoreError";
  }
}

interface RawDocInfo {
  id: string;
  tier: "hot" | "cold";
  last_seq: number;
  created_at: number;
  updated_at: number;
}

const toDocInfo = (d: RawDocInfo): DocInfo => ({
  id: d.id,
  tier: d.tier,
  lastSeq: d.last_seq,
  createdAt: d.created_at,
  updatedAt: d.updated_at,
});

export class CrdtStore {
  readonly url: string;
  private readonly serverToken: string;
  private readonly fetchImpl: typeof fetch;

  constructor(options: CrdtStoreOptions) {
    this.url = options.url.replace(/\/+$/, "");
    this.serverToken = options.serverToken;
    this.fetchImpl = options.fetch ?? globalThis.fetch.bind(globalThis);
  }

  /** Creates a doc. With no id the server generates one. Throws 409 if the id is taken. */
  async createDoc(id?: string): Promise<{ id: string }> {
    return this.json("POST", "/v1/docs", id === undefined ? {} : { id });
  }

  /** Returns the doc, creating it first if it does not exist. */
  async getOrCreateDoc(id: string): Promise<DocInfo> {
    const existing = await this.getDoc(id);
    if (existing) return existing;
    try {
      await this.createDoc(id);
    } catch (e) {
      // Lost a race with another creator: fine.
      if (!(e instanceof CrdtStoreError && e.status === 409)) throw e;
    }
    const created = await this.getDoc(id);
    if (!created) throw new CrdtStoreError(404, "not_found", `doc ${id} vanished`);
    return created;
  }

  async getDoc(id: string): Promise<DocInfo | null> {
    try {
      return toDocInfo(await this.json<RawDocInfo>("GET", `/v1/docs/${enc(id)}`));
    } catch (e) {
      if (e instanceof CrdtStoreError && e.status === 404) return null;
      throw e;
    }
  }

  async listDocs(options: { after?: string; limit?: number } = {}): Promise<DocPage> {
    const q = new URLSearchParams();
    if (options.after) q.set("after", options.after);
    if (options.limit) q.set("limit", String(options.limit));
    const qs = q.size ? `?${q}` : "";
    const page = await this.json<{ docs: RawDocInfo[]; next: string | null }>(
      "GET",
      `/v1/docs${qs}`,
    );
    return { docs: page.docs.map(toDocInfo), next: page.next };
  }

  /** Deletes the doc and disconnects its clients. Returns false if it did not exist. */
  async deleteDoc(id: string): Promise<boolean> {
    const res = await this.request("DELETE", `/v1/docs/${enc(id)}`);
    if (res.status === 404) return false;
    await this.check(res);
    return true;
  }

  /** Mints a short-lived token a browser can use to connect to one doc. */
  async createToken(
    id: string,
    options: { perm?: Permission; ttlSecs?: number } = {},
  ): Promise<ClientToken> {
    const raw = await this.json<{ doc: string; perm: Permission; token: string; expires_at: number }>(
      "POST",
      `/v1/docs/${enc(id)}/token`,
      { perm: options.perm, ttl_secs: options.ttlSecs },
    );
    return { doc: raw.doc, perm: raw.perm, token: raw.token, expiresAt: raw.expires_at };
  }

  /**
   * The doc's state as a Yjs v1 update (`Y.applyUpdate(doc, state)`). With a state vector,
   * only what it is missing.
   */
  async getState(id: string, stateVector?: Uint8Array): Promise<Uint8Array> {
    const qs = stateVector ? `?sv=${base64url(stateVector)}` : "";
    const res = await this.request("GET", `/v1/docs/${enc(id)}/state${qs}`);
    await this.check(res);
    return new Uint8Array(await res.arrayBuffer());
  }

  /** Applies a Yjs v1 update. Resolves once it is durably stored. */
  async applyUpdate(id: string, update: Uint8Array): Promise<void> {
    const res = await this.request("POST", `/v1/docs/${enc(id)}/updates`, update);
    await this.check(res);
  }

  /** Stored versions of the doc, newest first. */
  async listSnapshots(id: string): Promise<Snapshot[]> {
    const raw = await this.json<{ snapshots: { seq: number; size: number; created_at: number }[] }>(
      "GET",
      `/v1/docs/${enc(id)}/snapshots`,
    );
    return raw.snapshots.map((s) => ({ seq: s.seq, size: s.size, createdAt: s.created_at }));
  }

  /** One version as a Yjs v1 update (`Y.applyUpdate(new Y.Doc(), state)`), or null. */
  async getSnapshot(id: string, seq: number): Promise<Uint8Array | null> {
    const res = await this.request("GET", `/v1/docs/${enc(id)}/snapshots/${seq}`);
    if (res.status === 404) return null;
    await this.check(res);
    return new Uint8Array(await res.arrayBuffer());
  }

  /**
   * Saves the doc's current state as a version. `created` is false when nothing changed
   * since the latest version. Throws 400 for an empty doc.
   */
  async createSnapshot(id: string): Promise<{ seq: number; created: boolean }> {
    return this.json("POST", `/v1/docs/${enc(id)}/snapshots`);
  }

  /** WebSocket URL for a doc (what `@crdt-store/client` connects to). */
  wsUrl(id: string): string {
    return `${this.url.replace(/^http/, "ws")}/v1/docs/${enc(id)}/ws`;
  }

  private async request(method: string, path: string, body?: unknown): Promise<Response> {
    const headers: Record<string, string> = { authorization: `Bearer ${this.serverToken}` };
    let payload: BodyInit | undefined;
    if (body instanceof Uint8Array) {
      headers["content-type"] = "application/octet-stream";
      payload = body as Uint8Array<ArrayBuffer>;
    } else if (body !== undefined) {
      headers["content-type"] = "application/json";
      payload = JSON.stringify(body);
    }
    return this.fetchImpl(`${this.url}${path}`, { method, headers, body: payload });
  }

  private async json<T>(method: string, path: string, body?: unknown): Promise<T> {
    const res = await this.request(method, path, body);
    await this.check(res);
    return (await res.json()) as T;
  }

  private async check(res: Response): Promise<void> {
    if (res.ok) return;
    let code = "http_error";
    let message = `${res.status} ${res.statusText}`;
    try {
      const body = (await res.json()) as { error?: string; message?: string };
      code = body.error ?? code;
      message = body.message ?? message;
    } catch {
      // Not JSON; keep the status line.
    }
    throw new CrdtStoreError(res.status, code, message);
  }
}

const enc = encodeURIComponent;

function base64url(bytes: Uint8Array): string {
  let s = "";
  for (const b of bytes) s += String.fromCharCode(b);
  return btoa(s).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}
