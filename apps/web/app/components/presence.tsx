// Save status and presence for the editor's corner.
import type { ConnectionStatus, CrdtStoreProvider } from "@crdt-store/client";
import { useEffect, useState } from "react";

// ---------------------------------------------------------------------------------------
// Status and presence.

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

export function SyncStatus({ provider }: { provider: CrdtStoreProvider }) {
  const { status, saved, error } = useProviderState(provider);
  const label = error
    ? error
    : status !== "connected"
      ? saved
        ? status === "connecting"
          ? "Connecting…"
          : "Offline"
        : "Offline · unsaved changes"
      : saved
        ? "Saved"
        : "Saving…";
  const warn = !!error || (status !== "connected" && !saved);
  return (
    <span
      className={`whitespace-nowrap text-xs ${warn ? "text-red-600 dark:text-red-400" : "text-faint"}`}
      data-testid="sync-status"
    >
      {label}
    </span>
  );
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

const initials = (name: string) =>
  name
    .split(/\s+/)
    .map((w) => w[0])
    .join("")
    .slice(0, 2)
    .toUpperCase();

export function Avatars({ provider }: { provider: CrdtStoreProvider }) {
  const users = useCollaborators(provider);
  return (
    <div className="flex -space-x-2" aria-label="People here">
      {users.map((u) => (
        <span
          key={u.clientId}
          data-testid={u.isLocal ? "avatar-self" : "avatar-peer"}
          title={u.isLocal ? `${u.name} (you)` : u.name}
          className="flex h-7 w-7 items-center justify-center rounded-full border-2 border-paper font-sans text-[10px] font-bold text-white"
          style={{ backgroundColor: u.color }}
        >
          {initials(u.name)}
        </span>
      ))}
    </div>
  );
}
