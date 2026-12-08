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

/** Adds an element (embedded XmlText) at the end of `parent`. */
function el(parent: Y.XmlText, attrs: Record<string, unknown>, fill?: (x: Y.XmlText) => void) {
  const x = new Y.XmlText();
  parent.insertEmbed(parent.length, x);
  for (const [k, v] of Object.entries(attrs)) x.setAttribute(k, v as string);
  fill?.(x);
  return x;
}
const text = (x: Y.XmlText, s: string) => {
  x.insertEmbed(x.length, new Y.Map(Object.entries({ __type: "text", __format: 0 })));
  x.insert(x.length, s);
};

describe("lexicalBlocksFromUpdate structures", () => {
  it("reads nested lists", () => {
    const doc = new Y.Doc();
    doc.transact(() => {
      const root = doc.get("root", Y.XmlText);
      el(root, { __type: "list", __tag: "ul" }, (ul) => {
        el(ul, { __type: "listitem" }, (li) => text(li, "one"));
        el(ul, { __type: "listitem" }, (wrapper) =>
          el(wrapper, { __type: "list", __tag: "ul" }, (inner) =>
            el(inner, { __type: "listitem" }, (li) => text(li, "two")),
          ),
        );
      });
    });
    const [ul] = lexicalBlocksFromUpdate(Y.encodeStateAsUpdate(doc));
    expect(ul!.children.map((c) => c.type)).toEqual(["listitem", "listitem"]);
    const wrapper = ul!.children[1]!;
    expect(wrapper.inlines).toEqual([]);
    expect(wrapper.children[0]!.type).toBe("list");
    expect(wrapper.children[0]!.children[0]!.inlines).toEqual([{ text: "two" }]);
  });

  it("reads tables with header cells", () => {
    const doc = new Y.Doc();
    doc.transact(() => {
      const root = doc.get("root", Y.XmlText);
      el(root, { __type: "table" }, (table) => {
        for (const [header, cells] of [[1, ["Name", "Role"]], [0, ["Ada", "Engineer"]]] as const) {
          el(table, { __type: "tablerow" }, (row) => {
            for (const c of cells) {
              el(row, { __type: "tablecell", __headerState: header }, (cell) =>
                el(cell, { __type: "paragraph" }, (p) => text(p, c)),
              );
            }
          });
        }
      });
    });
    const [table] = lexicalBlocksFromUpdate(Y.encodeStateAsUpdate(doc));
    expect(table!.type).toBe("table");
    const [head, body] = table!.children;
    expect(head!.children.map((c) => c.header)).toEqual([true, true]);
    expect(body!.children.map((c) => c.header)).toEqual([undefined, undefined]);
    expect(body!.children[1]!.children[0]!.inlines).toEqual([{ text: "Engineer" }]);
  });
});
