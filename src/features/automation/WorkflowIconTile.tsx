import type React from "react";
import type { WorkflowIconKind } from "@/shared/types/domain";
import {
  BranchIcon,
  FileTextIcon,
  SparkIcon,
  WorkflowFlowIcon,
} from "@/shared/ui/Icons";

interface WorkflowIconTileProps {
  kind: WorkflowIconKind;
  size?: "md" | "sm";
}

export const WorkflowIconTile: React.FC<WorkflowIconTileProps> = ({ kind, size = "md" }) => {
  const iconSize = size === "sm" ? 14 : 16;

  return (
    <span className={`auto-icon-tile is-${kind} is-${size}`} aria-hidden="true">
      {kind === "report" ? (
        <FileTextIcon size={iconSize} />
      ) : kind === "3d" ? (
        <svg viewBox="0 0 20 20" width={iconSize} height={iconSize} fill="none" stroke="currentColor" strokeWidth="1.7">
          <rect x="3.5" y="3.5" width="13" height="13" rx="3" />
          <circle cx="10" cy="10" r="2.6" fill="currentColor" stroke="none" />
        </svg>
      ) : kind === "git" ? (
        <BranchIcon size={iconSize} />
      ) : kind === "spark" ? (
        <SparkIcon size={iconSize} />
      ) : (
        <WorkflowFlowIcon size={iconSize} />
      )}
    </span>
  );
};
