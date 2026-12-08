import { afterAll, describe, expect, inject, it } from "vitest";
import * as Y from "yjs";
import { CrdtStore, CrdtStoreError } from "../src/index";

const store = new CrdtStore({ url: inject("crdtStoreUrl"), serverToken: inject("serverToken") });
const created: string[] = [];
const newId = () => {
  const id = `sdk-test-${crypto.randomUUID()}`;
  created.push(id);
  return id;
};

afterAll(async () => {
  await Promise.all(created.map((id) => store.deleteDoc(id)));
});

describe("CrdtStore", () => {
  it("creates, reads, lists and deletes docs", async () => {
    const id = newId();
    expect(await store.createDoc(id)).toEqual({ id });
    await expect(store.createDoc(id)).rejects.toMatchObject({ status: 409, code: "conflict" });

    const info = await store.getDoc(id);
    expect(info).toMatchObject({ id, tier: "hot", lastSeq: 0 });
    expect(info!.createdAt).toBeGreaterThan(0);
    expect(await store.getDoc(`${id}-missing`)).toBeNull();

    const page = await store.listDocs({ after: "sdk-test-", limit: 1000 });
    expect(page.docs.map((d) => d.id)).toContain(id);

    expect(await store.deleteDoc(id)).toBe(true);
    expect(await store.deleteDoc(id)).toBe(false);
  });

  it("generates ids and gets-or-creates", async () => {
    const { id } = await store.createDoc();
    created.push(id);
    expect(id).toMatch(/^[0-9a-f-]{36}$/);

    const id2 = newId();
    const [a, b] = await Promise.all([store.getOrCreateDoc(id2), store.getOrCreateDoc(id2)]);
    expect(a.id).toBe(id2);
    expect(b.id).toBe(id2);
  });

  it("applies updates and returns state", async () => {
    const id = newId();
    await store.createDoc(id);

    const author = new Y.Doc();
    author.getText("t").insert(0, "from the sdk");
    await store.applyUpdate(id, Y.encodeStateAsUpdate(author));

    const reader = new Y.Doc();
    Y.applyUpdate(reader, await store.getState(id));
    expect(reader.getText("t").toString()).toBe("from the sdk");

    // Diff against a state vector that already has everything: nothing new.
    const diff = await store.getState(id, Y.encodeStateVector(reader));
    const check = new Y.Doc();
    Y.applyUpdate(check, diff);
    expect(check.getText("t").toString()).toBe("");

    expect((await store.getDoc(id))!.lastSeq).toBe(1);
  });

  it("mints tokens", async () => {
    const id = newId();
    await store.createDoc(id);
    const t = await store.createToken(id, { perm: "read", ttlSecs: 60 });
    expect(t).toMatchObject({ doc: id, perm: "read" });
    expect(t.token.startsWith("v1.")).toBe(true);
    expect(t.expiresAt - Date.now() / 1000).toBeGreaterThan(50);

    await expect(store.createToken(`${id}-missing`)).rejects.toBeInstanceOf(CrdtStoreError);
  });

  it("rejects a bad server token", async () => {
    const bad = new CrdtStore({ url: inject("crdtStoreUrl"), serverToken: "wrong" });
    await expect(bad.listDocs()).rejects.toMatchObject({ status: 401 });
  });

  it("rejects invalid updates", async () => {
    const id = newId();
    await store.createDoc(id);
    await expect(store.applyUpdate(id, new Uint8Array([255, 255, 255]))).rejects.toMatchObject({
      status: 400,
    });
  });

  it("saves, lists and fetches versions", async () => {
    const id = newId();
    await store.createDoc(id);
    await expect(store.createSnapshot(id)).rejects.toMatchObject({ status: 400 });

    const author = new Y.Doc();
    const text = author.getText("t");
    text.insert(0, "first");
    await store.applyUpdate(id, Y.encodeStateAsUpdate(author));
    expect(await store.createSnapshot(id)).toEqual({ seq: 1, created: true });
    expect(await store.createSnapshot(id)).toEqual({ seq: 1, created: false });

    const sv = Y.encodeStateVector(author);
    text.insert(5, " second");
    await store.applyUpdate(id, Y.encodeStateAsUpdate(author, sv));
    expect(await store.createSnapshot(id)).toEqual({ seq: 2, created: true });

    const versions = await store.listSnapshots(id);
    expect(versions.map((v) => v.seq)).toEqual([2, 1]);
    expect(versions[0]!.size).toBeGreaterThan(0);

    const v1 = new Y.Doc();
    Y.applyUpdate(v1, (await store.getSnapshot(id, 1))!);
    expect(v1.getText("t").toString()).toBe("first");
    expect(await store.getSnapshot(id, 7)).toBeNull();
  });
});
