import mark from "../../../../assets/favicon.svg";

/** The mark; the name is written next to it, so it has no text of its own. */
export function Logo({ className }: { className?: string }) {
  return <img src={mark} alt="" draggable={false} className={className} />;
}
