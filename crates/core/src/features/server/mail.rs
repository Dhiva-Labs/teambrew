//! Email over SMTP (plan, 9.3 step 3): your provider's SMTP or a
//! transactional sender, on port 587 (STARTTLS) or 465 (TLS). The settings
//! live in the database; the password lives in the secrets file.

use std::time::Duration;

use lettre::message::{Mailbox, header::ContentType};
use lettre::transport::smtp::authentication::Credentials;
use lettre::{Message, SmtpTransport, Transport};
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result, invalid};

pub const SETTING: &str = "smtp";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SmtpSettings {
    pub host: String,
    pub port: u16,
    /// starttls | tls | none
    pub security: String,
    #[serde(default)]
    pub username: Option<String>,
    pub from_address: String,
    #[serde(default)]
    pub from_name: Option<String>,
}

impl SmtpSettings {
    pub fn check(&self) -> Result<()> {
        let host = self.host.trim();
        if host.is_empty() || host.len() > 253 || host.contains(|c: char| c.is_whitespace() || c == '/') {
            return Err(invalid("Enter the SMTP server's host name, like smtp.example.com."));
        }
        if self.port == 0 {
            return Err(invalid("Enter the SMTP port: usually 587 or 465."));
        }
        if !matches!(self.security.as_str(), "starttls" | "tls" | "none") {
            return Err(invalid("Choose STARTTLS, TLS or none."));
        }
        super::service::clean_email(&self.from_address)?;
        Ok(())
    }

    fn from(&self) -> Result<Mailbox> {
        let addr = self.from_address.trim().parse().map_err(|_| invalid("The sender address is not valid."))?;
        Ok(Mailbox::new(self.from_name.clone().filter(|n| !n.trim().is_empty()), addr))
    }
}

/// Sends one plain-text email. Blocking: call it off the async threads.
pub fn send(s: &SmtpSettings, password: Option<&str>, to: &str, subject: &str, body: &str) -> Result<()> {
    s.check()?;
    let to: Mailbox = to.trim().parse().map_err(|_| invalid("That doesn't look like an email address."))?;
    let msg = Message::builder()
        .from(s.from()?)
        .to(to)
        .subject(subject)
        .header(ContentType::TEXT_PLAIN)
        .body(body.to_string())
        .map_err(|e| Error::Refused(format!("Could not build the email: {e}")))?;
    let host = s.host.trim();
    let builder = match s.security.as_str() {
        "tls" => SmtpTransport::relay(host),
        "starttls" => SmtpTransport::starttls_relay(host),
        _ => Ok(SmtpTransport::builder_dangerous(host)),
    }
    .map_err(|e| Error::Refused(format!("Could not reach {host}: {e}")))?;
    let mut builder = builder.port(s.port).timeout(Some(Duration::from_secs(20)));
    if let Some(user) = s.username.as_deref().filter(|u| !u.is_empty()) {
        builder = builder.credentials(Credentials::new(user.to_string(), password.unwrap_or("").to_string()));
    }
    builder.build().send(&msg).map_err(|e| Error::Refused(format!("The email was not sent: {e}")))?;
    Ok(())
}

/// The invite email: who, where, and the link with its expiry.
pub fn invite_text(workspace: &str, inviter: &str, link: &str, expires: &str) -> (String, String) {
    (
        format!("You're invited to {workspace} on Crewline"),
        format!(
            "{inviter} invited you to {workspace}, a team plan on Crewline.\n\n\
             Open this link to choose your password and join:\n\n{link}\n\n\
             The link works once and expires on {expires}. If you weren't expecting this, you can ignore it.\n"
        ),
    )
}
