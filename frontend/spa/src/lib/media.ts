/** The address of an asset's thumbnail or preview. */
export function mediaUrl(
  id: string,
  kind: "thumb" | "preview",
  v: string | undefined,
): string {
  // Without its `v`, `api` leads to the current one.
  return `/api/v1/assets/${id}/${kind}${v === undefined ? "" : `?v=${v}`}`;
}
