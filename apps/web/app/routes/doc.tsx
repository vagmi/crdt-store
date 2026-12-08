import { Suspense, lazy, useEffect, useState } from "react";
import { data } from "react-router";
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
  if (!info) throw data("That document does not exist (any more).", { status: 404 });
  const { token } = await store.createToken(params.docId, {
    perm: "write",
    ttlSecs: BROWSER_TOKEN_TTL_SECS,
  });
  return { docId: info.id, token, serverUrl: publicCrdtStoreUrl() };
}

export default function Doc({ loaderData }: Route.ComponentProps) {
  const [mounted, setMounted] = useState(false);
  useEffect(() => setMounted(true), []);
  return mounted ? (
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
  );
}

function EditorPlaceholder() {
  return <div className="mx-auto min-h-screen max-w-[680px] px-6 pt-28" />;
}
