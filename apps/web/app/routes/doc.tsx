import { Suspense, lazy, useEffect, useState } from "react";
import { Link, data, useFetcher } from "react-router";
import { CrdtStoreError, type Snapshot } from "@crdt-store/sdk";
import {
  BROWSER_TOKEN_TTL_SECS,
  crdtStore,
  publicCrdtStoreUrl,
} from "~/lib/crdt-store.server";
import type { Route } from "./+types/doc";

// Lexical and Yjs need the DOM, so the editor is loaded only in the browser.
const Editor = lazy(() => import("~/components/editor.client"));

export function meta({ params }: Route.MetaArgs) {
  return [{ title: `${params.docId} · crdt-store` }];
}

export async function loader({ params }: Route.LoaderArgs) {
  const store = crdtStore();
  const info = await store.getDoc(params.docId);
  if (!info) throw data("Document not found", { status: 404 });
  const { token } = await store.createToken(params.docId, {
    perm: "write",
    ttlSecs: BROWSER_TOKEN_TTL_SECS,
  });
  const versions = await store.listSnapshots(params.docId);
  return { docId: info.id, token, serverUrl: publicCrdtStoreUrl(), versions };
}

export async function action({ params }: Route.ActionArgs) {
  try {
    const { seq, created } = await crdtStore().createSnapshot(params.docId);
    return { ok: true as const, seq, created };
  } catch (e) {
    if (e instanceof CrdtStoreError && e.status === 400) {
      return { ok: false as const, message: "Nothing to save yet." };
    }
    throw e;
  }
}

export default function Doc({ loaderData }: Route.ComponentProps) {
  const [mounted, setMounted] = useState(false);
  useEffect(() => setMounted(true), []);

  return (
    <main className="mx-auto max-w-3xl px-6 py-8">
      <nav className="mb-6 text-sm">
        <Link to="/" className="text-gray-500 hover:underline">
          ← Documents
        </Link>
      </nav>
      <h1 className="mb-4 truncate text-xl font-semibold">{loaderData.docId}</h1>
      {mounted ? (
        <Suspense fallback={<EditorPlaceholder />}>
          {/* key: a new doc gets a fresh editor, provider and Y.Doc */}
          <Editor
            key={loaderData.docId}
            docId={loaderData.docId}
            serverUrl={loaderData.serverUrl}
            initialToken={loaderData.token}
          />
        </Suspense>
      ) : (
        <EditorPlaceholder />
      )}
      <History docId={loaderData.docId} versions={loaderData.versions} />
    </main>
  );
}

function EditorPlaceholder() {
  return <div className="h-96 animate-pulse rounded-md border border-gray-200 dark:border-gray-800" />;
}

const time = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });

function History({ docId, versions }: { docId: string; versions: Snapshot[] }) {
  const fetcher = useFetcher<typeof action>();
  const saving = fetcher.state !== "idle";
  const result = fetcher.data;
  return (
    <section className="mt-10" aria-label="Version history">
      <div className="flex items-center gap-3">
        <h2 className="text-sm font-semibold">Version history</h2>
        <span className="flex-1" />
        {result && !saving && (
          <span className="text-xs text-gray-500" role="status">
            {result.ok ? (result.created ? `Saved version ${result.seq}` : "No changes since the last version") : result.message}
          </span>
        )}
        <fetcher.Form method="post">
          <button
            type="submit"
            disabled={saving}
            className="rounded-md border border-gray-300 px-3 py-1 text-xs hover:bg-gray-50 disabled:opacity-50 dark:border-gray-700 dark:hover:bg-gray-900"
          >
            {saving ? "Saving…" : "Save version"}
          </button>
        </fetcher.Form>
      </div>
      <p className="mt-1 text-xs text-gray-500">
        Versions are also saved automatically while a document changes, and when it is archived.
      </p>
      <ul className="mt-3 divide-y divide-gray-200 border-y border-gray-200 text-sm dark:divide-gray-800 dark:border-gray-800">
        {versions.length === 0 && <li className="py-3 text-gray-500">No versions yet.</li>}
        {versions.map((v) => (
          <li key={v.seq} className="flex items-center gap-4 py-2">
            <Link to={`/d/${docId}/v/${v.seq}`} className="hover:underline">
              Version {v.seq}
            </Link>
            <span className="flex-1" />
            <span className="text-xs text-gray-500">{time.format(v.createdAt)}</span>
          </li>
        ))}
      </ul>
    </section>
  );
}
