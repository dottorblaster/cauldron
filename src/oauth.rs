#![allow(dead_code)]

use std::fmt;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use auth_protocol::{
    BuildProfile, ErrorResponse, ProtocolError, RedeemAuthRequest, RedeemAuthResponse,
    StartAuthRequest, StartAuthResponse, AUTHORIZE_PATH, PROTOCOL_VERSION, REDEEM_PATH, START_PATH,
};
use reqwest::Client;
use sha2::{Digest, Sha256};
use url::Url;

use crate::config::{OAUTH_BROKER_URL, OAUTH_SCHEME};
use crate::persistence::token::Credentials;

const CLIENT_TIMEOUT_SECONDS: u64 = 15;

#[derive(Debug)]
pub enum OAuthError {
    Configuration,
    RandomSource,
    Network,
    BrowserLaunch,
    Expired,
    Protocol(ProtocolError),
    InvalidResponse,
    InvalidCallbackUri,
}

impl fmt::Display for OAuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Configuration => write!(f, "Authentication service is not configured"),
            Self::RandomSource => write!(f, "Could not generate a secure verifier"),
            Self::Network => write!(f, "Could not reach the authentication service"),
            Self::BrowserLaunch => write!(f, "Could not open the browser"),
            Self::Expired => write!(f, "Authentication attempt has expired"),
            Self::Protocol(error) => write!(f, "{}", error),
            Self::InvalidResponse => {
                write!(f, "Authentication service returned an invalid response")
            }
            Self::InvalidCallbackUri => write!(f, "Sign-in callback was not recognized"),
        }
    }
}

impl std::error::Error for OAuthError {}

impl From<ProtocolError> for OAuthError {
    fn from(error: ProtocolError) -> Self {
        Self::Protocol(error)
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct CallbackUri(String);

impl CallbackUri {
    pub fn new(uri: impl Into<String>) -> Self {
        Self(uri.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for CallbackUri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CallbackUri([REDACTED])")
    }
}

pub struct PendingAttempt {
    attempt_id: String,
    verifier: String,
    build_profile: BuildProfile,
    expires_at: Option<u64>,
}

impl fmt::Debug for PendingAttempt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingAttempt")
            .field("attempt_id", &self.attempt_id)
            .field("build_profile", &self.build_profile)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

impl PendingAttempt {
    pub fn new(attempt_id: String, verifier: String, build_profile: BuildProfile) -> Self {
        Self {
            attempt_id,
            verifier,
            build_profile,
            expires_at: None,
        }
    }

    pub fn with_expires_at(mut self, expires_at: u64) -> Self {
        self.expires_at = Some(expires_at);
        self
    }

    pub fn expires_at(&self) -> Option<u64> {
        self.expires_at
    }

    pub fn is_expired(&self, now: u64) -> bool {
        self.expires_at.is_some_and(|expires_at| now >= expires_at)
    }

    pub fn attempt_id(&self) -> &str {
        &self.attempt_id
    }

    pub fn build_profile(&self) -> BuildProfile {
        self.build_profile
    }

    pub fn verifier(&self) -> &str {
        &self.verifier
    }

    pub fn start_request(&self) -> StartAuthRequest {
        StartAuthRequest {
            protocol_version: PROTOCOL_VERSION,
            challenge: challenge_for(&self.verifier),
            build_profile: self.build_profile,
        }
    }

    pub fn validate_callback(&self, uri: &str) -> Result<String, OAuthError> {
        self.validate_callback_at(uri, now_seconds())
    }

    pub fn validate_callback_at(&self, uri: &str, now: u64) -> Result<String, OAuthError> {
        if self.is_expired(now) {
            return Err(OAuthError::Expired);
        }
        parse_handoff_uri(uri, self.build_profile)
    }

    pub fn redeem_request(&self, handoff: String) -> RedeemAuthRequest {
        RedeemAuthRequest {
            protocol_version: PROTOCOL_VERSION,
            attempt_id: self.attempt_id.clone(),
            handoff,
            verifier: self.verifier.clone(),
        }
    }
}

static URI_RECEIVER: OnceLock<Mutex<Option<flume::Receiver<String>>>> = OnceLock::new();

pub fn install_uri_channel() -> flume::Sender<String> {
    let (sender, receiver) = flume::unbounded();
    let slot = URI_RECEIVER.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = slot.lock() {
        *guard = Some(receiver);
    }
    sender
}

pub fn take_uri_receiver() -> Option<flume::Receiver<String>> {
    URI_RECEIVER.get()?.lock().ok()?.take()
}

pub fn broker_url() -> &'static str {
    OAUTH_BROKER_URL
}

pub fn build_profile() -> BuildProfile {
    if OAUTH_SCHEME == "it.dottorblaster.cauldron.devel" {
        BuildProfile::Development
    } else {
        BuildProfile::Stable
    }
}

pub fn now_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

pub fn open_browser(url: &str) -> Result<(), OAuthError> {
    if !is_safe_launch_url(url) {
        return Err(OAuthError::InvalidResponse);
    }
    open::that_detached(url).map_err(|_| OAuthError::BrowserLaunch)
}

pub fn client() -> Client {
    Client::builder()
        .timeout(Duration::from_secs(CLIENT_TIMEOUT_SECONDS))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("Unable to build authentication client")
}

fn hex_encode(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(DIGITS[(byte >> 4) as usize] as char);
        output.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    output
}

fn random_hex(byte_length: usize) -> Result<String, OAuthError> {
    use std::io::Read;

    let mut buffer = vec![0u8; byte_length];
    let mut file = std::fs::File::open("/dev/urandom").map_err(|_| OAuthError::RandomSource)?;
    file.read_exact(&mut buffer)
        .map_err(|_| OAuthError::RandomSource)?;
    Ok(hex_encode(&buffer))
}

pub fn challenge_for(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    hex_encode(&digest)
}

fn expected_scheme(profile: BuildProfile) -> &'static str {
    match profile {
        BuildProfile::Stable => "it.dottorblaster.cauldron",
        BuildProfile::Development => "it.dottorblaster.cauldron.devel",
    }
}

pub fn parse_handoff_uri(uri: &str, profile: BuildProfile) -> Result<String, OAuthError> {
    let url = Url::parse(uri).map_err(|_| OAuthError::InvalidCallbackUri)?;
    if url.scheme() != expected_scheme(profile)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.host_str() != Some("oauth")
        || url.path() != "/complete"
        || url.fragment().is_some()
        || url.port().is_some()
    {
        return Err(OAuthError::InvalidCallbackUri);
    }
    let mut params = url.query_pairs();
    let handoff = match params.next() {
        Some((key, value)) if key == "handoff" && !value.is_empty() => value.to_string(),
        _ => return Err(OAuthError::InvalidCallbackUri),
    };
    if params.next().is_some() {
        return Err(OAuthError::InvalidCallbackUri);
    }
    if handoff.len() > 256
        || handoff
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
    {
        return Err(OAuthError::InvalidCallbackUri);
    }
    Ok(handoff)
}

fn valid_broker_url(base_url: &str) -> bool {
    Url::parse(base_url)
        .map(|url| matches!(url.scheme(), "https" | "http") && url.host_str().is_some())
        .unwrap_or(false)
}

async fn error_from_response(response: reqwest::Response) -> OAuthError {
    match response.json::<ErrorResponse>().await {
        Ok(parsed) => OAuthError::Protocol(parsed.error),
        Err(_) => OAuthError::InvalidResponse,
    }
}

pub async fn start_login(
    client: &Client,
    base_url: &str,
) -> Result<(PendingAttempt, String), OAuthError> {
    start_login_for(client, base_url, build_profile()).await
}

pub async fn start_login_for(
    client: &Client,
    base_url: &str,
    profile: BuildProfile,
) -> Result<(PendingAttempt, String), OAuthError> {
    if !valid_broker_url(base_url) {
        return Err(OAuthError::Configuration);
    }
    let verifier = random_hex(32)?;
    let pending = PendingAttempt::new(String::new(), verifier.clone(), profile);
    let request = pending.start_request();
    let response = client
        .post(format!("{}{}", base_url.trim_end_matches('/'), START_PATH))
        .json(&request)
        .send()
        .await
        .map_err(|_| OAuthError::Network)?;
    if !response.status().is_success() {
        return Err(error_from_response(response).await);
    }
    let parsed: StartAuthResponse = response
        .json()
        .await
        .map_err(|_| OAuthError::InvalidResponse)?;
    if parsed.attempt_id.is_empty()
        || parsed.attempt_id.chars().any(char::is_whitespace)
        || parsed.expires_at == 0
        || !is_safe_launch_url(&parsed.launch_url)
    {
        return Err(OAuthError::InvalidResponse);
    }
    let attempt = PendingAttempt::new(parsed.attempt_id, verifier, profile)
        .with_expires_at(parsed.expires_at);
    Ok((attempt, parsed.launch_url))
}

fn is_safe_launch_url(launch_url: &str) -> bool {
    match Url::parse(launch_url) {
        Ok(url) => {
            matches!(url.scheme(), "https" | "http")
                && url.host_str().is_some()
                && url.path() == AUTHORIZE_PATH
                && url.fragment().is_none()
                && url.username().is_empty()
                && url.password().is_none()
        }
        Err(_) => false,
    }
}

pub fn validate_redeem_response(response: &RedeemAuthResponse) -> Result<(), OAuthError> {
    if !response.token_type.eq_ignore_ascii_case("bearer")
        || response.access_token.is_empty()
        || response.access_token.len() > 4096
        || response
            .access_token
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
        || response.user.id <= 0
        || response.user.username.trim().is_empty()
        || response.user.username.chars().any(char::is_control)
    {
        return Err(OAuthError::InvalidResponse);
    }
    Ok(())
}

pub async fn redeem(
    client: &Client,
    base_url: &str,
    attempt: &PendingAttempt,
    handoff: String,
) -> Result<RedeemAuthResponse, OAuthError> {
    if !valid_broker_url(base_url) {
        return Err(OAuthError::Configuration);
    }
    let request = attempt.redeem_request(handoff);
    let response = client
        .post(format!("{}{}", base_url.trim_end_matches('/'), REDEEM_PATH))
        .json(&request)
        .send()
        .await
        .map_err(|_| OAuthError::Network)?;
    if !response.status().is_success() {
        return Err(error_from_response(response).await);
    }
    let response = response
        .json::<RedeemAuthResponse>()
        .await
        .map_err(|_| OAuthError::InvalidResponse)?;
    validate_redeem_response(&response)?;
    Ok(response)
}

pub fn tokens_from_response(response: &RedeemAuthResponse) -> Credentials {
    Credentials::new(response.access_token.clone())
        .with_account_identity(response.user.id, response.user.username.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use auth_protocol::ErrorCode;
    use mockito::Server;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn test_pending() -> PendingAttempt {
        PendingAttempt::new(
            "attempt-1".to_string(),
            "verifier-value".to_string(),
            BuildProfile::Stable,
        )
    }

    fn future_expiry() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 600
    }

    #[test]
    fn challenge_is_sha256_hex() {
        assert_eq!(
            challenge_for("test"),
            "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"
        );
        assert_eq!(challenge_for("test").len(), 64);
    }

    #[test]
    fn pending_attempt_start_request_binds_challenge_and_profile() {
        let pending = PendingAttempt::new(
            "attempt-1".to_string(),
            "verifier-value".to_string(),
            BuildProfile::Development,
        );
        let request = pending.start_request();
        assert_eq!(request.protocol_version, PROTOCOL_VERSION);
        assert_eq!(request.build_profile, BuildProfile::Development);
        assert_eq!(request.challenge, challenge_for("verifier-value"));
    }

    #[test]
    fn parses_only_matching_handoff_uri() {
        let uri = "it.dottorblaster.cauldron://oauth/complete?handoff=abc123";
        assert_eq!(
            parse_handoff_uri(uri, BuildProfile::Stable).unwrap(),
            "abc123"
        );
        assert!(parse_handoff_uri(uri, BuildProfile::Development).is_err());
        assert_eq!(
            parse_handoff_uri(
                "it.dottorblaster.cauldron.devel://oauth/complete?handoff=dev-token",
                BuildProfile::Development
            )
            .unwrap(),
            "dev-token"
        );
        for bad in [
            "it.dottorblaster.cauldron://oauth/complete",
            "it.dottorblaster.cauldron://oauth/complete?handoff=",
            "it.dottorblaster.cauldron://oauth/complete?handoff=a&extra=b",
            "it.dottorblaster.cauldron://oauth/complete?handoff=a%20b",
            "it.dottorblaster.cauldron://oauth/other?handoff=a",
            "it.dottorblaster.cauldron://evil/complete?handoff=a",
            "it.dottorblaster.cauldron://oauth/complete?handoff=a#fragment",
            "https://oauth/complete?handoff=a",
            "it.dottorblaster.cauldron://user:pass@oauth/complete?handoff=a",
        ] {
            assert!(
                parse_handoff_uri(bad, BuildProfile::Stable).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn pending_attempt_binds_callback_to_profile() {
        let pending = test_pending();
        assert_eq!(
            pending
                .validate_callback("it.dottorblaster.cauldron://oauth/complete?handoff=token")
                .unwrap(),
            "token"
        );
        assert!(pending
            .validate_callback("it.dottorblaster.cauldron.devel://oauth/complete?handoff=token")
            .is_err());
    }

    #[test]
    fn expired_pending_attempt_rejects_callback() {
        let pending = test_pending().with_expires_at(100);
        assert_eq!(
            pending
                .validate_callback_at(
                    "it.dottorblaster.cauldron://oauth/complete?handoff=token",
                    99
                )
                .unwrap(),
            "token"
        );
        assert!(matches!(
            pending.validate_callback_at(
                "it.dottorblaster.cauldron://oauth/complete?handoff=token",
                100
            ),
            Err(OAuthError::Expired)
        ));
        assert!(pending.is_expired(101));
    }

    #[test]
    fn callback_uri_debug_is_redacted() {
        let uri = CallbackUri::new("it.dottorblaster.cauldron://oauth/complete?handoff=secret");
        assert!(!format!("{uri:?}").contains("secret"));
    }

    #[test]
    fn debug_redacts_verifier_and_response_token() {
        let pending = test_pending();
        assert!(!format!("{pending:?}").contains("verifier-value"));
        let response = RedeemAuthResponse {
            token_type: "Bearer".to_string(),
            access_token: "secret-access-token".to_string(),
            user: auth_protocol::UserInfo {
                id: 1,
                username: "reader".to_string(),
            },
        };
        assert!(!format!("{response:?}").contains("secret-access-token"));
        let pair = tokens_from_response(&response);
        assert!(!format!("{pair:?}").contains("secret-access-token"));
    }

    #[test]
    fn rejects_non_http_broker_urls() {
        assert!(!valid_broker_url("ftp://example.test"));
        assert!(!valid_broker_url("not a url"));
        assert!(valid_broker_url("https://auth.example.test"));
        assert!(valid_broker_url("http://localhost:8787"));
    }

    #[test]
    fn rejects_unsafe_launch_urls() {
        assert!(is_safe_launch_url(
            "https://auth.example.test/v1/auth/authorize?attempt=a&launch=b"
        ));
        assert!(!is_safe_launch_url("javascript:alert(1)"));
        assert!(!is_safe_launch_url("https://auth.example.test/other"));
        assert!(!is_safe_launch_url(
            "https://auth.example.test/v1/auth/authorize#fragment"
        ));
        assert!(!is_safe_launch_url(
            "https://user:pass@auth.example.test/v1/auth/authorize"
        ));
    }

    #[test]
    fn validates_redeem_response() {
        let valid = RedeemAuthResponse {
            token_type: "bearer".to_string(),
            access_token: "token".to_string(),
            user: auth_protocol::UserInfo {
                id: 42,
                username: "reader@example.com".to_string(),
            },
        };
        assert!(validate_redeem_response(&valid).is_ok());

        let mut invalid = valid.clone();
        invalid.token_type = "Mac".to_string();
        assert!(matches!(
            validate_redeem_response(&invalid),
            Err(OAuthError::InvalidResponse)
        ));

        let mut invalid = valid.clone();
        invalid.access_token.clear();
        assert!(validate_redeem_response(&invalid).is_err());

        let mut invalid = valid.clone();
        invalid.access_token = "token with spaces".to_string();
        assert!(validate_redeem_response(&invalid).is_err());

        let mut invalid = valid.clone();
        invalid.user.id = 0;
        assert!(validate_redeem_response(&invalid).is_err());

        let mut invalid = valid;
        invalid.user.username = "  ".to_string();
        assert!(validate_redeem_response(&invalid).is_err());
    }

    #[tokio::test]
    async fn start_login_success() {
        let mut server = Server::new_async().await;
        let expires_at = future_expiry();
        let mock = server
            .mock("POST", "/v1/auth/start")
            .match_header("content-type", "application/json")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(format!(
                r#"{{"attempt_id":"attempt-1","launch_url":"https://auth.example.test/v1/auth/authorize?attempt=attempt-1&launch=launch","expires_at":{expires_at}}}"#
            ))
            .create_async()
            .await;
        let (attempt, launch_url) = start_login(&client(), &server.url()).await.unwrap();
        mock.assert_async().await;
        assert_eq!(attempt.attempt_id(), "attempt-1");
        assert_eq!(attempt.expires_at(), Some(expires_at));
        assert_eq!(attempt.verifier().len(), 64);
        assert_eq!(
            attempt.start_request().challenge,
            challenge_for(attempt.verifier())
        );
        assert!(launch_url.contains("/v1/auth/authorize"));
    }

    #[tokio::test]
    async fn start_login_for_uses_requested_profile_and_generates_new_verifier() {
        let mut server = Server::new_async().await;
        let expires_at = future_expiry();
        let mock = server
            .mock("POST", "/v1/auth/start")
            .match_body(mockito::Matcher::Regex(
                r#""build_profile":"development""#.to_string(),
            ))
            .expect(2)
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(format!(
                r#"{{"attempt_id":"attempt-1","launch_url":"https://auth.example.test/v1/auth/authorize?attempt=attempt-1&launch=launch","expires_at":{expires_at}}}"#
            ))
            .create_async()
            .await;
        let (first, _) = start_login_for(&client(), &server.url(), BuildProfile::Development)
            .await
            .unwrap();
        let (second, _) = start_login_for(&client(), &server.url(), BuildProfile::Development)
            .await
            .unwrap();
        mock.assert_async().await;
        assert_eq!(first.build_profile(), BuildProfile::Development);
        assert_eq!(second.build_profile(), BuildProfile::Development);
        assert_ne!(first.verifier(), second.verifier());
    }

    #[tokio::test]
    async fn start_login_surfaces_broker_error() {
        let mut server = Server::new_async().await;
        let mock = server
            .mock("POST", "/v1/auth/start")
            .with_status(400)
            .with_header("content-type", "application/json")
            .with_body(r#"{"error":{"code":"invalid_challenge","message":"bad challenge"}}"#)
            .create_async()
            .await;
        let error = start_login(&client(), &server.url()).await.unwrap_err();
        mock.assert_async().await;
        assert!(
            matches!(error, OAuthError::Protocol(error) if error.code == ErrorCode::InvalidChallenge)
        );
    }

    #[tokio::test]
    async fn start_login_rejects_malformed_success() {
        let expires_at = future_expiry();
        let cases = [
            "not json".to_string(),
            r#"{"attempt_id":"","launch_url":"https://auth.example.test/v1/auth/authorize","expires_at":1}"#.to_string(),
            format!(r#"{{"attempt_id":"attempt-1","launch_url":"javascript:alert(1)","expires_at":{expires_at}}}"#),
            format!(r#"{{"attempt_id":"attempt-1","launch_url":"https://auth.example.test/v1/auth/authorize","expires_at":0}}"#),
        ];
        for body in cases {
            let mut server = Server::new_async().await;
            let mock = server
                .mock("POST", "/v1/auth/start")
                .with_status(200)
                .with_header("content-type", "application/json")
                .with_body(body)
                .create_async()
                .await;
            let error = start_login(&client(), &server.url()).await.unwrap_err();
            mock.assert_async().await;
            assert!(matches!(error, OAuthError::InvalidResponse));
        }
    }

    #[tokio::test]
    async fn redeem_success_and_denied() {
        let mut server = Server::new_async().await;
        let success = server
            .mock("POST", "/v1/auth/redeem")
            .match_header("content-type", "application/json")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"token_type":"Bearer","access_token":"token","user":{"id":7,"username":"reader"}}"#,
            )
            .create_async()
            .await;
        let result = redeem(
            &client(),
            &server.url(),
            &test_pending(),
            "handoff".to_string(),
        )
        .await
        .unwrap();
        success.assert_async().await;
        assert_eq!(result.access_token, "token");
        assert_eq!(result.user.username, "reader");

        let mut server = Server::new_async().await;
        let denied = server
            .mock("POST", "/v1/auth/redeem")
            .with_status(400)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"error":{"code":"authorization_denied","message":"The user denied the authorization request"}}"#,
            )
            .create_async()
            .await;
        let error = redeem(
            &client(),
            &server.url(),
            &test_pending(),
            "handoff".to_string(),
        )
        .await
        .unwrap_err();
        denied.assert_async().await;
        assert!(matches!(
            error,
            OAuthError::Protocol(error) if error.code == ErrorCode::AuthorizationDenied
        ));
    }

    #[tokio::test]
    async fn redeem_rejects_malformed_and_invalid_success() {
        for body in [
            "not json",
            r#"{"token_type":"Bearer","access_token":"","user":{"id":7,"username":"reader"}}"#,
            r#"{"token_type":"Mac","access_token":"token","user":{"id":7,"username":"reader"}}"#,
            r#"{"token_type":"Bearer","access_token":"token","user":{"id":7,"username":""}}"#,
        ] {
            let mut server = Server::new_async().await;
            let mock = server
                .mock("POST", "/v1/auth/redeem")
                .with_status(200)
                .with_header("content-type", "application/json")
                .with_body(body)
                .create_async()
                .await;
            let error = redeem(
                &client(),
                &server.url(),
                &test_pending(),
                "handoff".to_string(),
            )
            .await
            .unwrap_err();
            mock.assert_async().await;
            assert!(matches!(error, OAuthError::InvalidResponse));
        }
    }

    #[tokio::test]
    async fn redeem_surfaces_exchange_errors() {
        for message in ["invalid_grant", "invalid_client", "unauthorized_client"] {
            let mut server = Server::new_async().await;
            let mock = server
                .mock("POST", "/v1/auth/redeem")
                .with_status(502)
                .with_header("content-type", "application/json")
                .with_body(format!(
                    r#"{{"error":{{"code":"exchange_failed","message":"Instapaper rejected the token exchange: {message}"}}}}"#
                ))
                .create_async()
                .await;
            let error = redeem(
                &client(),
                &server.url(),
                &test_pending(),
                "handoff".to_string(),
            )
            .await
            .unwrap_err();
            mock.assert_async().await;
            assert!(matches!(
                error,
                OAuthError::Protocol(error)
                    if error.code == ErrorCode::ExchangeFailed && error.message.contains(message)
            ));
        }
    }

    #[tokio::test]
    async fn redeem_times_out() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((_stream, _)) = listener.accept() {
                std::thread::sleep(Duration::from_millis(300));
            }
        });
        let client = Client::builder()
            .timeout(Duration::from_millis(50))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let error = redeem(
            &client,
            &format!("http://{address}"),
            &test_pending(),
            "handoff".to_string(),
        )
        .await
        .unwrap_err();
        assert!(matches!(error, OAuthError::Network));
    }
}
