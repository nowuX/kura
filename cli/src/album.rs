//! `--album`: the album the files of an upload go into (design/cli.md,
//! "Upload").

use std::{
    cell::{Cell, RefCell},
    mem,
};

use common::text::name_key;

use crate::{
    client::{self, Client, UploadError},
    retry::Server,
};

/// The most assets the server adds at once.
const BATCH: usize = 1000;

#[derive(Debug)]
pub(crate) struct Album {
    name: String,
    /// Once it was found or created.
    id: RefCell<Option<String>>,
    /// Assets of the library that are not in it yet, below [`BATCH`].
    waiting: RefCell<Vec<String>>,
    /// How many are being added now.
    adding: Cell<usize>,
}

/// Assets that did not go into the album.
#[derive(Debug, thiserror::Error)]
#[error("{count} files are in the library but were not added to the album {name:?}: {error}")]
pub(crate) struct NotAdded {
    count: usize,
    name: String,
    error: UploadError,
}

impl Album {
    pub(crate) fn new(name: String) -> Self {
        Self {
            name,
            id: RefCell::default(),
            waiting: RefCell::default(),
            adding: Cell::default(),
        }
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// The album's id. The first time, it is found or created.
    pub(crate) async fn settle(&self, server: &Server) -> Result<String, UploadError> {
        if let Some(id) = &*self.id.borrow() {
            return Ok(id.clone());
        }
        let id = server.ask(async |client| self.find(client).await).await?;
        *self.id.borrow_mut() = Some(id.clone());
        Ok(id)
    }

    async fn find(&self, client: &Client) -> Result<String, UploadError> {
        if let Some(id) = self.existing(client).await? {
            return Ok(id);
        }
        match client.create_album(&self.name).await {
            Ok(album) => Ok(album.id),
            // Created meanwhile, by another upload into the same album.
            Err(error) if error.code() == Some("album.name_taken") => {
                Ok(self.existing(client).await?.ok_or(error)?)
            }
            Err(error) => Err(error.into()),
        }
    }

    async fn existing(&self, client: &Client) -> Result<Option<String>, client::Error> {
        let key = name_key(&self.name);
        let albums = client.albums().await?;
        let mut albums = albums.into_iter();
        let found = albums.find(|album| album.owned && name_key(&album.name) == key);
        Ok(found.map(|album| album.id))
    }

    /// Adds an asset, together with others once there are enough.
    pub(crate) async fn add(&self, server: &Server, asset: &str) -> Result<(), NotAdded> {
        let is_full = {
            let mut waiting = self.waiting.borrow_mut();
            waiting.push(asset.to_owned());
            waiting.len() >= BATCH
        };
        if is_full {
            self.add_waiting(server).await?;
        }
        Ok(())
    }

    /// Adds the assets that are still waiting.
    pub(crate) async fn add_waiting(&self, server: &Server) -> Result<(), NotAdded> {
        let assets = mem::take(&mut *self.waiting.borrow_mut());
        if assets.is_empty() {
            return Ok(());
        }
        self.adding.update(|adding| adding + assets.len());
        let added = async {
            let id = self.settle(server).await?;
            server
                .ask(async |client| Ok(client.add_to_album(&id, &assets).await?))
                .await
        };
        let added = added.await;
        self.adding.update(|adding| adding - assets.len());
        added.map_err(|error| {
            if matches!(error, UploadError::Client(client::Error::Gone)) {
                // The next files go into the one with that name, or a new one.
                self.id.take();
            }
            self.not_added(assets.len(), error)
        })
    }

    /// The assets left out by a run that ended before its time.
    pub(crate) fn left(&self) -> Result<(), NotAdded> {
        match self.waiting.borrow().len() + self.adding.get() {
            0 => Ok(()),
            count => Err(self.not_added(count, UploadError::Stopped)),
        }
    }

    fn not_added(&self, count: usize, error: UploadError) -> NotAdded {
        NotAdded {
            count,
            name: self.name.clone(),
            error,
        }
    }
}
