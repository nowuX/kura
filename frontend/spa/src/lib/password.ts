const LENGTH = 20;
const CHARACTERS =
  "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
/** The bytes from here on would make the first characters likelier. */
const LIMIT = 256 - (256 % CHARACTERS.length);

/** A random password of letters and digits (design/frontend-screens.md). */
export function generatePassword(): string {
  let password = "";
  while (password.length < LENGTH) {
    const [byte = LIMIT] = crypto.getRandomValues(new Uint8Array(1));
    if (byte < LIMIT) {
      password += CHARACTERS[byte % CHARACTERS.length];
    }
  }
  return password;
}
