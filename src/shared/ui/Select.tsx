import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type React from "react";
import { createPortal } from "react-dom";

export interface SelectOption {
  value: string;
  label: string;
  description?: string;
  disabled?: boolean;
  actionLabel?: string;
  onAction?: () => void;
}

export interface SelectProps {
  value: string;
  options: SelectOption[];
  onChange: (value: string) => void;
  placeholder?: string;
  disabled?: boolean;
  size?: "md" | "sm";
  className?: string;
  style?: React.CSSProperties;
}

interface MenuPosition {
  top: number;
  left: number;
  width: number;
  maxHeight: number;
  openUpward: boolean;
}

/**
 * Unified Feishu-style custom dropdown select rendered via portal.
 * Replaces native OS `<select>` popups across macOS and Windows so all dropdowns
 * share crisp light styling, keyboard navigation, and viewport-aware flipping.
 */
export const Select: React.FC<SelectProps> = ({
  value,
  options,
  onChange,
  placeholder = "",
  disabled = false,
  size = "md",
  className = "",
  style,
}) => {
  const [open, setOpen] = useState(false);
  const [activeIdx, setActiveIdx] = useState(-1);
  const [pos, setPos] = useState<MenuPosition | null>(null);

  const triggerRef = useRef<HTMLButtonElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);

  const selectedOption = useMemo(
    () => options.find((opt) => opt.value === value) || null,
    [options, value]
  );

  const updatePosition = useCallback(() => {
    const btn = triggerRef.current;
    if (!btn) return;
    const rect = btn.getBoundingClientRect();
    const gap = 5;
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const spaceBelow = vh - rect.bottom - 12;
    const spaceAbove = rect.top - 12;
    const estimatedHeight = Math.min(260, options.length * 36 + 12);
    const openUpward = spaceBelow < Math.min(estimatedHeight, 180) && spaceAbove > spaceBelow;
    const maxHeight = Math.max(120, Math.min(268, openUpward ? spaceAbove - gap : spaceBelow - gap));
    const width = Math.min(vw - 16, Math.max(rect.width, 140));
    const left = Math.max(8, Math.min(rect.left, vw - width - 8));
    const top = openUpward ? rect.top - gap : rect.bottom + gap;

    setPos({ top, left, width, maxHeight, openUpward });
  }, [options.length]);

  const closeMenu = useCallback(() => {
    setOpen(false);
  }, []);

  const openMenu = useCallback(() => {
    if (disabled) return;
    const curIdx = options.findIndex((o) => o.value === value && !o.disabled);
    const firstEnabled = options.findIndex((o) => !o.disabled);
    setActiveIdx(curIdx >= 0 ? curIdx : firstEnabled);
    updatePosition();
    setOpen(true);
  }, [disabled, options, updatePosition, value]);

  const commitSelection = useCallback(
    (opt: SelectOption) => {
      if (opt.disabled) return;
      onChange(opt.value);
      setOpen(false);
      triggerRef.current?.focus();
    },
    [onChange]
  );

  useLayoutEffect(() => {
    if (!open) return;
    updatePosition();
  }, [open, updatePosition]);

  useEffect(() => {
    if (!open) return;

    const onPointerDown = (e: MouseEvent) => {
      const target = e.target as Node;
      if (triggerRef.current?.contains(target) || menuRef.current?.contains(target)) {
        return;
      }
      closeMenu();
    };

    const onScroll = (e: Event) => {
      const target = e.target as Node | null;
      if (target && menuRef.current?.contains(target)) return;
      updatePosition();
    };

    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        closeMenu();
        triggerRef.current?.focus();
        return;
      }
      if (e.key === "Tab") {
        closeMenu();
        return;
      }
      if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        const dir = e.key === "ArrowDown" ? 1 : -1;
        setActiveIdx((prev) => {
          if (!options.length) return -1;
          let next = prev;
          for (let i = 0; i < options.length; i++) {
            next = (next + dir + options.length) % options.length;
            if (!options[next].disabled) return next;
          }
          return prev;
        });
        return;
      }
      if (e.key === "Enter" || e.key === " ") {
        e.preventDefault();
        if (activeIdx >= 0 && options[activeIdx] && !options[activeIdx].disabled) {
          commitSelection(options[activeIdx]);
        }
      }
    };

    document.addEventListener("mousedown", onPointerDown, true);
    window.addEventListener("resize", updatePosition);
    window.addEventListener("scroll", onScroll, true);
    window.addEventListener("keydown", onKeyDown, true);
    return () => {
      document.removeEventListener("mousedown", onPointerDown, true);
      window.removeEventListener("resize", updatePosition);
      window.removeEventListener("scroll", onScroll, true);
      window.removeEventListener("keydown", onKeyDown, true);
    };
  }, [activeIdx, closeMenu, commitSelection, open, options, updatePosition]);

  // Keep active option visible when opening or navigating with arrows.
  useEffect(() => {
    if (!open || activeIdx < 0 || !menuRef.current) return;
    const item = menuRef.current.querySelector<HTMLElement>(`[data-opt-index="${activeIdx}"]`);
    item?.scrollIntoView({ block: "nearest" });
  }, [open, activeIdx]);

  const handleTriggerKeyDown = (e: React.KeyboardEvent<HTMLButtonElement>) => {
    if (disabled) return;
    if (!open && (e.key === "Enter" || e.key === " " || e.key === "ArrowDown" || e.key === "ArrowUp")) {
      e.preventDefault();
      openMenu();
    }
  };

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        role="combobox"
        aria-expanded={open}
        aria-haspopup="listbox"
        disabled={disabled}
        className={`ui-select-trigger ${size === "sm" ? "is-sm" : ""} ${open ? "is-open" : ""} ${className}`}
        style={style}
        onClick={() => (open ? closeMenu() : openMenu())}
        onKeyDown={handleTriggerKeyDown}
      >
        <span className={`ui-select-label ${selectedOption ? "" : "is-placeholder"}`}>
          {selectedOption ? selectedOption.label : placeholder}
        </span>
        <span className={`ui-select-chevron ${open ? "is-open" : ""}`} aria-hidden="true">
          <svg viewBox="0 0 16 16" width="13" height="13" fill="none">
            <path
              d="M4 6l4 4 4-4"
              stroke="currentColor"
              strokeWidth="1.6"
              strokeLinecap="round"
              strokeLinejoin="round"
            />
          </svg>
        </span>
      </button>

      {open &&
        pos &&
        createPortal(
          <div
            ref={menuRef}
            role="listbox"
            className={`ui-select-menu ${pos.openUpward ? "is-upward" : ""}`}
            style={{
              left: pos.left,
              top: pos.top,
              minWidth: pos.width,
              maxWidth: Math.max(pos.width, 320),
              maxHeight: pos.maxHeight,
              transform: pos.openUpward ? "translateY(-100%)" : undefined,
            }}
          >
            {options.map((opt, idx) => {
              const isSelected = opt.value === value;
              const isActive = idx === activeIdx;
              if (opt.disabled && opt.actionLabel && opt.onAction) {
                return (
                  <div
                    key={`${opt.value}:${idx}`}
                    role="option"
                    aria-selected={false}
                    aria-disabled={true}
                    data-opt-index={idx}
                    className="ui-select-option is-disabled-with-action"
                  >
                    <span className="ui-select-option-body is-muted">
                      <span className="ui-select-option-label">{opt.label}</span>
                      {opt.description && (
                        <span className="ui-select-option-desc">{opt.description}</span>
                      )}
                    </span>
                    <button
                      type="button"
                      className="ui-select-action-link"
                      onMouseDown={(e) => {
                        e.preventDefault();
                        e.stopPropagation();
                        setOpen(false);
                        opt.onAction?.();
                      }}
                    >
                      {opt.actionLabel}
                    </button>
                  </div>
                );
              }
              return (
                <button
                  key={`${opt.value}:${idx}`}
                  type="button"
                  role="option"
                  aria-selected={isSelected}
                  disabled={opt.disabled}
                  data-opt-index={idx}
                  className={`ui-select-option ${isSelected ? "is-selected" : ""} ${isActive ? "is-active" : ""}`}
                  onMouseEnter={() => {
                    if (!opt.disabled) setActiveIdx(idx);
                  }}
                  onMouseDown={(e) => {
                    e.preventDefault();
                    commitSelection(opt);
                  }}
                >
                  <span className="ui-select-option-body">
                    <span className="ui-select-option-label">{opt.label}</span>
                    {opt.description && (
                      <span className="ui-select-option-desc">{opt.description}</span>
                    )}
                  </span>
                  {isSelected && (
                    <span className="ui-select-check" aria-hidden="true">
                      <svg viewBox="0 0 16 16" width="13" height="13" fill="none">
                        <path
                          d="M3.5 8.5l3 3 6-6.5"
                          stroke="currentColor"
                          strokeWidth="1.8"
                          strokeLinecap="round"
                          strokeLinejoin="round"
                        />
                      </svg>
                    </span>
                  )}
                </button>
              );
            })}
          </div>,
          document.body
        )}
    </>
  );
};
