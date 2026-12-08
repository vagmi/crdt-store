// Creates and deletes documents (posted from the rail's panels and the home page).
import { data, redirect } from "react-router";
import { CrdtStoreError } from "@crdt-store/sdk";
import { crdtStore } from "~/lib/crdt-store.server";
import type { Route } from "./+types/docs";

const ID_PATTERN = /^[A-Za-z0-9_-]{1,128}$/;

export async function action({ request }: Route.ActionArgs) {
  const form = await request.formData();
  const store = crdtStore();

  if (form.get("intent") === "delete") {
    const id = String(form.get("id") ?? "");
    await store.deleteDoc(id);
    // Deleting the document you are looking at takes you home.
    if (form.get("current") === id) return redirect("/");
    return { ok: true as const, error: null };
  }

  const raw = String(form.get("id") ?? "").trim();
  if (raw && !ID_PATTERN.test(raw)) {
    return data({ ok: false as const, error: "Use 1–128 letters, digits, - or _." }, { status: 400 });
  }
  try {
    const { id } = await store.createDoc(raw || undefined);
    return redirect(`/d/${id}`);
  } catch (e) {
    if (e instanceof CrdtStoreError && e.status === 409) {
      return data({ ok: false as const, error: `"${raw}" already exists.` }, { status: 409 });
    }
    throw e;
  }
}
