//! Who is acting on a request. Every handler that writes takes
//! [`CurrentActor`]; nothing else decides who a change is by.
//!
//! - Desktop: the workspace owner, as the window acts for them (plan, 2.1).
//! - Server: whoever the request's session or token names, decided by
//!   `features::server::auth::actor_from_parts`.

use std::sync::Arc;

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};

use super::App;
use super::handlers::{ApiError, blocking};
use crate::service::{Actor, Via, query};

/// What kind of program is serving the API.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppKind {
    /// `crewline serve --desktop`: one window, the owner acts.
    Desktop,
    /// A team server: people sign in.
    Server,
}

/// The person (or system) a request acts as.
#[derive(Clone, Debug)]
pub struct CurrentActor(pub Actor);

impl FromRequestParts<Arc<App>> for CurrentActor {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, app: &Arc<App>) -> Result<Self, Self::Rejection> {
        match app.kind {
            AppKind::Desktop => desktop_owner(app).await.map(CurrentActor).map_err(IntoResponse::into_response),
            AppKind::Server => crate::features::server::auth::actor_from_parts(app, parts).await.map(CurrentActor),
        }
    }
}

/// The desktop's own window acts as the owner. Before setup, and in
/// recovery, there is no owner: the handler then answers as it always has.
async fn desktop_owner(app: &Arc<App>) -> Result<Actor, ApiError> {
    let Some(svc) = app.service() else {
        return Ok(Actor { user_id: None, via: Via::App, agent: None });
    };
    let owner = blocking(move || svc.store().read(query::owner)).await?;
    Ok(Actor { user_id: owner.map(|o| o.id), via: Via::App, agent: None })
}
