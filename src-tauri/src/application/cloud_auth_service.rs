use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use one_team_protocol::{
    HealthResponse, OtpRequestResponse, OtpVerifyInput, UpdateProfileInput, UserSessionInfo,
};

use crate::domain::cloud_auth::{
    CloudAuthState, RequestCloudOtpInput, StoredCloudSession, VerifyCloudOtpInput,
};
use crate::infra::remote::auth::resolve_node_identity;
use crate::infra::team_client::http_client::TeamServerHttpClient;
use crate::infra::team_client::session_store::{
    delete_cloud_session, load_cloud_session, load_last_server_url, save_cloud_session,
    save_last_server_url,
};
use crate::shared::error::{AppError, AppResult};
use crate::shared::events::{DomainEvent, EventBus};
use crate::shared::time::now_epoch;

const ACCESS_REFRESH_LEEWAY_SECS: f64 = 300.0;

#[derive(Clone)]
pub struct CloudAuthService {
    data_dir: PathBuf,
    events: Arc<dyn EventBus>,
    http: TeamServerHttpClient,
    session: Arc<Mutex<Option<StoredCloudSession>>>,
    last_server_url: Arc<Mutex<String>>,
}

impl CloudAuthService {
    pub fn new(data_dir: PathBuf, events: Arc<dyn EventBus>) -> Self {
        let saved_url = load_last_server_url(&data_dir);
        let now = now_epoch();
        let initial_session = load_cloud_session(&data_dir).filter(|s| s.refresh_expires_at > now);
        let effective_url = initial_session
            .as_ref()
            .map(|s| s.server_url.clone())
            .filter(|u| !u.is_empty())
            .unwrap_or(saved_url);

        Self {
            data_dir,
            events,
            http: TeamServerHttpClient::new(),
            session: Arc::new(Mutex::new(initial_session)),
            last_server_url: Arc::new(Mutex::new(effective_url)),
        }
    }

    pub fn get_state(&self) -> CloudAuthState {
        let guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref sess) = *guard {
            return sess.to_public_state();
        }
        let last_url = self
            .last_server_url
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        CloudAuthState::local_only(last_url)
    }

    pub fn is_signed_in(&self) -> bool {
        self.session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    pub async fn probe_server(&self, server_url: &str) -> AppResult<HealthResponse> {
        let normalized = TeamServerHttpClient::normalize_server_url(server_url)?;
        self.http.probe_health(&normalized).await
    }

    pub async fn request_otp(&self, input: &RequestCloudOtpInput) -> AppResult<OtpRequestResponse> {
        let normalized = TeamServerHttpClient::normalize_server_url(&input.server_url)?;
        let res = self.http.request_otp(&normalized, &input.email).await?;
        save_last_server_url(&self.data_dir, &normalized);
        *self
            .last_server_url
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = normalized;
        Ok(res)
    }

    pub async fn verify_otp(&self, input: &VerifyCloudOtpInput) -> AppResult<CloudAuthState> {
        let normalized = TeamServerHttpClient::normalize_server_url(&input.server_url)?;
        let (_, default_device_name) = resolve_node_identity(&self.data_dir);
        let device_name = if input.device_name.trim().is_empty() {
            default_device_name
        } else {
            input.device_name.trim().to_string()
        };

        let tokens = self
            .http
            .verify_otp(
                &normalized,
                &OtpVerifyInput {
                    email: input.email.trim().to_string(),
                    code: input.code.trim().to_string(),
                    device_name,
                    device_os: std::env::consts::OS.to_string(),
                },
            )
            .await?;

        let stored = StoredCloudSession {
            server_url: normalized.clone(),
            user: tokens.user,
            session_id: tokens.session_id,
            access_token: tokens.access_token,
            access_expires_at: tokens.access_expires_at,
            refresh_token: tokens.refresh_token,
            refresh_expires_at: tokens.refresh_expires_at,
        };
        save_cloud_session(&self.data_dir, &stored)?;

        let public_state = stored.to_public_state();
        *self.session.lock().unwrap_or_else(|e| e.into_inner()) = Some(stored);
        *self
            .last_server_url
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = normalized;
        self.events.emit(DomainEvent::CloudAuthChanged {
            auth: public_state.clone(),
        });
        Ok(public_state)
    }

    /// Ensure the active session has a valid access token (rolling-refreshing if near expiry or
    /// rejected with 401) and sync the latest `CloudUser` profile from `one-server`.
    /// If the server explicitly revoked/expired the session, cleanly falls back to `local_only`.
    pub async fn refresh_session(&self) -> AppResult<CloudAuthState> {
        let current = self
            .session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some(mut sess) = current else {
            return Ok(self.get_state());
        };

        let now = now_epoch();
        if sess.access_expires_at <= now + ACCESS_REFRESH_LEEWAY_SECS {
            sess = match self.perform_refresh(&sess).await {
                Ok(rotated) => rotated,
                Err(err) => {
                    if is_auth_revocation_error(&err.code) {
                        return Ok(self.clear_session_to_local_only());
                    }
                    return Err(err);
                }
            };
        }

        match self.http.get_me(&sess.server_url, &sess.access_token).await {
            Ok(fresh_user) => {
                sess.user = fresh_user;
                let _ = save_cloud_session(&self.data_dir, &sess);
                let pub_state = sess.to_public_state();
                *self.session.lock().unwrap_or_else(|e| e.into_inner()) = Some(sess);
                self.events.emit(DomainEvent::CloudAuthChanged {
                    auth: pub_state.clone(),
                });
                Ok(pub_state)
            }
            Err(err) if is_token_invalid_error(&err.code) => {
                match self.perform_refresh(&sess).await {
                    Ok(rotated) => {
                        let pub_state = rotated.to_public_state();
                        self.events.emit(DomainEvent::CloudAuthChanged {
                            auth: pub_state.clone(),
                        });
                        Ok(pub_state)
                    }
                    Err(ref_err) if is_auth_revocation_error(&ref_err.code) => {
                        Ok(self.clear_session_to_local_only())
                    }
                    Err(ref_err) => Err(ref_err),
                }
            }
            Err(err) => Err(err),
        }
    }

    pub async fn update_profile(&self, input: &UpdateProfileInput) -> AppResult<CloudAuthState> {
        let mut sess = self.require_fresh_session().await?;
        let user = match self
            .http
            .update_me(&sess.server_url, &sess.access_token, input)
            .await
        {
            Ok(u) => u,
            Err(err) if is_token_invalid_error(&err.code) => {
                sess = self.perform_refresh(&sess).await?;
                self.http
                    .update_me(&sess.server_url, &sess.access_token, input)
                    .await?
            }
            Err(err) => return Err(err),
        };
        sess.user = user;
        save_cloud_session(&self.data_dir, &sess)?;
        let pub_state = sess.to_public_state();
        *self.session.lock().unwrap_or_else(|e| e.into_inner()) = Some(sess);
        self.events.emit(DomainEvent::CloudAuthChanged {
            auth: pub_state.clone(),
        });
        Ok(pub_state)
    }

    pub async fn list_sessions(&self) -> AppResult<Vec<UserSessionInfo>> {
        let mut sess = self.require_fresh_session().await?;
        match self
            .http
            .list_sessions(&sess.server_url, &sess.access_token)
            .await
        {
            Ok(list) => Ok(list),
            Err(err) if is_token_invalid_error(&err.code) => {
                sess = self.perform_refresh(&sess).await?;
                self.http
                    .list_sessions(&sess.server_url, &sess.access_token)
                    .await
            }
            Err(err) => Err(err),
        }
    }

    pub async fn revoke_session(&self, target_session_id: &str) -> AppResult<CloudAuthState> {
        let mut sess = self.require_fresh_session().await?;
        let is_self = sess.session_id == target_session_id.trim();
        match self
            .http
            .revoke_session(&sess.server_url, &sess.access_token, target_session_id)
            .await
        {
            Ok(()) => {}
            Err(err) if is_token_invalid_error(&err.code) => {
                sess = self.perform_refresh(&sess).await?;
                self.http
                    .revoke_session(&sess.server_url, &sess.access_token, target_session_id)
                    .await?;
            }
            Err(err) => return Err(err),
        }
        if is_self {
            return Ok(self.clear_session_to_local_only());
        }
        Ok(self.get_state())
    }

    /// Sign out and return cleanly to `local_only` mode without touching any local SQLite data.
    pub async fn logout(&self) -> AppResult<CloudAuthState> {
        let current = self
            .session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(sess) = current {
            let _ = self.http.logout(&sess.server_url, &sess.access_token).await;
        }
        Ok(self.clear_session_to_local_only())
    }

    /// Execute an authenticated `one-server` request with proactive access-token refresh
    /// and a single transparent retry on `401` token invalidation.
    pub async fn with_authed_client<T, F, Fut>(&self, mut op: F) -> AppResult<T>
    where
        F: FnMut(TeamServerHttpClient, String, String) -> Fut,
        Fut: std::future::Future<Output = AppResult<T>>,
    {
        let sess = self.require_fresh_session().await?;
        match op(
            self.http.clone(),
            sess.server_url.clone(),
            sess.access_token.clone(),
        )
        .await
        {
            Ok(val) => Ok(val),
            Err(err) if is_token_invalid_error(&err.code) => {
                let rotated = match self.perform_refresh(&sess).await {
                    Ok(r) => r,
                    Err(ref_err) if is_auth_revocation_error(&ref_err.code) => {
                        let _ = self.clear_session_to_local_only();
                        return Err(ref_err);
                    }
                    Err(ref_err) => return Err(ref_err),
                };
                op(self.http.clone(), rotated.server_url, rotated.access_token).await
            }
            Err(err) => Err(err),
        }
    }

    async fn require_fresh_session(&self) -> AppResult<StoredCloudSession> {
        let current = self
            .session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or_else(|| AppError::forbidden("cloud.not_signed_in"))?;
        if current.access_expires_at <= now_epoch() + ACCESS_REFRESH_LEEWAY_SECS {
            match self.perform_refresh(&current).await {
                Ok(rotated) => Ok(rotated),
                Err(err) if is_auth_revocation_error(&err.code) => {
                    let _ = self.clear_session_to_local_only();
                    Err(err)
                }
                Err(err) => Err(err),
            }
        } else {
            Ok(current)
        }
    }

    async fn perform_refresh(&self, current: &StoredCloudSession) -> AppResult<StoredCloudSession> {
        let tokens = self
            .http
            .refresh_tokens(&current.server_url, &current.refresh_token)
            .await?;
        let rotated = StoredCloudSession {
            server_url: current.server_url.clone(),
            user: tokens.user,
            session_id: tokens.session_id,
            access_token: tokens.access_token,
            access_expires_at: tokens.access_expires_at,
            refresh_token: tokens.refresh_token,
            refresh_expires_at: tokens.refresh_expires_at,
        };
        save_cloud_session(&self.data_dir, &rotated)?;
        *self.session.lock().unwrap_or_else(|e| e.into_inner()) = Some(rotated.clone());
        Ok(rotated)
    }

    fn clear_session_to_local_only(&self) -> CloudAuthState {
        let _ = delete_cloud_session(&self.data_dir);
        *self.session.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let state = self.get_state();
        self.events.emit(DomainEvent::CloudAuthChanged {
            auth: state.clone(),
        });
        state
    }
}

fn is_token_invalid_error(code: &str) -> bool {
    matches!(
        code,
        "auth.token_expired" | "auth.invalid_token" | "auth.unauthorized" | "auth.session_revoked"
    )
}

fn is_auth_revocation_error(code: &str) -> bool {
    matches!(
        code,
        "auth.refresh_invalid"
            | "auth.refresh_expired"
            | "auth.session_revoked"
            | "auth.user_not_found"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::cloud_auth::{CLOUD_MODE_LOCAL_ONLY, CLOUD_MODE_SIGNED_IN};
    use crate::shared::events::DomainEvent;
    use one_team_protocol::CloudUser;

    struct CaptureBus(Arc<Mutex<Vec<String>>>);
    impl EventBus for CaptureBus {
        fn emit(&self, event: DomainEvent) {
            if let DomainEvent::CloudAuthChanged { auth } = event {
                self.0.lock().unwrap().push(auth.mode);
            }
        }
    }

    #[test]
    fn cloud_auth_defaults_to_local_only_and_restores_valid_persisted_session() {
        let tmp = tempfile::tempdir().unwrap();
        let events_log = Arc::new(Mutex::new(Vec::new()));
        let bus: Arc<dyn EventBus> = Arc::new(CaptureBus(events_log.clone()));

        // Fresh directory -> local_only mode
        let svc = CloudAuthService::new(tmp.path().to_path_buf(), bus.clone());
        let st = svc.get_state();
        assert_eq!(st.mode, CLOUD_MODE_LOCAL_ONLY);
        assert!(st.user.is_none());
        assert!(!svc.is_signed_in());

        // Persist a valid session on disk -> new service restores signed_in without leaking tokens
        let now = now_epoch();
        let stored = StoredCloudSession {
            server_url: "http://127.0.0.1:8788".to_string(),
            user: CloudUser {
                id: "usr_1".to_string(),
                email: "alice@example.com".to_string(),
                display_name: "Alice".to_string(),
                role_title: "Lead".to_string(),
                avatar_url: String::new(),
                created_at: now,
                updated_at: now,
            },
            session_id: "ses_1".to_string(),
            access_token: "jwt-secret-token".to_string(),
            access_expires_at: now + 3600.0,
            refresh_token: "one_rt_secret".to_string(),
            refresh_expires_at: now + 86400.0,
        };
        save_cloud_session(tmp.path(), &stored).unwrap();

        let restored = CloudAuthService::new(tmp.path().to_path_buf(), bus.clone());
        assert!(restored.is_signed_in());
        let restored_state = restored.get_state();
        assert_eq!(restored_state.mode, CLOUD_MODE_SIGNED_IN);
        assert_eq!(restored_state.server_url, "http://127.0.0.1:8788");
        assert_eq!(restored_state.user.unwrap().email, "alice@example.com");

        // Clearing back to local_only removes session file while remembering last server URL
        let cleared = restored.clear_session_to_local_only();
        assert_eq!(cleared.mode, CLOUD_MODE_LOCAL_ONLY);
        assert_eq!(cleared.server_url, "http://127.0.0.1:8788");
        assert!(cleared.user.is_none());
        assert!(load_cloud_session(tmp.path()).is_none());
        assert_eq!(events_log.lock().unwrap().last().map(String::as_str), Some(CLOUD_MODE_LOCAL_ONLY));
    }

    #[test]
    fn server_url_normalization_validates_scheme_and_strips_trailing_slash() {
        assert_eq!(
            TeamServerHttpClient::normalize_server_url("  https://team.one.app/  ").unwrap(),
            "https://team.one.app"
        );
        assert_eq!(
            TeamServerHttpClient::normalize_server_url("http://127.0.0.1:8788/").unwrap(),
            "http://127.0.0.1:8788"
        );
        assert!(TeamServerHttpClient::normalize_server_url("").is_err());
        assert!(TeamServerHttpClient::normalize_server_url("ftp://example.com").is_err());
        assert!(TeamServerHttpClient::normalize_server_url("not-a-url").is_err());
    }
}
