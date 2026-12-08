// URL rules for links in documents. Shared by the editor (what users may enter) and the
// version preview (what we render as a clickable link). Document content comes from every
// collaborator, so a stored URL is never trusted: only these protocols become hrefs.

const ALLOWED_PROTOCOLS = new Set(["http:", "https:", "mailto:"]);

/** Whether `url` is absolute and uses an allowed protocol. */
export function isSafeLink(url: string): boolean {
  try {
    return ALLOWED_PROTOCOLS.has(new URL(url).protocol);
  } catch {
    return false;
  }
}

/**
 * Turns what a user typed into a link URL, or null if it is not one we accept.
 * "example.com/x" → "https://example.com/x", "ada@example.com" → "mailto:ada@example.com".
 */
export function normalizeLink(input: string): string | null {
  let s = input.trim();
  if (!s || /\s/.test(s)) return null;
  if (/^[^@\s/:]+@[^@\s/:]+\.[^@\s/:]+$/.test(s)) {
    s = `mailto:${s}`;
  } else if (!/^[a-z][a-z0-9+.-]*:/i.test(s)) {
    s = `https://${s.replace(/^\/\//, "")}`;
  }
  let url: URL;
  try {
    url = new URL(s);
  } catch {
    return null;
  }
  if (!ALLOWED_PROTOCOLS.has(url.protocol)) return null;
  if (url.protocol !== "mailto:") {
    const host = url.hostname;
    // Require something that looks like a real host.
    if (!(host === "localhost" || host.includes(".") || host.startsWith("["))) return null;
  }
  return url.href;
}
