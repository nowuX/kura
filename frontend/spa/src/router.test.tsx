import { QueryClientProvider } from "@tanstack/react-query";
import { createMemoryHistory, RouterProvider } from "@tanstack/react-router";
import { renderToString } from "react-dom/server";
import { beforeEach, expect, test, vi } from "vitest";
import { meQueryKey } from "@/api/@tanstack/react-query.gen";
import { client } from "@/api/client.gen";
import { overwriteGetLocale } from "@/paraglide/runtime";
import { configureApi, createQueryClient } from "./query";
import { createAppRouter } from "./router";

beforeEach(() => {
  overwriteGetLocale(() => "en");
  configureApi();
  client.setConfig({
    baseUrl: "https://photos.example.com",
    fetch: () => Promise.reject(new TypeError("no request expected")),
  });
});

/** The page at `path` for the user `name`, or for one `api` cannot tell. */
async function open(path: string, name?: string) {
  const queryClient = createQueryClient();
  if (name !== undefined) {
    queryClient.setQueryData(meQueryKey(), { name, is_owner: true });
  }
  const history = createMemoryHistory({ initialEntries: [path] });
  const router = createAppRouter(queryClient, history);
  await router.load();
  const html = renderToString(
    <QueryClientProvider client={queryClient}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  );
  return { html, routes: router.state.matches.map(({ routeId }) => routeId) };
}

test("the photos are the home, inside the shell", async () => {
  const { html, routes } = await open("/", "élise");
  expect(routes).toEqual([
    "__root__",
    "/shell",
    "/shell/photos",
    "/shell/photos/",
  ]);
  expect(html).toContain("Photos");
  expect(html).toContain("Upload");
  expect(html).toContain(">É<");
});

test("the viewer is nested under the photos", async () => {
  const { html, routes } = await open("/photos/0193", "ana");
  expect(routes.at(-2)).toBe("/shell/photos");
  expect(routes.at(-1)).toBe("/shell/photos/photos/$assetId");
  expect(html).toContain('aria-current="page"');
});

test.each([
  ["/login", "Sign in to Kura"],
  ["/setup", "Set up Kura"],
])("%s needs no session", async (path, title) => {
  const fetch = vi.fn();
  client.setConfig({ fetch });
  const { html } = await open(path);
  expect(html).toContain(title);
  expect(html).not.toContain("Upload");
  expect(fetch).not.toHaveBeenCalled();
});

test("any other address is not found", async () => {
  for (const path of ["/nothing", "/photos", "/photos/0193/more"]) {
    const { html } = await open(path, "ana");
    expect(html, path).toContain("Nothing here");
    expect(html, path).not.toContain("Upload");
  }
});

test("a shell that cannot load says why", async () => {
  const errors = [{ code: "auth.busy", message: "" }];
  client.setConfig({
    fetch: async () => Response.json({ errors }, { status: 429 }),
  });
  const { html } = await open("/");
  expect(html).toContain("Too many attempts, wait a moment.");
  expect(html).toContain("Try again");
});
