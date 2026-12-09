import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { Plus } from "lucide-react";
import { useState } from "react";
import {
  albumHeaderQueryKey,
  createAlbumMutation,
  listAlbumsQueryKey,
} from "@/api/@tanstack/react-query.gen";
import { Field } from "@/components/field";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogClose,
  DialogContent,
  DialogFooter,
  DialogTitle,
  DialogTrigger,
} from "@/components/ui/dialog";
import { errorMessage, fieldMessage } from "@/errors/messages";
import { m } from "@/paraglide/messages";

/**
 * The button that creates an album, and its dialog asking for the name,
 * which then opens the new album (design/frontend-screens.md). `api` checks
 * the name; its errors for the field are marked on it.
 */
export function CreateAlbum() {
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const [isOpen, setIsOpen] = useState(false);
  const create = useMutation({
    ...createAlbumMutation(),
    onSuccess: (album) => {
      // The answer is its header too, so the page needs no request.
      queryClient.setQueryData(
        albumHeaderQueryKey({ path: { id: album.id } }),
        album,
      );
      // The event follows, but this screen asked for it.
      queryClient.invalidateQueries({ queryKey: listAlbumsQueryKey() });
      navigate({ to: "/albums/$albumId", params: { albumId: album.id } });
    },
  });
  const nameError = fieldMessage(create.error, "name");
  const open = (isOpening: boolean) => {
    setIsOpen(isOpening);
    if (isOpening) {
      create.reset();
    }
  };
  return (
    <Dialog open={isOpen} onOpenChange={open}>
      <DialogTrigger asChild>
        <Button>
          <Plus aria-hidden />
          {m.create_album()}
        </Button>
      </DialogTrigger>
      <DialogContent aria-describedby={undefined}>
        <DialogTitle>{m.create_album()}</DialogTitle>
        <form
          className="grid gap-4"
          onSubmit={(event) => {
            event.preventDefault();
            const form = new FormData(event.currentTarget);
            create.mutate({ body: { name: String(form.get("name")) } });
          }}
        >
          <Field
            label={m.album_name()}
            error={nameError}
            name="name"
            autoComplete="off"
            required
          />
          {create.isError && nameError === undefined && (
            <p role="alert" className="text-destructive text-sm">
              {errorMessage(create.error)}
            </p>
          )}
          <DialogFooter>
            <DialogClose>{m.cancel()}</DialogClose>
            <Button type="submit" disabled={create.isPending}>
              {m.create()}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
