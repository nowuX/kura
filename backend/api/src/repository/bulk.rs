//! Bulk actions on assets (design/api.md#assets): one transaction for any
//! selection, all or nothing.

use std::collections::BTreeSet;

use common::id::Id;
use sqlx::SqliteConnection;

use super::{
    Repository,
    assets::{AssetMonths, json_ids},
    id_from,
};

/// What a bulk request does to each of its assets. The album actions arrive
/// with their phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BulkAction {
    Favorite,
    Unfavorite,
    Archive,
    Unarchive,
    Trash,
    Restore,
    /// Marks the asset for purge (design/deletion.md#trash-and-purge).
    Purge,
}

impl BulkAction {
    /// Whether the action applies to an asset that is, or is not, in the
    /// trash: a trashed asset allows only restoring and purging it, and only
    /// a trashed one allows them.
    #[must_use]
    pub const fn allows(self, trashed: Trashed) -> bool {
        matches!(
            (self, trashed),
            (Self::Restore | Self::Purge, Trashed::Yes)
                | (
                    Self::Favorite
                        | Self::Unfavorite
                        | Self::Archive
                        | Self::Unarchive
                        | Self::Trash,
                    Trashed::No
                )
        )
    }
}

/// Whether an asset is in the trash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trashed {
    Yes,
    No,
}

/// An asset a bulk request names, as it is before the request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BulkTarget {
    pub id: Id,
    pub user_id: Id,
    /// When it was moved to the trash, Unix milliseconds; `None` when it is
    /// not there.
    pub trashed_at: Option<i64>,
    /// The months it is in, for the event of a purge, after which it can no
    /// longer be read.
    pub months: AssetMonths,
}

impl Trashed {
    /// From when it was moved to the trash, if it is there.
    #[must_use]
    pub const fn since(trashed_at: Option<i64>) -> Self {
        if trashed_at.is_some() {
            Self::Yes
        } else {
            Self::No
        }
    }
}

impl BulkTarget {
    /// Whether it is in the trash.
    #[must_use]
    pub const fn trashed(&self) -> Trashed {
        Trashed::since(self.trashed_at)
    }
}

/// What became of a bulk request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BulkOutcome {
    /// The assets the action changed, as they were before it; those that
    /// already had its state are left out.
    Changed(Vec<BulkTarget>),
    /// An asset does not exist, is marked for purge, does not allow the action
    /// in its state, or `may_change` refused it; nothing changed.
    Refused,
}

impl Repository {
    /// Applies `action` to every asset of `ids` in one transaction, once each
    /// of them allows it ([`BulkAction::allows`]) and `may_change` accepts it.
    ///
    /// Only [`crate::access::bulk_change`] calls it.
    ///
    /// # Errors
    ///
    /// Any SQLite error.
    pub(crate) async fn bulk_change(
        &self,
        ids: &BTreeSet<Id>,
        action: BulkAction,
        now: i64,
        may_change: impl Fn(&BulkTarget) -> bool,
    ) -> Result<BulkOutcome, sqlx::Error> {
        let json = json_ids(ids.iter().copied())?;
        let mut transaction = self.begin_write().await?;
        let rows = sqlx::query!(
            r#"SELECT a.id, a.user_id, a.trashed_at,
                      substr(a.captured_at, 1, 7) AS "capture_month!: String",
                      strftime('%Y-%m', a.uploaded_at / 1000 - (a.uploaded_at % 1000 < 0), 'unixepoch')
                          AS "upload_month!: String",
                      strftime('%Y-%m', a.trashed_at / 1000 - (a.trashed_at % 1000 < 0), 'unixepoch')
                          AS "trashed_month?: String"
               FROM json_each(?) ids JOIN assets a ON a.id = unhex(ids.value, '-')
               WHERE a.purging = 0"#,
            json,
        )
        .fetch_all(&mut *transaction)
        .await?;
        let targets = rows
            .into_iter()
            .map(|row| {
                Ok(BulkTarget {
                    id: id_from(&row.id)?,
                    user_id: id_from(&row.user_id)?,
                    trashed_at: row.trashed_at,
                    months: AssetMonths {
                        capture_month: row.capture_month,
                        upload_month: row.upload_month,
                        trashed_month: row.trashed_month,
                    },
                })
            })
            .collect::<Result<Vec<_>, sqlx::Error>>()?;
        let allowed = |target: &BulkTarget| action.allows(target.trashed()) && may_change(target);
        if targets.len() != ids.len() || !targets.iter().all(allowed) {
            return Ok(BulkOutcome::Refused);
        }
        let changed = apply(&mut transaction, action, &json, now).await?;
        transaction.commit().await?;
        if action == BulkAction::Purge && !changed.is_empty() {
            self.purge_marked.notify_one();
        }
        let changed = changed
            .iter()
            .map(|id| id_from(id))
            .collect::<Result<BTreeSet<_>, sqlx::Error>>()?;
        Ok(BulkOutcome::Changed(
            targets
                .into_iter()
                .filter(|target| changed.contains(&target.id))
                .collect(),
        ))
    }
}

/// Applies `action` to the assets of `json` that lack its state, returning the
/// ids it changed.
async fn apply(
    connection: &mut SqliteConnection,
    action: BulkAction,
    json: &str,
    now: i64,
) -> Result<Vec<Vec<u8>>, sqlx::Error> {
    let changed = match action {
        BulkAction::Favorite => {
            sqlx::query_scalar!(
                r#"UPDATE assets SET favorite = 1
                   WHERE id IN (SELECT unhex(value, '-') FROM json_each(?)) AND favorite = 0
                   RETURNING id AS "id: Vec<u8>""#,
                json,
            )
            .fetch_all(&mut *connection)
            .await?
        }
        BulkAction::Unfavorite => {
            sqlx::query_scalar!(
                r#"UPDATE assets SET favorite = 0
                   WHERE id IN (SELECT unhex(value, '-') FROM json_each(?)) AND favorite = 1
                   RETURNING id AS "id: Vec<u8>""#,
                json,
            )
            .fetch_all(&mut *connection)
            .await?
        }
        BulkAction::Archive => {
            sqlx::query_scalar!(
                r#"UPDATE assets SET archived = 1
                   WHERE id IN (SELECT unhex(value, '-') FROM json_each(?)) AND archived = 0
                   RETURNING id AS "id: Vec<u8>""#,
                json,
            )
            .fetch_all(&mut *connection)
            .await?
        }
        BulkAction::Unarchive => {
            sqlx::query_scalar!(
                r#"UPDATE assets SET archived = 0
                   WHERE id IN (SELECT unhex(value, '-') FROM json_each(?)) AND archived = 1
                   RETURNING id AS "id: Vec<u8>""#,
                json,
            )
            .fetch_all(&mut *connection)
            .await?
        }
        BulkAction::Trash => {
            sqlx::query_scalar!(
                r#"UPDATE assets SET trashed_at = ?
                   WHERE id IN (SELECT unhex(value, '-') FROM json_each(?))
                     AND trashed_at IS NULL
                   RETURNING id AS "id: Vec<u8>""#,
                now,
                json,
            )
            .fetch_all(&mut *connection)
            .await?
        }
        BulkAction::Restore => {
            sqlx::query_scalar!(
                r#"UPDATE assets SET trashed_at = NULL
                   WHERE id IN (SELECT unhex(value, '-') FROM json_each(?))
                     AND trashed_at IS NOT NULL
                   RETURNING id AS "id: Vec<u8>""#,
                json,
            )
            .fetch_all(&mut *connection)
            .await?
        }
        BulkAction::Purge => {
            sqlx::query_scalar!(
                r#"UPDATE assets SET purging = 1
                   WHERE id IN (SELECT unhex(value, '-') FROM json_each(?)) AND purging = 0
                   RETURNING id AS "id: Vec<u8>""#,
                json,
            )
            .fetch_all(&mut *connection)
            .await?
        }
    };
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trashed_asset_allows_only_restoring_or_purging_it() {
        use BulkAction::{Archive, Favorite, Purge, Restore, Trash, Unarchive, Unfavorite};
        for action in [Favorite, Unfavorite, Archive, Unarchive, Trash] {
            assert!(action.allows(Trashed::No), "{action:?}");
            assert!(!action.allows(Trashed::Yes), "{action:?}");
        }
        for action in [Restore, Purge] {
            assert!(action.allows(Trashed::Yes), "{action:?}");
            assert!(!action.allows(Trashed::No), "{action:?}");
        }
    }
}
