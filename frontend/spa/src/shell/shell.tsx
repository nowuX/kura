import { getRouteApi, Outlet } from "@tanstack/react-router";
import { useLayoutEffect } from "react";
import { OfflineNotice } from "@/live/offline-notice";
import { followEvents } from "@/live/stream";
import { Failure } from "@/screens/failure";
import { Loading } from "@/screens/loading";
import { UploadButton } from "@/uploads/upload-button";
import { UploadPanel } from "@/uploads/upload-panel";
import { AccountMenu } from "./account-menu";
import { Frame } from "./frame";

const shell = getRouteApi("/shell");

export function Shell() {
  const { queryClient, uploads } = shell.useRouteContext();
  // Before the screens ask for their data, which the stream then follows.
  useLayoutEffect(
    () => followEvents(queryClient, uploads),
    [queryClient, uploads],
  );
  return (
    <>
      <Frame
        upload={<UploadButton uploads={uploads} />}
        account={<AccountMenu />}
      >
        <Outlet />
      </Frame>
      <UploadPanel uploads={uploads} />
      <OfflineNotice />
    </>
  );
}

/** Until the session is known. */
export function ShellLoading() {
  return (
    <Frame>
      <Loading />
    </Frame>
  );
}

/** When whether there is a session cannot be known. */
export function ShellFailure({ error }: { error: unknown }) {
  return (
    <Frame>
      <Failure error={error} />
    </Frame>
  );
}
