use super::bad_request;
use crate::error::ApiError;
use axum::{
    extract::{Multipart, multipart::MultipartRejection},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};

pub(super) const REQUEST_LIMIT: usize = 10 * 1024 * 1024;
pub(super) const FILE_LIMIT: usize = 1024 * 1024;

pub(super) enum UploadError {
    Api(ApiError),
    Status(StatusCode),
}

impl From<ApiError> for UploadError {
    fn from(error: ApiError) -> Self {
        Self::Api(error)
    }
}

impl IntoResponse for UploadError {
    fn into_response(self) -> Response {
        match self {
            Self::Api(error) => error.into_response(),
            Self::Status(status) => status.into_response(),
        }
    }
}

pub(super) async fn file(
    upload: Result<Multipart, MultipartRejection>,
    headers: &HeaderMap,
    selected: Option<bool>,
) -> Result<(Vec<u8>, bool), UploadError> {
    let mut multipart = upload.map_err(|error| {
        let is_multipart = headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("multipart/form-data"));
        UploadError::Status(if is_multipart {
            error.status()
        } else {
            StatusCode::UNSUPPORTED_MEDIA_TYPE
        })
    })?;
    let mut file = None;
    let mut selection = selected;
    while let Some(mut part) = multipart
        .next_field()
        .await
        .map_err(|error| UploadError::Status(error.status()))?
    {
        match part.name() {
            Some("file") if file.is_none() && part.file_name().is_some() => {
                let mut data = Vec::new();
                while let Some(bytes) = part
                    .chunk()
                    .await
                    .map_err(|error| UploadError::Status(error.status()))?
                {
                    if data.len() + bytes.len() > FILE_LIMIT {
                        return Err(UploadError::Status(StatusCode::PAYLOAD_TOO_LARGE));
                    }
                    data.extend_from_slice(&bytes);
                }
                file = Some(data);
            }
            Some("selected") if selection.is_none() => {
                let value = part
                    .text()
                    .await
                    .map_err(|error| UploadError::Status(error.status()))?;
                selection = parse_selected(&value)?;
            }
            _ => {}
        }
    }
    file.map(|data| (data, selection.unwrap_or(true)))
        .ok_or_else(|| bad_request("Missing multipart file").into())
}

pub(super) fn parse_selected(value: &str) -> Result<Option<bool>, ApiError> {
    match value.trim().to_ascii_lowercase().as_str() {
        "" => Ok(None),
        "true" | "on" | "yes" | "1" => Ok(Some(true)),
        "false" | "off" | "no" | "0" => Ok(Some(false)),
        _ => Err(bad_request("Invalid selected parameter")),
    }
}
