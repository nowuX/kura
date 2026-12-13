import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { Plus } from "lucide-react";
import { useState } from "react";
import {
  albumHeaderQueryKey,
  createAlbumMutation,
  listAlbumsQueryKey,
} from "@/api/@tanstack/react-query.gen";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogTitle,
  DialogTrigger,
} from "@/components/ui/dialog";
import { m } from "@/paraglide/messages";
import { AlbumNameForm } from "./name-form";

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
    },
  });
  const open = (isOpening: boolean) => {
    setIsOpen(isOpening);
    // Closed while it creates, the new album is not opened.
    create.reset();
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
        <AlbumNameForm
          error={create.error}
          submitLabel={m.create()}
          isDisabled={create.isPending || create.isSuccess}
          onSubmit={(name) =>
            create.mutate(
              { body: { name } },
              {
                onSuccess: ({ id }) =>
                  navigate({ to: "/albums/$albumId", params: { albumId: id } }),
              },
            )
          }
        />
      </DialogContent>
    </Dialog>
  );
}
