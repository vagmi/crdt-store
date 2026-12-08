import { CrdtStore } from "@crdt-store/sdk";
import { afterAll, afterEach, describe, expect, inject, it } from "vitest";
import * as Y from "yjs";
import { CrdtStoreProvider } from "../src/index";

const url = inject("crdtStoreUrl");
const store = new CrdtStore({ url, serverToken: inject("serverToken") });
const created: string[] = [];
const providers: CrdtStoreProvider[] = [];

async function newDoc(): Promise<string> {
  const id = `client-test-${crypto.randomUUID()}`;
  created.push(id);
  await store.createDoc(id);
  return id;
}

function provider(
  docId: string,
  opts: { perm?: "read" | "write"; doc?: Y.Doc; connect?: boolean } = {},
): CrdtStoreProvider {
  const p = new CrdtStoreProvider(opts.doc ?? new Y.Doc(), {
    url,
    docId,
    getToken: async () => (await store.createToken(docId, { perm: opts.perm ?? "write" })).token,
    connect: opts.connect,
  });
  providers.push(p);
  return p;
}

/** Resolves when `check()` is true, polling. */
async function until(check: () => boolean, what: string, ms = 5000): Promise<void> {
  const deadline = Date.now() + ms;
  while (!check()) {
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`);
    await new Promise((r) => setTimeout(r, 20));
  }
}

async function serverText(docId: string): Promise<string> {
  const d = new Y.Doc();
  Y.applyUpdate(d, await store.getState(docId));
  return d.getText("t").toString();
}

afterEach(() => {
  for (const p of providers.splice(0)) p.destroy();
});

afterAll(async () => {
  await Promise.all(created.map((id) => store.deleteDoc(id)));
});

describe("CrdtStoreProvider", () => {
  it("syncs two docs and reports saved only after the server stores the edit", async () => {
    const id = await newDoc();
    const a = provider(id);
    const b = provider(id);
    await until(() => a.synced && b.synced, "sync");
    // Synced means we have the server's state; our own handshake reply may still be
    // waiting for its ack, so wait for saved rather than asserting it.
    await until(() => a.saved, "handshake acked");

    const saves: boolean[] = [];
    a.on("saved", (s) => saves.push(s));
    a.doc.getText("t").insert(0, "hello");
    expect(a.saved).toBe(false);
    await until(() => a.saved, "saved");
    expect(saves).toEqual([false, true]);
    expect(await serverText(id)).toBe("hello");

    await until(() => b.doc.getText("t").toString() === "hello", "b receives");
    b.doc.getText("t").insert(5, " world");
    await until(() => a.doc.getText("t").toString() === "hello world", "a receives");
  });

  it("loads existing content on connect", async () => {
    const id = await newDoc();
    const author = new Y.Doc();
    author.getText("t").insert(0, "already there");
    await store.applyUpdate(id, Y.encodeStateAsUpdate(author));

    const p = provider(id);
    await until(() => p.synced, "sync");
    expect(p.doc.getText("t").toString()).toBe("already there");
  });

  it("sends offline edits on reconnect", async () => {
    const id = await newDoc();
    const p = provider(id);
    await until(() => p.synced, "sync");

    p.disconnect();
    await until(() => p.status === "disconnected", "disconnect");
    p.doc.getText("t").insert(0, "written offline");
    expect(p.saved).toBe(false);
    expect(await serverText(id)).toBe("");

    p.connect();
    await until(() => p.saved && p.synced, "saved after reconnect");
    expect(await serverText(id)).toBe("written offline");
  });

  it("relays presence, clears it on disconnect, and restores it on reconnect", async () => {
    const id = await newDoc();
    const a = provider(id);
    const b = provider(id);
    await until(() => a.synced && b.synced, "sync");
    const aId = a.doc.clientID;
    const seen = () => b.awareness.getStates().get(aId) as { user?: { name: string } } | undefined;

    a.awareness.setLocalStateField("user", { name: "Ada" });
    await until(() => seen()?.user?.name === "Ada", "b sees Ada");

    a.disconnect();
    await until(() => seen() === undefined, "b sees Ada leave");

    a.connect();
    await until(() => seen()?.user?.name === "Ada", "b sees Ada again");
  });

  it("read-only providers receive edits and settle as saved", async () => {
    const id = await newDoc();
    const writer = provider(id);
    const reader = provider(id, { perm: "read" });
    await until(() => writer.synced && reader.synced, "sync");
    await until(() => reader.saved, "reader saved");

    writer.doc.getText("t").insert(0, "for readers");
    await until(() => reader.doc.getText("t").toString() === "for readers", "reader receives");
  });

  it("fetches a token for every connection and retries when it fails", async () => {
    const id = await newDoc();
    let calls = 0;
    const p = new CrdtStoreProvider(new Y.Doc(), {
      url,
      docId: id,
      getToken: async () => {
        calls++;
        if (calls === 1) throw new Error("token service down");
        return (await store.createToken(id)).token;
      },
    });
    providers.push(p);
    await until(() => p.synced, "sync after retry");
    expect(calls).toBe(2);

    p.disconnect();
    p.connect();
    await until(() => p.synced, "resync");
    expect(calls).toBe(3);
  });

  it("stops with connection-error when the doc does not exist", async () => {
    const p = new CrdtStoreProvider(new Y.Doc(), {
      url,
      docId: `client-test-missing-${crypto.randomUUID()}`,
      // The server token may connect to any id, so the join itself fails with 4404.
      getToken: () => inject("serverToken"),
    });
    providers.push(p);
    const errors: Error[] = [];
    p.on("connection-error", (e) => errors.push(e));
    await until(() => errors.length === 1, "connection-error");
    expect(p.status).toBe("disconnected");
  });
});
