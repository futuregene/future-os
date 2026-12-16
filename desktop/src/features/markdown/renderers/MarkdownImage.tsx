import type { StoredFile } from "../../../integrations/storage/types";
import { localFilePath } from "@future-os/markdown";
import { useTranslation } from "react-i18next";
import { prepareImagePreviewUrl } from "../../../integrations/storage/files";
import { isStoredFile } from "../../../integrations/storage/typeGuards";
import { useAsyncResource } from "../../../lib/useAsyncResource";
import { useFutureReference } from "../futureReferenceStore";
import { usePreviewMarkdown } from "../PreviewMarkdownContext";
import { usePreviewLinkPath } from "../usePreviewLinkPath";
import { MarkdownImageView } from "./MarkdownImageView";
import { SafeImage } from "./SafeLink";

export function MarkdownImage({
  alt,
  src,
  title,
  workspaceId,
  linked,
  width,
}: {
  linked?: boolean;
  alt: string;
  src: string;
  title?: string;
  width?: number;
  workspaceId?: string | null;
}) {
  const preview = usePreviewMarkdown();
  const path = localFilePath(src);
  if (!path)
    return <SafeImage alt={alt} width={width} linked={linked} src={src} title={title} />;
  if (preview)
    return <PreviewLocalImage alt={alt} basePath={preview.basePath} key={`${preview.basePath}:${path}`} linked={linked} target={path} title={title} width={width} />;
  return <WorkspaceLocalImage alt={alt} width={width} key={`${workspaceId}:${path}`} linked={linked} target={path} title={title} workspaceId={workspaceId} />;
}

function WorkspaceLocalImage({
  alt,
  target,
  title,
  width,
  workspaceId,
  linked,
}: {
  linked?: boolean;
  alt: string;
  target: string;
  title?: string;
  width?: number;
  workspaceId?: string | null;
}) {
  const resolved = useFutureReference(workspaceId, { targetId: target, targetType: "file" });
  // The backend still canonicalizes and validates each image before exposing
  // its asset URL, including resolved paths outside the workspace.
  const file = resolved?.status === "resolved" && resolved.targetType === "file"
    && isStoredFile(resolved.data)
    ? resolved.data
    : null;
  return file
    ? <ResolvedLocalImage alt={alt} width={width} file={file} key={file.path} linked={linked} title={title} />
    : <LocalImageFallback alt={alt} width={width} path={target} />;
}

function PreviewLocalImage({
  alt,
  basePath,
  target,
  title,
  width,
  linked,
}: {
  linked?: boolean;
  alt: string;
  basePath: string;
  target: string;
  title?: string;
  width?: number;
}) {
  const resolved = usePreviewLinkPath(basePath, target);
  if (!resolved)
    return <LocalImageFallback alt={alt} width={width} path={target} />;
  return (
    <ResolvedLocalImage
      alt={alt}
      width={width}
      key={resolved.path}
      linked={linked}
      file={{ insideWorkspace: false, name: resolved.name, path: resolved.path, relativePath: null }}
      title={title}
    />
  );
}

function ResolvedLocalImage({ alt, file, title, width, linked }: { alt: string; file: StoredFile; title?: string; width?: number; linked?: boolean }) {
  const { data: imageUrl, error, loading } = useAsyncResource<string | null>(
    () => prepareImagePreviewUrl(file.path),
    [file.path],
    null,
  );
  if (loading || error || !imageUrl)
    return <LocalImageFallback alt={alt} width={width} path={file.path} />;

  return (
    <MarkdownImageView
      alt={alt}
      width={width}
      linked={linked}
      sourcePath={file.path}
      src={imageUrl}
      title={title ?? file.path}
    />
  );
}

function LocalImageFallback({ alt, path, width }: { alt: string; path: string; width?: number }) {
  const { t } = useTranslation("markdown");
  return (
    <span
      className="inline-flex max-w-full flex-wrap items-center gap-2 rounded-md border border-dashed border-line-soft bg-surface-subtle px-2 py-1 text-sm text-ink-muted"
      style={width ? { maxWidth: width } : undefined}
      title={path}
    >
      <span className="break-all">{alt || t("image.unavailable")}</span>
    </span>
  );
}
