import type { QueryClient } from "@tanstack/react-query";
import {
  createRootRouteWithContext,
  createRoute,
  createRouter,
  type RouterHistory,
} from "@tanstack/react-router";
import { meOptions } from "@/api/@tanstack/react-query.gen";
import { Failure, FailurePage } from "./screens/failure";
import { Loading, LoadingPage } from "./screens/loading";
import { Login } from "./screens/login";
import { NotFound, NotFoundPage } from "./screens/not-found";
import { Photos } from "./screens/photos";
import { Setup } from "./screens/setup";
import { Shell } from "./shell/shell";

const root = createRootRouteWithContext<{ queryClient: QueryClient }>()({
  notFoundComponent: NotFoundPage,
});

/** What stands for a route outside the shell until it is ready, or if it fails. */
const standalone = {
  pendingComponent: LoadingPage,
  errorComponent: FailurePage,
};

const login = createRoute({
  getParentRoute: () => root,
  path: "/login",
  component: Login,
  ...standalone,
});

const setup = createRoute({
  getParentRoute: () => root,
  path: "/setup",
  component: Setup,
  ...standalone,
});

const shell = createRoute({
  getParentRoute: () => root,
  id: "shell",
  component: Shell,
  ...standalone,
  loader: async ({ context }) => {
    await context.queryClient.ensureQueryData(meOptions());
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
});

const routeTree = root.addChildren([
  login,
  setup,
  shell.addChildren([photos.addChildren([timeline, viewer])]),
]);

/** `history` replaces the browser's, in tests. */
export function createAppRouter(
  queryClient: QueryClient,
  history?: RouterHistory,
) {
  return createRouter({
    routeTree,
    context: { queryClient },
    history,
    // An unknown address has no shell around it.
    notFoundMode: "root",
    defaultPendingMs: 0,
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
