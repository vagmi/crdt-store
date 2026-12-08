import { CrdtStoreProvider, type ConnectionStatus } from "@crdt-store/client";
import {
  blockFormatExtension,
  boldExtension,
  collaborationExtension,
  createEditorSystem,
  italicExtension,
  listExtension,
  richTextExtension,
  underlineExtension,
  type CollaborationProvider,
} from "@lexkit/editor";
import { LexicalCollaboration } from "@lexical/react/LexicalCollaborationContext";
import { $createParagraphNode, $getRoot } from "lexical";
import { useEffect, useMemo, useRef, useState } from "react";
import * as Y from "yjs";
import { useLocalUser } from "./local-user";

interface Props {
  docId: string;
  serverUrl: string;
  initialToken: string;
}

function makeExtensions(opts: {
  docId: string;
  name: string;
  color: string;
  createProvider: (doc: Y.Doc) => CrdtStoreProvider;
}) {
  return [
    richTextExtension.configure({
      placeholder: "Start writing…",
      classNames: {
        container: "relative",
        contentEditable:
          "editor-content min-h-96 rounded-md border border-gray-200 px-4 py-3 outline-none focus:border-gray-400 dark:border-gray-800",
        placeholder: "pointer-events-none absolute left-4 top-3 text-gray-400",
      },
    }),
    boldExtension,
    italicExtension,
    underlineExtension,
    listExtension,
    blockFormatExtension,
    // No historyExtension: with collaboration, undo/redo comes from the Yjs undo manager.
    collaborationExtension.configure({
      id: opts.docId,
      username: opts.name,
      cursorColor: opts.color,
      providerFactory: (id, docMap) => {
        let doc = docMap.get(id);
        if (!doc) {
          doc = new Y.Doc();
          docMap.set(id, doc);
        }
        return opts.createProvider(doc) as unknown as CollaborationProvider;
      },
    }),
  ] as const;
}

type Extensions = ReturnType<typeof makeExtensions>;
const { Provider, useEditor } = createEditorSystem<Extensions>();

export default function Editor({ docId, serverUrl, initialToken }: Props) {
  const user = useLocalUser();
  const [provider, setProvider] = useState<CrdtStoreProvider | null>(null);

  // The page loader mints a new token on every revalidation (e.g. after saving a version).
  // Read it through a ref so a new token never rebuilds the editor: rebuilding remounts
  // Lexical, the provider and the Y.Doc, which loses the selection and makes Lexical
  // re-normalize (and re-write) the document.
  const pageToken = useRef<string | null>(initialToken);
  const extensions = useMemo(() => {
    return makeExtensions({
      docId,
      name: user.name,
      color: user.color,
      createProvider: (doc) => {
        const p = new CrdtStoreProvider(doc, {
          url: serverUrl,
          docId,
          // Use the token from the page load first, then fetch fresh ones on reconnect.
          getToken: async () => {
            const fromPage = pageToken.current;
            if (fromPage) {
              pageToken.current = null;
              return fromPage;
            }
            const res = await fetch(`/d/${encodeURIComponent(docId)}/token`);
            if (!res.ok) throw new Error(`token request failed: ${res.status}`);
            return ((await res.json()) as { token: string }).token;
          },
          connect: false, // Lexical's collaboration plugin connects it.
        });
        setProvider(p);
        return p;
      },
    });
    // The user's name/color are applied through setLocalUser below, not by rebuilding.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [docId, serverUrl]);

  // Lexical >= 0.4x requires an explicit collaboration context; LexKit 0.1.0 predates that
  // and does not add one, so provide it around LexKit's editor.
  return (
    <LexicalCollaboration>
      <Provider extensions={extensions}>
        <Toolbar />
        <div className="mt-3" />
        <StatusBar provider={provider} />
        <LocalUserSync name={user.name} color={user.color} />
        <BootstrapEmptyDoc provider={provider} />
      </Provider>
    </LexicalCollaboration>
  );
}

function Toolbar() {
  const { commands, activeStates } = useEditor();
  const btn = (active: boolean | undefined) =>
    `rounded px-2 py-1 text-sm ${active ? "bg-gray-900 text-white dark:bg-white dark:text-gray-900" : "hover:bg-gray-100 dark:hover:bg-gray-800"}`;
  return (
    <div className="mb-2 flex flex-wrap gap-1 border-b border-gray-200 pb-2 dark:border-gray-800">
      <button type="button" className={btn(activeStates.bold)} onClick={() => commands.toggleBold()}>
        <b>B</b>
      </button>
      <button type="button" className={btn(activeStates.italic)} onClick={() => commands.toggleItalic()}>
        <i>I</i>
      </button>
      <button type="button" className={btn(activeStates.underline)} onClick={() => commands.toggleUnderline()}>
        <u>U</u>
      </button>
      <span className="mx-1 w-px bg-gray-200 dark:bg-gray-800" />
      <button type="button" className={btn(false)} onClick={() => commands.toggleParagraph()}>
        Text
      </button>
      <button type="button" className={btn(false)} onClick={() => commands.toggleHeading("h1")}>
        H1
      </button>
      <button type="button" className={btn(false)} onClick={() => commands.toggleHeading("h2")}>
        H2
      </button>
      <button type="button" className={btn(false)} onClick={() => commands.toggleQuote()}>
        Quote
      </button>
      <span className="mx-1 w-px bg-gray-200 dark:bg-gray-800" />
      <button type="button" className={btn(activeStates.unorderedList)} onClick={() => commands.toggleUnorderedList()}>
        • List
      </button>
      <button type="button" className={btn(activeStates.orderedList)} onClick={() => commands.toggleOrderedList()}>
        1. List
      </button>
    </div>
  );
}

/**
 * Seeds a brand-new (empty) shared document with one paragraph.
 *
 * Lexical's collaboration plugin only bootstraps when the editor starts with an empty root,
 * which needs `initialConfig.editorState: null`. LexKit 0.1.0's Provider does not pass that,
 * so the editor starts with a local paragraph that has no Yjs counterpart, bootstrap is
 * skipped, and edits inside that paragraph are never synced. Replacing the content with a
 * fresh paragraph as a normal update makes the binding write it to Yjs.
 */
function BootstrapEmptyDoc({ provider }: { provider: CrdtStoreProvider | null }) {
  const { editor } = useEditor();
  useEffect(() => {
    if (!provider || !editor) return;
    const onSync = (synced: boolean) => {
      if (!synced || provider.doc.get("root", Y.XmlText).length > 0) return;
      editor.update(() => {
        const root = $getRoot();
        root.clear();
        root.append($createParagraphNode());
      });
    };
    if (provider.synced) onSync(true);
    provider.on("sync", onSync);
    return () => provider.off("sync", onSync);
  }, [provider, editor]);
  return null;
}

/** Keeps presence in step with the user's chosen name and color without rebuilding. */
function LocalUserSync({ name, color }: { name: string; color: string }) {
  const { commands } = useEditor();
  useEffect(() => {
    commands.collab.setLocalUser({ name, color });
  }, [commands, name, color]);
  return null;
}

function useProviderState(provider: CrdtStoreProvider | null) {
  const [status, setStatus] = useState<ConnectionStatus>("connecting");
  const [saved, setSaved] = useState(true);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    if (!provider) return;
    setStatus(provider.status);
    setSaved(provider.saved);
    const onStatus = ({ status }: { status: ConnectionStatus }) => setStatus(status);
    const onSaved = (s: boolean) => setSaved(s);
    const onError = (e: Error) => setError(e.message);
    provider.on("status", onStatus);
    provider.on("saved", onSaved);
    provider.on("connection-error", onError);
    return () => {
      provider.off("status", onStatus);
      provider.off("saved", onSaved);
      provider.off("connection-error", onError);
    };
  }, [provider]);
  return { status, saved, error };
}

interface Collaborator {
  clientId: number;
  name: string;
  color: string;
  isLocal: boolean;
}

/**
 * People in the doc, from the provider's awareness. (Lexical's collaboration plugin
 * publishes `name` and `color` there.) Read directly rather than through LexKit's
 * `useCollaborators`, which in 0.1.0 does not pick up changes with this setup.
 */
function useCollaborators(provider: CrdtStoreProvider | null): Collaborator[] {
  const [users, setUsers] = useState<Collaborator[]>([]);
  useEffect(() => {
    if (!provider) return;
    const { awareness } = provider;
    const read = () => {
      const list: Collaborator[] = [];
      awareness.getStates().forEach((state, clientId) => {
        if (typeof state.name !== "string") return;
        list.push({
          clientId,
          name: state.name,
          color: typeof state.color === "string" ? state.color : "#6b7280",
          isLocal: clientId === awareness.clientID,
        });
      });
      list.sort((a, b) => Number(b.isLocal) - Number(a.isLocal) || a.name.localeCompare(b.name));
      setUsers(list);
    };
    read();
    awareness.on("change", read);
    return () => awareness.off("change", read);
  }, [provider]);
  return users;
}

function StatusBar({ provider }: { provider: CrdtStoreProvider | null }) {
  const { status, saved, error } = useProviderState(provider);
  const users = useCollaborators(provider);

  const dot =
    status === "connected" ? "bg-green-500" : status === "connecting" ? "bg-amber-400" : "bg-red-500";
  const label = error
    ? error
    : status !== "connected"
      ? saved
        ? status === "connecting" ? "Connecting…" : "Offline"
        : "Offline · unsaved changes"
      : saved
        ? "Saved"
        : "Saving…";

  return (
    <div className="mt-3 flex items-center gap-3 text-xs text-gray-500">
      <span className="flex items-center gap-1.5" data-testid="sync-status">
        <span className={`inline-block h-2 w-2 rounded-full ${dot}`} />
        {label}
      </span>
      <span className="flex-1" />
      <span className="flex items-center gap-1">
        {users.map((u) => (
          <span
            key={u.clientId}
            title={u.isLocal ? `${u.name} (you)` : u.name}
            className="rounded-full px-2 py-0.5 text-white"
            style={{ backgroundColor: u.color }}
          >
            {u.name}
            {u.isLocal ? " (you)" : ""}
          </span>
        ))}
      </span>
    </div>
  );
}
