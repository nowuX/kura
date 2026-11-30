use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
};

/// Most claims open at once, whoever opens them.
const MAX_OPEN: usize = 64;

/// The worker ids with an open claim: one each, so a compromised worker cannot
/// hold requests without bound.
#[derive(Debug, Default)]
pub(super) struct OpenClaims(Mutex<HashSet<String>>);

impl OpenClaims {
    /// Opens a claim for `worker_id` until the guard is dropped; `None` when
    /// it has one already or too many are open.
    pub(super) fn open(self: &Arc<Self>, worker_id: &str) -> Option<OpenClaim> {
        let mut open = self.0.lock().expect("lock poisoned");
        if open.len() >= MAX_OPEN || !open.insert(worker_id.to_owned()) {
            return None;
        }
        Some(OpenClaim {
            claims: Arc::clone(self),
            worker_id: worker_id.to_owned(),
        })
    }
}

/// An open claim.
#[derive(Debug)]
pub(super) struct OpenClaim {
    claims: Arc<OpenClaims>,
    worker_id: String,
}

impl Drop for OpenClaim {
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
        let claims = Arc::new(OpenClaims::default());
        let mut open: Vec<OpenClaim> = (0..MAX_OPEN)
            .map(|n| claims.open(&format!("w{n}")).expect("free"))
            .collect();
        assert!(claims.open("another").is_none(), "64 are open");
        open.pop();
        assert!(claims.open("w0").is_none(), "w0 has one");
        let another = claims.open("another").expect("one was closed");
        drop(another);
        assert!(claims.open("another").is_some(), "closed on drop");
    }
}
