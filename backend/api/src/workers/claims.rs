use std::{
    collections::{BTreeMap, btree_map::Entry},
    sync::Mutex,
};

/// Most claims open at once, whoever opens them.
const MAX_OPEN: usize = 64;

/// The free slots of each worker id with an open claim: one claim each, so a
/// compromised worker cannot hold requests without bound.
#[derive(Debug, Default)]
pub(crate) struct OpenClaims(Mutex<BTreeMap<String, u32>>);

impl OpenClaims {
    /// Opens a claim of `slots` jobs for `worker_id` until the guard is
    /// dropped; `None` when it has one already or too many are open.
    pub(super) fn open(&self, worker_id: &str, slots: u32) -> Option<OpenClaim<'_>> {
        let mut open = self.0.lock().expect("lock poisoned");
        if open.len() >= MAX_OPEN {
            return None;
        }
        let Entry::Vacant(entry) = open.entry(worker_id.to_owned()) else {
            return None;
        };
        entry.insert(slots);
        Some(OpenClaim {
            claims: self,
            worker_id: worker_id.to_owned(),
        })
    }

    /// The free slots of every worker with an open claim, by worker id.
    pub(crate) fn free_slots(&self) -> BTreeMap<String, u32> {
        self.0.lock().expect("lock poisoned").clone()
    }
}

/// An open claim.
#[derive(Debug)]
pub(super) struct OpenClaim<'a> {
    claims: &'a OpenClaims,
    worker_id: String,
}

impl Drop for OpenClaim<'_> {
    fn drop(&mut self) {
        if let Ok(mut open) = self.claims.0.lock() {
            open.remove(&self.worker_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worker_holds_one_claim_and_all_of_them_64() {
        let claims = OpenClaims::default();
        let mut open: Vec<OpenClaim<'_>> = (0..MAX_OPEN)
            .map(|n| claims.open(&format!("w{n}"), 1).expect("free"))
            .collect();
        assert!(claims.open("another", 1).is_none(), "64 are open");
        open.pop();
        assert!(claims.open("w0", 2).is_none(), "w0 has one");
        assert_eq!(claims.free_slots()["w0"], 1, "its first claim's");
        let another = claims.open("another", 3).expect("one was closed");
        assert_eq!(claims.free_slots()["another"], 3);
        drop(another);
        assert!(
            !claims.free_slots().contains_key("another"),
            "closed on drop"
        );
        assert!(claims.open("another", 1).is_some(), "closed on drop");
    }
}
