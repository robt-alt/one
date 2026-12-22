import { useMemo, useState } from "react";
import type React from "react";
import { useTranslation } from "react-i18next";

export interface PickerOption {
  id: string;
  name: string;
  subtitle: string;
  category: string;
  badge?: string;
  locked?: boolean;
  disabled?: boolean;
  disabledBadge?: string;
  disabledTip?: string;
  selectedAction?: React.ReactNode;
  avatar: React.ReactNode;
  searchText: string;
}

interface DualPanePickerProps {
  options: PickerOption[];
  selectedIds: string[];
  onChange: (nextIds: string[]) => void;
  onSelectAllVisible?: (visibleOptions: PickerOption[]) => void;
  searchPlaceholder: string;
  selectedHeading: (count: number) => string;
  emptyText?: string;
  dataTour?: string;
}

/** Unified Feishu two-pane searchable selector shared by CreateGroupModal & AddMembersModal. */
export const DualPanePicker: React.FC<DualPanePickerProps> = ({
  options,
  selectedIds,
  onChange,
  onSelectAllVisible,
  searchPlaceholder,
  selectedHeading,
  emptyText,
  dataTour,
}) => {
  const { t } = useTranslation("common");
  const [query, setQuery] = useState("");
  const [activeCategory, setActiveCategory] = useState<string>("all");

  const categories = useMemo(() => {
    const counts = new Map<string, number>();
    for (const o of options) {
      counts.set(o.category, (counts.get(o.category) || 0) + 1);
    }
    return Array.from(counts.entries());
  }, [options]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    return options.filter((o) => {
      if (activeCategory !== "all" && o.category !== activeCategory) return false;
      if (!q) return true;
      return o.searchText.toLowerCase().includes(q);
    });
  }, [options, query, activeCategory]);

  const selectedSet = useMemo(() => new Set(selectedIds), [selectedIds]);
  const selectedOptions = useMemo(
    () => selectedIds.map((id) => options.find((o) => o.id === id)).filter(Boolean) as PickerOption[],
    [options, selectedIds]
  );

  const toggle = (opt: PickerOption) => {
    if (opt.locked) return;
    if (selectedSet.has(opt.id)) {
      onChange(selectedIds.filter((id) => id !== opt.id));
    } else {
      if (opt.disabled) return;
      onChange([...selectedIds, opt.id]);
    }
  };

  const selectAllVisible = () => {
    if (onSelectAllVisible) {
      onSelectAllVisible(filtered);
      return;
    }
    const next = new Set(selectedIds);
    for (const o of filtered) {
      if (!o.disabled) next.add(o.id);
    }
    onChange(Array.from(next));
  };

  const clearUnlocked = () => {
    onChange(selectedOptions.filter((o) => o.locked).map((o) => o.id));
  };

  return (
    <div className="picker-shell" data-tour={dataTour}>
      <div className="picker-left">
        <div className="picker-search-wrap">
          <input
            type="text"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder={searchPlaceholder}
          />
        </div>
        <div className="picker-tabs">
          <button
            type="button"
            className={`picker-tab ${activeCategory === "all" ? "active" : ""}`}
            onClick={() => setActiveCategory("all")}
          >
            {t("labels.all")} {options.length}
          </button>
          {categories.map(([cat, cnt]) => (
            <button
              key={cat}
              type="button"
              className={`picker-tab ${activeCategory === cat ? "active" : ""}`}
              onClick={() => setActiveCategory(cat)}
            >
              {cat} {cnt}
            </button>
          ))}
          {filtered.length > 0 && (
            <button
              type="button"
              className="ws-add-btn"
              style={{ marginLeft: "auto" }}
              onClick={selectAllVisible}
            >
              {t("actions.selectAll")}
            </button>
          )}
        </div>
        <div className="picker-list">
          {filtered.length === 0 ? (
            <div className="empty-inline" style={{ margin: 8 }}>
              {emptyText || t("search.emptyMatch")}
            </div>
          ) : (
            filtered.map((opt) => {
              const checked = selectedSet.has(opt.id);
              const isRowDisabled = Boolean(opt.disabled) && !checked;
              return (
                <button
                  key={opt.id}
                  type="button"
                  disabled={isRowDisabled}
                  title={isRowDisabled ? opt.disabledTip : undefined}
                  className={`picker-row ${checked ? "selected" : ""} ${
                    isRowDisabled ? "is-disabled" : ""
                  }`}
                  onClick={() => toggle(opt)}
                >
                  <span
                    className={`picker-checkbox ${checked ? "checked" : ""} ${
                      opt.locked ? "locked" : ""
                    }`}
                  >
                    {checked ? "✓" : ""}
                  </span>
                  {opt.avatar}
                  <div className="list-item-body">
                    <div className="list-item-top">
                      <span className="list-item-name">{opt.name}</span>
                      {opt.badge && <span className="badge admin-gold">{opt.badge}</span>}
                      {isRowDisabled && opt.disabledBadge && (
                        <span className="badge">{opt.disabledBadge}</span>
                      )}
                    </div>
                    <div className="list-item-sub">{opt.subtitle}</div>
                  </div>
                </button>
              );
            })
          )}
        </div>
      </div>

      <div className="picker-right">
        <div className="picker-right-head">
          <span>{selectedHeading(selectedOptions.length)}</span>
          {selectedOptions.some((o) => !o.locked) && (
            <button type="button" className="ws-add-btn" onClick={clearUnlocked}>
              {t("actions.clear")}
            </button>
          )}
        </div>
        <div className="picker-selected-list">
          {selectedOptions.map((opt) => (
            <div key={opt.id} className="picker-sel-card">
              {opt.avatar}
              <div className="list-item-body">
                <div className="list-item-top">
                  <span className="list-item-name">{opt.name}</span>
                  {opt.badge && <span className="badge admin-gold">{opt.badge}</span>}
                </div>
                <div className="list-item-sub">{opt.subtitle}</div>
              </div>
              {opt.selectedAction}
              {!opt.locked && (
                <button
                  type="button"
                  className="icon-only-btn"
                  onClick={() => toggle(opt)}
                  aria-label="Remove"
                >
                  ✕
                </button>
              )}
            </div>
          ))}
        </div>
      </div>
    </div>
  );
};
