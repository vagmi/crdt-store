import { useEffect, useState } from "react";
import { Outlet, useLocation, useParams } from "react-router";
import { type Panel, PanelView, Rail } from "~/components/rail";
import { crdtStore } from "~/lib/crdt-store.server";
import type { Route } from "./+types/shell";

export async function loader(_: Route.LoaderArgs) {
  const { docs } = await crdtStore().listDocs({ limit: 200 });
  docs.sort((a, b) => b.updatedAt - a.updatedAt);
  return { docs };
}

export default function Shell({ loaderData }: Route.ComponentProps) {
  const { docId } = useParams();
  const { pathname } = useLocation();
  const isHome = pathname === "/";
  // Home opens with the document list; elsewhere the page starts free of chrome.
  const [panel, setPanel] = useState<Panel | null>(isHome ? "documents" : null);
  useEffect(() => setPanel(pathname === "/" ? "documents" : null), [pathname]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setPanel(null);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  return (
    <div className="min-h-screen">
      <Rail
        panel={panel}
        onSelect={(p) => setPanel((cur) => (cur === p ? null : p))}
        hasDoc={!!docId}
      />
      {panel && (
        <PanelView
          panel={panel}
          docId={docId ?? null}
          docs={loaderData.docs}
          onClose={() => setPanel(null)}
        />
      )}
      <main className="pl-14">
        <Outlet />
      </main>
    </div>
  );
}
