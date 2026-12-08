import { describe, expect, it } from "vitest";
import * as Y from "yjs";
import { isLinkInline, lexicalBlocksFromUpdate } from "./lexical-preview";

/** Builds the Yjs layout @lexical/yjs writes for: <p>Read <a href=URL>the <b>docs</b></a> now</p> */
function docWithLink(url: string): Uint8Array {
  const doc = new Y.Doc();
  const root = doc.get("root", Y.XmlText);
  const text = (fmt: number) => new Y.Map(Object.entries({ __type: "text", __format: fmt }));
  doc.transact(() => {
    const p = new Y.XmlText();
    root.insertEmbed(0, p);
    p.setAttribute("__type", "paragraph");
    p.insertEmbed(0, text(0));
    p.insert(1, "Read ");
    const a = new Y.XmlText();
    p.insertEmbed(6, a);
    a.setAttribute("__type", "link");
    a.setAttribute("__url", url);
    a.insertEmbed(0, text(0));
    a.insert(1, "the ");
    a.insertEmbed(5, text(1));
    a.insert(6, "docs");
    p.insertEmbed(7, text(0));
    p.insert(8, " now");
  });
  return Y.encodeStateAsUpdate(doc);
}

describe("lexicalBlocksFromUpdate", () => {
  it("keeps links in text order with their formatting", () => {
    const [p] = lexicalBlocksFromUpdate(docWithLink("https://example.com/docs"));
    expect(p!.type).toBe("paragraph");
    expect(p!.children).toEqual([]);
    expect(p!.inlines).toEqual([
      { text: "Read " },
      { link: "https://example.com/docs", spans: [{ text: "the " }, { text: "docs", bold: true }] },
      { text: " now" },
    ]);
    expect(p!.inlines.filter(isLinkInline)).toHaveLength(1);
  });

  it("passes stored URLs through untouched (the renderer decides what is safe)", () => {
    const [p] = lexicalBlocksFromUpdate(docWithLink("javascript:alert(1)"));
    expect(p!.inlines.find(isLinkInline)?.link).toBe("javascript:alert(1)");
  });
});
