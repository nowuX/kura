import type { QueryClient } from "@tanstack/react-query";
import {
  createRootRouteWithContext,
  createRoute,
  createRouter,
  type RouterHistory,
  redirect,
} from "@tanstack/react-router";
import { meOptions, statusOptions } from "@/api/@tanstack/react-query.gen";
import { isUnauthorized } from "./errors/api-error";
import { Failure } from "./screens/failure";
import { Loading } from "./screens/loading";
import { Login, LoginFailure, LoginLoading } from "./screens/login";
import { NotFound, NotFoundPage } from "./screens/not-found";
import { Photos } from "./screens/photos";
import { Setup, SetupFailure, SetupLoading } from "./screens/setup";
import type { Session } from "./session";
import { Shell, ShellFailure, ShellLoading } from "./shell/shell";
import type { Uploads } from "./uploads/uploads";
import { Viewer } from "./viewer/viewer";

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
  component: Viewer,
});

const routeTree = root.addChildren([
  login,
  setup,
  shell.addChildren([photos.addChildren([timeline, viewer])]),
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
