// Version history for the History panel: GET lists versions, POST saves one now.
import { data } from "react-router";
import { CrdtStoreError } from "@crdt-store/sdk";
import { crdtStore } from "~/lib/crdt-store.server";
import type { Route } from "./+types/doc-versions";

export async function loader({ params }: Route.LoaderArgs) {
  try {
    return { versions: await crdtStore().listSnapshots(params.docId) };
  } catch (e) {
    if (e instanceof CrdtStoreError && e.status === 404) throw data("Not found", { status: 404 });
    throw e;
  }
}

export async function action({ params }: Route.ActionArgs) {
  try {
    const { seq, created } = await crdtStore().createSnapshot(params.docId);
    return { ok: true as const, seq, created, message: null };
  } catch (e) {
    if (e instanceof CrdtStoreError && e.status === 400) {
      return { ok: false as const, seq: null, created: false, message: "Nothing to save yet." };
    }
    throw e;
  }
}
