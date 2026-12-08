import { Link, useMatch, useMatchRoute } from "@tanstack/react-router";
import { Album, Images, Library, type LucideIcon } from "lucide-react";
import { useId } from "react";
import { Logo } from "@/components/logo";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages";
import { libraryItems } from "./library-items";

const ITEM =
  "flex h-14 flex-col items-center justify-center gap-0.5 rounded-lg text-xs text-muted-foreground outline-none focus-visible:ring-3 focus-visible:ring-ring/50 focus-visible:ring-inset aria-[current=page]:text-foreground md:h-11 md:flex-row md:text-sm md:hover:bg-sidebar-accent md:aria-[current=page]:bg-sidebar-accent lg:justify-start lg:gap-3 lg:px-3";

/**
 * The bottom bar on phones, a rail of icons on medium widths and a sidebar on
 * wide ones. On phones the Library screens are behind one item, `/library`.
 */
export function Navigation() {
  // A link to "/" does not count as active on the viewer's address.
  const photos = useMatch({ from: "/shell/photos", shouldThrow: false });
  const matchRoute = useMatchRoute();
  const libraryLabel = useId();
  const isInLibrary =
    matchRoute({ to: "/library" }) !== false ||
    libraryItems.some(({ to }) => matchRoute({ to, fuzzy: true }) !== false);
  return (
    <nav
      aria-label={m.nav_main()}
      className="fixed inset-x-0 bottom-0 z-10 border-t bg-background pb-[env(safe-area-inset-bottom)] md:sticky md:inset-x-auto md:top-0 md:h-dvh md:w-16 md:border-t-0 md:border-r md:bg-sidebar md:pb-0 lg:w-56"
    >
      <div className="hidden h-14 items-center gap-2 font-medium md:flex md:max-lg:justify-center lg:px-4">
        <Logo className="size-8" />
        <span className="md:max-lg:sr-only">{m.app_name()}</span>
      </div>
      <ul className="flex md:flex-col md:gap-1 md:p-2">
        <Item
          to="/"
          Icon={Images}
          label={m.nav_photos()}
          isCurrent={!!photos}
        />
        <Item
          to="/albums"
          Icon={Album}
          label={m.nav_albums()}
          isCurrent={matchRoute({ to: "/albums", fuzzy: true }) !== false}
        />
        <Item
          to="/library"
          Icon={Library}
          label={m.nav_library()}
          isCurrent={isInLibrary}
          className="md:hidden"
        />
      </ul>
      <div className="hidden md:block md:p-2 md:pt-4">
        <p
          id={libraryLabel}
          className="px-3 pb-1 font-medium text-muted-foreground text-xs max-lg:sr-only"
        >
          {m.nav_library()}
        </p>
        <ul aria-labelledby={libraryLabel} className="flex flex-col gap-1">
          {libraryItems.map(({ to, Icon, label }) => (
            <Item
              key={to}
              to={to}
              Icon={Icon}
              label={label()}
              isCurrent={matchRoute({ to, fuzzy: true }) !== false}
            />
          ))}
        </ul>
      </div>
    </nav>
  );
}

function Item({
  to,
  Icon,
  label,
  isCurrent,
  className,
}: {
  to: "/" | "/albums" | "/library" | (typeof libraryItems)[number]["to"];
  Icon: LucideIcon;
  label: string;
  isCurrent: boolean;
  className?: string;
}) {
  return (
    <li className={cn("flex-1 md:flex-none", className)}>
      <Link
        to={to}
        title={label}
        aria-current={isCurrent ? "page" : undefined}
        className={ITEM}
      >
        <Icon aria-hidden className="size-5" />
        <span className="md:max-lg:sr-only">{label}</span>
      </Link>
    </li>
  );
}
