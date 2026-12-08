import type { ReactNode } from "react";
import { isSafeLink } from "~/lib/links";
import { type Block, type Span, isLinkInline } from "~/lib/lexical-preview";

function SpanView({ span }: { span: Span }) {
  let node: ReactNode = span.text;
  if (span.code) node = <code className="rounded bg-paper-sunken px-1">{node}</code>;
  if (span.bold) node = <strong>{node}</strong>;
  if (span.italic) node = <em>{node}</em>;
  if (span.underline) node = <u>{node}</u>;
  if (span.strikethrough) node = <s>{node}</s>;
  return <>{node}</>;
}

function Inline({ block }: { block: Block }) {
  return (
    <>
      {block.inlines.map((item, i) => {
        if (!isLinkInline(item)) return <SpanView key={i} span={item} />;
        const text = item.spans.map((s, j) => <SpanView key={j} span={s} />);
        // Stored URLs come from any collaborator: only allowed protocols become links.
        return isSafeLink(item.link) ? (
          <a key={i} href={item.link} target="_blank" rel="noopener noreferrer">
            {text}
          </a>
        ) : (
          <span key={i}>{text}</span>
        );
      })}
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
    case "listitem": {
      // Lexical wraps a nested list in an item of its own; that wrapper has no marker.
      const wrapper = block.inlines.length === 0 && block.children.length > 0 && block.children.every((c) => c.type === "list");
      return (
        <li className={wrapper ? "lexkit-list-nested-item" : undefined}>
          <Inline block={block} />
          {kids}
        </li>
      );
    }
    case "table":
      return (
        <table>
          <tbody>{kids}</tbody>
        </table>
      );
    case "tablerow":
      return <tr>{kids}</tr>;
    case "tablecell":
      return block.header ? <th>{kids}</th> : <td>{kids}</td>;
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
    <div className="editor-content">
      {blocks.length === 0 ? (
        <p className="text-faint">Empty</p>
      ) : (
        blocks.map((b, i) => <BlockView key={i} block={b} />)
      )}
    </div>
  );
}
