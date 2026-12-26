// The exit tests of `kura-cli` in 0.6 (design/roadmap.md), against the Compose stack.

import { execFile, spawn } from "node:child_process";
import { once } from "node:events";
import { copyFile, mkdir } from "node:fs/promises";
import { join } from "node:path";
import { promisify } from "node:util";
import type { Page } from "@playwright/test";
import { setUpOwner, test } from "./compose";
import { expect, OWNER } from "./instance";
import { thumbnails } from "./library";

const run = promisify(execFile);

const REPOSITORY = join(import.meta.dirname, "../../..");
const FIXTURES = join(REPOSITORY, "backend/common/tests/fixtures");
/** The binary of the release, which `pnpm e2e:compose` builds. */
const KURA_CLI = join(REPOSITORY, "target/kura-cli/kura-cli");

test("a folder uploaded once with kura-cli shows in the web", async ({
  page,
  stack,
  folder,
}) => {
  await setUpOwner(page, stack);
  const photos = join(folder, "photos");
  await mkdir(join(photos, "phone"), { recursive: true });
  await copyFile(join(FIXTURES, "full-exif.jpg"), join(photos, "a.jpg"));
  await copyFile(join(FIXTURES, "plain.png"), join(photos, "phone/b.png"));
  const env = {
    ...process.env,
    KURA_URL: stack.url,
    KURA_API_KEY: await createKey(page, stack.url),
  };
  const upload = () =>
    run(KURA_CLI, ["upload", photos, "--recursive"], { env });

  expect((await upload()).stdout).toContain("2 uploaded, 0 already present");
  await expect(thumbnails(page)).toHaveCount(2, { timeout: 20_000 });

  expect((await upload()).stdout).toBe(
    "0 uploaded, 2 already present, 0 in the trash, 0 skipped, 0 failed\n",
  );
});

test("a file that arrives to a folder watched by kura-cli shows in the web", async ({
  page,
  stack,
  folder,
}) => {
  await setUpOwner(page, stack);
  const photos = join(folder, "photos");
  await mkdir(photos);
  const env = {
    ...process.env,
    KURA_URL: stack.url,
    KURA_API_KEY: await createKey(page, stack.url),
  };
  const watching = spawn(KURA_CLI, ["upload", photos, "--watch"], {
    env,
    stdio: ["ignore", "pipe", "inherit"],
  });
  try {
    const ended = once(watching, "exit");
    await once(watching.stdout, "data");
    await copyFile(join(FIXTURES, "full-exif.jpg"), join(photos, "a.jpg"));
    await expect(thumbnails(page)).toHaveCount(1, { timeout: 30_000 });
    watching.kill("SIGTERM");
    expect(await ended).toEqual([0, null]);
  } finally {
    watching.kill("SIGKILL");
  }
});

/** An API key of the owner's. */
async function createKey(page: Page, url: string): Promise<string> {
  const answer = await page.request.post(`${url}/api/v1/auth/login`, {
    headers: { origin: url },
    data: {
      user: OWNER.name,
      password: OWNER.password,
      kind: "api_key",
      name: "kura-cli",
    },
  });
  expect(answer.status()).toBe(201);
  const { secret } = (await answer.json()) as { secret: string };
  return secret;
}
