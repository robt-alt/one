use std::sync::{Arc, Mutex};

use one_team_protocol::{
    ApiErrorEnvelope, AuthTokensResponse, CloudTeam, CloudTeamInvite, CloudTeamMember, CloudUser,
    CreateInviteInput, CreateTeamInput, HealthResponse, JoinTeamInput, OtpRequestInput,
    OtpRequestResponse, OtpVerifyInput, RefreshTokenInput, TeamWorkspaceSnapshot, UpdateProfileInput,
    UpdateTeamInput, UpdateTeamMemberRoleInput, UserSessionInfo,
};
use serde::de::DeserializeOwned;
use serde::Serialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::build_app_state_with_mailer;
use crate::config::ServerConfig;
use crate::crypto::{sign_hs256_jwt, verify_hs256_jwt, JwtClaims, TOKEN_TYPE_HUMAN};
use crate::http_server::handle_connection;
use crate::mailer::{Mailer, MailerFuture};
use crate::AppState;

#[derive(Default)]
struct CaptureMailer {
    sent: Mutex<Vec<(String, String)>>,
}

impl CaptureMailer {
    fn last_code_for(&self, email: &str) -> Option<String> {
        let guard = self.sent.lock().unwrap();
        guard
            .iter()
            .rev()
            .find(|(e, _)| e == email)
            .map(|(_, c)| c.clone())
    }
}

impl Mailer for CaptureMailer {
    fn mode(&self) -> &'static str {
        "console"
    }

    fn send_otp<'a>(
        &'a self,
        email: &'a str,
        code: &'a str,
        _expires_mins: u64,
        _instance_name: &'a str,
    ) -> MailerFuture<'a> {
        let email_s = email.to_string();
        let code_s = code.to_string();
        Box::pin(async move {
            self.sent.lock().unwrap().push((email_s, code_s));
            Ok(())
        })
    }
}

/// Exercise the full HTTP/1.1 wire parser, router, auth middleware, and response serializer
/// over an in-memory duplex stream (zero TCP port binding needed in sandbox/CI).
async fn call_http<B: Serialize>(
    state: &AppState,
    method: &str,
    path: &str,
    bearer: Option<&str>,
    body: Option<&B>,
) -> (u16, Vec<u8>) {
    let body_bytes = body
        .map(|b| serde_json::to_vec(b).unwrap())
        .unwrap_or_default();
    let mut raw = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
        body_bytes.len()
    );
    if let Some(tok) = bearer {
        raw.push_str(&format!("Authorization: Bearer {tok}\r\n"));
    }
    raw.push_str("\r\n");

    let (mut client_io, server_io) = tokio::io::duplex(64 * 1024);
    let st = state.clone();
    let srv = tokio::spawn(async move {
        handle_connection(server_io, st).await;
    });

    client_io.write_all(raw.as_bytes()).await.unwrap();
    if !body_bytes.is_empty() {
        client_io.write_all(&body_bytes).await.unwrap();
    }
    client_io.flush().await.unwrap();

    let mut resp_buf = Vec::new();
    client_io.read_to_end(&mut resp_buf).await.unwrap();
    srv.await.unwrap();

    let split = resp_buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("HTTP response header terminator");
    let header_str = std::str::from_utf8(&resp_buf[..split]).unwrap();
    let status: u16 = header_str
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (status, resp_buf[split + 4..].to_vec())
}

fn parse_json<T: DeserializeOwned>(bytes: &[u8]) -> T {
    serde_json::from_slice(bytes).unwrap_or_else(|e| {
        panic!(
            "failed to parse JSON ({e}): {}",
            String::from_utf8_lossy(bytes)
        )
    })
}

#[test]
fn hs256_jwt_roundtrip_tamper_and_expiry_checks() {
    let secret = "super-secret-signing-key-for-unit-tests";
    let claims = JwtClaims {
        sub: "usr_1".to_string(),
        sid: "ses_1".to_string(),
        typ: TOKEN_TYPE_HUMAN.to_string(),
        iat: 1_700_000_000,
        exp: 1_700_007_200,
    };
    let token = sign_hs256_jwt(secret, &claims).unwrap();
    let decoded = verify_hs256_jwt(secret, &token, 1_700_000_100).unwrap();
    assert_eq!(decoded.sub, "usr_1");
    assert_eq!(decoded.sid, "ses_1");
    assert_eq!(decoded.typ, TOKEN_TYPE_HUMAN);

    assert!(verify_hs256_jwt("wrong-secret", &token, 1_700_000_100).is_err());

    let mut tampered = token.clone();
    tampered.push('x');
    assert!(verify_hs256_jwt(secret, &tampered, 1_700_000_100).is_err());

    assert!(verify_hs256_jwt(secret, &token, 1_700_007_200).is_err());
}

#[tokio::test]
async fn end_to_end_email_otp_refresh_profile_sessions_and_machine_token_isolation() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = ServerConfig::for_testing(tmp.path().to_path_buf());
    cfg.dev_echo_code = false;
    cfg.otp_cooldown_secs = 60;
    let mailer = Arc::new(CaptureMailer::default());
    let state = build_app_state_with_mailer(cfg, mailer.clone()).unwrap();

    // 1. Health probe
    let (status, body) = call_http::<()>(&state, "GET", "/api/v1/health", None, None).await;
    assert_eq!(status, 200);
    let health: HealthResponse = parse_json(&body);
    assert!(health.ok);
    assert_eq!(health.service, "one-server");
    assert_eq!(health.mail_delivery_mode, "console");

    // 2. Request OTP
    let (status, body) = call_http(
        &state,
        "POST",
        "/api/v1/auth/otp/request",
        None,
        Some(&OtpRequestInput {
            email: "Alice@Example.COM".to_string(),
        }),
    )
    .await;
    assert_eq!(status, 200);
    let otp_body: OtpRequestResponse = parse_json(&body);
    assert_eq!(otp_body.email, "alice@example.com");
    assert!(otp_body.dev_code.is_none());
    let code = mailer.last_code_for("alice@example.com").unwrap();
    assert_eq!(code.len(), 6);

    // 3. Immediate duplicate request hits 429 cooldown
    let (status, body) = call_http(
        &state,
        "POST",
        "/api/v1/auth/otp/request",
        None,
        Some(&OtpRequestInput {
            email: "alice@example.com".to_string(),
        }),
    )
    .await;
    assert_eq!(status, 429);
    let cooldown_err: ApiErrorEnvelope = parse_json(&body);
    assert_eq!(cooldown_err.code, "auth.otp_cooldown");

    // 4. Wrong OTP rejected
    let wrong_code = if code == "000000" { "111111" } else { "000000" };
    let (status, _) = call_http(
        &state,
        "POST",
        "/api/v1/auth/otp/verify",
        None,
        Some(&OtpVerifyInput {
            email: "alice@example.com".to_string(),
            code: wrong_code.to_string(),
            device_name: "MacBook Pro".to_string(),
            device_os: "macos".to_string(),
        }),
    )
    .await;
    assert_eq!(status, 401);

    // 5. Valid OTP verifies, creates account & returns human JWT + refresh token
    let (status, body) = call_http(
        &state,
        "POST",
        "/api/v1/auth/otp/verify",
        None,
        Some(&OtpVerifyInput {
            email: "alice@example.com".to_string(),
            code: code.clone(),
            device_name: "MacBook Pro".to_string(),
            device_os: "macos".to_string(),
        }),
    )
    .await;
    assert_eq!(status, 200);
    let tokens: AuthTokensResponse = parse_json(&body);
    assert_eq!(tokens.user.email, "alice@example.com");
    assert_eq!(tokens.user.display_name, "alice");
    assert!(tokens.refresh_token.starts_with("one_rt_"));

    // 6. Reusing the same OTP fails (single-use)
    let (status, _) = call_http(
        &state,
        "POST",
        "/api/v1/auth/otp/verify",
        None,
        Some(&OtpVerifyInput {
            email: "alice@example.com".to_string(),
            code,
            device_name: "MacBook Pro".to_string(),
            device_os: "macos".to_string(),
        }),
    )
    .await;
    assert_eq!(status, 401);

    // 7. Machine node token is strictly forbidden on human routes
    let (status, body) = call_http::<()>(
        &state,
        "GET",
        "/api/v1/me",
        Some("one_node_deadbeef1234567890"),
        None,
    )
    .await;
    assert_eq!(status, 403);
    let machine_err: ApiErrorEnvelope = parse_json(&body);
    assert_eq!(machine_err.code, "auth.human_token_required");

    // 8. PATCH /api/v1/me updates profile
    let (status, body) = call_http(
        &state,
        "PATCH",
        "/api/v1/me",
        Some(&tokens.access_token),
        Some(&UpdateProfileInput {
            display_name: Some("Alice Lin".to_string()),
            role_title: Some("Product Lead".to_string()),
            avatar_url: None,
        }),
    )
    .await;
    assert_eq!(status, 200);
    let updated: CloudUser = parse_json(&body);
    assert_eq!(updated.display_name, "Alice Lin");
    assert_eq!(updated.role_title, "Product Lead");

    // 9. List active sessions
    let (status, body) = call_http::<()>(
        &state,
        "GET",
        "/api/v1/me/sessions",
        Some(&tokens.access_token),
        None,
    )
    .await;
    assert_eq!(status, 200);
    let sessions: Vec<UserSessionInfo> = parse_json(&body);
    assert_eq!(sessions.len(), 1);
    assert!(sessions[0].is_current);
    assert_eq!(sessions[0].device_name, "MacBook Pro");

    // 10. Refresh token rotation invalidates old refresh token
    let (status, body) = call_http(
        &state,
        "POST",
        "/api/v1/auth/refresh",
        None,
        Some(&RefreshTokenInput {
            refresh_token: tokens.refresh_token.clone(),
        }),
    )
    .await;
    assert_eq!(status, 200);
    let rotated: AuthTokensResponse = parse_json(&body);
    assert_ne!(rotated.refresh_token, tokens.refresh_token);

    let (status, _) = call_http(
        &state,
        "POST",
        "/api/v1/auth/refresh",
        None,
        Some(&RefreshTokenInput {
            refresh_token: tokens.refresh_token,
        }),
    )
    .await;
    assert_eq!(status, 401);

    // 11. Logout revokes session so access token immediately stops working
    let (status, _) = call_http::<()>(
        &state,
        "POST",
        "/api/v1/auth/logout",
        Some(&rotated.access_token),
        None,
    )
    .await;
    assert_eq!(status, 200);

    let (status, _) = call_http::<()>(
        &state,
        "GET",
        "/api/v1/me",
        Some(&rotated.access_token),
        None,
    )
    .await;
    assert_eq!(status, 401);
}

#[tokio::test]
async fn signup_policy_and_allowed_email_domains_are_enforced() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = ServerConfig::for_testing(tmp.path().to_path_buf());
    cfg.allowed_email_domains = vec!["acme.io".to_string()];
    cfg.allow_signup = false;
    let mailer = Arc::new(CaptureMailer::default());
    let state = build_app_state_with_mailer(cfg, mailer).unwrap();

    // Disallowed domain
    let (status, body) = call_http(
        &state,
        "POST",
        "/api/v1/auth/otp/request",
        None,
        Some(&OtpRequestInput {
            email: "bob@other.com".to_string(),
        }),
    )
    .await;
    assert_eq!(status, 403);
    let e1: ApiErrorEnvelope = parse_json(&body);
    assert_eq!(e1.code, "auth.email_domain_not_allowed");

    // Allowed domain, but allow_signup=false and user doesn't exist yet
    let (status, body) = call_http(
        &state,
        "POST",
        "/api/v1/auth/otp/request",
        None,
        Some(&OtpRequestInput {
            email: "bob@acme.io".to_string(),
        }),
    )
    .await;
    assert_eq!(status, 403);
    let e2: ApiErrorEnvelope = parse_json(&body);
    assert_eq!(e2.code, "auth.signup_disabled");
}

async fn sign_in_test_user(
    state: &AppState,
    mailer: &CaptureMailer,
    email: &str,
) -> AuthTokensResponse {
    let (status, _) = call_http(
        state,
        "POST",
        "/api/v1/auth/otp/request",
        None,
        Some(&OtpRequestInput {
            email: email.to_string(),
        }),
    )
    .await;
    assert_eq!(status, 200);
    let code = mailer.last_code_for(&email.to_ascii_lowercase()).unwrap();
    let (status, body) = call_http(
        state,
        "POST",
        "/api/v1/auth/otp/verify",
        None,
        Some(&OtpVerifyInput {
            email: email.to_string(),
            code,
            device_name: "Test Mac".to_string(),
            device_os: "macos".to_string(),
        }),
    )
    .await;
    assert_eq!(status, 200);
    parse_json(&body)
}

#[tokio::test]
async fn multi_user_team_crud_invites_rbac_and_snapshot_work_end_to_end() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = ServerConfig::for_testing(tmp.path().to_path_buf());
    cfg.otp_cooldown_secs = 0;
    let mailer = Arc::new(CaptureMailer::default());
    let state = build_app_state_with_mailer(cfg, mailer.clone()).unwrap();

    let alice = sign_in_test_user(&state, &mailer, "alice@one.dev").await;
    let bob = sign_in_test_user(&state, &mailer, "bob@one.dev").await;
    let carol = sign_in_test_user(&state, &mailer, "carol@one.dev").await;

    // Machine token rejected on team routes
    let (status, body) = call_http::<()>(
        &state,
        "GET",
        "/api/v1/teams/snapshot",
        Some("one_node_fake_machine_token"),
        None,
    )
    .await;
    assert_eq!(status, 403);
    assert_eq!(parse_json::<ApiErrorEnvelope>(&body).code, "auth.human_token_required");

    // 1. Alice creates a team -> gets auto-generated active_invite_code
    let (status, body) = call_http(
        &state,
        "POST",
        "/api/v1/teams",
        Some(&alice.access_token),
        Some(&CreateTeamInput {
            name: "Core Platform".to_string(),
            description: "Platform engineering squad".to_string(),
        }),
    )
    .await;
    assert_eq!(status, 201);
    let team: CloudTeam = parse_json(&body);
    assert_eq!(team.name, "Core Platform");
    assert_eq!(team.my_role, "owner");
    assert_eq!(team.member_count, 1);
    assert!(team.active_invite_code.starts_with("ONE-"));

    // 2. Alice generates a single-use invite
    let (status, body) = call_http(
        &state,
        "POST",
        &format!("/api/v1/teams/{}/invites", team.id),
        Some(&alice.access_token),
        Some(&CreateInviteInput {
            max_uses: Some(1),
            expires_in_hours: Some(24),
        }),
    )
    .await;
    assert_eq!(status, 201);
    let single_invite: CloudTeamInvite = parse_json(&body);
    assert_eq!(single_invite.max_uses, 1);

    // 3. Bob redeems the single-use invite -> joins as member
    let (status, body) = call_http(
        &state,
        "POST",
        "/api/v1/teams/join",
        Some(&bob.access_token),
        Some(&JoinTeamInput {
            code: single_invite.code.to_lowercase(),
        }),
    )
    .await;
    assert_eq!(status, 200);
    let bob_team: CloudTeam = parse_json(&body);
    assert_eq!(bob_team.id, team.id);
    assert_eq!(bob_team.my_role, "member");
    assert_eq!(bob_team.member_count, 2);
    // Regular member does not see active_invite_code
    assert!(bob_team.active_invite_code.is_empty());

    // 4. Carol tries the exhausted single-use invite -> rejected with team.invite_exhausted
    let (status, body) = call_http(
        &state,
        "POST",
        "/api/v1/teams/join",
        Some(&carol.access_token),
        Some(&JoinTeamInput {
            code: single_invite.code.clone(),
        }),
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(parse_json::<ApiErrorEnvelope>(&body).code, "team.invite_exhausted");

    // 5. Bob as regular member cannot create invites or delete team
    let (status, body) = call_http(
        &state,
        "POST",
        &format!("/api/v1/teams/{}/invites", team.id),
        Some(&bob.access_token),
        Some(&CreateInviteInput::default()),
    )
    .await;
    assert_eq!(status, 403);
    assert_eq!(parse_json::<ApiErrorEnvelope>(&body).code, "team.forbidden");

    let (status, body) = call_http::<()>(
        &state,
        "DELETE",
        &format!("/api/v1/teams/{}", team.id),
        Some(&bob.access_token),
        None,
    )
    .await;
    assert_eq!(status, 403);
    assert_eq!(parse_json::<ApiErrorEnvelope>(&body).code, "team.owner_required");

    // 6. Snapshot for Bob returns real team & both Alice + Bob members
    let (status, body) = call_http::<()>(
        &state,
        "GET",
        "/api/v1/teams/snapshot",
        Some(&bob.access_token),
        None,
    )
    .await;
    assert_eq!(status, 200);
    let snap: TeamWorkspaceSnapshot = parse_json(&body);
    assert_eq!(snap.teams.len(), 1);
    assert_eq!(snap.members.len(), 2);
    assert!(snap.members.iter().any(|m| m.user_id == alice.user.id && !m.is_self && m.team_role == "owner"));
    assert!(snap.members.iter().any(|m| m.user_id == bob.user.id && m.is_self && m.team_role == "member"));

    // 7. Alice promotes Bob to admin -> Bob can now update team name
    let (status, body) = call_http(
        &state,
        "PATCH",
        &format!("/api/v1/teams/{}/members/{}", team.id, bob.user.id),
        Some(&alice.access_token),
        Some(&UpdateTeamMemberRoleInput {
            role: "admin".to_string(),
        }),
    )
    .await;
    assert_eq!(status, 200);
    let members_after: Vec<CloudTeamMember> = parse_json(&body);
    assert!(members_after.iter().any(|m| m.user_id == bob.user.id && m.team_role == "admin"));

    let (status, body) = call_http(
        &state,
        "PATCH",
        &format!("/api/v1/teams/{}", team.id),
        Some(&bob.access_token),
        Some(&UpdateTeamInput {
            name: Some("Core Platform v2".to_string()),
            description: None,
        }),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(parse_json::<CloudTeam>(&body).name, "Core Platform v2");

    // 8. Alice revokes default invite -> Carol fails with team.invite_revoked
    let (status, body) = call_http::<()>(
        &state,
        "GET",
        &format!("/api/v1/teams/{}/invites", team.id),
        Some(&alice.access_token),
        None,
    )
    .await;
    assert_eq!(status, 200);
    let invites: Vec<CloudTeamInvite> = parse_json(&body);
    let default_inv = invites.iter().find(|i| i.code == team.active_invite_code).unwrap();
    let (status, _) = call_http::<()>(
        &state,
        "DELETE",
        &format!("/api/v1/teams/{}/invites/{}", team.id, default_inv.id),
        Some(&alice.access_token),
        None,
    )
    .await;
    assert_eq!(status, 200);

    let (status, body) = call_http(
        &state,
        "POST",
        "/api/v1/teams/join",
        Some(&carol.access_token),
        Some(&JoinTeamInput {
            code: default_inv.code.clone(),
        }),
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(parse_json::<ApiErrorEnvelope>(&body).code, "team.invite_revoked");

    // 9. Owner cannot leave directly; Bob leaves; Alice dissolves team
    let (status, body) = call_http::<()>(
        &state,
        "DELETE",
        &format!("/api/v1/teams/{}/members/{}", team.id, alice.user.id),
        Some(&alice.access_token),
        None,
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(parse_json::<ApiErrorEnvelope>(&body).code, "team.owner_cannot_leave");

    let (status, _) = call_http::<()>(
        &state,
        "DELETE",
        &format!("/api/v1/teams/{}/members/{}", team.id, bob.user.id),
        Some(&bob.access_token),
        None,
    )
    .await;
    assert_eq!(status, 200);

    let (status, _) = call_http::<()>(
        &state,
        "DELETE",
        &format!("/api/v1/teams/{}", team.id),
        Some(&alice.access_token),
        None,
    )
    .await;
    assert_eq!(status, 200);

    let (status, body) = call_http::<()>(
        &state,
        "GET",
        "/api/v1/teams",
        Some(&alice.access_token),
        None,
    )
    .await;
    assert_eq!(status, 200);
    assert!(parse_json::<Vec<CloudTeam>>(&body).is_empty());
}
