import type { DocInfo, Snapshot } from "@crdt-store/sdk";
import { type ReactNode, useEffect, useRef } from "react";
import { NavLink, useFetcher } from "react-router";
import { useTheme } from "./theme";

export type Panel = "documents" | "new" | "history";

const PANEL_TITLES: Record<Panel, string> = {
  documents: "Documents",
  new: "New document",
  history: "Version history",
};

// ---------------------------------------------------------------------------------------
// The rail: a thin column of tabs on the left. Fades away while you type.

export function Rail({
  panel,
  onSelect,
  hasDoc,
}: {
  panel: Panel | null;
  onSelect: (p: Panel) => void;
  hasDoc: boolean;
}) {
  const [theme, toggleTheme] = useTheme();
  return (
    <nav
      aria-label="Workspace"
      className="zen-chrome fixed inset-y-0 left-0 z-30 flex w-14 flex-col items-center gap-1 py-4"
    >
      <NavLink
        to="/"
        aria-label="Home"
        title="Home"
        className="mb-4 font-display text-lg font-extrabold tracking-tight text-ink"
      >
        c.
      </NavLink>
      <RailTab label="Documents" active={panel === "documents"} onClick={() => onSelect("documents")}>
        <IconStack />
      </RailTab>
      <RailTab label="New document" active={panel === "new"} onClick={() => onSelect("new")}>
        <IconPlus />
      </RailTab>
      {hasDoc && (
        <RailTab label="Version history" active={panel === "history"} onClick={() => onSelect("history")}>
          <IconClock />
        </RailTab>
      )}
      <span className="flex-1" />
      <RailTab
        label={theme === "dark" ? "Switch to light" : "Switch to dark"}
        onClick={toggleTheme}
      >
        {theme === "dark" ? <IconSun /> : <IconMoon />}
      </RailTab>
    </nav>
  );
}

function RailTab({
  label,
  active,
  onClick,
  children,
}: {
  label: string;
  active?: boolean;
  onClick: () => void;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      aria-label={label}
      aria-pressed={active}
      title={label}
      onClick={onClick}
      className={`flex h-10 w-10 items-center justify-center rounded-lg transition-colors ${
        active ? "bg-paper-sunken text-ink" : "text-faint hover:bg-paper-sunken hover:text-ink"
      }`}
    >
      {children}
    </button>
  );
}

// ---------------------------------------------------------------------------------------
// Panels slide out next to the rail.

export function PanelView({
  panel,
  docId,
  docs,
  onClose,
}: {
  panel: Panel;
  docId: string | null;
  docs: DocInfo[];
  onClose: () => void;
}) {
  return (
    <aside
      aria-label={PANEL_TITLES[panel]}
      className="zen-chrome fixed inset-y-0 left-14 z-20 flex w-80 flex-col border-r border-line bg-paper-raised shadow-xl shadow-black/5"
    >
      <header className="flex items-center justify-between px-5 pb-3 pt-5">
        <h2 className="font-display text-lg font-semibold">{PANEL_TITLES[panel]}</h2>
        <button
          type="button"
          onClick={onClose}
          aria-label="Close panel"
          className="rounded p-1 text-faint hover:text-ink"
        >
          <IconClose />
        </button>
      </header>
      <div className="min-h-0 flex-1 overflow-y-auto px-3 pb-6">
        {panel === "documents" && <DocumentsPanel docs={docs} currentId={docId} />}
        {panel === "new" && <NewPanel />}
        {panel === "history" && docId && <HistoryPanel docId={docId} />}
      </div>
    </aside>
  );
}

const when = new Intl.DateTimeFormat("en-US", { dateStyle: "medium", timeStyle: "short" });

/**
 * A timestamp. The server and the browser can differ in time zone, so the browser's
 * rendering wins without a hydration warning.
 */
function Time({ ms }: { ms: number }) {
  return (
    <time dateTime={new Date(ms).toISOString()} suppressHydrationWarning>
      {when.format(ms)}
    </time>
  );
}

function DocumentsPanel({ docs, currentId }: { docs: DocInfo[]; currentId: string | null }) {
  if (docs.length === 0) {
    return <p className="px-2 text-sm text-muted">No documents yet. Start one from the + tab.</p>;
  }
  return (
    <ul className="space-y-0.5">
      {docs.map((doc) => (
        <DocumentRow key={doc.id} doc={doc} current={doc.id === currentId} />
      ))}
    </ul>
  );
}

function DocumentRow({ doc, current }: { doc: DocInfo; current: boolean }) {
  const fetcher = useFetcher();
  const deleting = fetcher.state !== "idle";
  return (
    <li className={`group flex items-center rounded-lg ${deleting ? "opacity-40" : ""}`}>
      <NavLink
        to={`/d/${doc.id}`}
        className={({ isActive }) =>
          `min-w-0 flex-1 rounded-lg px-2 py-2 ${isActive ? "bg-paper-sunken" : "hover:bg-paper-sunken"}`
        }
      >
        <span className="block truncate text-sm font-semibold">{doc.id}</span>
        <span className="block text-xs text-faint">
          <Time ms={doc.updatedAt} />
          {doc.tier === "cold" ? " · archived" : ""}
        </span>
      </NavLink>
      <fetcher.Form
        method="post"
        action="/docs"
        onSubmit={(e) => {
          if (!confirm(`Delete "${doc.id}"? This cannot be undone.`)) e.preventDefault();
        }}
      >
        <input type="hidden" name="intent" value="delete" />
        <input type="hidden" name="id" value={doc.id} />
        {current && <input type="hidden" name="current" value={doc.id} />}
        <button
          type="submit"
          aria-label={`Delete ${doc.id}`}
          title="Delete"
          className="ml-1 rounded p-1.5 text-faint opacity-0 transition-opacity hover:text-red-600 focus:opacity-100 group-hover:opacity-100 dark:hover:text-red-400"
        >
          <IconTrash />
        </button>
      </fetcher.Form>
    </li>
  );
}

function NewPanel() {
  const fetcher = useFetcher<{ ok: boolean; error: string | null }>();
  const busy = fetcher.state !== "idle";
  const input = useRef<HTMLInputElement>(null);
  useEffect(() => input.current?.focus(), []);
  return (
    <fetcher.Form method="post" action="/docs" className="px-2">
      <input type="hidden" name="intent" value="create" />
      <label className="block text-xs font-semibold uppercase tracking-wider text-muted" htmlFor="new-doc-id">
        Name (optional)
      </label>
      <input
        ref={input}
        id="new-doc-id"
        name="id"
        placeholder="my-essay"
        autoComplete="off"
        className="mt-2 w-full rounded-lg border border-line bg-paper px-3 py-2 text-sm outline-none placeholder:text-faint focus:border-accent"
      />
      <p className="mt-2 text-xs text-faint">Letters, digits, - and _. Leave empty for a generated name.</p>
      {fetcher.data?.error && (
        <p role="alert" className="mt-2 text-sm text-red-600 dark:text-red-400">
          {fetcher.data.error}
        </p>
      )}
      <button
        type="submit"
        disabled={busy}
        className="mt-4 w-full rounded-full bg-ink py-2 text-sm font-semibold text-paper hover:opacity-90 disabled:opacity-50"
      >
        {busy ? "Creating…" : "Create"}
      </button>
    </fetcher.Form>
  );
}

function HistoryPanel({ docId }: { docId: string }) {
  const list = useFetcher<{ versions: Snapshot[] }>();
  const save = useFetcher<{ ok: boolean; seq: number | null; created: boolean; message: string | null }>();
  const url = `/d/${encodeURIComponent(docId)}/versions`;

  // Load on open and after every save.
  // eslint-disable-next-line react-hooks/exhaustive-deps
  useEffect(() => {
    void list.load(url);
  }, [url, save.data]);

  const result = save.data;
  const saving = save.state !== "idle";
  return (
    <section aria-label="Version history" className="px-2">
      <save.Form method="post" action={url} className="flex items-center gap-3">
        <button
          type="submit"
          disabled={saving}
          className="rounded-full border border-line px-4 py-1.5 text-sm hover:bg-paper-sunken disabled:opacity-50"
        >
          {saving ? "Saving…" : "Save version"}
        </button>
        {result && !saving && (
          <span role="status" className="text-xs text-muted">
            {result.ok
              ? result.created
                ? `Saved version ${result.seq}`
                : "No changes since the last version"
              : result.message}
          </span>
        )}
      </save.Form>
      <p className="mt-3 text-xs text-faint">
        Versions are also saved automatically as the document changes.
      </p>
      <ul className="mt-4 space-y-0.5">
        {list.data?.versions.length === 0 && <li className="text-sm text-muted">No versions yet.</li>}
        {list.data?.versions.map((v) => (
          <li key={v.seq}>
            <NavLink
              to={`/d/${docId}/v/${v.seq}`}
              className={({ isActive }) =>
                `flex items-baseline justify-between rounded-lg px-2 py-2 text-sm ${
                  isActive ? "bg-paper-sunken" : "hover:bg-paper-sunken"
                }`
              }
            >
              <span>Version {v.seq}</span>
              <span className="text-xs text-faint">
                <Time ms={v.createdAt} />
              </span>
            </NavLink>
          </li>
        ))}
      </ul>
    </section>
  );
}

// ---------------------------------------------------------------------------------------
// Icons (inline, stroke-based, 20px).

const Svg = ({ children }: { children: ReactNode }) => (
  <svg
    width="20"
    height="20"
    viewBox="0 0 24 24"
    fill="none"
    stroke="currentColor"
    strokeWidth="1.8"
    strokeLinecap="round"
    strokeLinejoin="round"
    aria-hidden="true"
  >
    {children}
  </svg>
);
const IconStack = () => (
  <Svg>
    <path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z" />
    <path d="M14 3v5h5M9 13h6M9 17h4" />
  </Svg>
);
const IconPlus = () => (
  <Svg>
    <path d="M12 5v14M5 12h14" />
  </Svg>
);
const IconClock = () => (
  <Svg>
    <circle cx="12" cy="12" r="8.5" />
    <path d="M12 7.5V12l3 2" />
  </Svg>
);
const IconSun = () => (
  <Svg>
    <circle cx="12" cy="12" r="4" />
    <path d="M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4" />
  </Svg>
);
const IconMoon = () => (
  <Svg>
    <path d="M20 14.5A8 8 0 1 1 9.5 4a6.5 6.5 0 0 0 10.5 10.5z" />
  </Svg>
);
const IconClose = () => (
  <Svg>
    <path d="M6 6l12 12M18 6L6 18" />
  </Svg>
);
const IconTrash = () => (
  <Svg>
    <path d="M4 7h16M10 11v6M14 11v6M6 7l1 12a2 2 0 0 0 2 2h6a2 2 0 0 0 2-2l1-12M9 7V4h6v3" />
  </Svg>
);
