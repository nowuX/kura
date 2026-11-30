import { Outlet } from "@tanstack/react-router";
import { Failure } from "@/screens/failure";
import { Loading } from "@/screens/loading";
import { AccountMenu } from "./account-menu";
import { Frame } from "./frame";

export function Shell() {
  return (
    <Frame account={<AccountMenu />}>
      <Outlet />
    </Frame>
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
