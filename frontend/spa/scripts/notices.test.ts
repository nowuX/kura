import { describe, expect, it } from "vitest";
import { notices } from "./notices.ts";

const REACT = {
  name: "react",
  version: "19.0.0",
  identifier: "MIT",
  text: "Copyright (c) Meta\n",
};

describe("notices", () => {
  it("lists each entry with its license, by name", () => {
    const file = notices(
      [
        REACT,
        { name: "clsx", version: "2.0.0", identifier: "ISC", text: "clsx" },
      ],
      () => undefined,
    );
    expect(file).toContain("\nreact 19.0.0 (MIT)\n\nCopyright (c) Meta\n");
    expect(file.indexOf("clsx 2.0.0 (ISC)\n\nclsx\n")).toBeLessThan(
      file.indexOf("react 19.0.0"),
    );
  });

  it("lists every version of a package", () => {
    const file = notices(
      [{ ...REACT, version: "20.0.0" }, REACT],
      () => undefined,
    );
    expect(file.match(/^react .*$/gm)).toEqual([
      "react 19.0.0 (MIT)",
      "react 20.0.0 (MIT)",
    ]);
  });

  it("takes a missing text from the repository's license file", () => {
    const file = notices(
      [{ name: "shadcn-ui", identifier: "MIT" }],
      (name) => `The license of ${name}`,
    );
    expect(file).toContain("shadcn-ui (MIT)\n\nThe license of shadcn-ui\n");
  });

  it.each([undefined, "", " \n"])(
    "rejects an entry whose text is %j",
    (text) => {
      expect(() => notices([{ ...REACT, text }], () => undefined)).toThrow(
        "react 19.0.0: no license file",
      );
    },
  );

  it.each([undefined, "GPL-2.0-only"])(
    "rejects the license %s",
    (identifier) => {
      expect(() =>
        notices([{ ...REACT, identifier }], () => undefined),
      ).toThrow("is not allowed");
    },
  );
});
