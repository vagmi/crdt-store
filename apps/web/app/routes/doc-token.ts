// Resource route: a fresh client token for the editor to use when it reconnects.
//
// This demo has no user accounts, so anyone who can reach the app can get a write token
// for any existing doc. A real app would check the user's session and access rights here.
import { data } from "react-router";
import { BROWSER_TOKEN_TTL_SECS, crdtStore } from "~/lib/crdt-store.server";
import type { Route } from "./+types/doc-token";

export async function loader({ params }: Route.LoaderArgs) {
  const store = crdtStore();
  if (!(await store.getDoc(params.docId))) throw data("Not found", { status: 404 });
  const { token, expiresAt } = await store.createToken(params.docId, {
    perm: "write",
    ttlSecs: BROWSER_TOKEN_TTL_SECS,
  });
  return Response.json({ token, expiresAt }, { headers: { "cache-control": "no-store" } });
}
