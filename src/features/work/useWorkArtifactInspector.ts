import { useEffect, useMemo, useState } from "react";
import { ipc } from "@/shared/api/ipcClient";
import type { ArtifactPreview, WorkArtifact, WorkUnit } from "@/shared/types/domain";

export interface WorkArtifactInspectorState {
  selectedCheckpointId: string;
  setSelectedCheckpointId: (id: string) => void;
  displayedArtifacts: WorkArtifact[];
  selectedArtifactPath: string | null;
  setSelectedArtifactPath: (path: string | null) => void;
  preview: ArtifactPreview | null;
  loadingPreview: boolean;
  resetSelection: () => void;
}

/**
 * Manages checkpoint round selection, historical checkpoint artifact lookup, active artifact
 * selection, and IPC artifact preview loading for the active WorkUnit.
 */
export function useWorkArtifactInspector(
  orderId: string | null,
  activeUnit: WorkUnit | null
): WorkArtifactInspectorState {
  const [selectedCheckpointId, setSelectedCheckpointId] = useState<string>("");
  const [checkpointArtifacts, setCheckpointArtifacts] = useState<WorkArtifact[] | null>(null);
  const [selectedArtifactPath, setSelectedArtifactPath] = useState<string | null>(null);
  const [preview, setPreview] = useState<ArtifactPreview | null>(null);
  const [loadingPreview, setLoadingPreview] = useState(false);

  const resetSelection = () => {
    setSelectedArtifactPath(null);
    setPreview(null);
  };

  // Sync latest checkpoint whenever activeUnit updates.
  useEffect(() => {
    if (!activeUnit) {
      setSelectedCheckpointId("");
      setCheckpointArtifacts(null);
      return;
    }
    const latestCp = activeUnit.checkpoints[activeUnit.checkpoints.length - 1];
    setSelectedCheckpointId(latestCp?.id || "");
    setCheckpointArtifacts(null);
  }, [activeUnit?.id, activeUnit?.checkpoints.length]);

  // Load artifacts for a historical checkpoint if user picked an earlier round.
  useEffect(() => {
    if (!activeUnit || !selectedCheckpointId) {
      setCheckpointArtifacts(null);
      return;
    }
    if (!activeUnit.checkpoints.some((c) => c.id === selectedCheckpointId)) {
      setCheckpointArtifacts(null);
      return;
    }
    const latestCp = activeUnit.checkpoints[activeUnit.checkpoints.length - 1];
    if (latestCp && selectedCheckpointId === latestCp.id) {
      setCheckpointArtifacts(null);
      return;
    }
    let cancelled = false;
    void ipc
      .listCheckpointArtifacts(selectedCheckpointId)
      .then((list) => {
        if (!cancelled) setCheckpointArtifacts(list);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [activeUnit, selectedCheckpointId]);

  const displayedArtifacts = useMemo(() => {
    if (checkpointArtifacts) return checkpointArtifacts;
    return activeUnit?.latest_artifacts || [];
  }, [checkpointArtifacts, activeUnit]);

  // Auto-select first artifact when list loads.
  useEffect(() => {
    if (displayedArtifacts.length === 0) {
      setSelectedArtifactPath(null);
      setPreview(null);
      return;
    }
    if (
      !selectedArtifactPath ||
      !displayedArtifacts.some((a) => a.relative_path === selectedArtifactPath)
    ) {
      setSelectedArtifactPath(displayedArtifacts[0].relative_path);
    }
  }, [displayedArtifacts, selectedArtifactPath]);

  // Fetch preview for selected artifact.
  useEffect(() => {
    if (!orderId || !activeUnit || !selectedArtifactPath) {
      setPreview(null);
      return;
    }
    const validCheckpointId =
      selectedCheckpointId && activeUnit.checkpoints.some((c) => c.id === selectedCheckpointId)
        ? selectedCheckpointId
        : null;
    let cancelled = false;
    setLoadingPreview(true);
    void ipc
      .readWorkArtifactPreview(orderId, activeUnit.id, selectedArtifactPath, validCheckpointId)
      .then((res) => {
        if (!cancelled) setPreview(res);
      })
      .catch(() => {
        if (!cancelled) setPreview(null);
      })
      .finally(() => {
        if (!cancelled) setLoadingPreview(false);
      });
    return () => {
      cancelled = true;
    };
  }, [orderId, activeUnit?.id, selectedArtifactPath, selectedCheckpointId]);

  return {
    selectedCheckpointId,
    setSelectedCheckpointId,
    displayedArtifacts,
    selectedArtifactPath,
    setSelectedArtifactPath,
    preview,
    loadingPreview,
    resetSelection,
  };
}
