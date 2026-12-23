import type { FutureMarkdownDocument } from "@future-os/markdown";
import type { ReactNode } from "react";
import type { StoredFile } from "../../integrations/storage/types";
import type { ChoiceCardMode, ChoiceCardOption, FutureReference, InlineNode, MarkdownNode } from "./futureMarkdownTypes";
import type { PreviewFileTarget } from "./PreviewMarkdownContext";
import { basename, parseSessionReferenceHref } from "@future-os/markdown";
import { memo, useMemo } from "react";
import { useRemoteAttachmentOrigin } from "../remote-peer/RemoteAttachmentOrigin";
import { useChoiceCardsEnabled } from "./ChoiceCardsContext";
import { useFutureReference, useFutureReferences } from "./futureReferenceStore";
import { createImageGallery, ImageGalleryContext, useImageGallery } from "./imageGallery";
import { LiveMarkdownProvider } from "./LiveMarkdownContext";
import { joinSoftBreaks, parseFutureMarkdown } from "./parseFutureMarkdown";
import { PreviewMarkdownContext, usePreviewMarkdown } from "./PreviewMarkdownContext";
import { ChoiceCard } from "./renderers/ChoiceCard";
import { CodeBlock } from "./renderers/CodeBlock";
import { FileLink } from "./renderers/FileLink";
import { renderFileReference } from "./renderers/fileReference";
import { FutureEmbed } from "./renderers/FutureEmbed";
import { MarkdownImage } from "./renderers/MarkdownImage";
import { MathBlock } from "./renderers/MathBlock";
import { MathInline } from "./renderers/MathInline";
import { PendingReference } from "./renderers/PendingReference";
import { ReferenceChip } from "./renderers/ReferenceChip";
import { SafeLink } from "./renderers/SafeLink";
import { SessionReferenceChip } from "./renderers/SessionReferenceChip";
import { usePreviewLinkPath } from "./usePreviewLinkPath";
import { useStreamingMarkdownBlocks } from "./useStreamingMarkdownBlocks";

interface MarkdownContentProps {
  content: string;
  /** Streaming workers supply the AST; static documents retain synchronous parsing. */
  parsedDocument?: FutureMarkdownDocument;
  workspaceId?: string | null;
  /**
   * When set, renders in file-preview mode (see `PreviewMarkdownContext`): this
   * is the absolute path of the previewed file, used to resolve relative links.
   * The chat stream omits it, keeping its link behavior unchanged.
   */
  basePath?: string;
  /**
   * In preview mode: open a previewable local file the document links to one
   * level deeper, instead of handing it to the OS. Preview hosts that have no
   * level to nest (the artifact detail's inline preview) omit it.
   */
  onOpenPreview?: (file: PreviewFileTarget) => void;
  /**
   * True for the still-growing tail of a streaming reply (see
   * `LiveMarkdownContext`): code blocks render plain until the segment closes.
   */
  live?: boolean;
  /**
   * Answer surface for `futureos-choice` cards (design
   * `docs/design/choice-cards.zh-CN.md` §2): the answer the composer draft holds
   * and where picking a row writes it. Only the document's **last** card is
   * interactive — an earlier card's question is already answered, and letting it
   * change would make "which pick am I editing" unanswerable. Omitted (preview,
   * artifact, an old reply) → every card is read-only.
   */
  choiceAnswer?: ChoiceCardAnswer;
}

/** The draft's answer to one card, plus the write path picking a row uses. */
export interface ChoiceCardAnswer {
  /**
   * The card hands its own question and rows along with the clicked option: the
   * answer the draft keeps must carry them (the pill's pencil re-offers the
   * options from the editor alone — `choiceAnswer.ts`), and the first pick is
   * the only moment they are known.
   */
  onSelect: (optionId: string, picked: ChoiceCardPick) => void;
  /**
   * Close the question without answering it: send the model nothing, drop any
   * pick in the draft, and stop flagging the conversation as waiting on a pick
   * (`docs/design/choice-cards.zh-CN.md` §5.9.4). Absent where the surface has no
   * list mark to clear.
   */
  onDismiss?: () => void;
  selectedIds: string[];
}

/** A card's question and rows, as a pick hands them to the answer's owner. */
export interface ChoiceCardPick {
  mode: ChoiceCardMode;
  options: ChoiceCardOption[];
  title: string;
}

function MarkdownContentImpl({ content, parsedDocument, workspaceId, basePath, onOpenPreview, live, choiceAnswer }: MarkdownContentProps) {
  // The user's setting (AppShell provides it): off draws no card and leaves no
  // fenced source behind either.
  const choiceCards = useChoiceCardsEnabled();
  // One gallery per drawing. A message that holds several blocks (a reply
  // split by tool calls) provides its own store around all of them, so a
  // picture in the first block still pages to one in the last; a standalone
  // document (an artifact, a test) gets a store of its own.
  const inheritedGallery = useImageGallery();
  const gallery = useMemo(() => inheritedGallery ?? createImageGallery(), [inheritedGallery]);
  const document = useMemo(() => {
    const parsed = parsedDocument ?? parseFutureMarkdown(content);
    // A previewed document reflows to the reader's width: its source soft breaks
    // join into spaces instead of showing the wrap column of the file. Chat
    // keeps the author's newlines.
    return basePath ? joinSoftBreaks(parsed) : parsed;
  }, [content, parsedDocument, basePath]);
  useFutureReferences(workspaceId, document.references);

  // §2's "only the thread's last card is live": within one reply the last card
  // wins, and the caller decides whether this reply is the thread's latest by
  // passing `choiceAnswer` at all. A card nested in a quote or a list stays
  // read-only — the answer belongs to the reply's closing question.
  const lastChoiceKey = useMemo(() => {
    if (!choiceAnswer)
      return null;
    for (let index = document.nodes.length - 1; index >= 0; index -= 1) {
      if (document.nodes[index]?.type === "choiceCard")
        return `b${index}`;
    }
    return null;
  }, [choiceAnswer, document]);
  const choice = choiceCards && choiceAnswer && lastChoiceKey ? { answer: choiceAnswer, lastKey: lastChoiceKey } : undefined;

  const body = (
    <ImageGalleryContext value={gallery}>
      <LiveMarkdownProvider value={Boolean(live)}>
        {/*
        `data-streamed-block` is present only while this content is the growing
        tail of a streaming reply (`live`). MessageBlock scopes CSS layout
        containment to it: the browser then re-lays-out only this block on each
        streaming delta, instead of re-walking the whole accumulated message —
        the difference between a chat that keeps up and one that freezes on a
        long reasoning reply.
      */}
        <div
          {...(live ? { "data-streamed-block": "" } : {})}
          className="space-y-3"
        >
          {document.nodes.map((node, index) => renderBlock(node, workspaceId, `b${index}`, choice, choiceCards))}
        </div>
      </LiveMarkdownProvider>
    </ImageGalleryContext>
  );
  if (basePath)
    return <PreviewMarkdownContext value={{ basePath, openPreview: onOpenPreview }}>{body}</PreviewMarkdownContext>;
  return body;
}

/**
 * Memoized: a streaming row re-renders on every push, but its already-final
 * segments keep identical content/live props — without the memo their whole
 * element tree was rebuilt and diffed on every push anyway (the parse cache
 * only covered the remark step).
 */
export const MarkdownContent = memo(MarkdownContentImpl);

/**
 * Streaming-only presentation layer. Completed top-level blocks keep stable
 * React keys while only the final block remains mutable.
 */
export const StreamingMarkdownContent = memo(({
  content,
  workspaceId,
  live,
  choiceAnswer,
}: Omit<MarkdownContentProps, "basePath">) => {
  const blocks = useStreamingMarkdownBlocks(content, Boolean(live));

  return (
    <div className="space-y-3">
      {blocks.map(block => (
        <MarkdownContent
          choiceAnswer={choiceAnswer}
          content={block.content}
          parsedDocument={block.document}
          key={block.start}
          live={block.live}
          workspaceId={workspaceId}
        />
      ))}
    </div>
  );
});

interface ChoiceContext {
  answer: ChoiceCardAnswer;
  lastKey: string;
}

function renderBlock(
  node: MarkdownNode,
  workspaceId: string | null | undefined,
  key: string,
  choice?: ChoiceContext,
  /** False when the user turned choice cards off (see `ChoiceCardsContext`). */
  choiceCards = true,
) {
  switch (node.type) {
    case "heading": {
      const className = node.level === 1
        ? "text-lg font-semibold leading-7 text-ink"
        : node.level === 2
          ? "text-base font-semibold leading-7 text-ink"
          : "text-sm font-semibold leading-6 text-ink";
      const children = renderInline(node.children, workspaceId, key);
      const Heading = `h${node.level}` as const;
      return <Heading className={className} key={key} style={node.align ? { textAlign: node.align } : undefined}>{children}</Heading>;
    }
    case "list": {
      const Tag = node.ordered ? "ol" : "ul";
      return (
        <Tag
          className={node.ordered
            ? "list-decimal space-y-1 pl-5"
            : "list-disc space-y-1 pl-5"}
          key={key}
          start={node.ordered ? node.start : undefined}
        >
          {withStableKeys(node.items, key).map(({ item, key: itemKey }) => (
            <li className="pl-1" key={itemKey}>
              <ListItemContent item={item} itemKey={itemKey} workspaceId={workspaceId} choiceCards={choiceCards} />
            </li>
          ))}
        </Tag>
      );
    }
    case "code": {
      // A malformed `futureos-choice` block degrades to the fenced source it
      // is. With the cards off that source must not surface either: the reader
      // asked for no card, not for a card's markdown in the middle of a reply.
      const choiceFence = node.language?.trim().toLowerCase() === "futureos-choice";
      if (!choiceCards && choiceFence)
        return null;
      // That source is the only code block that wraps (§3 tolerance table): its
      // lines are `option:` prose, so a narrow window should fold them rather
      // than hide them behind a sideways scroll.
      return (
        <CodeBlock code={node.code} key={key} language={node.language} wrap={choiceFence} />
      );
    }
    case "mathBlock":
      return <MathBlock code={node.code} key={key} />;
    case "futureEmbed":
      return <FutureEmbedView key={key} reference={node.reference} workspaceId={workspaceId} />;
    case "choiceCard": {
      if (!choiceCards)
        return null;
      const live = choice !== undefined && choice.lastKey === key;
      return (
        <ChoiceCard
          context={node.context}
          hint={node.hint}
          key={key}
          mode={node.mode}
          onDismiss={live ? choice.answer.onDismiss : undefined}
          onSelect={live
            ? (optionId: string) => choice.answer.onSelect(optionId, {
                mode: node.mode,
                options: node.options,
                title: node.title,
              })
            : undefined}
          options={node.options}
          selectedIds={live ? choice.answer.selectedIds : undefined}
          title={node.title}
        />
      );
    }
    case "blockquote":
      return (
        <blockquote className="border-l-2 border-line pl-3 text-ink-soft" key={key}>
          <div className="space-y-2">
            {node.children.map((child, ordinal) => renderBlock(child, workspaceId, `${key}:q${ordinal}`, undefined, choiceCards))}
          </div>
        </blockquote>
      );
    case "table":
      return (
        <div className="overflow-x-auto" key={key}>
          <table className="min-w-full border-separate border-spacing-0 overflow-hidden rounded-md border border-line-soft text-sm">
            <thead className="bg-surface-subtle text-ink">
              <tr>
                {withStableKeys(node.headers, `${key}:h`).map(({ item: header, key: headerKey, ordinal: column }) => (
                  <th
                    className="border-b border-line-soft px-3 py-2 text-left font-semibold"
                    key={headerKey}
                    style={{ textAlign: tableTextAlign(node.alignments[column]) }}
                  >
                    {renderInline(header, workspaceId, headerKey)}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {withStableKeys(node.rows, `${key}:r`).map(({ item: row, key: rowKey }) => (
                <tr className="odd:bg-surface even:bg-surface-subtle/60" key={rowKey}>
                  {withStableKeys(row, `${rowKey}:c`).map(({ item: cell, key: cellKey, ordinal: column }) => (
                    <td
                      className="border-b border-line-soft px-3 py-2 align-top text-ink-soft last:border-b-0"
                      key={cellKey}
                      style={{ textAlign: tableTextAlign(node.alignments[column]) }}
                    >
                      {renderInline(cell, workspaceId, cellKey)}
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      );
    case "thematicBreak":
      return <hr className="border-line-soft" key={key} />;
    default: {
      // `node` is narrowed to the paragraph variant here.
      const align = node.align ? { textAlign: node.align } : undefined;
      return (
        <p className="whitespace-pre-wrap" style={align} key={key}>
          {renderInline(node.children, workspaceId, key)}
        </p>
      );
    }
  }
}

function renderInline(nodes: InlineNode[], workspaceId: string | null | undefined, parentKey: string, linked = false) {
  return nodes.map<ReactNode>((node, index) => {
    const key = `${parentKey}:in${index}`;
    switch (node.type) {
      case "strong":
        return <strong className="font-semibold text-ink" key={key}>{renderInline(node.children, workspaceId, key, linked)}</strong>;
      case "italic":
        return <em className="italic" key={key}>{renderInline(node.children, workspaceId, key, linked)}</em>;
      case "delete":
        return <del className="text-ink-muted" key={key}>{renderInline(node.children, workspaceId, key, linked)}</del>;
      case "code":
        return (
          <code className="rounded bg-surface-subtle px-1 py-0.5 text-[0.92em] text-ink" key={key}>
            {node.code}
          </code>
        );
      case "break":
        return <br key={key} />;
      case "link":
        // A `#` conversation reference is a plain link whose destination is the
        // session id; it gets the composer's `#` marker back (and only links
        // that name a session do — see `SessionReferenceChip`).
        return parseSessionReferenceHref(node.href)
          ? <SessionReferenceChip href={node.href} key={key}>{renderInline(node.children, workspaceId, key, true)}</SessionReferenceChip>
          : <SafeLink href={node.href} key={key}>{renderInline(node.children, workspaceId, key, true)}</SafeLink>;
      case "image":
        return <MarkdownImage alt={node.alt} width={node.width} key={key} linked={linked} src={node.src} title={node.title} workspaceId={workspaceId} />;
      case "futureReference":
        return (
          <FutureReferenceChip key={key} reference={node.reference} workspaceId={workspaceId}>
            {node.children ? renderInline(node.children, workspaceId, key, true) : undefined}
          </FutureReferenceChip>
        );
      case "mathInline":
        return <MathInline code={node.code} key={key} />;
      default:
        return node.text;
    }
  });
}

function ListItemContent({
  item,
  itemKey,
  workspaceId,
  choiceCards,
}: {
  item: Extract<MarkdownNode, { type: "list" }>["items"][number];
  itemKey: string;
  workspaceId: string | null | undefined;
  choiceCards: boolean;
}) {
  const hasInlineContent = item.children.length > 0 || item.checked !== undefined;
  const content = item.checked === undefined
    ? renderInline(item.children, workspaceId, itemKey)
    : (
        <span className="inline-flex items-start gap-2">
          <input
            checked={item.checked}
            className="mt-1 size-3.5 accent-accent"
            readOnly
            type="checkbox"
          />
          <span>{renderInline(item.children, workspaceId, itemKey)}</span>
        </span>
      );

  if (!item.blocks?.length)
    return content;

  return (
    <div className="space-y-2">
      {hasInlineContent ? <div>{content}</div> : null}
      <div className="space-y-2">
        {item.blocks.map((block, ordinal) => renderBlock(block, workspaceId, `${itemKey}:b${ordinal}`, undefined, choiceCards))}
      </div>
    </div>
  );
}

function tableTextAlign(alignment: "center" | "left" | "right" | null | undefined) {
  return alignment ?? "left";
}

function withStableKeys<T>(items: T[], seed: string) {
  return items.map((item, ordinal) => ({
    item,
    key: `${seed}:${ordinal}`,
    ordinal,
  }));
}

function FutureReferenceChip({
  reference,
  workspaceId,
  children,
}: {
  reference: FutureReference;
  workspaceId: string | null | undefined;
  children?: ReactNode;
}) {
  const preview = usePreviewMarkdown();
  // In preview mode a file link resolves against the previewed file's directory
  // (there is no workspace root), bypassing the workspace-scoped reference store.
  if (preview && reference.targetType === "file")
    return <PreviewFileReference basePath={preview.basePath} reference={reference}>{children}</PreviewFileReference>;
  return <WorkspaceFutureReference reference={reference} workspaceId={workspaceId}>{children}</WorkspaceFutureReference>;
}

function WorkspaceFutureReference({
  reference,
  workspaceId,
  children,
}: {
  reference: FutureReference;
  workspaceId: string | null | undefined;
  children?: ReactNode;
}) {
  const origin = useRemoteAttachmentOrigin();
  const resolved = useFutureReference(workspaceId, reference);
  // A remote transcript has no workspace in this machine's store; the file
  // lives on the host (the message was written there), so render the link
  // straight away and let `FileLink` fetch it through `previewRemoteFile`.
  if (origin && reference.targetType === "file") {
    const file: StoredFile = {
      path: reference.targetId,
      name: basename(reference.targetId),
      insideWorkspace: false,
      relativePath: null,
    };
    return <FileLink file={file}>{children}</FileLink>;
  }
  const fileLink = renderFileReference(reference, resolved, children);
  if (fileLink)
    return fileLink;
  /* v8 ignore next -- minimal link mode: inline references are always files,
     which renderFileReference handles, so this fallback never renders */
  return <ReferenceChip reference={reference} resolved={resolved} />;
}

function PreviewFileReference({
  basePath,
  reference,
  children,
}: {
  basePath: string;
  reference: FutureReference;
  children?: ReactNode;
}) {
  const resolved = usePreviewLinkPath(basePath, reference.targetId);
  if (!resolved)
    return children ?? <PendingReference reference={reference} />;
  const file: StoredFile = {
    path: resolved.path,
    name: resolved.name,
    insideWorkspace: false,
    relativePath: null,
  };
  return <FileLink file={file}>{children}</FileLink>;
}

function FutureEmbedView({
  reference,
  workspaceId,
}: {
  reference: FutureReference;
  workspaceId: string | null | undefined;
}) {
  const resolved = useFutureReference(workspaceId, reference);
  return <FutureEmbed reference={reference} resolved={resolved} />;
}
