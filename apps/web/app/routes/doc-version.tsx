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
    <>
      <div className="zen-chrome fixed right-6 top-5 z-10 flex items-center gap-4 text-xs text-faint">
        <span>Version {seq} (read-only)</span>
        <Link to={`/d/${docId}`} className="text-ink underline decoration-accent underline-offset-4">
          Back to editing
        </Link>
      </div>
      <article className="mx-auto max-w-[680px] px-6 pb-32 pt-28">
        <BlocksView blocks={blocks} />
      </article>
    </>
  );
}
