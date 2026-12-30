use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;

use crate::config::ServerConfig;
use crate::error::ServerError;

pub type MailerFuture<'a> = Pin<Box<dyn Future<Output = Result<(), ServerError>> + Send + 'a>>;

pub trait Mailer: Send + Sync {
    fn mode(&self) -> &'static str;
    fn send_otp<'a>(
        &'a self,
        email: &'a str,
        code: &'a str,
        expires_mins: u64,
        instance_name: &'a str,
    ) -> MailerFuture<'a>;
}

/// Zero-config development & self-hosted fallback mailer that prints the 6-digit login code
/// clearly to the `one-server` console/logs (matching Multica's self-hosted workflow).
pub struct ConsoleLogMailer;

impl Mailer for ConsoleLogMailer {
    fn mode(&self) -> &'static str {
        "console"
    }

    fn send_otp<'a>(
        &'a self,
        email: &'a str,
        code: &'a str,
        expires_mins: u64,
        instance_name: &'a str,
    ) -> MailerFuture<'a> {
        Box::pin(async move {
            tracing::info!(
                "\n============================================================\n\
                 [{instance_name}] Login verification code\n\
                 Email   : {email}\n\
                 Code    : {code}\n\
                 Expires : {expires_mins} min\n\
                 ============================================================"
            );
            Ok(())
        })
    }
}

/// Production email delivery via Resend REST API (`ONE_RESEND_API_KEY` + `ONE_MAIL_FROM`).
pub struct ResendMailer {
    api_key: String,
    from: String,
    client: reqwest::Client,
}

impl ResendMailer {
    pub fn new(api_key: String, from: String) -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            api_key,
            from,
            client,
        }
    }
}

impl Mailer for ResendMailer {
    fn mode(&self) -> &'static str {
        "resend"
    }

    fn send_otp<'a>(
        &'a self,
        email: &'a str,
        code: &'a str,
        expires_mins: u64,
        instance_name: &'a str,
    ) -> MailerFuture<'a> {
        Box::pin(async move {
            let subject = format!("[{instance_name}] 你的登录验证码：{code}");
            let text = format!(
                "你的 {instance_name} 登录验证码为：{code}\n\n验证码 {expires_mins} 分钟内有效，请勿泄露给他人。如非本人操作请忽略本邮件。"
            );
            let resp = self
                .client
                .post("https://api.resend.com/emails")
                .bearer_auth(&self.api_key)
                .json(&json!({
                    "from": self.from,
                    "to": [email],
                    "subject": subject,
                    "text": text,
                }))
                .send()
                .await
                .map_err(|e| {
                    ServerError::internal(format!("Failed to call Resend API: {e}"))
                })?;

            if !resp.status().is_success() {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                return Err(ServerError::new(
                    http::StatusCode::BAD_GATEWAY,
                    "mail.delivery_failed",
                    format!("Resend rejected email ({status}): {body}"),
                ));
            }
            Ok(())
        })
    }
}

pub fn build_mailer(config: &ServerConfig) -> Arc<dyn Mailer> {
    if !config.resend_api_key.trim().is_empty() {
        Arc::new(ResendMailer::new(
            config.resend_api_key.clone(),
            config.mail_from.clone(),
        ))
    } else {
        Arc::new(ConsoleLogMailer)
    }
}
