import type React from "react";
import { useAppStore } from "@/app/store";
import { useEscapeKey } from "@/shared/hooks/useDismissibleLayer";

export const ToastHost: React.FC = () => {
  const toasts = useAppStore((s) => s.toasts);
  if (!toasts.length) return null;
  return (
    <div className="toast-container">
      {toasts.map((item) => (
        <div key={item.id} className="toast">
          {item.text}
        </div>
      ))}
    </div>
  );
};

export const ImageLightbox: React.FC = () => {
  const url = useAppStore((s) => s.lightboxUrl);
  const openLightbox = useAppStore((s) => s.openLightbox);

  useEscapeKey(Boolean(url), () => openLightbox(null));

  if (!url) return null;
  return (
    <div className="lightbox-backdrop" onClick={() => openLightbox(null)}>
      <img src={url} alt="" onClick={(e) => e.stopPropagation()} />
    </div>
  );
};
