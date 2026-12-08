// Reads a Lexical document stored in Yjs (as @lexical/yjs writes it) into a small,
// serializable block tree for read-only previews of saved versions, without a Lexical
// editor.
//
// Layout written by @lexical/yjs: the root Y.XmlText embeds one Y.XmlText per element node
// (attributes `__type`, `__tag`, `__listType`, ...). Inside an element, each text node is a
// Y.Map of its properties (`__type: "text"`, `__format` bitmask) followed by its string.
import * as Y from "yjs";

export interface Span {
  text: string;
  bold?: boolean;
  italic?: boolean;
  underline?: boolean;
  strikethrough?: boolean;
  code?: boolean;
}

export interface Block {
  type: string; // "paragraph" | "heading" | "quote" | "list" | "listitem" | other
  tag?: string; // "h1".."h6" for headings, "ul" | "ol" for lists
  spans: Span[];
  children: Block[];
}

// Lexical TextNode format flags.
const BOLD = 1;
const ITALIC = 1 << 1;
const STRIKETHROUGH = 1 << 2;
const UNDERLINE = 1 << 3;
const CODE = 1 << 4;

function readElement(el: Y.XmlText): Block {
  const attrs = el.getAttributes() as Record<string, unknown>;
  const block: Block = {
    type: typeof attrs.__type === "string" ? attrs.__type : "paragraph",
    tag: typeof attrs.__tag === "string" ? attrs.__tag : undefined,
    spans: [],
    children: [],
  };
  let format = 0;
  for (const op of el.toDelta() as { insert: unknown }[]) {
    const insert = op.insert;
    if (typeof insert === "string") {
      if (!insert) continue;
      block.spans.push({
        text: insert,
        ...(format & BOLD && { bold: true }),
        ...(format & ITALIC && { italic: true }),
        ...(format & UNDERLINE && { underline: true }),
        ...(format & STRIKETHROUGH && { strikethrough: true }),
        ...(format & CODE && { code: true }),
      });
    } else if (insert instanceof Y.XmlText) {
      block.children.push(readElement(insert));
    } else if (insert instanceof Y.Map) {
      const f = insert.get("__format");
      format = typeof f === "number" ? f : 0;
    }
  }
  return block;
}

/** Top-level blocks of a Lexical doc from a Yjs v1 update (e.g. a saved version). */
export function lexicalBlocksFromUpdate(update: Uint8Array): Block[] {
  const doc = new Y.Doc();
  try {
    Y.applyUpdate(doc, update);
    return readElement(doc.get("root", Y.XmlText)).children;
  } finally {
    doc.destroy();
  }
}
