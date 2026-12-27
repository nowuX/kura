import { execFile } from "node:child_process";
import { randomBytes } from "node:crypto";
import {
  chmod,
  mkdir,
  mkdtemp,
  readFile,
  rm,
  writeFile,
} from "node:fs/promises";
import { BlockList, isIPv4 } from "node:net";
import { networkInterfaces, tmpdir } from "node:os";
import { join } from "node:path";
import { promisify } from "node:util";
import { test as base, expect, type Page } from "@playwright/test";
import { freePort, type Instance, OWNER, photos } from "./instance";

const run = promisify(execFile);

const DEPLOY = join(import.meta.dirname, "../../../deploy/backend");
const FILES = [
  join(DEPLOY, "compose.yaml"),
  join(DEPLOY, "compose.build.yaml"),
  join(import.meta.dirname, "compose.test.yaml"),
];
const LAN_FILE = join(DEPLOY, "compose.lan.yaml");
/** Who the containers run as, and owns what they mount. */
const KURA_USER = "65532:65532";
const START_TIMEOUT_MS = 60_000;
const MAX_OUTPUT = 16 * 1024 * 1024;

interface Fixtures {
  /** Of one test, removed after it. */
  folder: string;
  /** `max_upload_size` of `api`, as kura.toml writes it; the example's if unset. */
  maxUploadSize: string | undefined;
  /** Over plain HTTP on two addresses of this machine, instead of `localhost`. */
  isProfileC: boolean;
  stack: Stack;
}

/** The images in the Compose stack, set up as deploy/backend/README.md says. */
export interface Stack extends Instance {
  /** The second address, in Profile C. */
  lanUrl: string | undefined;
  compose: (...args: string[]) => Promise<string>;
}

export const test = base.extend<Fixtures>({
  maxUploadSize: [undefined, { option: true }],
  isProfileC: [false, { option: true }],
  // biome-ignore lint/correctness/noEmptyPattern: Playwright reads the fixtures from the pattern
  folder: async ({}, use) => {
    const folder = await mkdtemp(join(tmpdir(), "kura-compose-"));
    await use(folder);
    await own(folder, `${process.getuid?.()}:${process.getgid?.()}`, ".");
    await rm(folder, { recursive: true, force: true });
  },
  stack: [
    async ({ folder, maxUploadSize, isProfileC }, use, testInfo) => {
      const port = await freePort();
      const [bindIp, lanIp] = isProfileC
        ? await networkAddresses()
        : ["127.0.0.1"];
      const url = `http://${isProfileC ? bindIp : "localhost"}:${port}`;
      const lanUrl = lanIp && `http://${lanIp}:${port}`;
      const compose = composeIn(folder, port, bindIp, lanIp);
      let isFine = false;
      await setUp(folder, { url, lanUrl, maxUploadSize });
      try {
        await compose("up", "--detach", "--no-build", "--wait");
        const log = await compose("logs", "--no-color", "api");
        const [setupCode] = /\b[0-9a-f]{32}\b/.exec(log) ?? [];
        if (setupCode === undefined) {
          throw new Error(`no setup code:\n${log}`);
        }
        await use({ url, lanUrl, setupCode, compose });
        isFine = testInfo.status === testInfo.expectedStatus;
      } finally {
        try {
          if (!isFine) {
            const body = await compose("logs", "--no-color");
            await testInfo.attach("compose.log", { body });
          }
        } finally {
          // At once: nobody needs what a clean stop, of 4 s, would keep.
          await compose("down", "--volumes", "--timeout", "0");
        }
      }
    },
    { timeout: START_TIMEOUT_MS },
  ],
  // Chromium fails the requests in flight when the host's addresses change
  // (net::ERR_NETWORK_CHANGED), as they do when a stack's network comes or
  // goes: each test has a browser of its own, open only while its stack is up.
  context: async ({ stack: _, playwright, browserName }, use) => {
    const browser = await playwright[browserName].launch();
    try {
      // With the options of the configuration, which Playwright adds.
      const context = await browser.newContext();
      try {
        await use(context);
      } finally {
        // Before the browser, or the trace is lost.
        await context.close();
      }
    } finally {
      await browser.close();
    }
  },
});

/** Two addresses of this machine that Profile C allows, none of them loopback. */
async function networkAddresses(): Promise<[string, string]> {
  const allowed = new BlockList();
  allowed.addSubnet("10.0.0.0", 8);
  allowed.addSubnet("172.16.0.0", 12);
  allowed.addSubnet("192.168.0.0", 16);
  allowed.addSubnet("100.64.0.0", 10);
  const interfaces = Object.values(networkInterfaces())
    .flatMap((addresses) => addresses ?? [])
    .filter(({ family }) => family === "IPv4")
    .map(({ address }) => address);
  // Docker's bridge works too, but Node lists it only while a container is on it.
  const { stdout } = await run("docker", [
    ...["network", "inspect", "bridge", "--format"],
    "{{range .IPAM.Config}}{{println .Gateway}}{{end}}",
  ]);
  const bridge = stdout.split("\n").filter((address) => isIPv4(address));
  const [first, second] = new Set(
    [...interfaces, ...bridge].filter((address) => allowed.check(address)),
  );
  if (first === undefined || second === undefined) {
    throw new Error(
      "Profile C needs two private or Tailscale IPv4 addresses, such as the LAN's and Docker's bridge",
    );
  }
  return [first, second];
}

function composeIn(
  folder: string,
  port: number,
  bindIp: string,
  lanIp: string | undefined,
): Stack["compose"] {
  const project = `kura-test-${randomBytes(4).toString("hex")}`;
  const files = (lanIp ? [...FILES, LAN_FILE] : FILES).flatMap((file) => [
    "--file",
    file,
  ]);
  const env = {
    ...process.env,
    KURA_VERSION: "test",
    KURA_BIND_IP: bindIp,
    KURA_LAN_IP: lanIp,
    KURA_PORT: String(port),
  };
  return async (...args) => {
    const { stdout } = await run(
      "docker",
      [
        ...["compose", "--project-name", project],
        ...["--project-directory", folder, ...files, ...args],
      ],
      { env, maxBuffer: MAX_OUTPUT },
    );
    return stdout;
  };
}

/** Creates the owner through the setup screen, and signs in. */
export async function setUpOwner(page: Page, { url, setupCode }: Stack) {
  await page.goto(url);
  await expect(page).toHaveURL(`${url}/setup`);
  await page.getByLabel("Setup code").fill(setupCode);
  await page.getByLabel("User name").fill(OWNER.name);
  await page.getByLabel("Password", { exact: true }).fill(OWNER.password);
  await page.getByRole("button", { name: "Create account" }).click();
  await expect(photos(page)).toBeAttached();
}

async function setUp(
  folder: string,
  {
    url,
    lanUrl,
    maxUploadSize,
  }: { url: string } & Pick<Stack, "lanUrl"> & Pick<Fixtures, "maxUploadSize">,
) {
  for (const path of ["api", "codec", "secrets", "data/library"]) {
    await mkdir(join(folder, path), { recursive: true });
  }
  for (const service of ["api", "codec"]) {
    const example = await readFile(
      join(DEPLOY, service, "kura.example.toml"),
      "utf8",
    );
    let config = example.replace("https://photos.example.com", url);
    if (service === "api" && maxUploadSize !== undefined) {
      config = replaceLine(
        config,
        /^max_upload_size = ".*"$/m,
        `max_upload_size = ${JSON.stringify(maxUploadSize)}`,
      );
    }
    if (service === "api" && lanUrl !== undefined) {
      config = replaceLine(config, /^trusted_proxies = .*$/m, "");
      config = replaceLine(
        config,
        /^# lan_url = ".*"$/m,
        `lan_url = ${JSON.stringify(lanUrl)}`,
      );
    }
    const path = join(folder, service, "kura.toml");
    await writeFile(path, config);
    await chmod(path, 0o644);
  }
  const token = randomBytes(32).toString("hex");
  await writeFile(join(folder, "secrets/codec_token"), token, { mode: 0o600 });
  await chmod(join(folder, "data"), 0o700);
  await own(folder, KURA_USER, "data", "secrets/codec_token");
}

function replaceLine(config: string, line: RegExp, text: string): string {
  if (!line.test(config)) {
    throw new Error(`no ${line} in the example of api`);
  }
  return config.replace(line, () => text);
}

/** Only root can: a container of its own does it, with no network. */
async function own(folder: string, user: string, ...paths: string[]) {
  await run("docker", [
    ...["run", "--rm", "--network", "none", "--user", "0:0"],
    ...["--volume", `${folder}:/kura`, "--entrypoint", "chown", "kura-codec"],
    ...["--recursive", user, ...paths.map((path) => `/kura/${path}`)],
  ]);
}
