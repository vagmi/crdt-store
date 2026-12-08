# @crdt-store/web

A React Router (framework mode) app that drives the crdt-store server: list, create and
delete documents, and edit them together in a LexKit rich-text editor.

- Loaders and actions use `@crdt-store/sdk` with the **server token**, which never leaves
  the app's server (`app/lib/crdt-store.server.ts`).
- The browser gets a short-lived per-document token from the loader and connects with
  `@crdt-store/client`'s `CrdtStoreProvider`. On reconnect it fetches a fresh token from
  `/d/:docId/token`.
- **Version history** under the editor: "Save version" snapshots the stored document now;
  the server also saves versions on its own (see `CRDT_STORE_HISTORY_INTERVAL_SECS`).
  Versions open as read-only previews, rendered on the app's server from the stored Yjs
  state (`app/lib/lexical-preview.ts`) without a Lexical editor. Restore is not built.
- **Zen editor**: just the text, in Lato with Bricolage Grotesque headings (both from
  Google Fonts). Everything else fades out while you type and returns when you move the
  mouse or press Escape. Save status and avatars sit faintly in the top-right corner.
  Hovering a paragraph, heading, quote or list item shows its word and character counts in
  the margin (wide screens).
- **Rail**: a thin column of tabs on the left: Documents (list, delete), New, Version
  history (save a version, open read-only previews), and the light/dark switch. Panels slide
  out next to it; Esc closes them.
- **Themes**: paper (Tailwind `stone`) for light, `slate` for dark. Colors come from
  semantic tokens in `app/app.css` (`bg-paper`, `text-ink`, `border-line`, `text-accent`,
  ...), so components never name a palette directly. The choice is remembered; without
  one the system preference is used, applied before first paint.
- **Formatting**: no fixed toolbar. Select text for a floating toolbar (bold, italic, link,
  title, subtitle, quote), or type Markdown shortcuts: `# ` title, `## ` subtitle, `> `
  quote, `- ` / `1. ` lists, `**bold**`, `*italic*`, `[text](url)`.
- **Lists**: Tab nests a list item one level deeper (up to 6), Shift+Tab lifts it back
  out, for bulleted and numbered lists. Bullets go disc → circle → square, numbers
  1 → a → i. Outside lists Tab keeps its usual meaning.
- **"+" inserter**: on an empty line a "+" appears in the margin, for a table, a bulleted
  or numbered list, or a quote.
- **Tables**: inserted with a header row; Tab / Shift+Tab move between cells. With the
  caret in a table a small bar above it adds a row or column, removes the current one, or
  deletes the table. Tables and nested lists also render in version previews.
- **Links**: the toolbar's link button opens a URL field (Enter applies, Esc cancels);
  `example.com` becomes `https://example.com/`, an email becomes `mailto:`. Pasting a URL
  onto selected text links it. With the caret in a link, a popover shows the URL (opens in
  a new tab) and can remove it; Cmd/Ctrl+click also opens it. Only `http`, `https` and
  `mailto` links are created or rendered as clickable (`app/lib/links.ts`); Lexical also
  sanitizes link URLs when rendering, so a hostile collaborator cannot inject
  `javascript:` links. Typography lives in `app/app.css` (`.editor-content`) and is
  shared with version previews.
- There are no user accounts: anyone who can reach the app can edit any document.

## Run it

Both need the same server token. For example, add to `.envrc`:

```sh
export CRDT_STORE_SERVER_TOKEN=$(openssl rand -hex 24)   # or a fixed value
export CRDT_STORE_URL=http://127.0.0.1:8080
```

```sh
# terminal 1: the crdt-store server (uses DATABASE_URL and CRDT_STORE_* storage settings)
CRDT_STORE_LISTEN=127.0.0.1:8080 cargo run -p crdt-store-server

# terminal 2: this app
pnpm --filter @crdt-store/web dev        # http://localhost:5173
```

`CRDT_STORE_PUBLIC_URL` overrides the server URL handed to browsers, if they reach the
server at a different address than this app does.

## Tests

```sh
pnpm --filter @crdt-store/web test       # unit tests for app/lib (no servers needed)
```

## End-to-end test

With both running:

```sh
pnpm --filter @crdt-store/web exec playwright install chromium   # once
pnpm --filter @crdt-store/web e2e
```

## LexKit 0.1.0 workarounds (`app/components/editor.client.tsx`)

- **`<LexicalCollaboration>` wrapper**: Lexical 0.54's `CollaborationPlugin` needs this
  context provider; LexKit 0.1.0 does not add it.
- **`BootstrapEmptyDoc`**: LexKit's `Provider` does not pass `editorState: null` to Lexical,
  so Lexical never bootstraps an empty shared document and the first edits are silently not
  synced. The component seeds an empty doc with one paragraph after the first sync.
- **Presence from the provider**: LexKit's `useCollaborators` does not update with this
  setup, so the presence chips read the provider's awareness directly.
- No `historyExtension`: with collaboration, undo/redo comes from the Yjs undo manager.
