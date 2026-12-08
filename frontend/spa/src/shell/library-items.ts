import { Archive, Clock, Heart, type LucideIcon, Trash2 } from "lucide-react";
import { m } from "@/paraglide/messages";

/** The screens of the Library, in the sidebar and on `/library`. */
export const libraryItems: readonly {
  to: "/favorites" | "/recent" | "/archive" | "/trash";
  Icon: LucideIcon;
  label: () => string;
}[] = [
  { to: "/favorites", Icon: Heart, label: m.nav_favorites },
  { to: "/recent", Icon: Clock, label: m.nav_recent },
  { to: "/archive", Icon: Archive, label: m.nav_archive },
  { to: "/trash", Icon: Trash2, label: m.nav_trash },
];
