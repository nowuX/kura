//! Uploads in progress (design/ingest.md, upload gates): what each user has
//! reserved, so the gates before the body see every upload not yet recorded.

use std::{
    collections::HashMap,
    io,
    sync::{Arc, Mutex},
};

use common::id::Id;

/// The uploads past their gates whose insert has not committed or failed.
/// Cheap to clone.
#[derive(Debug, Clone, Default)]
pub struct InProgress(Arc<Mutex<Reserved>>);

#[derive(Debug, Default)]
struct Reserved {
    /// Declared sizes of every upload in progress, every user's.
    declared: u64,
    users: HashMap<Id, UserUploads>,
}

#[derive(Debug, Default)]
struct UserUploads {
    count: u32,
    declared: u64,
}

/// What an upload asks to reserve, and what bounds it.
#[derive(Debug, Clone, Copy)]
pub struct Request {
    pub user_id: Id,
    /// Its `Content-Length`.
    pub declared: u64,
    /// `uploads_per_user`.
    pub uploads_per_user: u32,
    /// Twice `max_upload_size`: the most one user may hold declared at once.
    pub declared_per_user: u64,
    /// `min_free_space`.
    pub min_free_space: u64,
}

/// Why an upload was refused before its body.
#[derive(Debug)]
pub enum Refusal {
    /// The user is at `uploads_per_user`, or at twice `max_upload_size` declared.
    TooManyUploads,
    /// It would leave less than `min_free_space`, counting every upload in
    /// progress as already written.
    StorageFull {
        /// The data disk's free bytes, as measured.
        free_space: u64,
        /// What the uploads in progress declared, every user's.
        in_progress: u64,
    },
    /// The free space could not be measured.
    Disk(io::Error),
}

impl InProgress {
    /// Reserves an upload's place: the per-user gates first, then the
    /// free-space reserve, measured with `free_space` under the same lock so no
    /// upload ends unseen between the measure and the check. Blocking: call it
    /// off the async workers. The reservation lasts as long as the returned
    /// [`Reservation`].
    ///
    /// # Errors
    ///
    /// The gate that refused it, or the failure to measure the free space.
    ///
    /// # Panics
    ///
    /// When the lock is poisoned, which only a panic while holding it can do.
    pub fn reserve(
        &self,
        request: Request,
        free_space: impl FnOnce() -> io::Result<u64>,
    ) -> Result<Reservation, Refusal> {
        let mut reserved = self.0.lock().expect("lock poisoned");
        let in_progress = reserved.declared;
        let (count, declared) = reserved
            .users
            .get(&request.user_id)
            .map_or((0, 0), |user| (user.count, user.declared));
        let declared = declared
            .checked_add(request.declared)
            .filter(|&declared| declared <= request.declared_per_user);
        let Some(declared) = declared.filter(|_| count < request.uploads_per_user) else {
            return Err(Refusal::TooManyUploads);
        };
        let free_space = free_space().map_err(Refusal::Disk)?;
        // Anything that does not fit, an underflow included, is refused.
        let fits = free_space
            .checked_sub(in_progress)
            .and_then(|left| left.checked_sub(request.declared))
            .is_some_and(|left| left >= request.min_free_space);
        if !fits {
            return Err(Refusal::StorageFull {
                free_space,
                in_progress,
            });
        }
        let user = reserved.users.entry(request.user_id).or_default();
        user.count += 1;
        user.declared = declared;
        // At most `free_space`, which fits.
        reserved.declared = in_progress + request.declared;
        Ok(Reservation {
            in_progress: self.clone(),
            user_id: request.user_id,
            declared: request.declared,
        })
    }
}

/// An upload's place among those in progress, given back when dropped: once
/// its insert commits or it fails.
#[derive(Debug)]
#[must_use = "the place is given back as soon as the reservation is dropped"]
pub struct Reservation {
    in_progress: InProgress,
    user_id: Id,
    declared: u64,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        // Never panic in a destructor: a poisoned lock still holds the counts.
        let mut reserved = self
            .in_progress
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        reserved.declared = reserved.declared.saturating_sub(self.declared);
        if let Some(user) = reserved.users.get_mut(&self.user_id) {
            user.count = user.count.saturating_sub(1);
            user.declared = user.declared.saturating_sub(self.declared);
            if user.count == 0 {
                reserved.users.remove(&self.user_id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1 << 20;

    fn request(user_id: Id, declared: u64) -> Request {
        Request {
            user_id,
            declared,
            uploads_per_user: 2,
            declared_per_user: 20 * MIB,
            min_free_space: 50 * MIB,
        }
    }

    /// 100 MiB free.
    #[expect(
        clippy::unnecessary_wraps,
        reason = "the shape `reserve` measures with"
    )]
    fn free() -> io::Result<u64> {
        Ok(100 * MIB)
    }

    fn too_many(result: &Result<Reservation, Refusal>) -> bool {
        matches!(result, Err(Refusal::TooManyUploads))
    }

    fn full(result: &Result<Reservation, Refusal>) -> bool {
        matches!(result, Err(Refusal::StorageFull { .. }))
    }

    #[test]
    fn each_user_holds_at_most_their_count_and_declared_sizes() {
        let uploads = InProgress::default();
        let (alice, bob) = (Id::generate(), Id::generate());
        let first = uploads.reserve(request(alice, MIB), free).expect("first");
        let _second = uploads.reserve(request(alice, MIB), free).expect("second");
        assert!(
            too_many(&uploads.reserve(request(alice, MIB), free)),
            "a third at once"
        );
        let _bob = uploads
            .reserve(request(bob, MIB), free)
            .expect("another user's own count");
        drop(first);
        let _third = uploads
            .reserve(request(alice, MIB), free)
            .expect("a place given back");

        let carol = Id::generate();
        let _big = uploads
            .reserve(request(carol, 15 * MIB), free)
            .expect("under twice the size");
        assert!(
            too_many(&uploads.reserve(request(carol, 6 * MIB), free)),
            "past twice max_upload_size declared"
        );
        let _fits = uploads
            .reserve(request(carol, 5 * MIB), free)
            .expect("exactly at it");
    }

    #[test]
    fn the_reserve_counts_every_upload_in_progress() {
        let uploads = InProgress::default();
        let users: Vec<Id> = (0..3).map(|_| Id::generate()).collect();
        // 100 MiB free, 50 MiB kept: 50 MiB to share between everyone.
        let held: Vec<Reservation> = users[..2]
            .iter()
            .map(|&user| {
                uploads
                    .reserve(request(user, 20 * MIB), free)
                    .expect("fits")
            })
            .collect();
        match uploads.reserve(request(users[2], 11 * MIB), free) {
            Err(Refusal::StorageFull {
                free_space,
                in_progress,
            }) => assert_eq!((free_space, in_progress), (100 * MIB, 40 * MIB)),
            other => panic!("not refused for the reserve: {other:?}"),
        }
        let last = uploads
            .reserve(request(users[2], 10 * MIB), free)
            .expect("exactly the reserve");
        drop(held);
        drop(last);
        let _again = uploads
            .reserve(request(users[2], 20 * MIB), free)
            .expect("given back");
    }

    #[test]
    fn the_per_user_gates_come_before_measuring_the_disk() {
        let uploads = InProgress::default();
        let unmeasured = || -> io::Result<u64> { Err(io::Error::other("not measured")) };
        assert!(too_many(
            &uploads.reserve(request(Id::generate(), 60 * MIB), unmeasured)
        ));
        assert!(matches!(
            uploads.reserve(request(Id::generate(), MIB), unmeasured),
            Err(Refusal::Disk(_))
        ));
    }

    #[test]
    fn a_reserve_of_zero_still_refuses_what_does_not_fit() {
        let uploads = InProgress::default();
        let no_reserve = |user, declared| Request {
            min_free_space: 0,
            declared_per_user: 200 * MIB,
            ..request(user, declared)
        };
        assert!(full(
            &uploads.reserve(no_reserve(Id::generate(), 101 * MIB), free)
        ));
        let _held = uploads
            .reserve(no_reserve(Id::generate(), 60 * MIB), free)
            .expect("fits");
        assert!(full(
            &uploads.reserve(no_reserve(Id::generate(), 41 * MIB), free)
        ));
        let _last = uploads
            .reserve(no_reserve(Id::generate(), 40 * MIB), free)
            .expect("the last byte");
    }

    #[test]
    fn sizes_that_overflow_are_refused() {
        let uploads = InProgress::default();
        let user = Id::generate();
        let huge = |declared| Request {
            declared_per_user: u64::MAX,
            min_free_space: 0,
            ..request(user, declared)
        };
        let everything = || Ok(u64::MAX);
        let _first = uploads.reserve(huge(u64::MAX), everything).expect("fits");
        assert!(too_many(&uploads.reserve(huge(1), everything)));
    }

    #[test]
    fn a_refused_request_reserves_nothing() {
        let uploads = InProgress::default();
        let user = Id::generate();
        assert!(too_many(&uploads.reserve(request(user, 60 * MIB), free)));
        assert!(full(&uploads.reserve(request(user, MIB), || Ok(10 * MIB))));
        let _first = uploads
            .reserve(request(user, MIB), free)
            .expect("nothing held");
        let _second = uploads
            .reserve(request(user, MIB), free)
            .expect("nothing held");
    }
}
