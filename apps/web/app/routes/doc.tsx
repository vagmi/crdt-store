import { Suspense, lazy, useEffect, useState } from "react";
import { Link, data } from "react-router";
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
  return { docId: info.id, token, serverUrl: publicCrdtStoreUrl() };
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
    </main>
  );
}

function EditorPlaceholder() {
  return <div className="h-96 animate-pulse rounded-md border border-gray-200 dark:border-gray-800" />;
}
