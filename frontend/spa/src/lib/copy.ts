/**
 * Copies what a text field holds, and says whether it could; if not, its text
 * is left selected. The clipboard only exists in a secure context, so plain
 * HTTP copies the old way (design/frontend.md).
 */
export async function copyField(input: HTMLInputElement): Promise<boolean> {
  if (navigator.clipboard) {
    try {
      await navigator.clipboard.writeText(input.value);
      return true;
    } catch {
      // Not allowed to: the old way may be.
    }
  }
  input.focus();
  input.select();
  return document.execCommand("copy");
}
