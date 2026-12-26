import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useId, useState } from "react";
import {
  listJobsQueryKey,
  reprocessAllMutation,
} from "@/api/@tanstack/react-query.gen";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogTitle,
  DialogTrigger,
} from "@/components/ui/dialog";
import { m } from "@/paraglide/messages";
import { ReauthenticatedForm } from "./reauthenticated-form";

/** The button that processes every photo and video again, and its dialog. */
export function ReprocessAll() {
  const queryClient = useQueryClient();
  const [isOpen, setIsOpen] = useState(false);
  const reprocess = useMutation({
    ...reprocessAllMutation(),
    // The password is not kept once it is no longer shown.
    gcTime: 0,
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: listJobsQueryKey() });
    },
  });
  const note = useId();
  return (
    <Dialog
      open={isOpen}
      onOpenChange={(isOpening) => {
        reprocess.reset();
        setIsOpen(isOpening);
      }}
    >
      <DialogTrigger asChild>
        <Button variant="outline">{m.reprocess_all()}</Button>
      </DialogTrigger>
      <DialogContent aria-describedby={note}>
        <DialogTitle>{m.reprocess_all_confirm()}</DialogTitle>
        <p id={note} className="text-muted-foreground text-sm">
          {m.reprocess_all_detail()}
        </p>
        <ReauthenticatedForm
          error={reprocess.error}
          submitLabel={m.reprocess_all()}
          isDisabled={reprocess.isPending}
          onSubmit={(_, current_password) =>
            reprocess.mutate(
              { body: { current_password } },
              { onSuccess: () => setIsOpen(false) },
            )
          }
        />
      </DialogContent>
    </Dialog>
  );
}
