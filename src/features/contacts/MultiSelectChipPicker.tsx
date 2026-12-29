import { useCallback, useLayoutEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import { createPortal } from "react-dom";
import { useDismissibleLayer } from "@/shared/hooks/useDismissibleLayer";
import { PlusIcon, SearchIcon } from "@/shared/ui/Icons";

export interface MultiSelectChipItem {
  id: string;
  name: string;
  description?: string;
  badge?: string;
}

interface MultiSelectChipPickerProps {
  items: readonly MultiSelectChipItem[];
  selectedIds: readonly string[];
  onChangeSelected: (next: string[]) => void;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  placeholder: string;
  addBtnTip: string;
  removeTip: (name: string) => string;
  popoverTitle: string;
  searchPlaceholder: string;
  noMatchText: string;
  emptyHintText?: string;
  emptyActionLabel?: string;
  onEmptyAction?: () => void;
  clearLabel?: string;
  selectAllLabel?: string;
  alwaysShowSearch?: boolean;
  popoverWidth?: number;
  capped?: boolean;
}

const MiniCheckBox: React.FC<{ checked: boolean }> = ({ checked }) => (
  <span className={`tm-mini-check ${checked ? "is-checked" : ""}`} aria-hidden="true">
    {checked && (
      <svg width="9" height="9" viewBox="0 0 12 12" fill="none">
        <path
          d="M2.2 6.3L4.8 8.9L9.8 3.4"
          stroke="#FFFFFF"
          strokeWidth="1.9"
          strokeLinecap="round"
          strokeLinejoin="round"
        />
      </svg>
    )}
  </span>
);

/**
 * Reusable removable-chips + `+` searchable multi-select popover.
 * Scales cleanly from 2 items to 50+ Skills or MCP plugins without stretching parent forms.
 */
export const MultiSelectChipPicker: React.FC<MultiSelectChipPickerProps> = ({
  items,
  selectedIds,
  onChangeSelected,
  open,
  onOpenChange,
  placeholder,
  addBtnTip,
  removeTip,
  popoverTitle,
  searchPlaceholder,
  noMatchText,
  emptyHintText,
  emptyActionLabel,
  onEmptyAction,
  clearLabel,
  selectAllLabel,
  alwaysShowSearch = false,
  popoverWidth = 256,
  capped = false,
}) => {
  const [query, setQuery] = useState("");
  const [pos, setPos] = useState<{ top: number; left: number; openUpward: boolean } | null>(null);

  const areaRef = useRef<HTMLDivElement>(null);
  const addBtnRef = useRef<HTMLButtonElement>(null);
  const popoverRef = useRef<HTMLDivElement>(null);

  useDismissibleLayer([areaRef, popoverRef], open, () => onOpenChange(false));

  const selectedItems = useMemo(
    () =>
      selectedIds
        .map((id) => items.find((item) => item.id === id))
        .filter((item): item is MultiSelectChipItem => Boolean(item)),
    [selectedIds, items]
  );

  const filteredItems = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return items;
    return items.filter(
      (item) =>
        item.name.toLowerCase().includes(q) ||
        (item.description || "").toLowerCase().includes(q) ||
        (item.badge || "").toLowerCase().includes(q)
    );
  }, [items, query]);

  const updatePosition = useCallback(() => {
    const anchor = addBtnRef.current || areaRef.current;
    if (!anchor) return;
    const rect = anchor.getBoundingClientRect();
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const spaceBelow = vh - rect.bottom - 12;
    const openUpward = spaceBelow < 220 && rect.top > spaceBelow;
    const left = Math.max(12, Math.min(rect.right - popoverWidth, vw - popoverWidth - 12));
    const top = openUpward ? rect.top - 6 : rect.bottom + 6;
    setPos({ top, left, openUpward });
  }, [popoverWidth]);

  useLayoutEffect(() => {
    if (!open) return;
    updatePosition();
    const onResizeOrScroll = () => updatePosition();
    window.addEventListener("resize", onResizeOrScroll);
    window.addEventListener("scroll", onResizeOrScroll, true);
    return () => {
      window.removeEventListener("resize", onResizeOrScroll);
      window.removeEventListener("scroll", onResizeOrScroll, true);
    };
  }, [open, updatePosition]);

  const handleToggleOpen = () => {
    if (open) {
      onOpenChange(false);
    } else {
      setQuery("");
      updatePosition();
      onOpenChange(true);
    }
  };

  const toggleItem = (id: string) => {
    const next = selectedIds.includes(id)
      ? selectedIds.filter((x) => x !== id)
      : [...selectedIds, id];
    onChangeSelected(next);
  };

  const showSearch = alwaysShowSearch ? items.length > 0 : items.length > 4;
  const allSelected = items.length > 0 && selectedIds.length === items.length;

  return (
    <>
      <div ref={areaRef} className={`tm-skill-chips ${capped ? "is-capped" : ""}`}>
        {selectedItems.length === 0 ? (
          <button type="button" className="tm-skill-empty-chip" onClick={handleToggleOpen}>
            {placeholder}
          </button>
        ) : (
          selectedItems.map((item) => (
            <button
              key={item.id}
              type="button"
              className="tm-skill-chip"
              title={removeTip(item.name)}
              onClick={() => toggleItem(item.id)}
            >
              <span>{item.name}</span>
              {item.badge && <span className="tm-skill-chip-badge">{item.badge}</span>}
              <span className="tm-skill-chip-x" aria-hidden="true">
                ×
              </span>
            </button>
          ))
        )}

        <button
          ref={addBtnRef}
          type="button"
          className={`tm-skill-add-btn ${open ? "is-open" : ""}`}
          title={addBtnTip}
          aria-label={addBtnTip}
          aria-expanded={open}
          onClick={handleToggleOpen}
        >
          <PlusIcon size={11} />
        </button>
      </div>

      {open &&
        pos &&
        createPortal(
          <div
            ref={popoverRef}
            className="tm-skill-picker-popover"
            style={{
              width: popoverWidth,
              top: pos.top,
              left: pos.left,
              transform: pos.openUpward ? "translateY(-100%)" : undefined,
            }}
            role="listbox"
            aria-multiselectable="true"
          >
            <div className="tm-skill-picker-head">
              <span>{popoverTitle}</span>
              <div className="tm-skill-picker-actions">
                {selectAllLabel && items.length > 0 && !allSelected && (
                  <button
                    type="button"
                    className="tm-skill-picker-clear"
                    onClick={() => onChangeSelected(items.map((x) => x.id))}
                  >
                    {selectAllLabel}
                  </button>
                )}
                {clearLabel && selectedIds.length > 0 && (
                  <button
                    type="button"
                    className="tm-skill-picker-clear"
                    onClick={() => onChangeSelected([])}
                  >
                    {clearLabel}
                  </button>
                )}
              </div>
            </div>

            {showSearch && (
              <div className="tm-skill-picker-search">
                <SearchIcon size={12} className="tm-search-ico" />
                <input
                  type="text"
                  value={query}
                  onChange={(e) => setQuery(e.target.value)}
                  placeholder={searchPlaceholder}
                  autoFocus
                />
              </div>
            )}

            {items.length === 0 ? (
              <div className="tm-skill-picker-empty">
                {emptyHintText && <p>{emptyHintText}</p>}
                {emptyActionLabel && onEmptyAction && (
                  <button type="button" className="tm-link-btn" onClick={onEmptyAction}>
                    {emptyActionLabel} ›
                  </button>
                )}
              </div>
            ) : filteredItems.length === 0 ? (
              <div className="tm-skill-picker-empty">
                <p>{noMatchText}</p>
              </div>
            ) : (
              <div className="tm-skill-picker-list">
                {filteredItems.map((item) => {
                  const picked = selectedIds.includes(item.id);
                  return (
                    <button
                      key={item.id}
                      type="button"
                      role="option"
                      aria-selected={picked}
                      className={`tm-skill-picker-row ${picked ? "is-picked" : ""}`}
                      onClick={() => toggleItem(item.id)}
                    >
                      <MiniCheckBox checked={picked} />
                      <div className="tm-skill-picker-copy">
                        <div className="tm-skill-picker-name-line">
                          <span>{item.name}</span>
                          {item.badge && <span className="tm-skill-picker-off">{item.badge}</span>}
                        </div>
                        {item.description && <p>{item.description}</p>}
                      </div>
                    </button>
                  );
                })}
              </div>
            )}
          </div>,
          document.body
        )}
    </>
  );
};
