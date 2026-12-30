use std::sync::Arc;

use one_team_protocol::{
    AuthTokensResponse, CloudUser, HealthResponse, OtpRequestInput, OtpRequestResponse,
    OtpVerifyInput, RefreshTokenInput, UpdateProfileInput, UserSessionInfo,
};

use crate::config::{ServerConfig, OTP_MAX_ATTEMPTS};
use crate::crypto::{
    constant_time_eq, otp_digest, random_6digit_code, random_hex, sha256_hex, sign_hs256_jwt,
    verify_hs256_jwt, JwtClaims, MACHINE_NODE_TOKEN_PREFIX, REFRESH_TOKEN_PREFIX, TOKEN_TYPE_HUMAN,
};
use crate::error::ServerError;
use crate::mailer::Mailer;
use crate::now_epoch;
use crate::repo::ServerStore;

#[derive(Debug, Clone)]
pub struct AuthenticatedHuman {
    pub user_id: String,
    pub session_id: String,
}

#[derive(Clone)]
pub struct AuthService {
    config: ServerConfig,
    store: ServerStore,
    mailer: Arc<dyn Mailer>,
}

impl AuthService {
    pub fn new(config: ServerConfig, store: ServerStore, mailer: Arc<dyn Mailer>) -> Self {
        Self {
            config,
            store,
            mailer,
        }
    }

    pub fn health(&self) -> HealthResponse {
        HealthResponse {
            ok: true,
            service: "one-server".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            instance_name: self.config.instance_name.clone(),
            allow_signup: self.config.allow_signup,
            mail_delivery_mode: self.mailer.mode().to_string(),
            allowed_email_domains_restricted: !self.config.allowed_email_domains.is_empty(),
        }
    }

    pub async fn request_otp(
        &self,
        input: &OtpRequestInput,
    ) -> Result<OtpRequestResponse, ServerError> {
        let email = normalize_and_validate_email(&input.email)?;
        self.check_email_access_policy(&email)?;

        let now = now_epoch();
        if let Some(last_ts) = self.store.latest_otp_created_at(&email)? {
            let elapsed = now - last_ts;
            let cooldown = self.config.otp_cooldown_secs as f64;
            if elapsed >= 0.0 && elapsed < cooldown {
                let retry_after = (cooldown - elapsed).ceil() as u64;
                return Err(ServerError::too_many_requests(
                    "auth.otp_cooldown",
                    format!("Please wait {retry_after}s before requesting another code"),
                )
                .with_param("retry_after", retry_after));
            }
        }

        let code = random_6digit_code();
        let digest = otp_digest(&self.config.jwt_secret, &email, &code);
        let expires_at = now + self.config.otp_ttl_secs as f64;
        self.store.insert_otp(&email, &digest, expires_at, now)?;

        let expires_mins = (self.config.otp_ttl_secs / 60).max(1);
        self.mailer
            .send_otp(&email, &code, expires_mins, &self.config.instance_name)
            .await?;

        Ok(OtpRequestResponse {
            email,
            cooldown_secs: self.config.otp_cooldown_secs,
            expires_in_secs: self.config.otp_ttl_secs,
            delivery_mode: self.mailer.mode().to_string(),
            dev_code: if self.config.dev_echo_code {
                Some(code)
            } else {
                None
            },
        })
    }

    pub fn verify_otp(&self, input: &OtpVerifyInput) -> Result<AuthTokensResponse, ServerError> {
        let email = normalize_and_validate_email(&input.email)?;
        let code: String = input
            .code
            .trim()
            .chars()
            .filter(|c| c.is_ascii_digit())
            .collect();
        if code.len() != 6 {
            return Err(ServerError::bad_request(
                "auth.otp_invalid",
                "Verification code must be 6 digits",
            ));
        }

        let now = now_epoch();
        let Some(otp) = self.store.find_latest_unconsumed_otp(&email)? else {
            return Err(ServerError::unauthorized(
                "auth.otp_invalid",
                "Invalid or already used verification code",
            ));
        };

        if otp.expires_at <= now {
            self.store.consume_otp(otp.id, now)?;
            return Err(ServerError::unauthorized(
                "auth.otp_expired",
                "Verification code has expired",
            ));
        }

        if otp.attempts >= OTP_MAX_ATTEMPTS {
            self.store.consume_otp(otp.id, now)?;
            return Err(ServerError::too_many_requests(
                "auth.otp_too_many_attempts",
                "Too many failed attempts; please request a new code",
            ));
        }

        let expected_hash = otp_digest(&self.config.jwt_secret, &email, &code);
        if !constant_time_eq(otp.code_hash.as_bytes(), expected_hash.as_bytes()) {
            let attempts = self.store.increment_otp_attempts(otp.id)?;
            if attempts >= OTP_MAX_ATTEMPTS {
                self.store.consume_otp(otp.id, now)?;
                return Err(ServerError::too_many_requests(
                    "auth.otp_too_many_attempts",
                    "Too many failed attempts; please request a new code",
                ));
            }
            return Err(ServerError::unauthorized(
                "auth.otp_invalid",
                "Incorrect verification code",
            )
            .with_param("remaining_attempts", OTP_MAX_ATTEMPTS - attempts));
        }

        // Single-use OTP: consume immediately before creating account/session.
        self.store.consume_otp(otp.id, now)?;

        let user = match self.store.find_user_by_email(&email)? {
            Some(existing) => existing,
            None => {
                if !self.config.allow_signup {
                    return Err(ServerError::forbidden(
                        "auth.signup_disabled",
                        "Sign-up is disabled on this server",
                    ));
                }
                let user_id = format!("usr_{}", random_hex(8));
                let default_name = default_display_name_from_email(&email);
                self.store.create_user(&user_id, &email, &default_name, now)?
            }
        };

        let session_id = format!("ses_{}", random_hex(8));
        let device_name = sanitize_device_field(&input.device_name, "One Desktop");
        let device_os = sanitize_device_field(&input.device_os, "unknown");
        let refresh_token = format!("{REFRESH_TOKEN_PREFIX}{}", random_hex(32));
        let refresh_hash = sha256_hex(refresh_token.as_bytes());
        let refresh_expires_at = now + self.config.refresh_token_ttl_secs as f64;

        self.store.create_session(
            &session_id,
            &user.id,
            &device_name,
            &device_os,
            &refresh_hash,
            refresh_expires_at,
            now,
        )?;

        let (access_token, access_expires_at) = self.mint_human_jwt(&user.id, &session_id, now)?;

        Ok(AuthTokensResponse {
            user,
            session_id,
            access_token,
            access_expires_at,
            refresh_token,
            refresh_expires_at,
        })
    }

    pub fn refresh_tokens(
        &self,
        input: &RefreshTokenInput,
    ) -> Result<AuthTokensResponse, ServerError> {
        let raw = input.refresh_token.trim();
        if !raw.starts_with(REFRESH_TOKEN_PREFIX) || raw.len() < 32 {
            return Err(ServerError::unauthorized(
                "auth.refresh_invalid",
                "Invalid refresh token",
            ));
        }

        let now = now_epoch();
        let hash = sha256_hex(raw.as_bytes());
        let Some(sess) = self.store.find_session_by_refresh_hash(&hash)? else {
            return Err(ServerError::unauthorized(
                "auth.refresh_invalid",
                "Refresh token not recognized",
            ));
        };
        if sess.revoked_at.is_some() || sess.expires_at <= now {
            return Err(ServerError::unauthorized(
                "auth.refresh_expired",
                "Session has expired or been revoked",
            ));
        }

        let Some(user) = self.store.find_user_by_id(&sess.user_id)? else {
            return Err(ServerError::unauthorized(
                "auth.user_not_found",
                "Account no longer exists",
            ));
        };

        // Rolling refresh token rotation: old refresh token is immediately invalidated.
        let new_refresh = format!("{REFRESH_TOKEN_PREFIX}{}", random_hex(32));
        let new_refresh_hash = sha256_hex(new_refresh.as_bytes());
        let new_refresh_expires_at = now + self.config.refresh_token_ttl_secs as f64;
        self.store.rotate_session_refresh(
            &sess.id,
            &new_refresh_hash,
            new_refresh_expires_at,
            now,
        )?;

        let (access_token, access_expires_at) = self.mint_human_jwt(&user.id, &sess.id, now)?;

        Ok(AuthTokensResponse {
            user,
            session_id: sess.id,
            access_token,
            access_expires_at,
            refresh_token: new_refresh,
            refresh_expires_at: new_refresh_expires_at,
        })
    }

    /// Authenticate an HTTP `Authorization: Bearer ...` header strictly for human endpoints.
    /// Explicitly rejects machine node credentials (`one_node_...`) with `403 auth.human_token_required`.
    pub fn authenticate_human(
        &self,
        auth_header: Option<&str>,
    ) -> Result<AuthenticatedHuman, ServerError> {
        let token = auth_header
            .and_then(|raw| raw.strip_prefix("Bearer ").or_else(|| raw.strip_prefix("bearer ")))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ServerError::unauthorized("auth.unauthorized", "Missing Bearer token")
            })?;

        if token.starts_with(MACHINE_NODE_TOKEN_PREFIX) {
            return Err(ServerError::forbidden(
                "auth.human_token_required",
                "Machine node credentials are not permitted on human account or team endpoints",
            ));
        }

        let now = now_epoch();
        let claims = verify_hs256_jwt(&self.config.jwt_secret, token, now as u64)?;
        if claims.typ != TOKEN_TYPE_HUMAN {
            return Err(ServerError::forbidden(
                "auth.human_token_required",
                "Human session token required",
            ));
        }

        let Some(sess) = self.store.find_session_by_id(&claims.sid)? else {
            return Err(ServerError::unauthorized(
                "auth.session_revoked",
                "Session not found",
            ));
        };
        if sess.revoked_at.is_some() || sess.expires_at <= now || sess.user_id != claims.sub {
            return Err(ServerError::unauthorized(
                "auth.session_revoked",
                "Session has been revoked or expired",
            ));
        }

        if now - sess.last_seen_at > 60.0 {
            let _ = self.store.touch_session(&sess.id, now);
        }

        Ok(AuthenticatedHuman {
            user_id: claims.sub,
            session_id: claims.sid,
        })
    }

    pub fn logout(&self, auth: &AuthenticatedHuman) -> Result<(), ServerError> {
        self.store.revoke_session(&auth.session_id, now_epoch())?;
        Ok(())
    }

    pub fn get_me(&self, auth: &AuthenticatedHuman) -> Result<CloudUser, ServerError> {
        self.store
            .find_user_by_id(&auth.user_id)?
            .ok_or_else(|| ServerError::not_found("auth.user_not_found", "User not found"))
    }

    pub fn update_me(
        &self,
        auth: &AuthenticatedHuman,
        input: &UpdateProfileInput,
    ) -> Result<CloudUser, ServerError> {
        self.store
            .update_user_profile(
                &auth.user_id,
                input.display_name.as_deref(),
                input.role_title.as_deref(),
                input.avatar_url.as_deref(),
                now_epoch(),
            )?
            .ok_or_else(|| ServerError::not_found("auth.user_not_found", "User not found"))
    }

    pub fn list_sessions(
        &self,
        auth: &AuthenticatedHuman,
    ) -> Result<Vec<UserSessionInfo>, ServerError> {
        self.store
            .list_active_sessions(&auth.user_id, &auth.session_id, now_epoch())
    }

    pub fn revoke_user_session(
        &self,
        auth: &AuthenticatedHuman,
        target_session_id: &str,
    ) -> Result<(), ServerError> {
        let ok = self.store.revoke_user_session(
            &auth.user_id,
            target_session_id.trim(),
            now_epoch(),
        )?;
        if !ok {
            return Err(ServerError::not_found(
                "auth.session_not_found",
                "Session not found or already revoked",
            ));
        }
        Ok(())
    }

    fn check_email_access_policy(&self, email: &str) -> Result<(), ServerError> {
        if !self.config.allowed_email_domains.is_empty() {
            let domain = email.rsplit('@').next().unwrap_or("");
            if !self
                .config
                .allowed_email_domains
                .iter()
                .any(|allowed| allowed == domain)
            {
                return Err(ServerError::forbidden(
                    "auth.email_domain_not_allowed",
                    "This email domain is not allowed on this server",
                ));
            }
        }
        if !self.config.allow_signup && self.store.find_user_by_email(email)?.is_none() {
            return Err(ServerError::forbidden(
                "auth.signup_disabled",
                "New account registration is disabled on this server",
            ));
        }
        Ok(())
    }

    fn mint_human_jwt(
        &self,
        user_id: &str,
        session_id: &str,
        now: f64,
    ) -> Result<(String, f64), ServerError> {
        let iat = now as u64;
        let exp = iat + self.config.access_token_ttl_secs;
        let claims = JwtClaims {
            sub: user_id.to_string(),
            sid: session_id.to_string(),
            typ: TOKEN_TYPE_HUMAN.to_string(),
            iat,
            exp,
        };
        let token = sign_hs256_jwt(&self.config.jwt_secret, &claims)?;
        Ok((token, exp as f64))
    }
}

pub fn normalize_and_validate_email(raw: &str) -> Result<String, ServerError> {
    let clean = raw.trim().to_ascii_lowercase();
    let Some((local, domain)) = clean.split_once('@') else {
        return Err(ServerError::bad_request(
            "auth.invalid_email",
            "Please enter a valid email address",
        ));
    };
    if local.is_empty()
        || domain.len() < 3
        || !domain.contains('.')
        || domain.starts_with('.')
        || domain.ends_with('.')
        || clean.contains(char::is_whitespace)
        || clean.len() > 254
    {
        return Err(ServerError::bad_request(
            "auth.invalid_email",
            "Please enter a valid email address",
        ));
    }
    Ok(clean)
}

fn default_display_name_from_email(email: &str) -> String {
    let local = email.split('@').next().unwrap_or("User").trim();
    let clean: String = local.chars().take(32).collect();
    if clean.is_empty() {
        "User".to_string()
    } else {
        clean
    }
}

fn sanitize_device_field(raw: &str, fallback: &str) -> String {
    let clean = raw.trim();
    if clean.is_empty() {
        fallback.to_string()
    } else {
        clean.chars().take(64).collect()
    }
}
