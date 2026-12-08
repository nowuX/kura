import type { ReactNode } from "react";
import { m } from "@/paraglide/messages";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogTitle,
  AlertDialogTrigger,
} from "./ui/alert-dialog";

/**
 * Asks before deleting forever, with the count (design/frontend-screens.md):
 * opened by `children`, the button, or by a key through `open`.
 */
export function ConfirmForever({
  count,
  action,
  container,
  open,
  onOpenChange,
  returnFocus,
  onConfirm,
  children,
}: {
  count: number;
  /** What the confirming button says. */
  action: string;
  container?: HTMLElement;
  open?: boolean;
  onOpenChange?: (isOpen: boolean) => void;
  /** What had the focus when a key opened it, which takes it back. */
  returnFocus?: HTMLElement | null;
  onConfirm: () => void;
  children?: ReactNode;
}) {
  return (
    <AlertDialog open={open} onOpenChange={onOpenChange}>
      {children && <AlertDialogTrigger asChild>{children}</AlertDialogTrigger>}
      <AlertDialogContent
        container={container}
        onCloseAutoFocus={(event) => {
          if (returnFocus) {
            event.preventDefault();
            returnFocus.focus({ preventScroll: true });
          }
        }}
      >
        <AlertDialogTitle>{m.purge_confirm({ count })}</AlertDialogTitle>
        <AlertDialogDescription>{m.cannot_be_undone()}</AlertDialogDescription>
        <AlertDialogFooter>
          <AlertDialogCancel>{m.cancel()}</AlertDialogCancel>
          <AlertDialogAction onClick={onConfirm}>{action}</AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
