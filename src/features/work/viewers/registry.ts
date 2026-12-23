import { BinaryAssetViewer } from "@/features/work/viewers/BinaryAssetViewer";
import { CodeDiffViewer } from "@/features/work/viewers/CodeDiffViewer";
import { ImageArtifactViewer } from "@/features/work/viewers/ImageArtifactViewer";
import { MarkdownArtifactViewer } from "@/features/work/viewers/MarkdownArtifactViewer";
import type { ArtifactViewerPlugin } from "@/features/work/viewers/types";

/**
 * Single Open-Closed registration point for artifact previewers inside the Work Delivery Inspector.
 */
export const ARTIFACT_VIEWERS: readonly ArtifactViewerPlugin[] = [
  {
    id: "image",
    supports: (kind) => kind === "image",
    Component: ImageArtifactViewer,
  },
  {
    id: "markdown",
    supports: (kind) => kind === "markdown",
    Component: MarkdownArtifactViewer,
  },
  {
    id: "binary",
    supports: (kind) => kind === "binary",
    Component: BinaryAssetViewer,
  },
  {
    id: "code_diff",
    supports: () => true,
    Component: CodeDiffViewer,
  },
];

export function resolveArtifactViewer(artifactKind: string): ArtifactViewerPlugin {
  return (
    ARTIFACT_VIEWERS.find((v) => v.supports(artifactKind)) ||
    ARTIFACT_VIEWERS[ARTIFACT_VIEWERS.length - 1]
  );
}
