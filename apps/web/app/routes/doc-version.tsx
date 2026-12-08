import { Link, data } from "react-router";
import { BlocksView } from "~/components/blocks-view";
import { crdtStore } from "~/lib/crdt-store.server";
import { lexicalBlocksFromUpdate } from "~/lib/lexical-preview";
import type { Route } from "./+types/doc-version";

export function meta({ params }: Route.MetaArgs) {
  return [{ title: `${params.docId} · version ${params.seq} · crdt-store` }];
}

export async function loader({ params }: Route.LoaderArgs) {
  const seq = Number(params.seq);
  if (!Number.isSafeInteger(seq) || seq < 1) throw data("Not found", { status: 404 });
  const state = await crdtStore().getSnapshot(params.docId, seq);
  if (!state) throw data("Version not found", { status: 404 });
  return { docId: params.docId, seq, blocks: lexicalBlocksFromUpdate(state) };
}

export default function DocVersion({ loaderData }: Route.ComponentProps) {
  const { docId, seq, blocks } = loaderData;
  return (
    <main className="mx-auto max-w-3xl px-6 py-8">
      <nav className="mb-6 text-sm">
        <Link to={`/d/${docId}`} className="text-gray-500 hover:underline">
          ← Back to {docId}
        </Link>
      </nav>
      <h1 className="mb-1 truncate text-xl font-semibold">{docId}</h1>
      <p className="mb-4 text-sm text-gray-500">Version {seq} (read-only)</p>
      <BlocksView blocks={blocks} />
    </main>
  );
}
