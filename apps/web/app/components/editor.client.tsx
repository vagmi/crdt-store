import { CrdtStoreProvider } from "@crdt-store/client";
import {
  blockFormatExtension,
  boldExtension,
  collaborationExtension,
  createEditorSystem,
  italicExtension,
  linkExtension,
  listExtension,
  richTextExtension,
  tableExtension,
  type CollaborationProvider,
} from "@lexkit/editor";
import { $getListDepth, $isListItemNode, $isListNode } from "@lexical/list";
import {
  $deleteTableColumnAtSelection,
  $deleteTableRowAtSelection,
  $insertTableColumnAtSelection,
  $insertTableRowAtSelection,
  $isTableCellNode,
  $isTableNode,
  INSERT_TABLE_COMMAND,
  type TableNode,
} from "@lexical/table";
import { $isLinkNode, $toggleLink, type LinkNode } from "@lexical/link";
import {
  BOLD_ITALIC_STAR,
  BOLD_STAR,
  HEADING,
  ITALIC_STAR,
  ITALIC_UNDERSCORE,
  LINK,
  ORDERED_LIST,
  QUOTE,
  UNORDERED_LIST,
  registerMarkdownShortcuts,
} from "@lexical/markdown";
import { LexicalCollaboration } from "@lexical/react/LexicalCollaborationContext";
import { $isHeadingNode, $isQuoteNode } from "@lexical/rich-text";
import { $findMatchingParent } from "@lexical/utils";
import {
  $createParagraphNode,
  $getNodeByKey,
  $getRoot,
  $getSelection,
  $isParagraphNode,
  $isRangeSelection,
  $setSelection,
  COMMAND_PRIORITY_EDITOR,
  INDENT_CONTENT_COMMAND,
  KEY_TAB_COMMAND,
  OUTDENT_CONTENT_COMMAND,
  type BaseSelection,
  type LexicalEditor,
  type LexicalNode,
} from "lexical";
import { type ReactNode, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import * as Y from "yjs";
import { isSafeLink, normalizeLink } from "~/lib/links";
import { useLocalUser } from "./local-user";
import { Avatars, SyncStatus } from "./presence";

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
      placeholder: "Tell your story…",
      classNames: {
        container: "relative",
        contentEditable: "editor-content min-h-[60vh] outline-none",
        placeholder: "editor-placeholder pointer-events-none absolute left-0 top-0",
      },
    }),
    boldExtension,
    italicExtension,
    // Pasting a URL onto selected text links it; pasting one on its own inserts a link.
    linkExtension.configure({
      autoLinkUrls: true,
      linkSelectedTextOnPaste: true,
      validateUrl: isSafeLink,
    }),
    listExtension,
    blockFormatExtension,
    // Our own table tools replace LexKit's context menu (which needs its own extension).
    tableExtension.configure({ enableContextMenu: false }),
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
      {provider && (
        <div className="zen-chrome fixed right-6 top-5 z-10 flex items-center gap-4">
          <SyncStatus provider={provider} />
          <Avatars provider={provider} />
        </div>
      )}
      <article className="relative mx-auto max-w-[680px] px-6 pb-[40vh] pt-28">
        <Provider extensions={extensions}>
          <ZenTyping />
          <BlockStats />
          <ListTabIndent />
          <BlockInserter />
          <TableTools />
          <SelectionToolbar />
          <LinkPopover />
          <OpenLinksOnModClick />
          <MarkdownShortcuts />
          <LocalUserSync name={user.name} color={user.color} />
          <BootstrapEmptyDoc provider={provider} />
        </Provider>
      </article>
    </LexicalCollaboration>
  );
}

// ---------------------------------------------------------------------------------------
// Selection toolbar: a dark bubble above selected text, like Medium's.

type BlockKind = "paragraph" | "h1" | "h2" | "quote" | "other";

function SelectionToolbar() {
  const { editor, commands, activeStates } = useEditor();
  const [rect, setRect] = useState<DOMRect | null>(null);
  const [block, setBlock] = useState<BlockKind>("paragraph");
  const [inLink, setInLink] = useState(false);
  // Link entry: the toolbar turns into a URL field, Medium-style. While it is open the text
  // selection is gone (focus is in the field), so remember it and keep the toolbar in place.
  const [linkMode, setLinkMode] = useState(false);
  const [linkError, setLinkError] = useState(false);
  const editing = useRef(false);
  const savedSelection = useRef<BaseSelection | null>(null);
  const toolbarRef = useRef<HTMLDivElement>(null);
  const pointerDown = useRef(false);

  const closeLinkMode = (restore: boolean) => {
    editing.current = false;
    setLinkMode(false);
    setLinkError(false);
    if (restore && editor && savedSelection.current) {
      const sel = savedSelection.current;
      editor.update(() => $setSelection(sel.clone()));
      editor.focus();
    }
    savedSelection.current = null;
  };

  useEffect(() => {
    if (!editor) return;
    const update = () => {
      if (editing.current) return;
      const sel = window.getSelection();
      const root = editor.getRootElement();
      if (
        pointerDown.current ||
        !sel ||
        sel.isCollapsed ||
        sel.rangeCount === 0 ||
        !root ||
        !root.contains(sel.anchorNode) ||
        !root.contains(sel.focusNode)
      ) {
        setRect(null);
        return;
      }
      const r = sel.getRangeAt(0).getBoundingClientRect();
      setRect(r.width > 0 ? r : null);
      editor.getEditorState().read(() => {
        setBlock(currentBlock());
        setInLink(selectionLink() !== null);
      });
    };
    const onDown = (e: PointerEvent) => {
      const target = e.target as Node;
      if (editing.current && !toolbarRef.current?.contains(target)) {
        // Clicked away while entering a link: give up on it.
        editing.current = false;
        setLinkMode(false);
        setLinkError(false);
        savedSelection.current = null;
      }
      if (editor.getRootElement()?.contains(target)) {
        pointerDown.current = true;
        setRect(null);
      }
    };
    const onUp = () => {
      if (!pointerDown.current) return;
      pointerDown.current = false;
      requestAnimationFrame(update);
    };
    const unregister = editor.registerUpdateListener(() => requestAnimationFrame(update));
    document.addEventListener("selectionchange", update);
    document.addEventListener("pointerdown", onDown);
    document.addEventListener("pointerup", onUp);
    window.addEventListener("scroll", update, true);
    window.addEventListener("resize", update);
    return () => {
      unregister();
      document.removeEventListener("selectionchange", update);
      document.removeEventListener("pointerdown", onDown);
      document.removeEventListener("pointerup", onUp);
      window.removeEventListener("scroll", update, true);
      window.removeEventListener("resize", update);
    };
  }, [editor]);

  if (!rect || !editor) return null;

  const toggleBlock = (kind: "h1" | "h2" | "quote") => {
    if (block === kind) commands.toggleParagraph();
    else if (kind === "quote") commands.toggleQuote();
    else commands.toggleHeading(kind);
  };

  const onLinkButton = () => {
    if (inLink) {
      // Like Medium: the link button on linked text removes the whole link.
      unwrapSelectedLink(editor);
      setInLink(false);
      return;
    }
    savedSelection.current = editor.getEditorState().read(() => $getSelection()?.clone() ?? null);
    editing.current = true;
    setLinkMode(true);
  };

  const applyLink = (raw: string) => {
    const url = normalizeLink(raw);
    if (!url) {
      setLinkError(true);
      return;
    }
    const sel = savedSelection.current;
    editor.update(() => {
      if (sel) $setSelection(sel.clone());
      $toggleLink(url);
    });
    closeLinkMode(false);
    editor.focus();
  };

  return createPortal(
    <div
      ref={toolbarRef}
      role="toolbar"
      aria-label="Formatting"
      className="selection-toolbar fixed z-50 flex -translate-x-1/2 -translate-y-full items-center rounded-lg bg-ink px-1 text-paper shadow-lg shadow-black/10"
      style={{ top: rect.top - 10, left: rect.left + rect.width / 2 }}
      // Keep the text selection when clicking a button (but let the link field take focus).
      onMouseDown={(e) => {
        if (!(e.target instanceof HTMLInputElement)) e.preventDefault();
      }}
    >
      {linkMode ? (
        <LinkField
          error={linkError}
          onChange={() => setLinkError(false)}
          onSubmit={applyLink}
          onCancel={() => closeLinkMode(true)}
        />
      ) : (
        <>
          <ToolButton label="Bold" active={activeStates.bold} onClick={() => commands.toggleBold()}>
            <span className="font-sans font-bold">B</span>
          </ToolButton>
          <ToolButton label="Italic" active={activeStates.italic} onClick={() => commands.toggleItalic()}>
            <span className="font-serif text-lg italic">i</span>
          </ToolButton>
          <ToolButton label={inLink ? "Remove link" : "Link"} active={inLink} onClick={onLinkButton}>
            <LinkIcon />
          </ToolButton>
          <span className="mx-1 h-5 w-px bg-paper/25" />
          <ToolButton label="Title" active={block === "h1"} onClick={() => toggleBlock("h1")}>
            <span className="font-sans text-lg font-bold">T</span>
          </ToolButton>
          <ToolButton label="Subtitle" active={block === "h2"} onClick={() => toggleBlock("h2")}>
            <span className="font-sans text-sm font-bold">T</span>
          </ToolButton>
          <ToolButton label="Quote" active={block === "quote"} onClick={() => toggleBlock("quote")}>
            <span className="font-serif text-2xl leading-none">“</span>
          </ToolButton>
        </>
      )}
      <span className="selection-toolbar-arrow" aria-hidden="true" />
    </div>,
    document.body,
  );
}

function LinkField({
  error,
  onChange,
  onSubmit,
  onCancel,
}: {
  error: boolean;
  onChange: () => void;
  onSubmit: (url: string) => void;
  onCancel: () => void;
}) {
  const [value, setValue] = useState("");
  return (
    <form
      className="flex items-center"
      onSubmit={(e) => {
        e.preventDefault();
        onSubmit(value);
      }}
    >
      <input
        // eslint-disable-next-line jsx-a11y/no-autofocus
        autoFocus
        aria-label="Link URL"
        aria-invalid={error}
        placeholder="Paste or type a link…"
        value={value}
        onChange={(e) => {
          setValue(e.target.value);
          onChange();
        }}
        onKeyDown={(e) => {
          if (e.key === "Escape") {
            e.preventDefault();
            onCancel();
          }
        }}
        className={`h-10 w-72 bg-transparent px-3 font-sans text-sm outline-none placeholder:text-paper/50 ${
          error ? "text-red-300 dark:text-red-700" : ""
        }`}
      />
      {error && (
        <span role="alert" className="whitespace-nowrap pr-3 font-sans text-xs text-red-300 dark:text-red-700">
          Not a valid link
        </span>
      )}
    </form>
  );
}

function LinkIcon() {
  return (
    <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M10 13a5 5 0 0 0 7.07 0l3-3a5 5 0 0 0-7.07-7.07l-1.5 1.5" />
      <path d="M14 11a5 5 0 0 0-7.07 0l-3 3a5 5 0 0 0 7.07 7.07l1.5-1.5" />
    </svg>
  );
}

/** The link node the selection is in (anchor and focus in the same link), if any. */
function selectionLink(): LinkNode | null {
  const sel = $getSelection();
  if (!$isRangeSelection(sel)) return null;
  const linkOf = (n: LexicalNode): LinkNode | null =>
    $isLinkNode(n) ? n : ($findMatchingParent(n, $isLinkNode) as LinkNode | null);
  const a = linkOf(sel.anchor.getNode());
  const f = linkOf(sel.focus.getNode());
  return a && f && a.is(f) ? a : null;
}

/**
 * With the caret inside a link: a small popover under it showing where it goes, with a way
 * to open or remove it.
 */
function LinkPopover() {
  const { editor } = useEditor();
  const [info, setInfo] = useState<{ url: string; rect: DOMRect } | null>(null);

  useEffect(() => {
    if (!editor) return;
    const update = () => {
      const root = editor.getRootElement();
      const domSel = window.getSelection();
      if (!root || !domSel || !domSel.isCollapsed || !root.contains(domSel.anchorNode)) {
        setInfo(null);
        return;
      }
      const found = editor.getEditorState().read(() => {
        const link = selectionLink();
        return link ? { url: link.getURL(), key: link.getKey() } : null;
      });
      const el = found && editor.getElementByKey(found.key);
      setInfo(found && el ? { url: found.url, rect: el.getBoundingClientRect() } : null);
    };
    const unregister = editor.registerUpdateListener(() => requestAnimationFrame(update));
    document.addEventListener("selectionchange", update);
    window.addEventListener("scroll", update, true);
    window.addEventListener("resize", update);
    return () => {
      unregister();
      document.removeEventListener("selectionchange", update);
      window.removeEventListener("scroll", update, true);
      window.removeEventListener("resize", update);
    };
  }, [editor]);

  if (!info || !editor) return null;
  const safe = isSafeLink(info.url);
  return createPortal(
    <div
      role="dialog"
      aria-label="Link"
      className="fixed z-40 flex max-w-sm items-center gap-3 rounded-lg bg-ink px-3 py-2 font-sans text-sm text-paper shadow-lg shadow-black/10"
      style={{ top: info.rect.bottom + 8, left: info.rect.left }}
      onMouseDown={(e) => e.preventDefault()}
    >
      {safe ? (
        <a href={info.url} target="_blank" rel="noopener noreferrer" className="truncate underline">
          {info.url}
        </a>
      ) : (
        <span className="truncate opacity-60">{info.url}</span>
      )}
      <button
        type="button"
        className="shrink-0 text-xs opacity-60 hover:opacity-100"
        onClick={() => unwrapSelectedLink(editor)}
      >
        Remove
      </button>
    </div>,
    document.body,
  );
}

/** Removes the link the selection is in, keeping its text. */
function unwrapSelectedLink(editor: LexicalEditor) {
  editor.update(() => {
    const link = selectionLink();
    if (!link) return;
    // Unwrap: move the link's children out and drop the link node.
    for (const child of link.getChildren()) link.insertBefore(child);
    link.remove();
  });
}

/** Cmd/Ctrl+click on a link opens it in a new tab (a plain click just places the caret). */
function OpenLinksOnModClick() {
  const { editor } = useEditor();
  useEffect(() => {
    if (!editor) return;
    const onClick = (e: MouseEvent) => {
      if (!(e.metaKey || e.ctrlKey)) return;
      const a = (e.target as HTMLElement).closest("a");
      const href = a?.getAttribute("href");
      if (!href || !isSafeLink(href)) return;
      e.preventDefault();
      window.open(href, "_blank", "noopener,noreferrer");
    };
    const unregister = editor.registerRootListener((root, prev) => {
      prev?.removeEventListener("click", onClick);
      root?.addEventListener("click", onClick);
    });
    return () => {
      unregister();
      editor.getRootElement()?.removeEventListener("click", onClick);
    };
  }, [editor]);
  return null;
}

function ToolButton({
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
      aria-pressed={!!active}
      title={label}
      onClick={onClick}
      className={`flex h-10 w-10 items-center justify-center transition-colors ${
        active ? "text-amber-300 dark:text-amber-700" : "opacity-80 hover:opacity-100"
      }`}
    >
      {children}
    </button>
  );
}

/** Kind of the top-level block holding the selection anchor. Call inside a read. */
function currentBlock(): BlockKind {
  const sel = $getSelection();
  if (!$isRangeSelection(sel)) return "other";
  const node = sel.anchor.getNode();
  const top: LexicalNode | null =
    node.getKey() === "root" ? null : $findMatchingParent(node, (n) => n.getParent()?.getKey() === "root");
  if (!top) return "other";
  if ($isHeadingNode(top)) return top.getTag() === "h1" ? "h1" : top.getTag() === "h2" ? "h2" : "other";
  if ($isQuoteNode(top)) return "quote";
  return top.getType() === "paragraph" ? "paragraph" : "other";
}

// ---------------------------------------------------------------------------------------

/**
 * Zen: typing in the editor fades all chrome (`.zen-chrome`) away by setting
 * `data-typing` on <html>; moving the mouse brings it back.
 */
function ZenTyping() {
  const { editor } = useEditor();
  useEffect(() => {
    if (!editor) return;
    const html = document.documentElement;
    const onKey = (e: KeyboardEvent) => {
      // Escape brings the chrome back; shortcuts (Cmd/Ctrl+...) are not "writing".
      if (e.key === "Escape") {
        html.removeAttribute("data-typing");
        return;
      }
      if (e.metaKey || e.ctrlKey || e.altKey) return;
      html.setAttribute("data-typing", "");
    };
    const onMove = (e: MouseEvent) => {
      if (Math.abs(e.movementX) + Math.abs(e.movementY) > 2) html.removeAttribute("data-typing");
    };
    const unregister = editor.registerRootListener((root, prev) => {
      prev?.removeEventListener("keydown", onKey);
      root?.addEventListener("keydown", onKey);
    });
    document.addEventListener("mousemove", onMove);
    return () => {
      unregister();
      editor.getRootElement()?.removeEventListener("keydown", onKey);
      document.removeEventListener("mousemove", onMove);
      html.removeAttribute("data-typing");
    };
  }, [editor]);
  return null;
}

/** Words and characters in a block's text. Characters exclude line breaks. */
export function countText(text: string): { words: number; chars: number } {
  const trimmed = text.trim();
  return {
    words: trimmed ? trimmed.split(/\s+/).length : 0,
    chars: text.replace(/\n/g, "").length,
  };
}

/**
 * Hovering a block (paragraph, heading, quote, list item) shows its word and character
 * counts in the margin beside it.
 */
function BlockStats() {
  const { editor } = useEditor();
  const [stat, setStat] = useState<{ top: number; words: number; chars: number } | null>(null);
  const hovered = useRef<HTMLElement | null>(null);

  useEffect(() => {
    if (!editor) return;
    const measure = () => {
      const el = hovered.current;
      const article = el?.closest("article");
      if (!el || !article || !el.isConnected) {
        setStat(null);
        return;
      }
      const { words, chars } = countText(el.innerText);
      const top = el.getBoundingClientRect().top - article.getBoundingClientRect().top;
      setStat({ top, words, chars });
    };
    const onMove = (e: MouseEvent) => {
      const root = editor.getRootElement();
      const target = e.target as HTMLElement;
      if (!root || !root.contains(target)) return;
      // A list item counts on its own; anything else is the top-level block.
      const block =
        target.closest("li") ??
        (Array.from(root.children).find((c) => c.contains(target)) as HTMLElement | undefined) ??
        null;
      if (block !== hovered.current) {
        hovered.current = block;
        measure();
      }
    };
    const onLeave = () => {
      hovered.current = null;
      setStat(null);
    };
    const unregisterRoot = editor.registerRootListener((root, prev) => {
      prev?.removeEventListener("mousemove", onMove);
      prev?.removeEventListener("mouseleave", onLeave);
      root?.addEventListener("mousemove", onMove);
      root?.addEventListener("mouseleave", onLeave);
    });
    // Keep the numbers current while the hovered block is edited.
    const unregisterUpdate = editor.registerUpdateListener(() => requestAnimationFrame(measure));
    return () => {
      unregisterRoot();
      unregisterUpdate();
      const root = editor.getRootElement();
      root?.removeEventListener("mousemove", onMove);
      root?.removeEventListener("mouseleave", onLeave);
    };
  }, [editor]);

  if (!stat) return null;
  const plural = (n: number, one: string) => `${n} ${one}${n === 1 ? "" : "s"}`;
  return (
    <div
      data-testid="block-stats"
      aria-hidden="true"
      className="zen-chrome pointer-events-none absolute left-full top-0 ml-2 hidden w-32 pt-2 text-xs leading-5 text-faint xl:block"
      style={{ transform: `translateY(${stat.top}px)` }}
    >
      <div>{plural(stat.words, "word")}</div>
      <div>{plural(stat.chars, "character")}</div>
    </div>
  );
}

// ---------------------------------------------------------------------------------------
// Lists: Tab nests a list item one level deeper, Shift+Tab lifts it back out.

const MAX_LIST_DEPTH = 6;

function ListTabIndent() {
  const { editor } = useEditor();
  useEffect(() => {
    if (!editor) return;
    return editor.registerCommand(
      KEY_TAB_COMMAND,
      (event) => {
        const sel = $getSelection();
        if (!$isRangeSelection(sel)) return false;
        const item = $findMatchingParent(sel.anchor.getNode(), $isListItemNode);
        // Outside lists Tab keeps its usual meaning (moving focus, or cells in a table).
        if (!item || $findMatchingParent(item, $isTableCellNode)) return false;
        event.preventDefault();
        const list = item.getParent();
        if (!event.shiftKey && $isListNode(list) && $getListDepth(list) >= MAX_LIST_DEPTH) return true;
        editor.dispatchCommand(event.shiftKey ? OUTDENT_CONTENT_COMMAND : INDENT_CONTENT_COMMAND, undefined);
        return true;
      },
      COMMAND_PRIORITY_EDITOR,
    );
  }, [editor]);
  return null;
}

// ---------------------------------------------------------------------------------------
// "+" beside an empty line: insert a table, a list or a quote (like Medium's inserter).

function BlockInserter() {
  const { editor, commands } = useEditor();
  const [top, setTop] = useState<number | null>(null);
  const [open, setOpen] = useState(false);

  useEffect(() => {
    if (!editor) return;
    const update = () => {
      const pos = editor.getEditorState().read(() => {
        const sel = $getSelection();
        if (!$isRangeSelection(sel) || !sel.isCollapsed()) return null;
        const node = sel.anchor.getNode();
        const block = node.getKey() === "root" ? null : node.getTopLevelElement();
        // Table cells count as roots for getTopLevelElement; only real top-level lines count.
        if (
          !block ||
          !$isParagraphNode(block) ||
          block.getParent()?.getKey() !== "root" ||
          block.getTextContentSize() > 0
        ) {
          return null;
        }
        const el = editor.getElementByKey(block.getKey());
        const article = el?.closest("article");
        if (!el || !article) return null;
        return el.getBoundingClientRect().top - article.getBoundingClientRect().top;
      });
      setTop(pos);
      if (pos === null) setOpen(false);
    };
    const unregister = editor.registerUpdateListener(() => requestAnimationFrame(update));
    document.addEventListener("selectionchange", update);
    return () => {
      unregister();
      document.removeEventListener("selectionchange", update);
    };
  }, [editor]);

  if (top === null || !editor) return null;

  const choose = (action: () => void) => {
    setOpen(false);
    action();
    editor.focus();
  };
  const item = "flex w-full items-center gap-3 rounded-md px-3 py-1.5 text-left text-sm hover:bg-paper-sunken";

  return (
    <div
      className="zen-chrome absolute -left-6 z-10 flex items-start gap-2 md:-left-10"
      style={{ top: top + 6 }}
      onMouseDown={(e) => e.preventDefault()}
    >
      <button
        type="button"
        aria-label="Insert"
        aria-expanded={open}
        onClick={() => setOpen((o) => !o)}
        className={`flex h-7 w-7 items-center justify-center rounded-full border border-line text-faint transition-transform hover:border-ink hover:text-ink ${
          open ? "rotate-45" : ""
        }`}
      >
        <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" aria-hidden="true">
          <path d="M12 5v14M5 12h14" />
        </svg>
      </button>
      {open && (
        <div role="menu" aria-label="Insert" className="w-44 rounded-lg border border-line bg-paper-raised p-1 font-sans shadow-lg shadow-black/5">
          <button
            type="button"
            role="menuitem"
            className={item}
            onClick={() => choose(() => insertTableOnEmptyLine(editor))}
          >
            Table
          </button>
          <button type="button" role="menuitem" className={item} onClick={() => choose(() => commands.toggleUnorderedList())}>
            Bulleted list
          </button>
          <button type="button" role="menuitem" className={item} onClick={() => choose(() => commands.toggleOrderedList())}>
            Numbered list
          </button>
          <button type="button" role="menuitem" className={item} onClick={() => choose(() => commands.toggleQuote())}>
            Quote
          </button>
        </div>
      )}
    </div>
  );
}

/**
 * Inserts a 3×3 table with a header row. Lexical inserts tables after the current block, so
 * when that block is the empty line the "+" sat on, remove it: the table takes its place.
 */
function insertTableOnEmptyLine(editor: LexicalEditor) {
  const emptyLine = editor.getEditorState().read(() => {
    const sel = $getSelection();
    const block = $isRangeSelection(sel) ? sel.anchor.getNode().getTopLevelElement() : null;
    return block && $isParagraphNode(block) && block.getTextContentSize() === 0 ? block.getKey() : null;
  });
  editor.dispatchCommand(INSERT_TABLE_COMMAND, {
    rows: "3",
    columns: "3",
    includeHeaders: { rows: true, columns: false },
  });
  if (!emptyLine) return;
  editor.update(() => {
    const line = $getNodeByKey(emptyLine);
    if ($isParagraphNode(line) && line.getTextContentSize() === 0 && $isTableNode(line.getNextSibling())) {
      line.remove();
    }
  });
}

// ---------------------------------------------------------------------------------------
// Table tools: with the caret in a table, a small bar above it adds and removes rows and
// columns. (Tab and Shift+Tab move between cells; that comes from Lexical's table plugin.)

function selectionTable(): TableNode | null {
  const sel = $getSelection();
  if (!sel) return null;
  const nodes = sel.getNodes();
  const first = nodes[0];
  if (!first) return null;
  return ($isTableNode(first) ? first : $findMatchingParent(first, $isTableNode)) as TableNode | null;
}

function TableTools() {
  const { editor } = useEditor();
  const [rect, setRect] = useState<DOMRect | null>(null);

  useEffect(() => {
    if (!editor) return;
    const update = () => {
      const key = editor.getEditorState().read(() => selectionTable()?.getKey() ?? null);
      const el = key && editor.getElementByKey(key);
      setRect(el ? el.getBoundingClientRect() : null);
    };
    const unregister = editor.registerUpdateListener(() => requestAnimationFrame(update));
    document.addEventListener("selectionchange", update);
    window.addEventListener("scroll", update, true);
    window.addEventListener("resize", update);
    return () => {
      unregister();
      document.removeEventListener("selectionchange", update);
      window.removeEventListener("scroll", update, true);
      window.removeEventListener("resize", update);
    };
  }, [editor]);

  if (!rect || !editor) return null;

  const run = (fn: () => void) => editor.update(fn);
  const deleteTable = () =>
    run(() => {
      const table = selectionTable();
      if (!table) return;
      const paragraph = $createParagraphNode();
      table.replace(paragraph);
      paragraph.select();
    });
  const btn = "rounded px-2 py-1 hover:bg-paper-sunken hover:text-ink";

  return createPortal(
    <div
      role="toolbar"
      aria-label="Table"
      className="zen-chrome fixed z-40 flex items-center gap-0.5 rounded-lg border border-line bg-paper-raised px-1 py-0.5 font-sans text-xs text-muted shadow-sm"
      style={{ top: rect.top - 36, left: rect.left }}
      onMouseDown={(e) => e.preventDefault()}
    >
      <button type="button" className={btn} onClick={() => run(() => $insertTableRowAtSelection(true))}>
        + Row
      </button>
      <button type="button" className={btn} onClick={() => run(() => $insertTableColumnAtSelection(true))}>
        + Column
      </button>
      <span className="mx-1 h-4 w-px bg-line" />
      <button type="button" className={btn} onClick={() => run(() => $deleteTableRowAtSelection())}>
        − Row
      </button>
      <button type="button" className={btn} onClick={() => run(() => $deleteTableColumnAtSelection())}>
        − Column
      </button>
      <span className="mx-1 h-4 w-px bg-line" />
      <button type="button" className={`${btn} hover:text-red-600 dark:hover:text-red-400`} onClick={deleteTable}>
        Delete table
      </button>
    </div>,
    document.body,
  );
}

/**
 * Markdown-style typing shortcuts, as Medium has: "# " title, "## " subtitle, "> " quote,
 * "- " / "* " bullets, "1. " numbers, **bold**, *italic*, [text](url).
 */
function MarkdownShortcuts() {
  const { editor } = useEditor();
  useEffect(() => {
    if (!editor) return;
    return registerMarkdownShortcuts(editor, [
      HEADING,
      QUOTE,
      UNORDERED_LIST,
      ORDERED_LIST,
      BOLD_ITALIC_STAR,
      BOLD_STAR,
      ITALIC_STAR,
      ITALIC_UNDERSCORE,
      LINK,
    ]);
  }, [editor]);
  return null;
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
