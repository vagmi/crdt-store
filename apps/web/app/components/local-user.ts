import { useState } from "react";

const ADJECTIVES = ["Swift", "Quiet", "Bright", "Brave", "Calm", "Clever", "Merry", "Sunny"];
const ANIMALS = ["Otter", "Falcon", "Panda", "Heron", "Lynx", "Koala", "Badger", "Wren"];
const COLORS = ["#e11d48", "#2563eb", "#16a34a", "#d97706", "#7c3aed", "#0891b2", "#db2777"];

const pick = <T,>(xs: readonly T[]): T => xs[Math.floor(Math.random() * xs.length)]!;

export interface LocalUser {
  name: string;
  color: string;
}

/**
 * A random display name and cursor color for presence, remembered in localStorage. The demo
 * has no accounts; a real app would use the signed-in user.
 */
export function useLocalUser(): LocalUser {
  const [user] = useState<LocalUser>(() => {
    const key = "crdt-store:user";
    try {
      const saved = JSON.parse(localStorage.getItem(key) ?? "null") as LocalUser | null;
      if (saved?.name && saved.color) return saved;
    } catch {
      // ignore corrupt storage
    }
    const fresh = { name: `${pick(ADJECTIVES)} ${pick(ANIMALS)}`, color: pick(COLORS) };
    localStorage.setItem(key, JSON.stringify(fresh));
    return fresh;
  });
  return user;
}
