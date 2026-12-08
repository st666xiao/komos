use crate::{
    novel::{not_found as missing, security::SafeHttpTransport},
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, State},
};
use base64::Engine as _;
use chrono::{DateTime, Utc};
use komga_core::{TsidGenerator, events::Event};
use komga_legado::{BoxFuture, LegadoError, VerificationCodeProvider, VerificationRequest};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::oneshot;

const MAX_CAPTCHA_IMAGE_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PendingVerificationSummary {
    pub(crate) request_id: String,
    pub(crate) source_url: String,
    pub(crate) source_domain: String,
    pub(crate) image_url: String,
    pub(crate) image_data_url: String,
    pub(crate) created_at: DateTime<Utc>,
    pub(crate) expires_at: DateTime<Utc>,
}

struct PendingEntry {
    summary: PendingVerificationSummary,
    tx: oneshot::Sender<Option<String>>,
}

pub(crate) struct ServerVerificationProvider {
    pending: Arc<Mutex<HashMap<String, PendingEntry>>>,
    tsid: Arc<TsidGenerator>,
    events: komga_core::events::EventBus,
    transport: Arc<SafeHttpTransport>,
    timeout: Duration,
}

impl ServerVerificationProvider {
    pub(crate) fn new(
        tsid: Arc<TsidGenerator>,
        events: komga_core::events::EventBus,
        transport: Arc<SafeHttpTransport>,
        timeout_secs: u64,
    ) -> Self {
        Self {
            pending: Arc::new(Mutex::new(HashMap::new())),
            tsid,
            events,
            transport,
            timeout: Duration::from_secs(timeout_secs.max(1)),
        }
    }

    pub(crate) fn list_pending(&self) -> Vec<PendingVerificationSummary> {
        let now = Utc::now();
        let mut guard = self.pending.lock().unwrap();
        guard.retain(|_, entry| entry.summary.expires_at > now);
        let mut items: Vec<_> = guard.values().map(|e| e.summary.clone()).collect();
        items.sort_by_key(|item| item.created_at);
        items
    }

    pub(crate) fn submit(&self, request_id: &str, code: String) -> bool {
        let entry = self.pending.lock().unwrap().remove(request_id);
        if let Some(entry) = entry {
            let _ = entry.tx.send(Some(code));
            true
        } else {
            false
        }
    }

    pub(crate) fn cancel(&self, request_id: &str) -> bool {
        let entry = self.pending.lock().unwrap().remove(request_id);
        if let Some(entry) = entry {
            let _ = entry.tx.send(None);
            true
        } else {
            false
        }
    }
}

struct PendingCleanupGuard {
    pending: Arc<Mutex<HashMap<String, PendingEntry>>>,
    request_id: String,
}

impl Drop for PendingCleanupGuard {
    fn drop(&mut self) {
        self.pending.lock().unwrap().remove(&self.request_id);
    }
}

impl VerificationCodeProvider for ServerVerificationProvider {
    fn solve<'a>(&'a self, req: VerificationRequest) -> BoxFuture<'a, Result<String, LegadoError>> {
        Box::pin(async move {
            let image_data_url = if req.image_url.starts_with("data:") {
                req.image_url.clone()
            } else if req.image_url.starts_with("http://") || req.image_url.starts_with("https://")
            {
                let fg = komga_legado::RequestContext {
                    priority: komga_legado::RequestPriority::Foreground,
                    budget: None,
                };
                let (bytes, ct) = komga_legado::with_request_context(
                    fg,
                    self.transport
                        .fetch_url_bytes(&req.image_url, MAX_CAPTCHA_IMAGE_BYTES),
                )
                .await?;
                let mime = ct
                    .as_deref()
                    .and_then(|v| v.split(';').next())
                    .map(str::trim)
                    .filter(|s| s.starts_with("image/"))
                    .unwrap_or("image/png");
                let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
                format!("data:{mime};base64,{encoded}")
            } else {
                String::new()
            };

            let request_id = self.tsid.next_id();
            let now = Utc::now();
            let expires_at =
                now + chrono::Duration::seconds(self.timeout.as_secs().min(3600) as i64);
            let summary = PendingVerificationSummary {
                request_id: request_id.clone(),
                source_url: req.source_url.clone(),
                source_domain: crate::novel::security::url_domain(&req.source_url),
                image_url: req.image_url,
                image_data_url,
                created_at: now,
                expires_at,
            };

            let (tx, rx) = oneshot::channel();
            {
                let mut guard = self.pending.lock().unwrap();
                guard.insert(
                    request_id.clone(),
                    PendingEntry {
                        summary: summary.clone(),
                        tx,
                    },
                );
            }
            let _cleanup = PendingCleanupGuard {
                pending: Arc::clone(&self.pending),
                request_id: request_id.clone(),
            };

            self.events
                .publish(Event::novel_verification_required(json!(summary)));

            match tokio::time::timeout(self.timeout, rx).await {
                Ok(Ok(Some(code))) => Ok(code),
                Ok(Ok(None)) | Ok(Err(_)) => Err(LegadoError::BadRequest("验证码已取消".into())),
                Err(_) => Err(LegadoError::Timeout),
            }
        })
    }
}

pub(crate) async fn list_verifications(State(state): State<AppState>) -> Json<Value> {
    let items = state.novel.verification.list_pending();
    Json(json!({ "items": items }))
}

#[derive(Deserialize)]
pub(crate) struct SubmitVerificationBody {
    code: String,
}

pub(crate) async fn submit_verification(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<SubmitVerificationBody>,
) -> Result<Json<Value>, crate::error::ApiError> {
    if state.novel.verification.submit(&id, body.code) {
        Ok(Json(json!({ "ok": true })))
    } else {
        Err(missing("Verification request not found or expired"))
    }
}

pub(crate) async fn cancel_verification(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, crate::error::ApiError> {
    if state.novel.verification.cancel(&id) {
        Ok(Json(json!({ "ok": true })))
    } else {
        Err(missing("Verification request not found or expired"))
    }
}
