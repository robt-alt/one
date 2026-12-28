import type React from "react";

export type AppBrandGlyphKind =
  | "premiere"
  | "git"
  | "figma"
  | "blender"
  | "penpot"
  | "notion"
  | "postgres"
  | "gateway"
  | "skillSpark"
  | "skillChecklist";

export interface AppBrandIconProps {
  kind: AppBrandGlyphKind;
  size?: number;
  className?: string;
}

/**
 * Authentic brand & native-Skill vector icon tiles (`shared/ui/`) aligned with One-定稿原型.
 * Pure presentational SVG tiles (zero external image or network dependencies).
 */
export const AppBrandIcon: React.FC<AppBrandIconProps> = ({ kind, size = 40, className }) => {
  const radius = Math.round(size * 0.25);

  if (kind === "premiere") {
    return (
      <span
        className={`app-brand-tile ${className || ""}`}
        style={{ width: size, height: size, borderRadius: radius }}
        aria-hidden="true"
      >
        <svg viewBox="0 0 40 40" width={size} height={size}>
          <rect x="0.5" y="0.5" width="39" height="39" rx="10" fill="#00005B" stroke="#1E1B7A" />
          <text
            x="20"
            y="25.5"
            textAnchor="middle"
            fill="#9999FF"
            fontSize="16.5"
            fontWeight="700"
            fontFamily="system-ui, -apple-system, sans-serif"
          >
            Pr
          </text>
        </svg>
      </span>
    );
  }

  if (kind === "figma") {
    return (
      <span
        className={`app-brand-tile ${className || ""}`}
        style={{ width: size, height: size, borderRadius: radius }}
        aria-hidden="true"
      >
        <svg viewBox="0 0 40 40" width={size} height={size}>
          <rect x="0.5" y="0.5" width="39" height="39" rx="10" fill="#FFFFFF" stroke="#E5E8EE" />
          <path d="M16.5 9.5H20V16.5H16.5A3.5 3.5 0 0 1 16.5 9.5Z" fill="#F24E1E" />
          <path d="M20 9.5H23.5A3.5 3.5 0 0 1 23.5 16.5H20V9.5Z" fill="#FF7262" />
          <path d="M16.5 16.5H20V23.5H16.5A3.5 3.5 0 0 1 16.5 16.5Z" fill="#A259FF" />
          <circle cx="23.5" cy="20" r="3.5" fill="#1ABCFE" />
          <path d="M16.5 23.5H20V27A3.5 3.5 0 1 1 16.5 23.5Z" fill="#0ACF83" />
        </svg>
      </span>
    );
  }

  if (kind === "git") {
    return (
      <span
        className={`app-brand-tile ${className || ""}`}
        style={{ width: size, height: size, borderRadius: radius }}
        aria-hidden="true"
      >
        <svg viewBox="0 0 40 40" width={size} height={size}>
          <rect x="0.5" y="0.5" width="39" height="39" rx="10" fill="#FFFFFF" stroke="#E5E8EE" />
          <rect
            x="10.4"
            y="10.4"
            width="19.2"
            height="19.2"
            rx="3.4"
            fill="#F05032"
            transform="rotate(45 20 20)"
          />
          <path
            d="M14.8 12.7 L24.4 22.3 M19.5 17.4 L19.5 25.0"
            stroke="#FFFFFF"
            strokeWidth="1.8"
            strokeLinecap="round"
            fill="none"
          />
          <circle cx="19.5" cy="17.4" r="2.0" fill="#FFFFFF" />
          <circle cx="19.5" cy="25.0" r="2.0" fill="#FFFFFF" />
          <circle cx="24.4" cy="22.3" r="2.0" fill="#FFFFFF" />
        </svg>
      </span>
    );
  }

  if (kind === "penpot") {
    return (
      <span
        className={`app-brand-tile ${className || ""}`}
        style={{ width: size, height: size, borderRadius: radius }}
        aria-hidden="true"
      >
        <svg viewBox="0 0 40 40" width={size} height={size}>
          <rect x="0.5" y="0.5" width="39" height="39" rx="10" fill="#1E1F24" stroke="#2B2D35" />
          <path d="M13.5 26.5V16.5L16.5 11.8L19.5 16.5V26.5Z" fill="#31EFB8" />
          <path d="M21 26.5V18.5L24 13.8L27 18.5V26.5Z" fill="#FFFFFF" fillOpacity="0.92" />
        </svg>
      </span>
    );
  }

  if (kind === "blender") {
    return (
      <span
        className={`app-brand-tile ${className || ""}`}
        style={{ width: size, height: size, borderRadius: radius }}
        aria-hidden="true"
      >
        <svg viewBox="0 0 40 40" width={size} height={size}>
          <rect x="0.5" y="0.5" width="39" height="39" rx="10" fill="#FFFFFF" stroke="#E5E8EE" />
          <rect
            x="9.5"
            y="18"
            width="9.5"
            height="2.7"
            rx="1.35"
            fill="#EA7600"
            transform="rotate(-26 14.2 19.3)"
          />
          <rect
            x="11.5"
            y="13.2"
            width="9.5"
            height="2.7"
            rx="1.35"
            fill="#EA7600"
            transform="rotate(32 16.2 14.5)"
          />
          <rect
            x="10.8"
            y="22.8"
            width="9.0"
            height="2.7"
            rx="1.35"
            fill="#EA7600"
            transform="rotate(-44 15.3 24.1)"
          />
          <ellipse cx="22.6" cy="20.5" rx="6.8" ry="6.3" fill="#FFFFFF" stroke="#EA7600" strokeWidth="2.6" />
          <ellipse cx="22.7" cy="20.5" rx="2.9" ry="2.7" fill="#265787" />
        </svg>
      </span>
    );
  }

  if (kind === "notion") {
    return (
      <span
        className={`app-brand-tile ${className || ""}`}
        style={{ width: size, height: size, borderRadius: radius }}
        aria-hidden="true"
      >
        <svg viewBox="0 0 40 40" width={size} height={size}>
          <rect x="0.5" y="0.5" width="39" height="39" rx="10" fill="#FFFFFF" stroke="#E5E8EE" />
          <path d="M11 12.2 L24.8 10.4 L29.4 13.4 L15.2 15.2 Z" fill="#FFFFFF" stroke="#17191C" strokeWidth="1.5" strokeLinejoin="round" />
          <path d="M11 12.2 L15.2 15.2 L15.2 29.8 L11 25.8 Z" fill="#F3F4F6" stroke="#17191C" strokeWidth="1.5" strokeLinejoin="round" />
          <path d="M15.2 15.2 L29.4 13.4 L29.4 28.0 L15.2 29.8 Z" fill="#FFFFFF" stroke="#17191C" strokeWidth="1.5" strokeLinejoin="round" />
          <text
            x="22.3"
            y="25.2"
            textAnchor="middle"
            fill="#17191C"
            fontSize="11.5"
            fontWeight="700"
            fontFamily="system-ui, -apple-system, sans-serif"
          >
            N
          </text>
        </svg>
      </span>
    );
  }

  if (kind === "postgres") {
    return (
      <span
        className={`app-brand-tile ${className || ""}`}
        style={{ width: size, height: size, borderRadius: radius }}
        aria-hidden="true"
      >
        <svg viewBox="0 0 40 40" width={size} height={size}>
          <rect x="0.5" y="0.5" width="39" height="39" rx="10" fill="#336791" stroke="#2A567A" />
          <path
            d="M15.4 15.2 C11.4 14.2 10.2 19.2 12.6 22.6 C13.8 24.0 15.8 23.4 16.4 23.2 C17.4 25.8 17.8 27.2 16.8 27.6 C16.0 28.0 16.4 29.4 18.4 29.4 C20.8 29.4 22.2 27.2 22.6 24.0 C24.6 25.6 27.4 24.6 28.6 21.8 C30.4 17.4 28.4 12.2 23.8 13.4 C21.6 10.8 16.4 11.2 15.4 15.2 Z"
            fill="#FFFFFF"
            fillOpacity="0.14"
            stroke="#FFFFFF"
            strokeWidth="1.5"
            strokeLinejoin="round"
          />
          <path
            d="M23.8 14.6 C23.0 18.4 22.8 21.4 22.6 24.0"
            fill="none"
            stroke="#FFFFFF"
            strokeWidth="1.35"
            strokeLinecap="round"
          />
          <circle cx="17.8" cy="17.8" r="1.15" fill="#FFFFFF" />
        </svg>
      </span>
    );
  }

  if (kind === "gateway") {
    return (
      <span
        className={`app-brand-tile ${className || ""}`}
        style={{ width: size, height: size, borderRadius: radius }}
        aria-hidden="true"
      >
        <svg viewBox="0 0 40 40" width={size} height={size}>
          <rect x="0.5" y="0.5" width="39" height="39" rx="10" fill="#FEF3C7" stroke="#F3D28B" />
          <path d="M16.8 19.2 L22.8 16.0 M16.8 20.8 L22.8 24.0" stroke="#B45309" strokeWidth="1.45" strokeLinecap="round" />
          <circle cx="14.8" cy="20" r="2.2" fill="#FEF3C7" stroke="#B45309" strokeWidth="1.45" />
          <circle cx="25.0" cy="15.6" r="2.2" fill="#FEF3C7" stroke="#B45309" strokeWidth="1.45" />
          <circle cx="25.0" cy="24.4" r="2.2" fill="#FEF3C7" stroke="#B45309" strokeWidth="1.45" />
        </svg>
      </span>
    );
  }

  if (kind === "skillSpark") {
    return (
      <span
        className={`app-brand-tile ${className || ""}`}
        style={{ width: size, height: size, borderRadius: radius }}
        aria-hidden="true"
      >
        <svg viewBox="0 0 40 40" width={size} height={size}>
          <rect x="0.5" y="0.5" width="39" height="39" rx="10" fill="#F4F6FF" stroke="#E0E7FF" />
          <path
            d="M20 13.2 L22.1 17.9 L26.8 20 L22.1 22.1 L20 26.8 L17.9 22.1 L13.2 20 L17.9 17.9 Z"
            fill="#4F46E5"
            fillOpacity="0.14"
            stroke="#4F46E5"
            strokeWidth="1.4"
            strokeLinejoin="round"
          />
        </svg>
      </span>
    );
  }

  return (
    <span
      className={`app-brand-tile ${className || ""}`}
      style={{ width: size, height: size, borderRadius: radius }}
      aria-hidden="true"
    >
      <svg viewBox="0 0 40 40" width={size} height={size}>
        <rect x="0.5" y="0.5" width="39" height="39" rx="10" fill="#F4F6FF" stroke="#E0E7FF" />
        <rect x="14" y="13.2" width="12" height="13.6" rx="2.2" fill="none" stroke="#4F46E5" strokeWidth="1.4" />
        <line x1="17.2" y1="17.2" x2="23.2" y2="17.2" stroke="#4F46E5" strokeWidth="1.3" strokeLinecap="round" />
        <line x1="17.2" y1="20.4" x2="23.2" y2="20.4" stroke="#4F46E5" strokeWidth="1.3" strokeLinecap="round" />
        <line x1="17.2" y1="23.6" x2="21.2" y2="23.6" stroke="#4F46E5" strokeWidth="1.3" strokeLinecap="round" />
      </svg>
    </span>
  );
};
