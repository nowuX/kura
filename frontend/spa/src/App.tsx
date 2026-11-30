import { LoaderCircle } from "lucide-react";
import { m } from "@/paraglide/messages";

export function App() {
  return (
    <main className="grid min-h-dvh place-items-center">
      <p
        role="status"
        className="flex items-center gap-2 text-muted-foreground"
      >
        <LoaderCircle
          aria-hidden
          className="size-5 animate-spin motion-reduce:animate-none"
        />
        {m.loading()}
      </p>
    </main>
  );
}
