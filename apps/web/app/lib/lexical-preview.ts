// Reads a Lexical document stored in Yjs (as @lexical/yjs writes it) into a small,
// serializable block tree for read-only previews of saved versions, without a Lexical
// editor.
//
// Layout written by @lexical/yjs: the root Y.XmlText embeds one Y.XmlText per element node
// (attributes `__type`, `__tag`, `__url`, ...). Inside an element, each text node is a Y.Map
// of its properties (`__type: "text"`, `__format` bitmask) followed by its string, and
// inline elements such as links are embedded Y.XmlTexts in text order.
import * as Y from "yjs";

export interface Span {
  text: string;
  bold?: boolean;
  italic?: boolean;
  underline?: boolean;
  strikethrough?: boolean;
  code?: boolean;
}

/** A link inside a block. `url` is whatever was stored; check it before rendering. */
export interface LinkInline {
  link: string;
  spans: Span[];
}

export type Inline = Span | LinkInline;

export interface Block {
  type: string; // "paragraph" | "heading" | "quote" | "list" | "listitem" | "table" | "tablerow" | "tablecell" | other
  tag?: string; // "h1".."h6" for headings, "ul" | "ol" for lists
  /** Table cells: part of a header row or column. */
  header?: boolean;
  /** Text and inline elements, in order. */
  inlines: Inline[];
  /** Nested blocks (list items, nested lists). */
  children: Block[];
}

export const isLinkInline = (i: Inline): i is LinkInline => "link" in i;

const INLINE_ELEMENTS = new Set(["link", "autolink"]);

// Lexical TextNode format flags.
const BOLD = 1;
const ITALIC = 1 << 1;
const STRIKETHROUGH = 1 << 2;
const UNDERLINE = 1 << 3;
const CODE = 1 << 4;

const str = (v: unknown) => (typeof v === "string" ? v : undefined);

/** Walks an element's delta, calling back for text spans and embedded elements. */
function walk(
  el: Y.XmlText,
  onSpan: (span: Span) => void,
  onElement: (child: Y.XmlText, type: string) => void,
) {
  let format = 0;
  for (const op of el.toDelta() as { insert: unknown }[]) {
    const insert = op.insert;
    if (typeof insert === "string") {
      if (!insert) continue;
      onSpan({
        text: insert,
        ...(format & BOLD && { bold: true }),
        ...(format & ITALIC && { italic: true }),
        ...(format & UNDERLINE && { underline: true }),
        ...(format & STRIKETHROUGH && { strikethrough: true }),
        ...(format & CODE && { code: true }),
      });
    } else if (insert instanceof Y.XmlText) {
      onElement(insert, str(insert.getAttribute("__type")) ?? "paragraph");
    } else if (insert instanceof Y.Map) {
      const f = insert.get("__format");
      format = typeof f === "number" ? f : 0;
    }
  }
}

function readLink(el: Y.XmlText): LinkInline {
  const spans: Span[] = [];
  // Links hold text; anything nested deeper is flattened to its text.
  const collect = (x: Y.XmlText) => walk(x, (s) => spans.push(s), (child) => collect(child));
  collect(el);
  return { link: str(el.getAttribute("__url")) ?? "", spans };
}

function readBlock(el: Y.XmlText): Block {
  const block: Block = {
    type: str(el.getAttribute("__type")) ?? "paragraph",
    tag: str(el.getAttribute("__tag")),
    inlines: [],
    children: [],
  };
  const headerState = el.getAttribute("__headerState");
  if (typeof headerState === "number" && headerState !== 0) block.header = true;
  walk(
    el,
    (span) => block.inlines.push(span),
    (child, type) => {
      if (INLINE_ELEMENTS.has(type)) block.inlines.push(readLink(child));
      else block.children.push(readBlock(child));
    },
  );
  return block;
}

/** Top-level blocks of a Lexical doc from a Yjs v1 update (e.g. a saved version). */
export function lexicalBlocksFromUpdate(update: Uint8Array): Block[] {
  const doc = new Y.Doc();
  try {
    Y.applyUpdate(doc, update);
    return readBlock(doc.get("root", Y.XmlText)).children;
  } finally {
    doc.destroy();
  }
}
