//! The wain HTTP API.
//!
//! Accounts and sign-in, the credit ledger that meters paid features, AI
//! design suggestions and renderings, and the layout engine over HTTP. Everything is served
//! under `/api/v1`.

pub mod auth;
pub mod billing;
pub mod config;
pub mod credits;
pub mod error;
pub mod mail;
pub mod plan;
pub mod render;
pub mod suggest;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{HeaderValue, Method};
use axum::routing::{get, post};
use sqlx::PgPool;
use tower_http::cors::CorsLayer;

use mail::Mailer;
use render::Renderer;
use suggest::Suggester;

/// Embedded database migrations, applied at startup.
pub static MIGRATIONS: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

/// Largest request body for the suggestions upload: a photo plus a project.
const UPLOAD_LIMIT: usize = 8 * 1024 * 1024;

#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    pub settings: Arc<Settings>,
    pub mailer: Arc<dyn Mailer>,
    /// `None` when no AI provider is configured.
    pub suggester: Option<Arc<dyn Suggester>>,
    /// `None` when no image model is configured.
    pub renderer: Option<Arc<dyn Renderer>>,
    /// `None` when the server is not set up to sell credits.
    pub billing: Option<Arc<billing::Billing>>,
}

pub struct Settings {
    /// Keys the hashes of sign-in codes.
    pub secret: Vec<u8>,
    /// Development mode; see [`config::Config::dev`].
    pub dev: bool,
    /// Origins of the mobile apps; see [`config::Config::app_origins`].
    pub app_origins: Vec<String>,
}

pub fn app(state: AppState) -> Router {
    let api = Router::new()
        .route("/plan", post(plan::create_plan))
        .route(
            "/suggestions",
            post(suggest::create_suggestions).layer(DefaultBodyLimit::max(UPLOAD_LIMIT)),
        )
        .route(
            "/renderings",
            post(render::create_rendering).layer(DefaultBodyLimit::max(render::UPLOAD_LIMIT)),
        )
        .route("/billing/packs", get(billing::packs))
        .route("/billing/checkout", post(billing::checkout))
        .route("/billing/webhook", post(billing::webhook))
        .merge(auth::routes())
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth::same_origin,
        ))
        // Outermost, so that it answers a browser's preflight question
        // before anything else looks at the request.
        .layer(app_cors(&state.settings.app_origins));

    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .nest("/api/v1", api)
        .with_state(state)
}

/// Lets pages served from the mobile apps' origins call the API. They sign
/// in with a token they hold themselves (see [`auth`]), so no cookies are
/// allowed across: a page on any other origin gets nothing from this.
fn app_cors(origins: &[String]) -> CorsLayer {
    let origins: Vec<HeaderValue> = origins
        .iter()
        .filter_map(|origin| HeaderValue::from_str(origin).ok())
        .collect();
    CorsLayer::new()
        .allow_origin(origins)
        .allow_methods([Method::GET, Method::POST])
        .allow_headers([AUTHORIZATION, CONTENT_TYPE])
        .max_age(std::time::Duration::from_secs(60 * 60))
}
