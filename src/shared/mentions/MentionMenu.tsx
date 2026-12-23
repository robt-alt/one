import type React from "react";
import { useTranslation } from "react-i18next";
import type { MentionSourceGroup } from "@/shared/mentions/registry";
import type { MentionItem, MentionSource } from "@/shared/mentions/types";
import { AgentAvatar } from "@/shared/ui/Avatar";
import { FileTextIcon, FolderIcon, VaultRailIcon } from "@/shared/ui/Icons";

interface MentionMenuProps {
  availableSources: MentionSource[];
  activeSourceId: string;
  groups: MentionSourceGroup[];
  activeFlatIdx: number;
  onSelectSource: (sourceId: string) => void;
  onSelectItem: (item: MentionItem) => void;
  onHoverIdx: (flatIdx: number) => void;
}

const MentionItemBadge: React.FC<{ item: MentionItem }> = ({ item }) => {
  const { badge } = item;
  if (badge.iconKind === "member" || badge.iconKind === "all") {
    return (
      <AgentAvatar
        emoji={badge.emoji || "🤖"}
        color={badge.color || "#1456f0"}
        size="sm"
      />
    );
  }
  if (badge.iconKind === "folder") {
    return (
      <span className="mention-icon-box tone-folder">
        <FolderIcon size={15} />
      </span>
    );
  }
  if (badge.iconKind === "doc") {
    return (
      <span className={`mention-icon-box tone-doc cat-${badge.docCategory || "design"}`}>
        <FileTextIcon size={15} />
      </span>
    );
  }
  if (badge.iconKind === "skill") {
    return (
      <span className="mention-icon-box tone-skill">
        <VaultRailIcon size={15} />
      </span>
    );
  }
  return <span className="mention-icon-box tone-generic">@</span>;
};

/**
 * Generic categorized `@` search palette driven entirely by `MENTION_SOURCES`.
 * New `@` plugins automatically receive tabs, grouped rows, and keyboard navigation.
 */
export const MentionMenu: React.FC<MentionMenuProps> = ({
  availableSources,
  activeSourceId,
  groups,
  activeFlatIdx,
  onSelectSource,
  onSelectItem,
  onHoverIdx,
}) => {
  const { t } = useTranslation(["chat", "common", "projectSpace"]);
  let runningIdx = 0;

  return (
    <div className="mention-menu mention-palette">
      {availableSources.length > 1 && (
        <div className="mention-tabs" role="tablist">
          <button
            type="button"
            role="tab"
            aria-selected={activeSourceId === "all"}
            className={`mention-tab ${activeSourceId === "all" ? "active" : ""}`}
            onMouseDown={(e) => {
              e.preventDefault();
              onSelectSource("all");
            }}
          >
            {t("common:labels.all")}
          </button>
          {availableSources.map((src) => (
            <button
              key={src.id}
              type="button"
              role="tab"
              aria-selected={activeSourceId === src.id}
              className={`mention-tab ${activeSourceId === src.id ? "active" : ""}`}
              onMouseDown={(e) => {
                e.preventDefault();
                onSelectSource(src.id);
              }}
            >
              {t(src.labelKey as never)}
            </button>
          ))}
        </div>
      )}

      <div className="mention-list">
        {groups.length === 0 ? (
          <div className="mention-empty">{t("chat:mentions.empty")}</div>
        ) : (
          groups.map((group) => (
            <div key={group.source.id} className="mention-group">
              {activeSourceId === "all" && availableSources.length > 1 && (
                <div className="mention-group-label">
                  {t(group.source.labelKey as never)}
                </div>
              )}
              {group.items.map((item) => {
                const idx = runningIdx++;
                return (
                  <button
                    key={item.key}
                    type="button"
                    className={`mention-item ${idx === activeFlatIdx ? "active" : ""}`}
                    onMouseEnter={() => onHoverIdx(idx)}
                    onMouseDown={(e) => {
                      e.preventDefault();
                      onSelectItem(item);
                    }}
                  >
                    <MentionItemBadge item={item} />
                    <div className="mention-item-info">
                      <div className="mention-item-top">
                        <span className="mention-item-name">{item.label}</span>
                        {item.badge.tagText && (
                          <span className="mention-item-tag">{item.badge.tagText}</span>
                        )}
                      </div>
                      {item.subtitle && (
                        <div className="mention-item-sub">{item.subtitle}</div>
                      )}
                    </div>
                  </button>
                );
              })}
            </div>
          ))
        )}
      </div>
    </div>
  );
};
