import type React from "react";

interface ObsProgressRingProps {
  /** 0..100 */
  percent: number;
  size?: number;
  strokeWidth?: number;
}

/**
 * Crisp circular progress ring matching Penpot 01-D `K.progressRing`.
 */
export const ObsProgressRing: React.FC<ObsProgressRingProps> = ({
  percent,
  size = 20,
  strokeWidth = 2.2,
}) => {
  const clamped = Math.max(10, Math.min(100, percent));
  const r = (size - strokeWidth) / 2;
  const cx = size / 2;
  const c = 2 * Math.PI * r;
  const dashOffset = c * (1 - clamped / 100);

  return (
    <svg
      width={size}
      height={size}
      viewBox={`0 0 ${size} ${size}`}
      className="obs-progress-ring"
      aria-hidden="true"
    >
      <circle
        cx={cx}
        cy={cx}
        r={r}
        fill="none"
        stroke="#D6E2F5"
        strokeWidth={strokeWidth}
      />
      <circle
        cx={cx}
        cy={cx}
        r={r}
        fill="none"
        stroke="#3366CC"
        strokeWidth={strokeWidth}
        strokeLinecap="round"
        strokeDasharray={c}
        strokeDashoffset={dashOffset}
        transform={`rotate(-90 ${cx} ${cx})`}
      />
    </svg>
  );
};

/**
 * Rotated 45° amber diamond badge matching Penpot 01-D `K.diamondGateBadge`.
 */
export const ObsDiamondGateBadge: React.FC<{ size?: number }> = ({ size = 24 }) => (
  <svg
    width={size}
    height={size}
    viewBox="0 0 24 24"
    className="obs-diamond-svg"
    aria-hidden="true"
  >
    <rect
      x="5.5"
      y="5.5"
      width="13"
      height="13"
      rx="2.4"
      transform="rotate(45 12 12)"
      fill="#FEF3C7"
      stroke="#D97706"
      strokeWidth="1.4"
    />
    <circle cx="12" cy="12" r="2.2" fill="#B45309" />
  </svg>
);

/**
 * Crisp 3-layer stack glyph for sub-huddle headers matching Penpot 01-D `K.miniStackGlyph`.
 */
export const ObsStackGlyph: React.FC<{ size?: number }> = ({ size = 14 }) => (
  <svg
    width={size}
    height={size}
    viewBox="0 0 16 16"
    className="obs-stack-svg"
    fill="none"
    aria-hidden="true"
  >
    <path
      d="M8 2.2 13.8 5.2 8 8.2 2.2 5.2 8 2.2Z"
      fill="#DBEAFE"
      stroke="#3366CC"
      strokeWidth="1.25"
      strokeLinejoin="round"
    />
    <path
      d="M2.6 8.3 8 11.1 13.4 8.3"
      stroke="#3366CC"
      strokeWidth="1.25"
      strokeLinecap="round"
      strokeLinejoin="round"
    />
    <path
      d="M2.6 11.3 8 14.1 13.4 11.3"
      stroke="#3366CC"
      strokeWidth="1.25"
      strokeLinecap="round"
      strokeLinejoin="round"
    />
  </svg>
);

export interface FanoutBranchState {
  id: string;
  active: boolean;
  selected: boolean;
  waiting: boolean;
}

interface ObsFanoutBusSvgProps {
  branches: FanoutBranchState[];
}

/**
 * Dynamic orthogonal SVG fan-out connector from the Sub-Huddle Lead card down into
 * N parallel sub-agent columns (1:1 Penpot 01-D orthogonal bus with active blue path overlay).
 * Uses `non-scaling-stroke` lines + CSS-positioned arrow tips so arrowheads never stretch.
 */
export const ObsFanoutBusSvg: React.FC<ObsFanoutBusSvgProps> = ({ branches }) => {
  const count = branches.length;
  if (count <= 0) return null;

  const W = 1000;
  const H = 30;
  const midY = 15;
  const centers = branches.map((_, i) => ((i + 0.5) / count) * W);
  const firstX = centers[0];
  const lastX = centers[centers.length - 1];
  const trunkX = W / 2;
  const hasHighlighted = branches.some((b) => b.active || b.selected);

  return (
    <div className="obs-fanout-wrap" aria-hidden="true">
      <svg
        className="obs-fanout-svg"
        viewBox={`0 0 ${W} ${H}`}
        preserveAspectRatio="none"
      >
        {/* Base trunk from lead card */}
        <line
          x1={trunkX}
          y1={0}
          x2={trunkX}
          y2={midY}
          stroke={hasHighlighted ? "#3366CC" : "#B4C5DF"}
          strokeWidth={hasHighlighted ? 1.8 : 1.4}
          vectorEffect="non-scaling-stroke"
        />

        {/* Horizontal distribution bus */}
        {count > 1 && (
          <line
            x1={firstX}
            y1={midY}
            x2={lastX}
            y2={midY}
            stroke="#B4C5DF"
            strokeWidth={1.4}
            vectorEffect="non-scaling-stroke"
          />
        )}

        {/* Muted / waiting drops */}
        {branches.map((branch, idx) => {
          if (branch.active || branch.selected) return null;
          const cx = centers[idx];
          const color = branch.waiting ? "#CBD5E1" : "#94A8C8";
          return (
            <line
              key={branch.id}
              x1={cx}
              y1={midY}
              x2={cx}
              y2={H}
              stroke={color}
              strokeWidth={1.4}
              strokeDasharray={branch.waiting ? "4 3" : undefined}
              vectorEffect="non-scaling-stroke"
            />
          );
        })}

        {/* Brand-blue active / selected paths overlaid cleanly on top */}
        {branches.map((branch, idx) => {
          if (!branch.active && !branch.selected) return null;
          const cx = centers[idx];
          return (
            <path
              key={`${branch.id}-hi`}
              d={`M ${trunkX} 0 L ${trunkX} ${midY} L ${cx} ${midY} L ${cx} ${H}`}
              fill="none"
              stroke="#3366CC"
              strokeWidth={1.75}
              vectorEffect="non-scaling-stroke"
            />
          );
        })}
      </svg>

      {/* Unstretched CSS arrow tips aligned directly above each sub-agent column center */}
      {branches.map((branch, idx) => {
        const leftPct = ((idx + 0.5) / count) * 100;
        const tone =
          branch.active || branch.selected
            ? "is-active"
            : branch.waiting
              ? "is-wait"
              : "is-done";
        return (
          <span
            key={`${branch.id}-tip`}
            className={`obs-fanout-tip ${tone}`}
            style={{ left: `${leftPct}%` }}
          />
        );
      })}
    </div>
  );
};
