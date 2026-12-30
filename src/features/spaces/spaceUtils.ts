import type { Space } from "@/shared/types/domain";
import { DEFAULT_SPACE_ID } from "@/shared/types/domain";

export function getSpaceMonogram(
  space: Pick<Space, "id" | "name" | "icon" | "is_default"> | null | undefined,
  displayName?: string
): string {
  if (!space) return "O";
  const icon = (space.icon || "").trim();
  if (icon) return icon;
  const trimmed = (displayName ?? space.name ?? "").trim();
  if (!trimmed) return "O";
  const first = Array.from(trimmed)[0] || "O";
  return /[a-z]/.test(first) ? first.toUpperCase() : first;
}

export function getSpaceBadgeColor(space: Pick<Space, "color"> | null | undefined): string {
  const c = (space?.color || "").trim();
  return c || "#111318";
}

export function getSpaceDisplayName(
  space: Pick<Space, "id" | "name" | "is_default"> | null | undefined,
  defaultLabel: string
): string {
  if (!space) return defaultLabel;
  const trimmed = (space.name || "").trim();
  if (!trimmed) return defaultLabel;
  if ((space.is_default || space.id === DEFAULT_SPACE_ID) && trimmed === "默认工作空间") {
    return defaultLabel;
  }
  return trimmed;
}
