import type { ReactNode } from "react";
import type { Block, Span } from "~/lib/lexical-preview";

function SpanView({ span }: { span: Span }) {
  let node: ReactNode = span.text;
  if (span.code) node = <code className="rounded bg-gray-100 px-1 dark:bg-gray-800">{node}</code>;
  if (span.bold) node = <strong>{node}</strong>;
  if (span.italic) node = <em>{node}</em>;
  if (span.underline) node = <u>{node}</u>;
  if (span.strikethrough) node = <s>{node}</s>;
  return <>{node}</>;
}

function Inline({ block }: { block: Block }) {
  return (
    <>
      {block.spans.map((s, i) => (
        <SpanView key={i} span={s} />
      ))}
    </>
  );
}

function BlockView({ block }: { block: Block }) {
  const kids = block.children.map((c, i) => <BlockView key={i} block={c} />);
  switch (block.type) {
    case "heading": {
      const Tag = (/^h[1-6]$/.test(block.tag ?? "") ? block.tag : "h2") as "h1";
      return (
        <Tag>
          <Inline block={block} />
        </Tag>
      );
    }
    case "quote":
      return (
        <blockquote>
          <Inline block={block} />
        </blockquote>
      );
    case "list":
      return block.tag === "ol" ? <ol>{kids}</ol> : <ul>{kids}</ul>;
    case "listitem":
      return (
        <li>
          <Inline block={block} />
          {kids}
        </li>
      );
    default:
      return (
        <p>
          <Inline block={block} />
          {kids}
        </p>
      );
  }
}

/** Read-only rendering of a saved version, styled like the editor. */
export function BlocksView({ blocks }: { blocks: Block[] }) {
  return (
    <div className="editor-content rounded-md border border-gray-200 px-4 py-3 dark:border-gray-800">
      {blocks.length === 0 ? (
        <p className="text-gray-400">Empty</p>
      ) : (
        blocks.map((b, i) => <BlockView key={i} block={b} />)
      )}
    </div>
  );
}
