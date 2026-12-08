import * as decoding from "lib0/decoding";
import * as encoding from "lib0/encoding";
import { ObservableV2 } from "lib0/observable";
import * as awarenessProtocol from "y-protocols/awareness";
import * as syncProtocol from "y-protocols/sync";
import type * as Y from "yjs";

export const MSG_SYNC = 0;
export const MSG_AWARENESS = 1;
export const MSG_QUERY_AWARENESS = 3;
/** Server → client: "the first N write messages on this connection are durable". */
export const MSG_PERSISTED = 100;

/** Close codes the server uses (application range). */
export const CLOSE_POLICY = 4400;
export const CLOSE_NOT_FOUND = 4404;
export const CLOSE_UNAVAILABLE = 4503;

export type ConnectionStatus = "connecting" | "connected" | "disconnected";

export interface CrdtStoreProviderOptions {
  /** Base URL of the crdt-store server (`http(s)://` or `ws(s)://`). */
  url: string;
  docId: string;
  /**
   * Returns a client token for this doc. Called before every connection attempt, so it
   * can fetch a fresh one when the previous token expired.
   */
  getToken: () => string | Promise<string>;
  awareness?: awarenessProtocol.Awareness;
  /** Connect immediately. Default true. Lexical/LexKit call `connect()` themselves. */
  connect?: boolean;
  /** Upper bound for the reconnect backoff. Default 10s. */
  maxBackoffMs?: number;
  /** For runtimes without a global WebSocket. */
  WebSocketImpl?: typeof WebSocket;
}

export interface ProviderEvents {
  [key: string]: (...args: any[]) => void;
  /** Lexical expects `{ status }`. */
  status: (event: { status: ConnectionStatus }) => void;
  /** True once the server's state has been received after (re)connecting. */
  sync: (isSynced: boolean) => void;
  /** Whether every local change is durably stored on the server. */
  saved: (isSaved: boolean) => void;
  /** Fatal for this doc (e.g. it does not exist); the provider stops reconnecting. */
  "connection-error": (error: Error) => void;
  /** Part of Lexical's Provider interface; never emitted. */
  update: (arg: unknown) => void;
  /** Part of Lexical's Provider interface; never emitted. */
  reload: (doc: Y.Doc) => void;
}

/**
 * Connects a Y.Doc to a crdt-store server.
 *
 * Speaks standard y-protocols (sync + awareness) and tracks the server's persistence acks:
 * every sync step 2 / update this client sends is a "write"; the server acknowledges writes
 * once they are committed, so `saved` is true exactly when nothing local is waiting to be
 * stored. Edits made while offline are sent as part of the next handshake.
 */
export class CrdtStoreProvider extends ObservableV2<ProviderEvents> {
  readonly doc: Y.Doc;
  readonly awareness: awarenessProtocol.Awareness;
  readonly docId: string;

  private readonly url: string;
  private readonly getToken: () => string | Promise<string>;
  private readonly maxBackoffMs: number;
  private readonly WS: typeof WebSocket;

  private ws: WebSocket | null = null;
  private shouldConnect = false;
  private attempts = 0;
  private reconnectTimer: ReturnType<typeof setTimeout> | null = null;

  private _status: ConnectionStatus = "disconnected";
  private _synced = false;
  private _saved = true;
  /** Per connection: write messages sent, and how many the server has acked. */
  private writesSent = 0;
  private writesPersisted = 0;
  /** Local edits made while not connected; they go out with the next handshake. */
  private offlineEdits = false;

  constructor(doc: Y.Doc, options: CrdtStoreProviderOptions) {
    super();
    this.doc = doc;
    this.docId = options.docId;
    this.url = options.url.replace(/\/+$/, "").replace(/^http/, "ws");
    this.getToken = options.getToken;
    this.maxBackoffMs = options.maxBackoffMs ?? 10_000;
    this.awareness = options.awareness ?? new awarenessProtocol.Awareness(doc);
    const WS = options.WebSocketImpl ?? globalThis.WebSocket;
    if (!WS) throw new Error("No WebSocket implementation available");
    this.WS = WS;

    doc.on("update", this.onDocUpdate);
    this.awareness.on("update", this.onAwarenessUpdate);
    if (typeof window !== "undefined") window.addEventListener("pagehide", this.onPageHide);

    if (options.connect ?? true) void this.connect();
  }

  get status(): ConnectionStatus {
    return this._status;
  }

  get synced(): boolean {
    return this._synced;
  }

  /** True when the server has durably stored every local change. */
  get saved(): boolean {
    return this._saved;
  }

  connect(): void {
    this.shouldConnect = true;
    if (!this.ws && !this.reconnectTimer) void this.open();
  }

  disconnect(): void {
    this.shouldConnect = false;
    if (this.reconnectTimer) clearTimeout(this.reconnectTimer);
    this.reconnectTimer = null;
    const ws = this.ws;
    if (ws) {
      // Tell peers we left before the socket goes.
      this.sendAwareness([this.doc.clientID], true);
      // Detach now rather than waiting for the close event, so state is accurate right
      // away and an immediate connect() opens a fresh socket.
      this.ws = null;
      ws.close();
      this.onClosed(1000, "");
    }
  }

  override destroy(): void {
    this.disconnect();
    this.doc.off("update", this.onDocUpdate);
    this.awareness.off("update", this.onAwarenessUpdate);
    if (typeof window !== "undefined") window.removeEventListener("pagehide", this.onPageHide);
    super.destroy();
  }

  private async open(): Promise<void> {
    this.setStatus("connecting");
    let token: string;
    try {
      token = await this.getToken();
    } catch (e) {
      console.warn("crdt-store: getToken failed", e);
      this.scheduleReconnect();
      return;
    }
    if (!this.shouldConnect) return;

    const ws = new this.WS(
      `${this.url}/v1/docs/${encodeURIComponent(this.docId)}/ws?token=${encodeURIComponent(token)}`,
    );
    ws.binaryType = "arraybuffer";
    this.ws = ws;
    this.writesSent = 0;
    this.writesPersisted = 0;

    ws.onopen = () => {
      if (this.ws !== ws) return;
      this.attempts = 0;
      this.setStatus("connected");
      const enc = encoding.createEncoder();
      encoding.writeVarUint(enc, MSG_SYNC);
      syncProtocol.writeSyncStep1(enc, this.doc);
      this.send(encoding.toUint8Array(enc));
      this.reannouncePresence();
    };
    ws.onmessage = (ev) => {
      if (this.ws === ws) this.onMessage(new Uint8Array(ev.data as ArrayBuffer));
    };
    ws.onclose = (ev) => {
      if (this.ws !== ws) return;
      this.ws = null;
      this.onClosed(ev.code, ev.reason);
    };
    ws.onerror = () => {
      // onclose follows and handles it.
    };
  }

  private onClosed(code: number, reason: string): void {
    this.setSynced(false);
    this.setStatus("disconnected");
    // Peers' presence is unknown while offline.
    const others = [...this.awareness.getStates().keys()].filter((id) => id !== this.doc.clientID);
    awarenessProtocol.removeAwarenessStates(this.awareness, others, this);
    // Unacked writes on the dead connection are resent by the next handshake.
    if (this.writesSent > this.writesPersisted) this.offlineEdits = true;
    this.updateSaved();

    if (code === CLOSE_NOT_FOUND) {
      this.shouldConnect = false;
      this.emit("connection-error", [new Error(reason || `doc ${this.docId} not found`)]);
      return;
    }
    if (this.shouldConnect) this.scheduleReconnect();
  }

  private scheduleReconnect(): void {
    if (!this.shouldConnect || this.reconnectTimer) return;
    this.setStatus("disconnected");
    const base = Math.min(this.maxBackoffMs, 250 * 2 ** this.attempts++);
    const delay = base / 2 + Math.random() * (base / 2);
    this.reconnectTimer = setTimeout(() => {
      this.reconnectTimer = null;
      if (this.shouldConnect && !this.ws) void this.open();
    }, delay);
  }

  private onMessage(data: Uint8Array): void {
    const dec = decoding.createDecoder(data);
    const type = decoding.readVarUint(dec);
    switch (type) {
      case MSG_SYNC: {
        const enc = encoding.createEncoder();
        encoding.writeVarUint(enc, MSG_SYNC);
        const syncType = syncProtocol.readSyncMessage(dec, enc, this.doc, this);
        if (encoding.length(enc) > 1) {
          // Our answer to the server's step 1: everything it is missing, including edits
          // made while offline. It counts as a write.
          this.offlineEdits = false;
          this.writesSent++;
          this.send(encoding.toUint8Array(enc));
          this.updateSaved();
        }
        if (syncType === syncProtocol.messageYjsSyncStep2) this.setSynced(true);
        break;
      }
      case MSG_AWARENESS:
        awarenessProtocol.applyAwarenessUpdate(this.awareness, decoding.readVarUint8Array(dec), this);
        break;
      case MSG_QUERY_AWARENESS:
        this.sendAwareness([...this.awareness.getStates().keys()]);
        break;
      case MSG_PERSISTED: {
        const n = decoding.readVarUint(decoding.createDecoder(decoding.readVarUint8Array(dec)));
        this.writesPersisted = Math.max(this.writesPersisted, n);
        this.updateSaved();
        break;
      }
      default:
        break; // Unknown message types are ignored (forward compatibility).
    }
  }

  private onDocUpdate = (update: Uint8Array, origin: unknown): void => {
    if (origin === this) return; // came from the server
    if (this.ws && this.ws.readyState === this.WS.OPEN) {
      const enc = encoding.createEncoder();
      encoding.writeVarUint(enc, MSG_SYNC);
      syncProtocol.writeUpdate(enc, update);
      this.writesSent++;
      this.send(encoding.toUint8Array(enc));
    } else {
      this.offlineEdits = true;
    }
    this.updateSaved();
  };

  private onAwarenessUpdate = (
    { added, updated, removed }: { added: number[]; updated: number[]; removed: number[] },
    origin: unknown,
  ): void => {
    if (origin === this) return;
    this.sendAwareness([...added, ...updated, ...removed]);
  };

  /**
   * Re-sends our presence after (re)connecting. When a connection drops, the server (like
   * any y-protocols peer) marks our state removed at clock + 1, and an update at an equal
   * clock loses to a removal. So skip one clock value before announcing again.
   */
  private reannouncePresence(): void {
    const state = this.awareness.getLocalState();
    if (state === null) return;
    const meta = this.awareness.meta.get(this.doc.clientID);
    if (meta) meta.clock += 1;
    this.awareness.setLocalState(state); // bumps the clock again and emits → sent
  }

  private onPageHide = (): void => {
    awarenessProtocol.removeAwarenessStates(this.awareness, [this.doc.clientID], "pagehide");
  };

  private sendAwareness(clients: number[], removal = false): void {
    if (clients.length === 0) return;
    const enc = encoding.createEncoder();
    encoding.writeVarUint(enc, MSG_AWARENESS);
    const update = removal
      ? awarenessRemoval(this.awareness, clients)
      : awarenessProtocol.encodeAwarenessUpdate(this.awareness, clients);
    encoding.writeVarUint8Array(enc, update);
    this.send(encoding.toUint8Array(enc));
  }

  private send(bytes: Uint8Array): void {
    if (this.ws && this.ws.readyState === this.WS.OPEN) this.ws.send(bytes);
  }

  private setStatus(status: ConnectionStatus): void {
    if (this._status === status) return;
    this._status = status;
    this.emit("status", [{ status }]);
  }

  private setSynced(synced: boolean): void {
    if (this._synced === synced) return;
    this._synced = synced;
    this.emit("sync", [synced]);
  }

  private updateSaved(): void {
    const saved = !this.offlineEdits && this.writesPersisted >= this.writesSent;
    if (this._saved === saved) return;
    this._saved = saved;
    this.emit("saved", [saved]);
  }
}

/**
 * An awareness update announcing `clients` as gone, without touching local state. Uses the
 * current clock: at an equal clock a removal wins, and our next real update (clock + 1)
 * still supersedes it.
 */
function awarenessRemoval(awareness: awarenessProtocol.Awareness, clients: number[]): Uint8Array {
  const enc = encoding.createEncoder();
  encoding.writeVarUint(enc, clients.length);
  for (const id of clients) {
    const clock = awareness.meta.get(id)?.clock ?? 0;
    encoding.writeVarUint(enc, id);
    encoding.writeVarUint(enc, clock);
    encoding.writeVarString(enc, "null");
  }
  return encoding.toUint8Array(enc);
}
