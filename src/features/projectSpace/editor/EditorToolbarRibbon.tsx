import { useEffect, useRef, useState } from "react";
import type React from "react";
import type { Editor } from "@tiptap/core";
import { useTranslation } from "react-i18next";
import { useClickOutside } from "@/shared/hooks/useDismissibleLayer";
import { EDITOR_BLOCK_PLUGINS } from "./blockRegistry";
import type { BlockInsertGroup } from "./types";

interface EditorToolbarRibbonProps {
  editor: Editor | null;
  compact?: boolean;
}

const INSERT_GROUPS: BlockInsertGroup[] = ["basic", "list", "advanced"];

/**
 * Yuque-inspired slim full-width formatting ribbon fixed above the writing canvas.
 * Includes a registry-driven "+ Insert" block menu so future Table / Mermaid /
 * Drawing plugins surface automatically without modifying this toolbar.
 */
export const EditorToolbarRibbon: React.FC<EditorToolbarRibbonProps> = ({
  editor,
  compact = false,
}) => {
  const { t } = useTranslation(["projectSpace", "common"]);
  const [, setTick] = useState(0);
  const [insertOpen, setInsertOpen] = useState(false);
  const [headingOpen, setHeadingOpen] = useState(false);
  const insertRef = useRef<HTMLDivElement>(null);
  const headingRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!editor) return;
    const bump = () => setTick((v) => v + 1);
    editor.on("selectionUpdate", bump);
    editor.on("transaction", bump);
    return () => {
      editor.off("selectionUpdate", bump);
      editor.off("transaction", bump);
    };
  }, [editor]);

  useClickOutside(insertRef, insertOpen, () => setInsertOpen(false));
  useClickOutside(headingRef, headingOpen, () => setHeadingOpen(false));

  if (!editor) return null;

  const currentHeadingLabel = editor.isActive("heading", { level: 1 })
    ? t("projectSpace:editor.heading1Short")
    : editor.isActive("heading", { level: 2 })
      ? t("projectSpace:editor.heading2Short")
      : editor.isActive("heading", { level: 3 })
        ? t("projectSpace:editor.heading3Short")
        : t("projectSpace:editor.paragraphShort");

  return (
    <div className={`pdoc-ribbon ${compact ? "is-compact" : ""}`} role="toolbar">
      <div className="pdoc-ribbon-inner">
        <div className="pdoc-ribbon-menu-wrap" ref={insertRef}>
          <button
            type="button"
            className={`pdoc-insert-btn ${insertOpen ? "is-open" : ""}`}
            title={t("projectSpace:editor.insertBlockTip")}
            onMouseDown={(e) => e.preventDefault()}
            onClick={() => {
              setHeadingOpen(false);
              setInsertOpen((v) => !v);
            }}
          >
            <svg viewBox="0 0 16 16" width="13" height="13" fill="none" stroke="currentColor" strokeWidth="2.1" strokeLinecap="round">
              <line x1="8" y1="3" x2="8" y2="13" />
              <line x1="3" y1="8" x2="13" y2="8" />
            </svg>
          </button>

          {insertOpen && (
            <div className="pdoc-insert-popover">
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
                        className={`pdoc-insert-item ${plugin.isActive?.(editor) ? "active" : ""}`}
                        onMouseDown={(e) => e.preventDefault()}
                        onClick={() => {
                          plugin.run(editor);
                          setInsertOpen(false);
                        }}
                      >
                        <span className="pdoc-insert-glyph">{plugin.glyph}</span>
                        <span className="pdoc-insert-text">
                          <span className="pdoc-insert-label">
                            {t(plugin.labelKey as never)}
                          </span>
                          {plugin.descKey && (
                            <span className="pdoc-insert-desc">
                              {t(plugin.descKey as never)}
                            </span>
                          )}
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

        <span className="pdoc-ribbon-sep" aria-hidden="true" />

        <button
          type="button"
          className="pdoc-tool-btn"
          title={t("projectSpace:editor.undo")}
          disabled={!editor.can().undo()}
          onMouseDown={(e) => e.preventDefault()}
          onClick={() => editor.chain().focus().undo().run()}
        >
          <svg viewBox="0 0 24 24" width="14" height="14" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
            <polyline points="9 14 4 9 9 4" />
            <path d="M20 20v-7a4 4 0 0 0-4-4H4" />
          </svg>
        </button>
        <button
          type="button"
          className="pdoc-tool-btn"
          title={t("projectSpace:editor.redo")}
          disabled={!editor.can().redo()}
          onMouseDown={(e) => e.preventDefault()}
          onClick={() => editor.chain().focus().redo().run()}
        >
          <svg viewBox="0 0 24 24" width="14" height="14" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
            <polyline points="15 14 20 9 15 4" />
            <path d="M4 20v-7a4 4 0 0 1 4-4h12" />
          </svg>
        </button>

        <span className="pdoc-ribbon-sep" aria-hidden="true" />

        <div className="pdoc-ribbon-menu-wrap" ref={headingRef}>
          <button
            type="button"
            className={`pdoc-heading-trigger ${headingOpen ? "is-open" : ""}`}
            onMouseDown={(e) => e.preventDefault()}
            onClick={() => {
              setInsertOpen(false);
              setHeadingOpen((v) => !v);
            }}
          >
            <span>{currentHeadingLabel}</span>
            <span className="pdoc-prop-caret">▾</span>
          </button>

          {headingOpen && (
            <div className="pdoc-heading-popover">
              <button
                type="button"
                className={`pdoc-heading-opt ${editor.isActive("paragraph") ? "active" : ""}`}
                onMouseDown={(e) => e.preventDefault()}
                onClick={() => {
                  editor.chain().focus().setParagraph().run();
                  setHeadingOpen(false);
                }}
              >
                <span className="pdoc-heading-opt-p">{t("projectSpace:editor.paragraphShort")}</span>
              </button>
              {([1, 2, 3] as const).map((lvl) => (
                <button
                  key={lvl}
                  type="button"
                  className={`pdoc-heading-opt ${editor.isActive("heading", { level: lvl }) ? "active" : ""}`}
                  onMouseDown={(e) => e.preventDefault()}
                  onClick={() => {
                    editor.chain().focus().toggleHeading({ level: lvl }).run();
                    setHeadingOpen(false);
                  }}
                >
                  <span className={`pdoc-heading-opt-h${lvl}`}>
                    {t(`projectSpace:editor.heading${lvl}Short` as never)}
                  </span>
                  <span className="pdoc-insert-kbd">{"#".repeat(lvl)}</span>
                </button>
              ))}
            </div>
          )}
        </div>

        <span className="pdoc-ribbon-sep" aria-hidden="true" />

        <button
          type="button"
          className={`pdoc-tool-btn ${editor.isActive("bold") ? "active" : ""}`}
          title={t("projectSpace:editor.bold")}
          onMouseDown={(e) => e.preventDefault()}
          onClick={() => editor.chain().focus().toggleBold().run()}
        >
          <strong>B</strong>
        </button>
        <button
          type="button"
          className={`pdoc-tool-btn ${editor.isActive("italic") ? "active" : ""}`}
          title={t("projectSpace:editor.italic")}
          onMouseDown={(e) => e.preventDefault()}
          onClick={() => editor.chain().focus().toggleItalic().run()}
        >
          <em>I</em>
        </button>
        <button
          type="button"
          className={`pdoc-tool-btn ${editor.isActive("strike") ? "active" : ""}`}
          title={t("projectSpace:editor.strike")}
          onMouseDown={(e) => e.preventDefault()}
          onClick={() => editor.chain().focus().toggleStrike().run()}
        >
          <span style={{ textDecoration: "line-through" }}>S</span>
        </button>
        <button
          type="button"
          className={`pdoc-tool-btn ${editor.isActive("code") ? "active" : ""}`}
          title={t("projectSpace:editor.inlineCode")}
          onMouseDown={(e) => e.preventDefault()}
          onClick={() => editor.chain().focus().toggleCode().run()}
        >
          <code>&lt;/&gt;</code>
        </button>

        <span className="pdoc-ribbon-sep" aria-hidden="true" />

        <button
          type="button"
          className={`pdoc-tool-btn ${editor.isActive("bulletList") ? "active" : ""}`}
          title={t("projectSpace:editor.blocks.bulletList")}
          onMouseDown={(e) => e.preventDefault()}
          onClick={() => editor.chain().focus().toggleBulletList().run()}
        >
          <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round">
            <line x1="9" y1="6" x2="20" y2="6" />
            <line x1="9" y1="12" x2="20" y2="12" />
            <line x1="9" y1="18" x2="20" y2="18" />
            <circle cx="4.5" cy="6" r="1.2" fill="currentColor" stroke="none" />
            <circle cx="4.5" cy="12" r="1.2" fill="currentColor" stroke="none" />
            <circle cx="4.5" cy="18" r="1.2" fill="currentColor" stroke="none" />
          </svg>
        </button>
        <button
          type="button"
          className={`pdoc-tool-btn ${editor.isActive("orderedList") ? "active" : ""}`}
          title={t("projectSpace:editor.blocks.orderedList")}
          onMouseDown={(e) => e.preventDefault()}
          onClick={() => editor.chain().focus().toggleOrderedList().run()}
        >
          <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
            <line x1="10" y1="6" x2="20" y2="6" />
            <line x1="10" y1="12" x2="20" y2="12" />
            <line x1="10" y1="18" x2="20" y2="18" />
            <path d="M4 6h1.5v4" />
            <path d="M4 10h3" />
            <path d="M4 15.5c0-.8.6-1.5 1.5-1.5s1.5.6 1.5 1.3c0 .6-.4 1-1 1.4L4 19h3" />
          </svg>
        </button>
        <button
          type="button"
          className={`pdoc-tool-btn ${editor.isActive("taskList") ? "active" : ""}`}
          title={t("projectSpace:editor.blocks.taskList")}
          onMouseDown={(e) => e.preventDefault()}
          onClick={() => editor.chain().focus().toggleTaskList().run()}
        >
          <svg viewBox="0 0 24 24" width="14" height="14" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
            <rect x="3" y="4" width="18" height="16" rx="3" />
            <polyline points="8 12 11 15 16 9" />
          </svg>
        </button>

        {!compact && <span className="pdoc-ribbon-sep" aria-hidden="true" />}

        <button
          type="button"
          className={`pdoc-tool-btn ${editor.isActive("callout") ? "active" : ""}`}
          title={t("projectSpace:editor.blocks.callout")}
          onMouseDown={(e) => e.preventDefault()}
          onClick={() => {
            if (editor.isActive("callout")) {
              editor.chain().focus().lift("callout").run();
            } else {
              editor.chain().focus().wrapIn("callout", { tone: "info" }).run();
            }
          }}
        >
          <svg viewBox="0 0 24 24" width="14" height="14" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
            <path d="M9 18h6" />
            <path d="M10 22h4" />
            <path d="M12 2a7 7 0 0 0-4 12.7c.7.6 1 1.4 1 2.3h6c0-.9.3-1.7 1-2.3A7 7 0 0 0 12 2z" />
          </svg>
        </button>
        <button
          type="button"
          className={`pdoc-tool-btn ${editor.isActive("blockquote") ? "active" : ""}`}
          title={t("projectSpace:editor.blocks.blockquote")}
          onMouseDown={(e) => e.preventDefault()}
          onClick={() => editor.chain().focus().toggleBlockquote().run()}
        >
          <svg viewBox="0 0 24 24" width="14" height="14" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
            <path d="M3 21c3 0 7-1 7-8V5c0-1.25-.756-2.017-2-2H4c-1.25 0-2 .75-2 1.972V11c0 1.25.75 2 2 2 1 0 1 0 1 1v1c0 1-1 2-2 2s-1 .008-1 1.031V20c0 1 0 1 1 1z" />
            <path d="M15 21c3 0 7-1 7-8V5c0-1.25-.757-2.017-2-2h-4c-1.25 0-2 .75-2 1.972V11c0 1.25.75 2 2 2h.75c0 2.25.25 4-2.75 4v3c0 1 0 1 1 1z" />
          </svg>
        </button>
        <button
          type="button"
          className={`pdoc-tool-btn ${editor.isActive("codeBlock") ? "active" : ""}`}
          title={t("projectSpace:editor.blocks.codeBlock")}
          onMouseDown={(e) => e.preventDefault()}
          onClick={() => editor.chain().focus().toggleCodeBlock().run()}
        >
          <code>{"{ }"}</code>
        </button>
        <button
          type="button"
          className="pdoc-tool-btn"
          title={t("projectSpace:editor.blocks.divider")}
          onMouseDown={(e) => e.preventDefault()}
          onClick={() => editor.chain().focus().setHorizontalRule().run()}
        >
          —
        </button>
      </div>
    </div>
  );
};
