import type React from "react";
import { WorkDeliveryDock } from "@/features/work/WorkDeliveryDock";
import { useEscapeKey } from "@/shared/hooks/useDismissibleLayer";

interface WorkOrderDetailModalProps {
  orderId?: string | null;
  roomId?: string;
  onClose: () => void;
}

/**
 * Wide interactive popup modal hosting the full WorkOrder inspector (`WorkDeliveryDock`)
 * triggered from the chat top floating progress stepper.
 */
export const WorkOrderDetailModal: React.FC<WorkOrderDetailModalProps> = ({
  orderId,
  roomId,
  onClose,
}) => {
  useEscapeKey(true, onClose);

  return (
    <div
      className="modal-backdrop"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="wk-detail-modal-card" role="dialog" aria-modal="true">
        <WorkDeliveryDock orderId={orderId} roomId={roomId} onCollapse={onClose} />
      </div>
    </div>
  );
};
