import { Form, Link, data, redirect, useNavigation } from "react-router";
import { CrdtStoreError } from "@crdt-store/sdk";
import { crdtStore } from "~/lib/crdt-store.server";
import type { Route } from "./+types/home";

export function meta(_: Route.MetaArgs) {
  return [{ title: "crdt-store" }];
}

export async function loader(_: Route.LoaderArgs) {
  const { docs } = await crdtStore().listDocs({ limit: 200 });
  docs.sort((a, b) => b.updatedAt - a.updatedAt);
  return { docs };
}

const ID_PATTERN = /^[A-Za-z0-9_-]{1,128}$/;

export async function action({ request }: Route.ActionArgs) {
  const form = await request.formData();
  const intent = form.get("intent");
  const store = crdtStore();

  if (intent === "delete") {
    await store.deleteDoc(String(form.get("id")));
    return { error: null };
  }

  const raw = String(form.get("id") ?? "").trim();
  if (raw && !ID_PATTERN.test(raw)) {
    return data(
      { error: "Use 1–128 letters, digits, '-' or '_'." },
      { status: 400 },
    );
  }
  try {
    const { id } = await store.createDoc(raw || undefined);
    return redirect(`/d/${id}`);
  } catch (e) {
    if (e instanceof CrdtStoreError && e.status === 409) {
      return data({ error: `A document called "${raw}" already exists.` }, { status: 409 });
    }
    throw e;
  }
}

const time = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });

export default function Home({ loaderData, actionData }: Route.ComponentProps) {
  const navigation = useNavigation();
  const busy = navigation.state !== "idle";

  return (
    <main className="mx-auto max-w-3xl px-6 py-12">
      <h1 className="text-2xl font-semibold">Documents</h1>
      <p className="mt-1 text-sm text-gray-500">
        Collaborative documents stored by crdt-store. Open one in two windows to see live sync.
      </p>

      <Form method="post" className="mt-8 flex gap-2">
        <input type="hidden" name="intent" value="create" />
        <input
          name="id"
          placeholder="Document id (optional)"
          className="flex-1 rounded-md border border-gray-300 px-3 py-2 text-sm dark:border-gray-700 dark:bg-gray-900"
          aria-label="Document id"
        />
        <button
          type="submit"
          disabled={busy}
          className="rounded-md bg-gray-900 px-4 py-2 text-sm font-medium text-white disabled:opacity-50 dark:bg-white dark:text-gray-900"
        >
          New document
        </button>
      </Form>
      {actionData?.error && <p className="mt-2 text-sm text-red-600">{actionData.error}</p>}

      <ul className="mt-8 divide-y divide-gray-200 border-y border-gray-200 dark:divide-gray-800 dark:border-gray-800">
        {loaderData.docs.length === 0 && (
          <li className="py-6 text-sm text-gray-500">No documents yet.</li>
        )}
        {loaderData.docs.map((doc) => (
          <li key={doc.id} className="flex items-center gap-4 py-3">
            <Link to={`/d/${doc.id}`} className="flex-1 truncate font-medium hover:underline">
              {doc.id}
            </Link>
            <span className="text-xs text-gray-500" title={`${doc.lastSeq} updates stored`}>
              {doc.tier === "cold" ? "archived · " : ""}
              {time.format(doc.updatedAt)}
            </span>
            <Form method="post">
              <input type="hidden" name="intent" value="delete" />
              <input type="hidden" name="id" value={doc.id} />
              <button
                type="submit"
                className="text-xs text-gray-400 hover:text-red-600"
                onClick={(e) => {
                  if (!confirm(`Delete "${doc.id}"?`)) e.preventDefault();
                }}
              >
                Delete
              </button>
            </Form>
          </li>
        ))}
      </ul>
    </main>
  );
}
