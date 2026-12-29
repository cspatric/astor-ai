use std::sync::Arc;

use astor_core::{
    domain::{Kind, Problem},
    ports::{ModelError, StoreError, WorkspaceError},
};
use axum::{
    Extension, Json,
    extract::{
        Request,
        multipart::MultipartError,
        rejection::{JsonRejection, PathRejection, QueryRejection},
    },
    http::StatusCode,
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tower_http::request_id::RequestId;

/// A [`Problem`] in the envelope of the Messages API, with more to go by:
/// `{"type": "error", "error": {"type", "code", "message", "params"}, "request_id"}`.
#[derive(Debug)]
pub struct ApiError(pub Problem);

pub type ApiResult<T> = Result<T, ApiError>;

impl ApiError {
    pub fn body(&self, request_id: Option<&str>) -> Value {
        let Problem { kind, code, message, params, .. } = &self.0;
        let (_, kind) = describe(*kind);
        let error = json!({ "type": kind, "code": code, "message": message, "params": params });
        json!({ "type": "error", "error": error, "request_id": request_id })
    }
}

fn describe(kind: Kind) -> (StatusCode, &'static str) {
    match kind {
        Kind::Invalid => (StatusCode::BAD_REQUEST, "invalid_request_error"),
        Kind::Forbidden => (StatusCode::FORBIDDEN, "permission_error"),
        Kind::NotFound => (StatusCode::NOT_FOUND, "not_found_error"),
        Kind::Conflict => (StatusCode::CONFLICT, "conflict_error"),
        Kind::TooLarge => (StatusCode::PAYLOAD_TOO_LARGE, "request_too_large"),
        Kind::Unavailable => (StatusCode::SERVICE_UNAVAILABLE, "overloaded_error"),
        Kind::Upstream => (StatusCode::BAD_GATEWAY, "api_error"),
        Kind::Internal => (StatusCode::INTERNAL_SERVER_ERROR, "api_error"),
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        if let Some(cause) = &self.0.cause {
            tracing::warn!(code = self.0.code, %cause, "request failed");
        }
        // For [`sign`] to finish, which knows the request.
        (describe(self.0.kind).0, Extension(Arc::new(self))).into_response()
    }
}

/// The id of a request, as the log and the answer have it.
pub fn name(id: &RequestId) -> Option<&str> {
    id.header_value().to_str().ok()
}

/// Writes what went wrong, for whoever asked. The id leads to it in the log.
pub async fn sign(Extension(id): Extension<RequestId>, request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    match response.extensions_mut().remove::<Arc<ApiError>>() {
        Some(error) => {
            let (parts, _) = response.into_parts();
            (parts, Json(error.body(name(&id)))).into_response()
        }
        None => response,
    }
}

macro_rules! from_problem {
    ($($error:ty),*) => {
        $(impl From<$error> for ApiError {
            fn from(error: $error) -> Self {
                Self(error.into())
            }
        })*
    };
}

from_problem!(Problem, StoreError, ModelError, WorkspaceError);

macro_rules! from_rejection {
    ($($rejection:ty),*) => {
        $(impl From<$rejection> for ApiError {
            fn from(rejection: $rejection) -> Self {
                let kind = match rejection.status() {
                    StatusCode::PAYLOAD_TOO_LARGE => Kind::TooLarge,
                    StatusCode::NOT_FOUND => Kind::NotFound,
                    status if status.is_server_error() => Kind::Internal,
                    _ => Kind::Invalid,
                };
                Self(Problem::new(kind, "invalid_request", rejection.body_text()))
            }
        })*
    };
}

from_rejection!(JsonRejection, PathRejection, QueryRejection, MultipartError);

pub async fn unknown_route() -> ApiError {
    ApiError(Problem::new(Kind::NotFound, "not_found", "There is nothing at this address."))
}

pub async fn wrong_method() -> Response {
    let problem = Problem::invalid("invalid_request", "This address does not accept this method.");
    (StatusCode::METHOD_NOT_ALLOWED, ApiError(problem)).into_response()
}
