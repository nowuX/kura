import type { QueryClient } from "@tanstack/react-query";
import {
  createRootRouteWithContext,
  createRoute,
  createRouter,
  type RouterHistory,
  redirect,
} from "@tanstack/react-router";
import { meOptions, statusOptions } from "@/api/@tanstack/react-query.gen";
import { AdminPanel, requireOwner } from "./admin/admin-panel";
import { Jobs } from "./admin/jobs";
import { Users } from "./admin/users";
import { AddPhotos } from "./albums/add-photos";
import { AlbumList } from "./albums/album-list";
import { AlbumPage, AlbumViewer, loadAlbum } from "./albums/album-page";
import { isUnauthorized } from "./errors/api-error";
import { Account } from "./screens/account";
import { Failure } from "./screens/failure";
import { Archive, Favorites, Library, Recent, Trash } from "./screens/library";
import { Loading } from "./screens/loading";
import { Login, LoginFailure, LoginLoading } from "./screens/login";
import { NotFound, NotFoundPage } from "./screens/not-found";
import { Photos } from "./screens/photos";
import { Setup, SetupFailure, SetupLoading } from "./screens/setup";
import type { Session } from "./session";
import { Shell, ShellFailure, ShellLoading } from "./shell/shell";
import type { Uploads } from "./uploads/uploads";
import { viewerOf } from "./viewer/viewer";

const root = createRootRouteWithContext<{
  queryClient: QueryClient;
  session: Session;
  uploads: Uploads;
}>()({
  notFoundComponent: NotFoundPage,
});

const login = createRoute({
  getParentRoute: () => root,
  path: "/login",
  component: Login,
  pendingComponent: LoginLoading,
  errorComponent: LoginFailure,
  validateSearch: ({ next }: Record<string, unknown>): { next?: string } =>
    typeof next === "string" ? { next } : {},
  beforeLoad: async ({ context: { queryClient } }) => {
    if (await needsSetup(queryClient)) {
      throw redirect({ to: "/setup", replace: true });
    }
    if (await hasSession(queryClient)) {
      throw redirect({ to: "/", replace: true });
    }
  },
});

const setup = createRoute({
  getParentRoute: () => root,
  path: "/setup",
  component: Setup,
  pendingComponent: SetupLoading,
  errorComponent: SetupFailure,
  beforeLoad: async ({ context: { queryClient } }) => {
    if (!(await needsSetup(queryClient))) {
      throw redirect({ to: "/login", replace: true });
    }
  },
});

const shell = createRoute({
  getParentRoute: () => root,
  id: "shell",
  component: Shell,
  pendingComponent: ShellLoading,
  errorComponent: ShellFailure,
  // Nothing inside the shell starts before the session is known: `beforeLoad`
  // runs from the outside in, while loaders run all at once.
  beforeLoad: async ({ context: { queryClient }, location }) => {
    try {
      await queryClient.ensureQueryData(meOptions());
    } catch (error) {
      if (isUnauthorized(error)) {
        const search = { next: location.href };
        throw redirect({ to: "/login", search, replace: true });
      }
      throw error;
    }
  },
});

// The grid stays drawn under the viewer, so "back" returns to the same place.
const photos = createRoute({
  getParentRoute: () => shell,
  id: "photos",
  component: Photos,
});

const timeline = createRoute({ getParentRoute: () => photos, path: "/" });

const viewer = createRoute({
  getParentRoute: () => photos,
  path: "/photos/$assetId",
  component: viewerOf("timeline"),
});

// The user's albums (design/frontend-screens.md).
const albums = createRoute({ getParentRoute: () => shell, path: "/albums" });
const albumList = createRoute({
  getParentRoute: () => albums,
  path: "/",
  component: AlbumList,
});

// An album and its "Add photos". Whether the album exists decides both
// screens, so its route answers for them.
const album = createRoute({
  getParentRoute: () => albums,
  path: "$albumId",
  notFoundComponent: NotFound,
  loader: ({ context: { queryClient }, params: { albumId } }) =>
    loadAlbum(queryClient, albumId),
});
// The album's page, with its viewer nested under it like the timeline's.
const albumPage = createRoute({
  getParentRoute: () => album,
  id: "page",
  component: AlbumPage,
});
const albumGrid = createRoute({ getParentRoute: () => albumPage, path: "/" });
const albumViewer = createRoute({
  getParentRoute: () => albumPage,
  path: "/photos/$assetId",
  component: AlbumViewer,
});
const addPhotos = createRoute({
  getParentRoute: () => album,
  path: "/add",
  component: AddPhotos,
});

// The screens of the Library (design/frontend-screens.md).
const library = createRoute({
  getParentRoute: () => shell,
  path: "/library",
  component: Library,
});

// Each with its viewer nested under it, like the timeline's.
const favorites = createRoute({
  getParentRoute: () => shell,
  path: "/favorites",
  component: Favorites,
});
const favoritesGrid = createRoute({
  getParentRoute: () => favorites,
  path: "/",
});
const favoritesViewer = createRoute({
  getParentRoute: () => favorites,
  path: "/photos/$assetId",
  component: viewerOf("favorites"),
});

const recent = createRoute({
  getParentRoute: () => shell,
  path: "/recent",
  component: Recent,
});
const recentGrid = createRoute({ getParentRoute: () => recent, path: "/" });
const recentViewer = createRoute({
  getParentRoute: () => recent,
  path: "/photos/$assetId",
  component: viewerOf("recent"),
});

const archive = createRoute({
  getParentRoute: () => shell,
  path: "/archive",
  component: Archive,
});
const archiveGrid = createRoute({ getParentRoute: () => archive, path: "/" });
const archiveViewer = createRoute({
  getParentRoute: () => archive,
  path: "/photos/$assetId",
  component: viewerOf("archive"),
});

const trash = createRoute({
  getParentRoute: () => shell,
  path: "/trash",
  component: Trash,
});
const trashGrid = createRoute({ getParentRoute: () => trash, path: "/" });
const trashViewer = createRoute({
  getParentRoute: () => trash,
  path: "/photos/$assetId",
  component: viewerOf("trash"),
});

const account = createRoute({
  getParentRoute: () => shell,
  path: "/account",
  component: Account,
});

// The admin panel, for the owner only (design/frontend-screens.md).
const admin = createRoute({
  getParentRoute: () => shell,
  id: "admin",
  component: AdminPanel,
  beforeLoad: ({ context: { queryClient } }) => requireOwner(queryClient),
});
const adminUsers = createRoute({
  getParentRoute: () => admin,
  path: "/admin/users",
  component: Users,
});
const adminJobs = createRoute({
  getParentRoute: () => admin,
  path: "/admin/jobs",
  component: Jobs,
});

const routeTree = root.addChildren([
  login,
  setup,
  shell.addChildren([
    photos.addChildren([timeline, viewer]),
    albums.addChildren([
      albumList,
      album.addChildren([
        albumPage.addChildren([albumGrid, albumViewer]),
        addPhotos,
      ]),
    ]),
    library,
    favorites.addChildren([favoritesGrid, favoritesViewer]),
    recent.addChildren([recentGrid, recentViewer]),
    archive.addChildren([archiveGrid, archiveViewer]),
    trash.addChildren([trashGrid, trashViewer]),
    account,
    admin.addChildren([adminUsers, adminJobs]),
  ]),
]);

function needsSetup(queryClient: QueryClient): Promise<boolean> {
  return queryClient
    .fetchQuery({ ...statusOptions(), staleTime: 0 })
    .then(({ needed }) => needed);
}

async function hasSession(queryClient: QueryClient): Promise<boolean> {
  try {
    await queryClient.fetchQuery({ ...meOptions(), staleTime: 0 });
    return true;
  } catch (error) {
    if (isUnauthorized(error)) {
      return false;
    }
    throw error;
  }
}

/** `history` replaces the browser's, in tests. */
export function createAppRouter(
  queryClient: QueryClient,
  session: Session,
  uploads: Uploads,
  history?: RouterHistory,
) {
  return createRouter({
    routeTree,
    context: { queryClient, session, uploads },
    history,
    // An unknown address has no shell around it.
    notFoundMode: "root",
    defaultPendingMs: 200,
    defaultPendingMinMs: 0,
    defaultPendingComponent: Loading,
    defaultErrorComponent: Failure,
    defaultNotFoundComponent: NotFound,
  });
}

declare module "@tanstack/react-router" {
  interface Register {
    router: ReturnType<typeof createAppRouter>;
  }
}
