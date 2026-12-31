import { Link } from "@tanstack/react-router";
import { Logo } from "@/components/logo";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages";

/** The mark and the name, which lead to the timeline. */
export function HomeLink({
  className,
  nameClassName,
}: {
  className?: string;
  nameClassName?: string;
}) {
  return (
    <Link
      to="/"
      className={cn(
        "flex items-center gap-2 rounded-lg font-medium outline-none focus-visible:ring-3 focus-visible:ring-ring/50",
        className,
      )}
    >
      <Logo className="size-8" />
      <span className={nameClassName}>{m.app_name()}</span>
    </Link>
  );
}
