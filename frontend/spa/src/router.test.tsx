import { QueryClientProvider } from "@tanstack/react-query";
import { createMemoryHistory, RouterProvider } from "@tanstack/react-router";
import { renderToString } from "react-dom/server";
import { beforeEach, expect, test, vi } from "vitest";
import { client } from "@/api/client.gen";
import { overwriteGetLocale } from "@/paraglide/runtime";
import { configureApi, createQueryClient } from "./query";
import { createAppRouter } from "./router";
import { createUploads } from "./uploads/uploads";

// They live on the browser's storage; the end-to-end tests cover them.
vi.mock("@/components/language-selector", () => ({
  LanguageSelector: () => null,
}));
vi.mock("@/components/theme-selector", () => ({
  ThemeSelector: () => null,
}));
vi.mock("@/grid/timeline", () => ({
  Timeline: () => null,
  ViewGrid: () => null,
}));
vi.mock("@/viewer/viewer", () => ({ viewerOf: () => () => null }));
vi.mock("@/albums/album-list", () => ({ AlbumList: () => null }));
vi.mock("@/albums/add-photos", () => ({ AddPhotos: () => null }));
vi.mock("@/albums/album-page", () => ({
  AlbumPage: () => null,
  AlbumViewer: () => null,
  loadAlbum: async () => {},
}));
// The sizes and the dates read the language from the browser.
vi.mock("@/uploads/sizes", () => ({}));
vi.mock("@/grid/dates", () => ({}));

vi.stubGlobal("window", new EventTarget());
const uploads = createUploads(() => {});
vi.unstubAllGlobals();

const session = { start: vi.fn(), finish: vi.fn(), lost: vi.fn() };

/** What `api` answers: who is signed in, and whether setup is needed. */
let me: () => Response;
let needsSetup: boolean;

beforeEach(() => {
  overwriteGetLocale(() => "en");
  me = signedOut;
  needsSetup = false;
  configureApi(session.lost);
  client.setConfig({
    baseUrl: "https://photos.example.com",
    fetch: async (request) => {
      const { pathname } = new URL((request as Request).url);
      switch (pathname) {
        case "/api/v1/me":
          return me();
        case "/api/v1/setup":
          return Response.json({ needed: needsSetup });
        default:
          throw new TypeError(`no request expected to ${pathname}`);
      }
    },
  });
});

function signedIn(name: string) {
  return () => Response.json({ name, is_owner: true });
}

function signedOut() {
  return new Response(null, { status: 401 });
}

/** The page at `path`. Redirects need a browser: see the end-to-end tests. */
async function open(path: string) {
  const queryClient = createQueryClient();
  const history = createMemoryHistory({ initialEntries: [path] });
  const router = createAppRouter(queryClient, session, uploads, history);
  await router.load();
  const html = renderToString(
    <QueryClientProvider client={queryClient}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  );
  return {
    html,
    routes: router.state.matches.map(({ routeId }) => routeId),
  };
}

test("the photos are the home, inside the shell", async () => {
  me = signedIn("élise");
  const { html, routes } = await open("/");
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
  me = signedIn("ana");
  const { html, routes } = await open("/photos/0193");
  expect(routes.at(-2)).toBe("/shell/photos");
  expect(routes.at(-1)).toBe("/shell/photos/photos/$assetId");
  expect(html).toContain('aria-current="page"');
});

test.each([
  ["/favorites", "Favorites"],
  ["/recent", "Recently added"],
  ["/archive", "Archive"],
  ["/trash", "Trash"],
])(
  "%s is a Library grid inside the shell, with its viewer",
  async (path, title) => {
    me = signedIn("ana");
    const grid = await open(path);
    expect(grid.routes).toEqual([
      "__root__",
      "/shell",
      `/shell${path}`,
      `/shell${path}/`,
    ]);
    expect(grid.html).toContain(`>${title}</h1>`);
    expect(grid.html).toContain("Upload");
    const viewer = await open(`${path}/photos/0193`);
    expect(viewer.routes.at(-2)).toBe(`/shell${path}`);
    expect(viewer.routes.at(-1)).toBe(`/shell${path}/photos/$assetId`);
    expect(viewer.html).toContain(`>${title}</h1>`);
  },
);

test("on phones, the Library lists its screens", async () => {
  me = signedIn("ana");
  const { html, routes } = await open("/library");
  expect(routes).toEqual(["__root__", "/shell", "/shell/library"]);
  expect(html).toContain(">Library</h1>");
});

test("the account page is inside the shell, for the owner and for others", async () => {
  vi.stubGlobal("__SOURCE_URL__", "https://source.example.com/");
  me = signedIn("ana");
  const { html, routes } = await open("/account");
  expect(routes).toEqual(["__root__", "/shell", "/shell/account"]);
  expect(html).toContain(">ana</h1>");
  expect(html).toContain(">owner<");
  expect(html).toContain("Source code");
  expect(html).toContain("New API key");
  me = () => Response.json({ name: "bea", is_owner: false });
  const other = await open("/account");
  expect(other.html).toContain(">bea</h1>");
  expect(other.html).not.toContain(">owner<");
  vi.unstubAllGlobals();
});

test("the admin panel is for the owner; to anyone else it is not found", async () => {
  me = signedIn("ana");
  const { html, routes } = await open("/admin/users");
  expect(routes).toEqual([
    "__root__",
    "/shell",
    "/shell/admin",
    "/shell/admin/admin/users",
  ]);
  expect(html).toContain(">Administration</h1>");
  expect(html).toMatch(/<a[^>]*aria-current="page"[^>]*>Users</);
  expect(html).toContain("New user");
  me = () => Response.json({ name: "bea", is_owner: false });
  const other = await open("/admin/users");
  const unknown = await open("/nothing");
  expect(other.html).toContain("Nothing here");
  expect(other.html).toBe(unknown.html);
});

test("the login and the setup need no session", async () => {
  const login = await open("/login");
  expect(login.html).toContain("Forgot your password?");
  expect(login.html).not.toContain("Upload");
  needsSetup = true;
  const setup = await open("/setup");
  expect(setup.html).toContain("docker compose logs api");
  expect(setup.html).not.toContain("Upload");
});

test("any other address is not found", async () => {
  for (const path of [
    "/nothing",
    "/photos",
    "/admin",
    "/photos/0193/more",
    "/favorites/photos",
    "/trash/photos/0193/more",
  ]) {
    const { html } = await open(path);
    expect(html, path).toContain("Nothing here");
    expect(html, path).not.toContain("Upload");
  }
});

test.each([
  ["/", "Upload"],
  ["/login", "Source code"],
])("%s says why it cannot load, in its place", async (path, place) => {
  const errors = [{ code: "auth.busy", message: "" }];
  me = () => Response.json({ errors }, { status: 429 });
  const { html } = await open(path);
  expect(html).toContain("Too many attempts, wait a moment.");
  expect(html).toContain("Try again");
  expect(html).toContain(place);
  expect(html).not.toContain("Account menu");
  expect(html).not.toContain("<form");
  expect(html.match(/<main/g)).toHaveLength(1);
});
