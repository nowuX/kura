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
 * `children` is the button that opens it.
 */
export function ConfirmForever({
  count,
  action,
  container,
  onOpen,
  onConfirm,
  children,
}: {
  count: number;
  /** What the confirming button says. */
  action: string;
  container?: HTMLElement;
  onOpen?: () => void;
  onConfirm: () => void;
  children: ReactNode;
}) {
  return (
    <AlertDialog
      onOpenChange={(isOpen) => {
        if (isOpen) {
          onOpen?.();
        }
      }}
    >
      <AlertDialogTrigger asChild>{children}</AlertDialogTrigger>
      <AlertDialogContent container={container}>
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
