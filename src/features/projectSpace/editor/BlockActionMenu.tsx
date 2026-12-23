import type React from "react";
import { createPortal } from "react-dom";
import type { Editor } from "@tiptap/core";
import { useTranslation } from "react-i18next";
import { EDITOR_BLOCK_PLUGINS } from "./blockRegistry";
import type { BlockTurnIntoKind, ResolvedBlockTarget } from "./blockDomResolver";
import type { BlockInsertGroup, EditorBlockPlugin } from "./types";

const INSERT_GROUPS: BlockInsertGroup[] = ["basic", "list", "advanced"];

export type BlockActionSubmenu = "turnInto" | "indent" | "insertBelow" | null;

export interface BlockActionMenuProps {
  editor: Editor;
  hovered: ResolvedBlockTarget;
  menuRef: React.RefObject<HTMLDivElement | null>;
  menuPos: { top: number; left: number; flipSubLeft: boolean };
  compact: boolean;
  openSub: BlockActionSubmenu;
  onSetOpenSub: React.Dispatch<React.SetStateAction<BlockActionSubmenu>>;
  onTurnInto: (kind: BlockTurnIntoKind) => void;
  onDelete: () => void;
  onCopy: () => void;
  onCut: () => void;
  onIndent: (dir: "in" | "out") => void;
  onInsertBelow: (plugin: EditorBlockPlugin) => void;
}

export const BlockActionMenu: React.FC<BlockActionMenuProps> = ({
  editor,
  hovered,
  menuRef,
  menuPos,
  compact,
  openSub,
  onSetOpenSub,
  onTurnInto,
  onDelete,
  onCopy,
  onCut,
  onIndent,
  onInsertBelow,
}) => {
  const { t } = useTranslation(["projectSpace", "common"]);
  const nodeName = hovered.node.type.name;
  const headingLevel = nodeName === "heading" ? Number(hovered.node.attrs?.level) : 0;
  const menuClassName = `pdoc-block-menu ${menuPos.flipSubLeft ? "flip-sub-left" : ""} ${compact ? "is-compact" : ""}`;

  return createPortal(
    <div
      ref={menuRef}
      className={menuClassName}
      style={{
        top: menuPos.top,
        left: menuPos.left,
      }}
      onMouseDown={(e) => e.preventDefault()}
    >
      {!hovered.node.isAtom && (
        <div className="pdoc-bm-sub-wrap" onMouseEnter={() => onSetOpenSub("turnInto")}>
          <button
            type="button"
            className={`pdoc-bm-item ${openSub === "turnInto" ? "is-hover" : ""}`}
            onClick={() => onSetOpenSub((s) => (s === "turnInto" ? null : "turnInto"))}
          >
            <span className="pdoc-bm-icon">
              <svg
                viewBox="0 0 24 24"
                width="14"
                height="14"
                fill="none"
                stroke="currentColor"
                strokeWidth="2"
                strokeLinecap="round"
                strokeLinejoin="round"
              >
                <polyline points="17 1 21 5 17 9" />
                <path d="M3 11V9a4 4 0 0 1 4-4h14" />
                <polyline points="7 23 3 19 7 15" />
                <path d="M21 13v2a4 4 0 0 1-4 4H3" />
              </svg>
            </span>
            <span className="pdoc-bm-label">{t("projectSpace:editor.blockMenu.turnInto")}</span>
            <span className="pdoc-bm-arrow">›</span>
          </button>

          {openSub === "turnInto" && (
            <div className="pdoc-bm-subpanel is-grid">
              <div className="pdoc-bm-pill-row">
                {([1, 2, 3, 4] as const).map((lvl) => (
                  <button
                    key={lvl}
                    type="button"
                    className={`pdoc-bm-pill ${headingLevel === lvl ? "active" : ""}`}
                    onClick={() => onTurnInto(`h${lvl}` as "h1" | "h2" | "h3" | "h4")}
                  >
                    H{lvl}
                  </button>
                ))}
              </div>

              <div className="pdoc-bm-pill-row">
                <button
                  type="button"
                  className={`pdoc-bm-pill ${nodeName === "paragraph" && !hovered.isListItem ? "active" : ""}`}
                  title={t("projectSpace:editor.paragraphShort")}
                  onClick={() => onTurnInto("paragraph")}
                >
                  T
                </button>
                <button
                  type="button"
                  className={`pdoc-bm-pill ${hovered.listItemType === "listItem" && editor.isActive("orderedList") ? "active" : ""}`}
                  title={t("projectSpace:editor.blocks.orderedList")}
                  onClick={() => onTurnInto("orderedList")}
                >
                  1.
                </button>
                <button
                  type="button"
                  className={`pdoc-bm-pill ${hovered.listItemType === "listItem" && editor.isActive("bulletList") ? "active" : ""}`}
                  title={t("projectSpace:editor.blocks.bulletList")}
                  onClick={() => onTurnInto("bulletList")}
                >
                  •
                </button>
                <button
                  type="button"
                  className={`pdoc-bm-pill ${hovered.listItemType === "taskItem" ? "active" : ""}`}
                  title={t("projectSpace:editor.blocks.taskList")}
                  onClick={() => onTurnInto("taskList")}
                >
                  ☑
                </button>
                <button
                  type="button"
                  className={`pdoc-bm-pill ${nodeName === "codeBlock" ? "active" : ""}`}
                  title={t("projectSpace:editor.blocks.codeBlock")}
                  onClick={() => onTurnInto("codeBlock")}
                >
                  <code>{"{ }"}</code>
                </button>
              </div>

              <div className="pdoc-bm-card-grid">
                <button
                  type="button"
                  className={`pdoc-bm-card ${nodeName === "callout" ? "active" : ""}`}
                  onClick={() => onTurnInto("callout")}
                >
                  <span className="pdoc-bm-card-badge is-callout">💡</span>
                  <span>{t("projectSpace:editor.blocks.callout")}</span>
                </button>
                <button
                  type="button"
                  className={`pdoc-bm-card ${nodeName === "blockquote" ? "active" : ""}`}
                  onClick={() => onTurnInto("blockquote")}
                >
                  <span className="pdoc-bm-card-badge">❝</span>
                  <span>{t("projectSpace:editor.blocks.blockquote")}</span>
                </button>
              </div>
            </div>
          )}
        </div>
      )}

      {!hovered.node.isAtom && <div className="pdoc-bm-divider" />}

      <button
        type="button"
        className="pdoc-bm-item is-danger"
        onMouseEnter={() => onSetOpenSub(null)}
        onClick={onDelete}
      >
        <span className="pdoc-bm-icon">
          <svg
            viewBox="0 0 24 24"
            width="14"
            height="14"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.9"
            strokeLinecap="round"
            strokeLinejoin="round"
          >
            <polyline points="3 6 5 6 21 6" />
            <path d="M19 6l-1 14a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2L5 6" />
            <path d="M10 11v6M14 11v6M9 6V4a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v2" />
          </svg>
        </span>
        <span className="pdoc-bm-label">{t("common:actions.delete")}</span>
      </button>

      <button
        type="button"
        className="pdoc-bm-item"
        onMouseEnter={() => onSetOpenSub(null)}
        onClick={onCopy}
      >
        <span className="pdoc-bm-icon">
          <svg
            viewBox="0 0 24 24"
            width="14"
            height="14"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.9"
            strokeLinecap="round"
            strokeLinejoin="round"
          >
            <rect x="9" y="9" width="13" height="13" rx="2" />
            <path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1" />
          </svg>
        </span>
        <span className="pdoc-bm-label">{t("projectSpace:editor.blockMenu.copy")}</span>
      </button>

      <button
        type="button"
        className="pdoc-bm-item"
        onMouseEnter={() => onSetOpenSub(null)}
        onClick={onCut}
      >
        <span className="pdoc-bm-icon">
          <svg
            viewBox="0 0 24 24"
            width="14"
            height="14"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.9"
            strokeLinecap="round"
            strokeLinejoin="round"
          >
            <circle cx="6" cy="6" r="3" />
            <circle cx="6" cy="18" r="3" />
            <line x1="20" y1="4" x2="8.12" y2="15.88" />
            <line x1="14.47" y1="14.48" x2="20" y2="20" />
            <line x1="8.12" y1="8.12" x2="12" y2="12" />
          </svg>
        </span>
        <span className="pdoc-bm-label">{t("projectSpace:editor.blockMenu.cut")}</span>
      </button>

      {hovered.isListItem && (
        <>
          <div className="pdoc-bm-divider" />
          <div className="pdoc-bm-sub-wrap" onMouseEnter={() => onSetOpenSub("indent")}>
            <button
              type="button"
              className={`pdoc-bm-item ${openSub === "indent" ? "is-hover" : ""}`}
              onClick={() => onSetOpenSub((s) => (s === "indent" ? null : "indent"))}
            >
              <span className="pdoc-bm-icon">⇥</span>
              <span className="pdoc-bm-label">{t("projectSpace:editor.blockMenu.indent")}</span>
              <span className="pdoc-bm-arrow">›</span>
            </button>
            {openSub === "indent" && (
              <div className="pdoc-bm-subpanel">
                <button
                  type="button"
                  className="pdoc-bm-item"
                  onClick={() => onIndent("in")}
                >
                  <span className="pdoc-bm-icon">→</span>
                  <span className="pdoc-bm-label">{t("projectSpace:editor.blockMenu.indentIn")}</span>
                </button>
                <button
                  type="button"
                  className="pdoc-bm-item"
                  onClick={() => onIndent("out")}
                >
                  <span className="pdoc-bm-icon">←</span>
                  <span className="pdoc-bm-label">{t("projectSpace:editor.blockMenu.indentOut")}</span>
                </button>
              </div>
            )}
          </div>
        </>
      )}

      <div className="pdoc-bm-divider" />

      <div className="pdoc-bm-sub-wrap" onMouseEnter={() => onSetOpenSub("insertBelow")}>
        <button
          type="button"
          className={`pdoc-bm-item ${openSub === "insertBelow" ? "is-hover" : ""}`}
          onClick={() => onSetOpenSub((s) => (s === "insertBelow" ? null : "insertBelow"))}
        >
          <span className="pdoc-bm-icon">＋</span>
          <span className="pdoc-bm-label">{t("projectSpace:editor.blockMenu.insertBelow")}</span>
          <span className="pdoc-bm-arrow">›</span>
        </button>

        {openSub === "insertBelow" && (
          <div className="pdoc-bm-subpanel is-insert">
            {INSERT_GROUPS.map((group) => {
              const items = EDITOR_BLOCK_PLUGINS.filter((p) => p.group === group);
              if (items.length === 0) return null;
              return (
                <div key={group} className="pdoc-insert-group">
                  <div className="pdoc-insert-group-title">
                    {t(`projectSpace:editor.groups.${group}` as never)}
                  </div>
                  {items.map((plugin) => (
                    <button
                      key={plugin.id}
                      type="button"
                      className="pdoc-insert-item"
                      onClick={() => onInsertBelow(plugin)}
                    >
                      <span className="pdoc-insert-glyph">{plugin.glyph}</span>
                      <span className="pdoc-insert-text">
                        <span className="pdoc-insert-label">{t(plugin.labelKey as never)}</span>
                      </span>
                      {plugin.shortcut && (
                        <span className="pdoc-insert-kbd">{plugin.shortcut}</span>
                      )}
                    </button>
                  ))}
                </div>
              );
            })}
          </div>
        )}
      </div>
    </div>,
    document.body
  );
};
