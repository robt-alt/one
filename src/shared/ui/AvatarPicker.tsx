import type React from "react";
import { useTranslation } from "react-i18next";
import { AVATAR_COLORS, AVATAR_EMOJIS } from "@/shared/utils/palette";

interface AvatarPickerProps {
  emoji: string;
  color: string;
  emojis?: readonly string[];
  colors?: readonly string[];
  onEmojiChange: (emoji: string) => void;
  onColorChange: (color: string) => void;
}

export const AvatarPicker: React.FC<AvatarPickerProps> = ({
  emoji,
  color,
  emojis = AVATAR_EMOJIS,
  colors = AVATAR_COLORS,
  onEmojiChange,
  onColorChange,
}) => {
  const { t } = useTranslation("common");

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
      <div className="emoji-grid">
        {emojis.map((e) => (
          <button
            key={e}
            type="button"
            className={`emoji-choice ${emoji === e ? "active" : ""}`}
            onClick={() => onEmojiChange(e)}
          >
            {e}
          </button>
        ))}
      </div>
      <div className="swatch-row">
        {colors.map((c) => (
          <button
            key={c}
            type="button"
            className={`swatch ${color === c ? "active" : ""}`}
            style={{ backgroundColor: c }}
            title={t(`colors.${c}` as never, { defaultValue: c })}
            onClick={() => onColorChange(c)}
          />
        ))}
      </div>
    </div>
  );
};
