import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import type { Editor } from "@tiptap/core";
import { useTranslation } from "react-i18next";
import { useAppStore } from "@/app/store";
import { useDismissibleLayer } from "@/shared/hooks/useDismissibleLayer";
import { copyTextToClipboard } from "@/shared/utils/clipboard";
import { BlockActionMenu, type BlockActionSubmenu } from "./BlockActionMenu";
import {
  applyBlockTurnInto,
  computeBlockDropTarget,
  deleteResolvedBlock,
  findHoverBlockElement,
  indentResolvedListItem,
  insertBlockBelow,
  reorderResolvedBlock,
  resolveBlockFromDom,
  serializeBlockMarkdown,
  type BlockTurnIntoKind,
  type DropTargetState,
  type ResolvedBlockTarget,
} from "./blockDomResolver";
import { buildBlockSerializerMap } from "./blockRegistry";
import type { EditorBlockPlugin } from "./types";

interface BlockHandleOverlayProps {
  editor: Editor | null;
  containerRef: React.RefObject<HTMLDivElement | null>;
  compact?: boolean;
}

/**
 * Yuque / Notion-inspired per-block left gutter handle (`⋮⋮`) coordinating hover resolution,
 * pointer-based sibling drag reordering (WKWebView-safe), and the floating `BlockActionMenu`.
 */
export const BlockHandleOverlay: React.FC<BlockHandleOverlayProps> = ({
  editor,
  containerRef,
  compact = false,
}) => {
  const { t } = useTranslation(["projectSpace", "common"]);
  const toast = useAppStore((s) => s.toast);
  const serializers = useMemo(() => buildBlockSerializerMap(), []);

  const [hovered, setHovered] = useState<ResolvedBlockTarget | null>(null);
  const [handleHovering, setHandleHovering] = useState(false);
  const [menuOpen, setMenuOpen] = useState(false);
  const [menuPos, setMenuPos] = useState<{ top: number; left: number; flipSubLeft: boolean } | null>(
    null
  );
  const [openSub, setOpenSub] = useState<BlockActionSubmenu>(null);
  const [dropTarget, setDropTarget] = useState<DropTargetState | null>(null);

  const menuRef = useRef<HTMLDivElement>(null);
  const handleBtnRef = useRef<HTMLButtonElement>(null);
  const draggingRef = useRef<{
    active: boolean;
    startY: number;
    target: ResolvedBlockTarget;
    latestDrop: DropTargetState | null;
  } | null>(null);

  const closeMenu = useCallback(() => {
    setMenuOpen(false);
    setMenuPos(null);
    setOpenSub(null);
    setHandleHovering(false);
  }, []);

  const openMenuAtHandle = useCallback(() => {
    const btn = handleBtnRef.current;
    if (!btn) return;
    const rect = btn.getBoundingClientRect();
    const menuWidth = 176;
    const estHeight = 250;
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const left = Math.max(8, Math.min(rect.left, vw - menuWidth - 8));
    const top =
      rect.bottom + 6 + estHeight > vh && rect.top - estHeight > 12
        ? Math.max(12, rect.top - estHeight - 6)
        : Math.min(vh - 60, rect.bottom + 6);
    const flipSubLeft = left + menuWidth + 260 > vw;
    setMenuPos({ top, left, flipSubLeft });
    setMenuOpen(true);
    setOpenSub(null);
  }, []);

  // Track hovered block across the writing paper (including left gutter bridge).
  useEffect(() => {
    if (!editor) {
      setHovered(null);
      return;
    }
    const container = containerRef.current;
    if (!container) return;

    const onMouseMove = (e: MouseEvent) => {
      if (menuOpen || draggingRef.current?.active) return;
      const pmRoot = container.querySelector<HTMLElement>(".pdoc-prosemirror");
      if (!pmRoot) return;

      const rawTarget = e.target as HTMLElement | null;
      if (rawTarget && (handleBtnRef.current?.contains(rawTarget) || menuRef.current?.contains(rawTarget))) {
        return;
      }

      let candidate = findHoverBlockElement(rawTarget, pmRoot);

      // Left gutter bridge: when cursor sits 0..44px left of prose, probe the block on the same row.
      if (!candidate) {
        const pmRect = pmRoot.getBoundingClientRect();
        if (
          e.clientY >= pmRect.top &&
          e.clientY <= pmRect.bottom &&
          e.clientX >= pmRect.left - 44 &&
          e.clientX <= pmRect.right
        ) {
          const probeX = Math.min(pmRect.right - 8, pmRect.left + 20);
          const probed = document.elementFromPoint(probeX, e.clientY) as HTMLElement | null;
          candidate = findHoverBlockElement(probed, pmRoot);
        }
      }

      if (!candidate) return;
      const resolved = resolveBlockFromDom(editor, candidate, container, pmRoot);
      if (resolved) {
        setHovered((prev) =>
          prev &&
          prev.pos === resolved.pos &&
          Math.abs(prev.handleTop - resolved.handleTop) < 1 &&
          Math.abs(prev.rect.height - resolved.rect.height) < 1
            ? prev
            : resolved
        );
      }
    };

    const onMouseLeave = () => {
      if (!menuOpen && !draggingRef.current?.active) {
        setHovered(null);
        setHandleHovering(false);
      }
    };

    container.addEventListener("mousemove", onMouseMove);
    container.addEventListener("mouseleave", onMouseLeave);
    return () => {
      container.removeEventListener("mousemove", onMouseMove);
      container.removeEventListener("mouseleave", onMouseLeave);
    };
  }, [editor, containerRef, compact, menuOpen]);

  useDismissibleLayer([menuRef, handleBtnRef], menuOpen, closeMenu);

  useEffect(() => {
    if (!menuOpen) return;
    const onScroll = (e: Event) => {
      const target = e.target as Node | null;
      if (target && menuRef.current?.contains(target)) return;
      closeMenu();
    };
    window.addEventListener("scroll", onScroll, true);
    return () => {
      window.removeEventListener("scroll", onScroll, true);
    };
  }, [menuOpen, closeMenu]);

  const handleTurnInto = (kind: BlockTurnIntoKind) => {
    if (!editor || !hovered) return;
    applyBlockTurnInto(editor, hovered, kind);
    closeMenu();
    setHovered(null);
  };

  const handleDeleteBlock = () => {
    if (!editor || !hovered) return;
    deleteResolvedBlock(editor, hovered);
    closeMenu();
    setHovered(null);
  };

  const handleCopyBlock = async () => {
    if (!hovered) return;
    const md = serializeBlockMarkdown(hovered, serializers);
    if (await copyTextToClipboard(md)) {
      toast(t("projectSpace:editor.blockMenu.copied"));
    }
    closeMenu();
  };

  const handleCutBlock = async () => {
    if (!hovered) return;
    const md = serializeBlockMarkdown(hovered, serializers);
    if (await copyTextToClipboard(md)) {
      toast(t("projectSpace:editor.blockMenu.cutDone"));
    }
    handleDeleteBlock();
  };

  const handleIndent = (dir: "in" | "out") => {
    if (!editor || !hovered) return;
    indentResolvedListItem(editor, hovered, dir);
    closeMenu();
  };

  const handleInsertBelow = (plugin: EditorBlockPlugin) => {
    if (!editor || !hovered) return;
    insertBlockBelow(editor, hovered, plugin);
    closeMenu();
    setHovered(null);
  };

  const handlePointerDown = (e: React.PointerEvent<HTMLButtonElement>) => {
    if (!editor || !hovered || e.button !== 0) return;
    e.preventDefault();
    const container = containerRef.current;
    if (!container) return;

    const targetSnapshot = hovered;
    draggingRef.current = {
      active: false,
      startY: e.clientY,
      target: targetSnapshot,
      latestDrop: null,
    };

    const onMove = (ev: PointerEvent) => {
      const drag = draggingRef.current;
      if (!drag) return;
      if (!drag.active && Math.abs(ev.clientY - drag.startY) > 5) {
        drag.active = true;
        closeMenu();
      }
      if (!drag.active) return;
      const next = computeBlockDropTarget(editor, container, targetSnapshot, ev.clientY);
      drag.latestDrop = next;
      setDropTarget(next);
    };

    const onUp = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      const drag = draggingRef.current;
      draggingRef.current = null;
      setDropTarget(null);

      if (!drag) return;
      if (!drag.active) {
        if (menuOpen) {
          closeMenu();
        } else {
          openMenuAtHandle();
        }
        return;
      }

      if (drag.latestDrop && reorderResolvedBlock(editor, drag.target, drag.latestDrop)) {
        setHovered(null);
      }
    };

    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
  };

  if (!editor || !hovered) return null;

  const showHighlight = handleHovering || menuOpen;

  return (
    <>
      {showHighlight && (
        <div
          className="pdoc-block-highlight-box"
          style={{
            top: hovered.rect.top - 2,
            left: hovered.rect.left,
            width: hovered.rect.width,
            height: hovered.rect.height + 4,
          }}
          aria-hidden="true"
        />
      )}

      {dropTarget && (
        <div
          className="pdoc-drop-line"
          style={{
            top: dropTarget.lineTop,
            left: dropTarget.lineLeft,
            width: dropTarget.lineWidth,
          }}
          aria-hidden="true"
        />
      )}

      <button
        ref={handleBtnRef}
        type="button"
        className={`pdoc-block-handle ${menuOpen ? "is-open" : ""}`}
        style={{
          top: hovered.handleTop,
          left: hovered.handleLeft,
        }}
        title={t("projectSpace:editor.blockMenu.handleTip")}
        onMouseEnter={() => setHandleHovering(true)}
        onMouseLeave={() => {
          if (!menuOpen) setHandleHovering(false);
        }}
        onPointerDown={handlePointerDown}
      >
        <svg viewBox="0 0 16 16" width="13" height="13" fill="currentColor" aria-hidden="true">
          <circle cx="5.5" cy="3.5" r="1.2" />
          <circle cx="10.5" cy="3.5" r="1.2" />
          <circle cx="5.5" cy="8" r="1.2" />
          <circle cx="10.5" cy="8" r="1.2" />
          <circle cx="5.5" cy="12.5" r="1.2" />
          <circle cx="10.5" cy="12.5" r="1.2" />
        </svg>
      </button>

      {menuOpen && menuPos && (
        <BlockActionMenu
          editor={editor}
          hovered={hovered}
          menuRef={menuRef}
          menuPos={menuPos}
          compact={compact}
          openSub={openSub}
          onSetOpenSub={setOpenSub}
          onTurnInto={handleTurnInto}
          onDelete={handleDeleteBlock}
          onCopy={() => void handleCopyBlock()}
          onCut={() => void handleCutBlock()}
          onIndent={handleIndent}
          onInsertBelow={handleInsertBelow}
        />
      )}
    </>
  );
};
