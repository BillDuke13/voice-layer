//! RFC 9457 Problem Details HTTP error type for the local `/v1` API.

use axum::Json;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use voicelayer_audio::AudioError;
use voicelayer_core::{ConfigError, ProblemDetails};
use voicelayer_host::HostError;
use voicelayer_inference::InferenceError;
use voicelayer_storage::StorageError;

/// Structured HTTP error converted to RFC 9457 `application/problem+json`.
#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub problem_type: &'static str,
    pub title: &'static str,
    pub detail: String,
}

impl ApiError {
    pub fn bad_request(detail: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            problem_type: "https://voicelayer.dev/problems/bad-request",
            title: "Bad Request",
            detail: detail.into(),
        }
    }

    pub fn not_found(detail: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            problem_type: "https://voicelayer.dev/problems/not-found",
            title: "Not Found",
            detail: detail.into(),
        }
    }

    pub fn conflict(detail: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            problem_type: "https://voicelayer.dev/problems/conflict",
            title: "Conflict",
            detail: detail.into(),
        }
    }

    pub fn service_unavailable(detail: impl Into<String>) -> Self {
        Self {
            status: StatusCode::SERVICE_UNAVAILABLE,
            problem_type: "https://voicelayer.dev/problems/service-unavailable",
            title: "Service Unavailable",
            detail: detail.into(),
        }
    }

    pub fn internal(detail: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            problem_type: "https://voicelayer.dev/problems/internal-error",
            title: "Internal Server Error",
            detail: detail.into(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = ProblemDetails::new(
            self.problem_type,
            self.title,
            self.status.as_u16(),
            self.detail,
        );
        (
            self.status,
            [(header::CONTENT_TYPE, "application/problem+json")],
            Json(body),
        )
            .into_response()
    }
}

impl From<StorageError> for ApiError {
    fn from(err: StorageError) -> Self {
        match err {
            StorageError::NotFound(id) => Self::not_found(format!("record not found: {id}")),
            StorageError::Conflict(msg) => Self::conflict(msg),
            other => Self::internal(other.to_string()),
        }
    }
}

impl From<InferenceError> for ApiError {
    fn from(err: InferenceError) -> Self {
        match err {
            InferenceError::UnknownProvider(id) => {
                Self::bad_request(format!("unknown provider `{id}`"))
            }
            InferenceError::InvalidRequest(msg) => Self::bad_request(msg),
            InferenceError::Unavailable(msg) => Self::service_unavailable(msg),
            InferenceError::Storage(err) => Self::from(err),
            other => Self::internal(other.to_string()),
        }
    }
}

impl From<HostError> for ApiError {
    fn from(err: HostError) -> Self {
        match err {
            HostError::Unavailable(msg) => Self::service_unavailable(msg),
            other => Self::internal(other.to_string()),
        }
    }
}

impl From<AudioError> for ApiError {
    fn from(err: AudioError) -> Self {
        match err {
            AudioError::NoInputDevice => {
                Self::service_unavailable("no audio input microphone device is available")
            }
            AudioError::Decode(msg) => Self::bad_request(msg),
            other => Self::internal(other.to_string()),
        }
    }
}

impl From<ConfigError> for ApiError {
    fn from(err: ConfigError) -> Self {
        Self::bad_request(err.to_string())
    }
}
