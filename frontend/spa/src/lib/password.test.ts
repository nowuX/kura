import { afterEach, expect, test, vi } from "vitest";
import { generatePassword } from "./password";

afterEach(() => vi.restoreAllMocks());

test("a generated password has 20 letters and digits, new each time", () => {
  const passwords = Array.from({ length: 200 }, generatePassword);
  for (const password of passwords) {
    expect(password).toMatch(/^[A-Za-z0-9]{20}$/);
  }
  expect(new Set(passwords).size).toBe(200);
  expect(new Set(passwords.join("")).size).toBe(62);
});

test("a byte that would favor some characters is drawn again", () => {
  const bytes = [255, 248, 247, 0, 61, 62];
  vi.spyOn(crypto, "getRandomValues").mockImplementation((array) => {
    (array as unknown as Uint8Array)[0] = bytes.shift() ?? 1;
    return array;
  });
  expect(generatePassword()).toBe(`9A9A${"B".repeat(16)}`);
});
