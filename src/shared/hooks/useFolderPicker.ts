import { useCallback, useState } from "react";
import { ipc } from "@/shared/api/ipcClient";

/** Unified native OS folder chooser hook (macOS Finder / Windows Explorer). */
export function useFolderPicker() {
  const [picking, setPicking] = useState(false);

  const pick = useCallback(async (initialDir?: string, title?: string): Promise<string | null> => {
    setPicking(true);
    try {
      const res = await ipc.pickFolder(initialDir, title);
      if (!res.cancelled && res.path) return res.path;
      return null;
    } finally {
      setPicking(false);
    }
  }, []);

  return { picking, pick };
}

/** Unified native OS file chooser hook (macOS Finder / Windows Explorer). */
export function useFilePicker() {
  const [picking, setPicking] = useState(false);

  const pick = useCallback(async (initialPath?: string, title?: string): Promise<string | null> => {
    setPicking(true);
    try {
      const res = await ipc.pickFile(initialPath, title);
      if (!res.cancelled && res.path) return res.path;
      return null;
    } finally {
      setPicking(false);
    }
  }, []);

  return { picking, pick };
}
