import { Dialog } from '@base-ui/react/dialog';
import { useRef, useState } from 'react';
import type { ReactNode } from 'react';
import { useReducedMotion } from 'motion/react';
import { AppIcon } from './AppIcon';
import { BrandMark } from './Brand';

/**
 * Centred dialog. Escape, the close button and the backdrop play a short exit
 * before `close` runs (at once with reduced motion). `dismissible={false}` keeps
 * it open meanwhile, e.g. while a save is running. `brand` puts the Open-Delay mark
 * before the title (welcome and setup dialogs); the accessible name stays the title.
 */
export function Modal({ title, children, close, closeLabel, footer, dismissible = true, brand = false }: { title: string; children: ReactNode; close: () => void; closeLabel: string; footer?: ReactNode; dismissible?: boolean; brand?: boolean }) {
  const [open, setOpen] = useState(true);
  const reduceMotion = useReducedMotion();
  const closed = useRef(false);
  const finish = () => { if (closed.current) return; closed.current = true; close(); };
  return (
    // `!open` means the dismissal started here while it was allowed: only then does the end of the exit close it.
    <Dialog.Root open={open} onOpenChange={(next) => { if (next || !dismissible) return; if (reduceMotion) finish(); else setOpen(false); }} onOpenChangeComplete={(next) => { if (!next && !open) finish(); }}>
      <Dialog.Portal>
        <Dialog.Backdrop className="dialog-backdrop" />
        <Dialog.Popup className="dialog" aria-describedby={undefined}>
          <div className="dialog-head">
            <Dialog.Title className={brand ? 'dialog-title-brand' : undefined}>{brand && <BrandMark size={18}/>}{title}</Dialog.Title>
            <Dialog.Close className="icon-button" aria-label={closeLabel} disabled={!dismissible}>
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
