//! The application: shared state, routes and the layers every response passes.

use std::{
    iter,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::Arc,
};

use axum::{
    Router,
    extract::DefaultBodyLimit,
    routing::{delete, get, patch, post},
};
use http::{HeaderValue, header};
use tokio::sync::{Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard, watch};
use tower_http::set_header::SetResponseHeaderLayer;

use common::{
    config::{Limits, PublicUrl, UploadLimits},
    id::Id,
    storage::Store,
};

use crate::{
    accounts::{
        auth, failed_sign_ins::FailedSignIns, password::Hasher,
        reauthentication::Reauthentications, setup_code::SetupCode,
    },
    events::Events,
    health, middleware, openapi,
    repository::Repository,
    routes::{
        account, admin, albums, assets, events, jobs, media, session, setup, timeline, tokens,
    },
    uploads::InProgress,
    web,
    workers::{OpenClaims, Processed},
};

/// Largest request body outside uploads (design/api.md, conventions).
pub const BODY_LIMIT: usize = 256 * 1024;

/// State shared by every request. Cheap to clone.
#[derive(Debug, Clone)]
pub struct AppState(Arc<Inner>);

#[derive(Debug)]
struct Inner {
    stopping: watch::Sender<bool>,
    settings: Settings,
    repository: Repository,
    store: Store,
    hasher: Hasher,
    failed_sign_ins: FailedSignIns,
    reauthentications: Reauthentications,
    setup_code: Option<SetupCode>,
    events: Events,
    /// Read-held by each upload being finalized; write-held to stop them.
    finalizing: RwLock<()>,
    /// Held by the purge that runs.
    purging: Mutex<()>,
    /// Uploads past their gates and not yet recorded.
    uploads: InProgress,
    /// The workers waiting for jobs, for the jobs panel.
    open_claims: OpenClaims,
    /// The files processed last, for the jobs panel's speed.
    processed: Processed,
}

/// What requests need from `kura.toml`.
#[derive(Debug, Clone)]
pub struct Settings {
    pub public_url: PublicUrl,
    /// The address on the home network, only in Profile C.
    pub lan_url: Option<PublicUrl>,
    /// `X-Forwarded-For` is trusted only from these addresses.
    pub trusted_proxies: Vec<IpAddr>,
    pub upload_limits: UploadLimits,
    pub limits: Limits,
    /// Days an asset stays in the trash before the daily purge.
    pub trash_retention_days: u32,
    /// The SPA build.
    pub web_dir: PathBuf,
}

impl AppState {
    /// A ready state over `repository` and `store`. `setup_code` is the code printed at
    /// start while the instance has no users.
    #[must_use]
    pub fn new(
        repository: Repository,
        store: Store,
        settings: Settings,
        setup_code: Option<SetupCode>,
    ) -> Self {
        Self(Arc::new(Inner {
            stopping: watch::Sender::new(false),
            settings,
            repository,
            store,
            hasher: Hasher::default(),
            failed_sign_ins: FailedSignIns::default(),
            reauthentications: Reauthentications::default(),
            setup_code,
            events: Events::default(),
            finalizing: RwLock::new(()),
            purging: Mutex::new(()),
            uploads: InProgress::default(),
            open_claims: OpenClaims::default(),
            processed: Processed::default(),
        }))
    }

    /// The setup code printed at start, if the instance had no users then.
    #[must_use]
    pub fn setup_code(&self) -> Option<&SetupCode> {
        self.0.setup_code.as_ref()
    }

    /// The origin browsers use, in every URL Kura shows.
    #[must_use]
    pub fn public_url(&self) -> &PublicUrl {
        &self.0.settings.public_url
    }

    /// Every address of the instance: `public_url` and, in Profile C, `lan_url`.
    pub(crate) fn addresses(&self) -> impl Iterator<Item = &PublicUrl> {
        let settings = &self.0.settings;
        iter::once(&settings.public_url).chain(&settings.lan_url)
    }

    /// `max_upload_size`, `min_free_space` and `max_image_pixels`.
    #[must_use]
    pub fn upload_limits(&self) -> &UploadLimits {
        &self.0.settings.upload_limits
    }

    /// Days an asset stays in the trash before the daily purge.
    #[must_use]
    pub fn trash_retention_days(&self) -> u32 {
        self.0.settings.trash_retention_days
    }

    /// The uploads past their gates and not yet recorded.
    #[must_use]
    pub fn uploads(&self) -> &InProgress {
        &self.0.uploads
    }

    /// The claims that wait for jobs.
    pub(crate) fn open_claims(&self) -> &OpenClaims {
        &self.0.open_claims
    }

    /// The files processed last.
    pub(crate) fn processed(&self) -> &Processed {
        &self.0.processed
    }

    /// The `[limits]` of `kura.toml`.
    #[must_use]
    pub fn limits(&self) -> &Limits {
        &self.0.settings.limits
    }

    /// Password hashing, bounded to one hash per physical core.
    #[must_use]
    pub fn hasher(&self) -> &Hasher {
        &self.0.hasher
    }

    /// The waits and locks of failed sign-ins, in memory.
    #[must_use]
    pub fn failed_sign_ins(&self) -> &FailedSignIns {
        &self.0.failed_sign_ins
    }

    /// The wrong passwords of re-authenticated actions, in memory.
    #[must_use]
    pub fn reauthentications(&self) -> &Reauthentications {
        &self.0.reauthentications
    }

    /// Forgets tokens deleted from the database: closes their event streams at
    /// once and drops their counts of wrong passwords.
    pub fn tokens_ended(&self, ended: &[Id]) {
        for token_id in ended {
            self.0.events.close_session(*token_id);
            self.0.reauthentications.token_ended(*token_id);
        }
    }

    /// The database.
    #[must_use]
    pub fn repository(&self) -> &Repository {
        &self.0.repository
    }

    /// The files.
    #[must_use]
    pub fn store(&self) -> &Store {
        &self.0.store
    }

    /// The open event streams.
    #[must_use]
    pub fn events(&self) -> &Events {
        &self.0.events
    }

    /// Held while an upload is placed and recorded, so a stop can wait for it.
    pub(crate) async fn finalizing(&self) -> RwLockReadGuard<'_, ()> {
        self.0.finalizing.read().await
    }

    /// Waits for the uploads being finalized; none starts while the guard
    /// lives, so a stop never leaves a file in `library/` with no row.
    pub async fn finish_uploads(&self) -> RwLockWriteGuard<'_, ()> {
        self.0.finalizing.write().await
    }

    /// Keeps uploads from being placed and recorded while the guard lives, so
    /// a purge can delete originals and then their rows without an upload
    /// taking one of the freed library keys in between.
    pub(crate) async fn pause_uploads(&self) -> RwLockWriteGuard<'_, ()> {
        self.0.finalizing.write().await
    }

    /// One purge at a time: two would read the same marked assets, and the
    /// later one could delete an original uploaded again at a key the earlier
    /// one freed.
    pub(crate) async fn purging(&self) -> MutexGuard<'_, ()> {
        self.0.purging.lock().await
    }

    /// Whether `/health` answers `200`.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        !*self.0.stopping.borrow()
    }

    /// Marks the instance as stopping: `/health` answers `503`, open claims
    /// end and no background pass starts from now on.
    pub fn stop(&self) {
        self.0.stopping.send_replace(true);
    }

    /// Turns `true` once the instance is stopping.
    #[must_use]
    pub fn stopping(&self) -> watch::Receiver<bool> {
        self.0.stopping.subscribe()
    }

    /// The SPA build.
    #[must_use]
    pub fn web_dir(&self) -> &Path {
        &self.0.settings.web_dir
    }

    pub(crate) fn trusted_proxies(&self) -> &[IpAddr] {
        &self.0.settings.trusted_proxies
    }
}

/// Every route of the public port, with its layers.
pub fn router(state: AppState) -> Router {
    // The public list of design/security.md; everything else needs a token.
    let public = Router::new()
        .route("/health", get(health::health))
        .route(
            "/api/v1/setup",
            get(setup::status).post(setup::create_owner),
        )
        .route("/api/v1/auth/login", post(session::login));
    let admin = auth::owner_only(
        Router::new()
            .route("/api/v1/admin/users", get(admin::list).post(admin::create))
            .route("/api/v1/admin/users/{id}", patch(admin::update))
            .route(
                "/api/v1/admin/users/{id}/password",
                post(admin::reset_password),
            )
            .route("/api/v1/admin/users/{id}/unlock", post(admin::unlock))
            .route("/api/v1/admin/users/{id}/delete", post(admin::delete))
            .route("/api/v1/admin/jobs", get(jobs::list))
            .route("/api/v1/admin/jobs/retry", post(jobs::retry))
            .route(
                "/api/v1/admin/jobs/reprocess-all",
                post(jobs::reprocess_all),
            )
            .route_layer(axum::middleware::from_fn(middleware::to_the_end)),
    );
    let json = Router::new()
        .route("/api/v1/assets", post(assets::upload))
        .route("/api/v1/assets/exists", post(assets::exists))
        .route("/api/v1/assets/bulk", post(assets::bulk))
        .route("/api/v1/trash/empty", post(assets::empty_trash))
        .route("/api/v1/assets/{id}", get(assets::detail))
        .route("/api/v1/albums", get(albums::list).post(albums::create))
        .route(
            "/api/v1/albums/{id}",
            get(albums::header)
                .patch(albums::rename)
                .delete(albums::delete),
        )
        .route("/api/v1/me", get(account::me))
        .route("/api/v1/server", get(account::server))
        .route("/api/v1/openapi.json", get(openapi::serve))
        .route("/api/v1/timeline/buckets", get(timeline::buckets))
        .route("/api/v1/timeline/buckets/{month}", get(timeline::bucket))
        .merge(admin)
        .route_layer(middleware::compress_json());
    let media = Router::new()
        .route("/api/v1/assets/{id}/thumb", get(media::thumb))
        .route("/api/v1/assets/{id}/preview", get(media::preview))
        .route("/api/v1/assets/{id}/original", get(media::original))
        .route_layer(media::sandbox());
    let access = Router::new()
        .route("/api/v1/auth/logout", post(session::logout))
        .route("/api/v1/me/password", post(account::change_password))
        .route("/api/v1/tokens", get(tokens::list).post(tokens::create))
        .route("/api/v1/tokens/{id}", delete(tokens::delete))
        .route(
            "/api/v1/tokens/revoke-sessions",
            post(tokens::revoke_sessions),
        )
        .route_layer(axum::middleware::from_fn(middleware::to_the_end));
    // Never compressed: responses that carry secrets, media and event streams.
    let protected = Router::new()
        .route("/api/v1/events", get(events::events))
        .merge(access)
        .merge(media)
        .merge(json);
    with_layers(public.merge(auth::protect(protected, state.clone())), state)
}

/// Wraps `routes` in what every response needs: the request id, client
/// address and request log; the security headers; the body limit; `500
/// server.internal` for a panic; `no-store` on every error; `421` for a foreign
/// `Host` in Profile C; the rest of a body answered early; `405` with no body
/// for a method a route does not have; and the web for any other path.
pub fn with_layers(routes: Router<AppState>, state: AppState) -> Router {
    routes
        .fallback(web::file)
        .layer(middleware::catch_panic())
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            middleware::known_host,
        ))
        .layer(axum::middleware::from_fn(middleware::linger))
        // A response that set one of these keeps its own (media: `sandbox`).
        .layer(SetResponseHeaderLayer::if_not_present(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(middleware::CONTENT_SECURITY_POLICY),
        ))
        .layer(SetResponseHeaderLayer::if_not_present(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ))
        .layer(SetResponseHeaderLayer::if_not_present(
            header::REFERRER_POLICY,
            HeaderValue::from_static("same-origin"),
        ))
        // No error is ever cached (design/media.md).
        .layer(SetResponseHeaderLayer::if_not_present(
            header::CACHE_CONTROL,
            middleware::no_store_on_errors,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            middleware::request_context,
        ))
        .with_state(state)
}
