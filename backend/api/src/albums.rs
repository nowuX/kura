//! Albums (design/data-model.md#albums).

/// Albums a user owns, fixed by the release (design/configuration.md):
/// albums are DB rows no quota counts.
pub const ALBUMS_PER_USER: u32 = 1000;

/// Entries across a user's own albums, fixed by the release; an asset in two
/// albums counts twice.
pub const ENTRIES_PER_USER: u32 = 100_000;
