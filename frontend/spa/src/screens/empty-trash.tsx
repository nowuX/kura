import { useQuery } from "@tanstack/react-query";
import { Trash2 } from "lucide-react";
import { useState } from "react";
import { emptyTrash } from "@/api/sdk.gen";
import { ConfirmForever } from "@/components/confirm-forever";
import { Button } from "@/components/ui/button";
import { errorMessage } from "@/errors/messages";
import { monthsOptions } from "@/grid/month-query";
import { useSelection } from "@/grid/selection";
import { m } from "@/paraglide/messages";

/**
 * Deletes forever everything in the trash, asked first with the count; shown
 * while the trash has something (design/frontend-screens.md).
 */
export function EmptyTrash() {
  const months = useQuery(monthsOptions("trash"));
  const selection = useSelection();
  const [isBusy, setIsBusy] = useState(false);
  /** The month list when it was emptied: until its events come, it stays. */
  const [emptiedAt, setEmptiedAt] = useState<number>();
  const [failure, setFailure] = useState<unknown>();
  const count =
    months.data?.items.reduce((sum, { count }) => sum + count, 0) ?? 0;

  const empty = async () => {
    setIsBusy(true);
    setFailure(undefined);
    try {
      await emptyTrash({ throwOnError: true });
      setEmptiedAt(months.dataUpdatedAt);
      // What was selected is gone.
      selection.clear();
    } catch (error) {
      setFailure(error);
    } finally {
      setIsBusy(false);
    }
  };

  return (
    <div className="flex items-center gap-3">
      {/* Kept, so the alert is read as it comes. */}
      <p role="alert" className="text-destructive text-sm empty:hidden">
        {failure !== undefined && errorMessage(failure)}
      </p>
      {count > 0 && (
        <ConfirmForever
          count={count}
          action={m.empty_trash()}
          onConfirm={empty}
        >
          <Button
            variant="outline"
            disabled={isBusy || emptiedAt === months.dataUpdatedAt}
          >
            <Trash2 aria-hidden />
            {m.empty_trash()}
          </Button>
        </ConfirmForever>
      )}
    </div>
  );
}
