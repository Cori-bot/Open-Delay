import { Dialog } from '@base-ui/react/dialog';
import { useState } from 'react';
import type { ReactNode } from 'react';
import { useReducedMotion } from 'motion/react';
import { AppIcon } from './AppIcon';

/**
 * Centred dialog. Escape, the close button and the backdrop play a short exit
 * before `close` runs (at once with reduced motion). `dismissible={false}` keeps
 * it open meanwhile, e.g. while a save is running.
 */
export function Modal({ title, children, close, footer, dismissible = true }: { title: string; children: ReactNode; close: () => void; footer?: ReactNode; dismissible?: boolean }) {
  const [open, setOpen] = useState(true);
  const reduceMotion = useReducedMotion();
  return (
    <Dialog.Root open={open} onOpenChange={(next) => { if (next || !dismissible) return; if (reduceMotion) close(); else setOpen(false); }} onOpenChangeComplete={(next) => { if (!next) close(); }}>
      <Dialog.Portal>
        <Dialog.Backdrop className="dialog-backdrop" />
        <Dialog.Popup className="dialog" aria-describedby={undefined}>
          <div className="dialog-head">
            <Dialog.Title>{title}</Dialog.Title>
            <Dialog.Close className="icon-button" aria-label="Fermer / Close">
              <AppIcon name="close" />
            </Dialog.Close>
          </div>
          <div className="dialog-body">{children}</div>
          {footer && <div className="dialog-footer">{footer}</div>}
        </Dialog.Popup>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
