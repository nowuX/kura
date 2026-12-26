import { type ChildProcess, spawn } from "node:child_process";
import { randomBytes } from "node:crypto";
import { once } from "node:events";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test as base, expect, type Page } from "@playwright/test";

const REPOSITORY = join(import.meta.dirname, "../../..");
const BINARIES = join(REPOSITORY, "target/debug");
const WEB = join(REPOSITORY, "frontend/spa/dist");
const START_TIMEOUT_MS = 10_000;
const STOP_TIMEOUT_MS = 3_000;

export const OWNER = { name: "Ana", password: "correct horse battery" };

/** A Kura of its own: a new data folder, `api` and `codec`. */
export interface Instance {
  url: string;
  setupCode: string;
}

interface Fixtures {
  /** Of one test, removed after it, with the instance's data in `data`. */
  folder: string;
  /** The host of its address, which the browser must find on this machine. */
  host: string;
  /** Not set up yet. */
  instance: Instance;
  /** The address of an instance with `OWNER`, whom no browser has signed in. */
  kura: string;
}

export const test = base.extend<Fixtures>({
  host: ["localhost", { option: true }],
  // biome-ignore lint/correctness/noEmptyPattern: Playwright reads the fixtures from the pattern
  folder: async ({}, use) => {
    const folder = await mkdtemp(join(tmpdir(), "kura-e2e-"));
    try {
      await use(folder);
    } finally {
      await rm(folder, { recursive: true, force: true });
    }
  },
  instance: async ({ folder, host }, use) => {
    let api: ChildProcess | undefined;
    let codec: ChildProcess | undefined;
    try {
      const { config, url } = await writeConfig(folder, host);
      api = start("api", config.api);
      const [setupCode] = await Promise.all([
        output(api, /\b[0-9a-f]{32}\b/),
        output(api, /listening/),
      ]);
      codec = start("codec", config.codec);
      codec.stdout?.resume();
      await use({ url, setupCode });
    } finally {
      await stop(codec, "SIGTERM");
      // Its data goes with it, so there is nothing to finish.
      await stop(api, "SIGKILL");
    }
  },
  kura: async ({ instance, playwright }, use) => {
    const request = await playwright.request.newContext();
    // Only the browser finds `host` on this machine.
    const { host, port } = new URL(instance.url);
    const answer = await request.post(`http://localhost:${port}/api/v1/setup`, {
      headers: { host, origin: instance.url },
      data: { code: instance.setupCode, ...OWNER },
    });
    expect(answer.status()).toBe(204);
    await request.dispose();
    await use(instance.url);
  },
});

export { expect };

/** Signs in on the login page, as `OWNER` unless told. */
export async function signIn(
  page: Page,
  password = OWNER.password,
  name = OWNER.name,
) {
  await page.getByLabel("User name").fill(name);
  await page.getByLabel("Password").fill(password);
  await page.getByRole("button", { name: "Sign in" }).click();
}

export async function logOut(page: Page) {
  await page.getByRole("button", { name: "Account menu" }).click();
  await page.getByRole("menuitem", { name: "Log out" }).click();
}

/** The screen only a signed-in user sees. */
export function photos(page: Page) {
  return page.getByRole("heading", { name: "Photos" });
}

async function writeConfig(folder: string, host: string) {
  const path = (name: string) => JSON.stringify(join(folder, name));
  const port = await freePort();
  const url = `http://${host}:${port}`;
  const config = {
    api: join(folder, "api.toml"),
    codec: join(folder, "codec.toml"),
  };
  await writeFile(join(folder, "token"), randomBytes(32).toString("hex"));
  await writeFile(
    config.api,
    `public_url = "${url}"
listen = "127.0.0.1:${port}"
data_dir = ${path("data")}
web_dir = ${JSON.stringify(WEB)}
[workers]
socket = ${path("workers.sock")}
[workers.codec]
token_file = ${path("token")}
`,
  );
  await writeFile(
    config.codec,
    `api_socket = ${path("workers.sock")}
data_dir = ${path("data")}
token_file = ${path("token")}
concurrency = 1
`,
  );
  return { config, url };
}

export async function freePort(): Promise<number> {
  const server = createServer().listen(0, "127.0.0.1");
  await once(server, "listening");
  const address = server.address();
  server.close();
  await once(server, "close");
  if (address === null || typeof address === "string") {
    throw new Error("no port");
  }
  return address.port;
}

function start(binary: string, config: string): ChildProcess {
  return spawn(join(BINARIES, binary), ["--config", config], {
    stdio: ["ignore", "pipe", "inherit"],
  });
}

/** The first match of `pattern` in what the process logs from now on. */
function output(child: ChildProcess, pattern: RegExp): Promise<string> {
  return new Promise((resolve, reject) => {
    let text = "";
    const settle = (finish: () => void) => {
      clearTimeout(timeout);
      child.off("error", reject);
      child.off("exit", onExit);
      child.stdout?.off("data", onData);
      // Drained, so the process never blocks on a full pipe.
      child.stdout?.resume();
      finish();
    };
    const fail = (reason: string) =>
      settle(() => reject(new Error(`${reason} before ${pattern}:\n${text}`)));
    const onExit = () => fail("exit");
    const onData = (chunk: Buffer) => {
      text += chunk;
      const [match] = pattern.exec(text) ?? [];
      if (match !== undefined) {
        settle(() => resolve(match));
      }
    };
    const timeout = setTimeout(() => fail("timeout"), START_TIMEOUT_MS);
    child.once("error", reject);
    child.once("exit", onExit);
    child.stdout?.on("data", onData);
  });
}

async function stop(child: ChildProcess | undefined, signal: NodeJS.Signals) {
  if (!child || child.exitCode !== null || child.signalCode !== null) {
    return;
  }
  const exit = once(child, "exit");
  const timeout = setTimeout(() => child.kill("SIGKILL"), STOP_TIMEOUT_MS);
  child.kill(signal);
  await exit;
  clearTimeout(timeout);
}
