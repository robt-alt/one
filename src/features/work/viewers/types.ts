import type React from "react";
import type { ArtifactPreview } from "@/shared/types/domain";

export interface ArtifactViewerProps {
  preview: ArtifactPreview;
  /** Working directory for resolving relative links inside rendered artifacts (e.g. Markdown). */
  baseCwd?: string;
  onAnnotate?: (quote: string) => void;
  onOpenExternal?: () => void;
}

/**
 * Open-Closed plugin contract for rendering any work artifact inside the Delivery Inspector.
 * Adding future viewers (3D GLB canvas, CSV table diff, PDF viewer) only requires adding one
 * file under `viewers/` and registering it in `registry.ts`.
 */
export interface ArtifactViewerPlugin {
  id: string;
  supports: (artifactKind: string) => boolean;
  Component: React.FC<ArtifactViewerProps>;
}
