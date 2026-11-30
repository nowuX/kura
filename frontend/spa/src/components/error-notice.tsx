import { errorMessage } from "@/errors/messages";
import { m } from "@/paraglide/messages";
import { Button } from "./ui/button";

/** Why something could not be loaded, where it would be. */
export function ErrorNotice({
  error,
  onRetry,
}: {
  error: unknown;
  onRetry: () => void;
}) {
  return (
    <div className="flex flex-col items-center gap-4 text-center">
      <p role="alert">{errorMessage(error)}</p>
      <Button variant="outline" onClick={onRetry}>
        {m.retry()}
      </Button>
    </div>
  );
}
