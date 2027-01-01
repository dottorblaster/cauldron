use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, AUTHORIZATION, CONTENT_TYPE, RETRY_AFTER};
use reqwest::{Client, Method, Response, StatusCode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

use crate::config::{CONSUMER_KEY, CONSUMER_SECRET};
use crate::persistence::token::Credentials;

const BASE_URL: &str = "https://www.instapaper.com";
pub const API_BASE_URL: &str = "https://www.instapaper.com/api/2";
const REQUEST_TIMEOUT_SECONDS: u64 = 15;
const BOOKMARKS_PAGE_SIZE: usize = 500;

#[derive(Debug)]
pub enum InstapaperError {
    Authentication {
        status: u16,
        message: Option<String>,
    },
    Permission {
        status: u16,
        message: Option<String>,
    },
    Validation {
        status: u16,
        message: Option<String>,
    },
    QuotaExceeded {
        status: u16,
        message: Option<String>,
    },
    NotFound {
        status: u16,
        message: Option<String>,
    },
    RateLimited {
        status: u16,
        message: Option<String>,
        retry_after: Option<Duration>,
    },
    Server {
        status: u16,
        message: Option<String>,
    },
    Redirect {
        status: u16,
    },
    UnexpectedStatus {
        status: u16,
        message: Option<String>,
    },
    Transport(reqwest::Error),
    MalformedResponse(String),
}

fn write_error(
    f: &mut std::fmt::Formatter<'_>,
    label: &str,
    status: u16,
    message: &Option<String>,
) -> std::fmt::Result {
    match message {
        Some(message) => write!(f, "{label} (HTTP {status}): {message}"),
        None => write!(f, "{label} (HTTP {status})"),
    }
}

impl std::fmt::Display for InstapaperError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            InstapaperError::Authentication { status, message } => {
                write_error(f, "Authentication failed", *status, message)
            }
            InstapaperError::Permission { status, message } => {
                write_error(f, "Permission denied", *status, message)
            }
            InstapaperError::Validation { status, message } => {
                write_error(f, "Invalid request", *status, message)
            }
            InstapaperError::QuotaExceeded { status, message } => {
                write_error(f, "Quota exceeded", *status, message)
            }
            InstapaperError::NotFound { status, message } => {
                write_error(f, "Not found", *status, message)
            }
            InstapaperError::RateLimited {
                status, message, ..
            } => write_error(f, "Rate limited", *status, message),
            InstapaperError::Server { status, message } => {
                write_error(f, "Instapaper service error", *status, message)
            }
            InstapaperError::Redirect { status } => {
                write!(f, "Unexpected redirect (HTTP {status})")
            }
            InstapaperError::UnexpectedStatus { status, message } => {
                write_error(f, "Instapaper API error", *status, message)
            }
            InstapaperError::Transport(err) => write!(f, "Network error: {}", err),
            InstapaperError::MalformedResponse(msg) => {
                write!(f, "Failed to parse response: {}", msg)
            }
        }
    }
}

impl std::error::Error for InstapaperError {}

impl From<reqwest::Error> for InstapaperError {
    fn from(err: reqwest::Error) -> Self {
        InstapaperError::Transport(err)
    }
}

#[derive(Debug)]
pub enum TokenError {
    InvalidCredentials,
    RateLimited { retry_after: Option<Duration> },
    ServiceUnavailable { status: u16 },
    UnexpectedStatus { status: u16 },
    Transport(reqwest::Error),
    MalformedResponse(String),
}

impl std::fmt::Display for TokenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TokenError::InvalidCredentials => write!(f, "Invalid credentials"),
            TokenError::RateLimited { retry_after } => match retry_after {
                Some(retry_after) => write!(
                    f,
                    "Rate limited; retry after {} seconds",
                    retry_after.as_secs()
                ),
                None => write!(f, "Rate limited"),
            },
            TokenError::ServiceUnavailable { status } => {
                write!(f, "Instapaper service is unavailable (HTTP {status})")
            }
            TokenError::UnexpectedStatus { status } => {
                write!(f, "Unexpected token response (HTTP {status})")
            }
            TokenError::Transport(err) => write!(f, "Network error: {}", err),
            TokenError::MalformedResponse(msg) => {
                write!(f, "Failed to parse token response: {}", msg)
            }
        }
    }
}

impl std::error::Error for TokenError {}

impl From<reqwest::Error> for TokenError {
    fn from(err: reqwest::Error) -> Self {
        TokenError::Transport(err)
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct InstapaperUser {
    #[serde(alias = "user_id")]
    pub id: i64,
    pub username: String,
    #[serde(default)]
    pub premium: Option<bool>,
    #[serde(flatten)]
    #[allow(dead_code)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct InstapaperTag {
    #[serde(default)]
    pub id: i64,
    pub name: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[allow(dead_code)]
pub struct InstapaperProgress {
    #[serde(default)]
    pub percentage: f64,
    #[serde(default)]
    pub timestamp: i64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct InstapaperBookmark {
    pub id: i64,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    pub image: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    pub progress: Option<InstapaperProgress>,
    #[serde(default)]
    #[allow(dead_code)]
    pub liked: bool,
    #[serde(default)]
    #[allow(dead_code)]
    pub archived: bool,
    #[serde(default)]
    pub time: i64,
    #[serde(default)]
    #[allow(dead_code)]
    pub pubtime: Option<i64>,
    #[serde(default)]
    #[allow(dead_code)]
    pub author: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    pub folder_id: Option<i64>,
    #[serde(default)]
    pub tags: Vec<InstapaperTag>,
    #[serde(default)]
    #[allow(dead_code)]
    pub private_source: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    pub category: i64,
    #[serde(flatten)]
    #[allow(dead_code)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct InstapaperBookmarkPage {
    #[serde(default)]
    pub bookmarks: Vec<InstapaperBookmark>,
    #[serde(default)]
    #[allow(dead_code)]
    pub total: i64,
    #[serde(default)]
    #[allow(dead_code)]
    pub deleted_ids: Vec<i64>,
    #[serde(flatten)]
    #[allow(dead_code)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct InstapaperBookmarkV1 {
    pub bookmark_id: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    #[allow(dead_code)]
    pub progress: f64,
    #[serde(default)]
    pub time: f64,
    #[serde(default)]
    #[allow(dead_code)]
    pub hash: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub starred: String,
    #[serde(default)]
    pub tags: Vec<InstapaperTag>,
    #[serde(flatten)]
    #[allow(dead_code)]
    pub extra: HashMap<String, serde_json::Value>,
}

impl From<InstapaperBookmarkV1> for InstapaperBookmark {
    fn from(bookmark: InstapaperBookmarkV1) -> Self {
        Self {
            id: bookmark.bookmark_id,
            url: (!bookmark.url.is_empty()).then_some(bookmark.url),
            title: Some(bookmark.title),
            description: Some(bookmark.description),
            image: None,
            progress: None,
            liked: bookmark.starred == "1" || bookmark.starred == "true",
            archived: false,
            time: bookmark.time as i64,
            pubtime: None,
            author: None,
            folder_id: None,
            tags: bookmark.tags,
            private_source: None,
            category: 0,
            extra: bookmark.extra,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum InstapaperResponse {
    Bookmark(InstapaperBookmarkV1),
    #[allow(dead_code)]
    Meta(MetaResponse),
    Error(ErrorResponse),
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Deserialize)]
pub struct ErrorResponse {
    pub error_code: i32,
    pub message: String,
}

#[derive(Debug, Deserialize)]
pub struct MetaResponse {
    #[serde(flatten)]
    #[allow(dead_code)]
    extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct ApiErrorEnvelope {
    error: ApiErrorBody,
}

#[derive(Debug, Deserialize)]
struct ApiErrorBody {
    #[serde(default)]
    message: Option<String>,
}

#[derive(oauth1_request::Request)]
struct XAuthRequest<'a> {
    x_auth_username: &'a str,
    x_auth_password: &'a str,
    x_auth_mode: &'a str,
}

#[derive(oauth1_request::Request)]
struct BookmarkArchiveRequest {
    bookmark_id: i64,
}

#[derive(oauth1_request::Request)]
struct BookmarkAddRequest<'a> {
    url: &'a str,
    #[oauth1(skip_if = str::is_empty)]
    tags: &'a str,
}

#[derive(Clone)]
pub struct InstapaperClient {
    client: Client,
    base_url: String,
}

impl Default for InstapaperClient {
    fn default() -> Self {
        Self::new()
    }
}

impl InstapaperClient {
    pub fn new() -> Self {
        Self::with_base_url(API_BASE_URL)
    }

    pub fn with_base_url(base_url: impl Into<String>) -> Self {
        Self::with_timeout(base_url, Duration::from_secs(REQUEST_TIMEOUT_SECONDS))
    }

    pub fn with_timeout(base_url: impl Into<String>, timeout: Duration) -> Self {
        let client = Client::builder()
            .timeout(timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("Unable to build Instapaper API client");
        Self {
            client,
            base_url: base_url.into(),
        }
    }

    fn endpoint(&self, path: &str) -> String {
        format!(
            "{}/{}",
            self.base_url.trim_end_matches('/'),
            path.trim_start_matches('/')
        )
    }

    fn request(
        &self,
        method: Method,
        path: &str,
        access_token: &str,
    ) -> Result<reqwest::RequestBuilder, InstapaperError> {
        let mut authorization =
            HeaderValue::from_str(&format!("Bearer {access_token}")).map_err(|_| {
                InstapaperError::Authentication {
                    status: 401,
                    message: Some("Access token contains invalid characters".to_string()),
                }
            })?;
        authorization.set_sensitive(true);
        Ok(self
            .client
            .request(method, self.endpoint(path))
            .header(AUTHORIZATION, authorization)
            .header(ACCEPT, "application/json"))
    }

    async fn send_json<T: DeserializeOwned>(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<T, InstapaperError> {
        let response = request.send().await.map_err(InstapaperError::Transport)?;
        let status = response.status();
        if !status.is_success() {
            return Err(error_from_response(response).await);
        }
        let body = response.text().await.map_err(InstapaperError::Transport)?;
        serde_json::from_str(&body)
            .map_err(|error| InstapaperError::MalformedResponse(error.to_string()))
    }

    pub async fn get_current_user(
        &self,
        access_token: &str,
    ) -> Result<InstapaperUser, InstapaperError> {
        let request = self.request(Method::GET, "/me", access_token)?;
        self.send_json(request).await
    }
}

fn parse_error_message(body: &str) -> Option<String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return None;
    }
    serde_json::from_str::<ApiErrorEnvelope>(trimmed)
        .ok()
        .and_then(|envelope| envelope.error.message)
        .filter(|message| !message.is_empty())
}

fn parse_retry_after(headers: &HeaderMap) -> Option<Duration> {
    parse_retry_after_at(headers, chrono::Utc::now())
}

fn parse_retry_after_at(
    headers: &HeaderMap,
    now: chrono::DateTime<chrono::Utc>,
) -> Option<Duration> {
    let value = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    let retry_at = chrono::DateTime::parse_from_rfc2822(value)
        .ok()?
        .with_timezone(&chrono::Utc);
    Some((retry_at - now).to_std().unwrap_or(Duration::ZERO))
}

fn map_status(
    status: StatusCode,
    message: Option<String>,
    retry_after: Option<Duration>,
) -> InstapaperError {
    let status_code = status.as_u16();
    match status_code {
        400 => InstapaperError::Validation {
            status: status_code,
            message,
        },
        401 => InstapaperError::Authentication {
            status: status_code,
            message,
        },
        402 => InstapaperError::QuotaExceeded {
            status: status_code,
            message,
        },
        403 => InstapaperError::Permission {
            status: status_code,
            message,
        },
        404 => InstapaperError::NotFound {
            status: status_code,
            message,
        },
        429 => InstapaperError::RateLimited {
            status: status_code,
            message,
            retry_after,
        },
        300..=399 => InstapaperError::Redirect {
            status: status_code,
        },
        500..=599 => InstapaperError::Server {
            status: status_code,
            message,
        },
        _ => InstapaperError::UnexpectedStatus {
            status: status_code,
            message,
        },
    }
}

async fn error_from_response(response: Response) -> InstapaperError {
    let status = response.status();
    let retry_after = parse_retry_after(response.headers());
    let message = match response.text().await {
        Ok(body) => parse_error_message(&body),
        Err(_) => None,
    };
    map_status(status, message, retry_after)
}

fn legacy_error(status: u16, error: ErrorResponse) -> InstapaperError {
    if error.error_code == 1040 {
        InstapaperError::RateLimited {
            status,
            message: Some(error.message),
            retry_after: None,
        }
    } else {
        InstapaperError::UnexpectedStatus {
            status,
            message: Some(format!("API error {}: {}", error.error_code, error.message)),
        }
    }
}

fn token_error_from_response(response: &Response) -> Option<TokenError> {
    let status = response.status();
    if status.is_success() {
        return None;
    }
    let retry_after = parse_retry_after(response.headers());
    Some(match status.as_u16() {
        401 => TokenError::InvalidCredentials,
        429 => TokenError::RateLimited { retry_after },
        500..=599 => TokenError::ServiceUnavailable {
            status: status.as_u16(),
        },
        other => TokenError::UnexpectedStatus { status: other },
    })
}

pub fn client() -> Client {
    Client::builder()
        .timeout(Duration::from_secs(REQUEST_TIMEOUT_SECONDS))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("Unable to build HTTP client")
}

pub async fn authenticate(
    client: &Client,
    username: &str,
    password: &str,
) -> Result<Credentials, TokenError> {
    authenticate_at(client, BASE_URL, username, password).await
}

async fn authenticate_at(
    client: &Client,
    base_url: &str,
    username: &str,
    password: &str,
) -> Result<Credentials, TokenError> {
    let url = format!("{}/api/1/oauth/access_token", base_url);

    let request = XAuthRequest {
        x_auth_username: username,
        x_auth_password: password,
        x_auth_mode: "client_auth",
    };

    let token = oauth1_request::Token::from_parts(CONSUMER_KEY, CONSUMER_SECRET, "", "");

    let auth_header = oauth1_request::post(&url, &request, &token, oauth1_request::HmacSha1::new());

    let mut headers = HeaderMap::new();
    headers.insert(
        AUTHORIZATION,
        HeaderValue::from_str(&auth_header).expect("Invalid auth header"),
    );
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/x-www-form-urlencoded"),
    );

    let body = format!(
        "x_auth_username={}&x_auth_password={}&x_auth_mode=client_auth",
        urlencoding::encode(username),
        urlencoding::encode(password)
    );

    let response = client.post(&url).headers(headers).body(body).send().await?;

    if let Some(error) = token_error_from_response(&response) {
        return Err(error);
    }

    let text = response.text().await?;

    let mut oauth_token = String::new();
    let mut oauth_token_secret = String::new();

    for pair in text.split('&') {
        let mut parts = pair.splitn(2, '=');
        if let (Some(key), Some(value)) = (parts.next(), parts.next()) {
            match key {
                "oauth_token" => oauth_token = value.to_string(),
                "oauth_token_secret" => oauth_token_secret = value.to_string(),
                _ => {}
            }
        }
    }

    if oauth_token.is_empty() || oauth_token_secret.is_empty() {
        return Err(TokenError::MalformedResponse(
            "Failed to parse OAuth tokens".to_string(),
        ));
    }

    Ok(Credentials::new(oauth_token).with_legacy_secret(oauth_token_secret))
}

pub async fn get_bookmarks(
    client: &Client,
    tokens: &Credentials,
) -> Result<Vec<InstapaperBookmark>, InstapaperError> {
    get_bookmarks_at(client, BASE_URL, tokens).await
}

async fn get_bookmarks_at(
    client: &Client,
    base_url: &str,
    tokens: &Credentials,
) -> Result<Vec<InstapaperBookmark>, InstapaperError> {
    let base_url = base_url.trim_end_matches('/');
    let mut authorization = HeaderValue::from_str(&format!("Bearer {}", tokens.access_token()))
        .map_err(|_| InstapaperError::Authentication {
            status: 401,
            message: Some("Access token contains invalid characters".to_string()),
        })?;
    authorization.set_sensitive(true);

    let mut bookmarks = Vec::new();
    let mut seen_ids = HashSet::new();
    let mut offset = 0usize;
    let mut received = BOOKMARKS_PAGE_SIZE;

    while received == BOOKMARKS_PAGE_SIZE {
        let page = fetch_bookmark_page(client, base_url, &authorization, offset).await?;
        received = page.bookmarks.len();
        bookmarks.extend(
            page.bookmarks
                .into_iter()
                .filter(|bookmark| seen_ids.insert(bookmark.id)),
        );
        offset += received;
    }

    Ok(bookmarks)
}

async fn fetch_bookmark_page(
    client: &Client,
    base_url: &str,
    authorization: &HeaderValue,
    offset: usize,
) -> Result<InstapaperBookmarkPage, InstapaperError> {
    let url = format!(
        "{}/api/2/bookmarks?section=home&limit={}&offset={}",
        base_url, BOOKMARKS_PAGE_SIZE, offset
    );

    let response = client
        .get(&url)
        .header(AUTHORIZATION, authorization.clone())
        .header(ACCEPT, "application/json")
        .send()
        .await?;

    if !response.status().is_success() {
        return Err(error_from_response(response).await);
    }

    let body = response.text().await.map_err(InstapaperError::Transport)?;
    serde_json::from_str(&body)
        .map_err(|error| InstapaperError::MalformedResponse(error.to_string()))
}

pub async fn archive_bookmark(
    client: &Client,
    tokens: &Credentials,
    bookmark_id: i64,
) -> Result<(), InstapaperError> {
    archive_bookmark_at(client, BASE_URL, tokens, bookmark_id).await
}

async fn archive_bookmark_at(
    client: &Client,
    base_url: &str,
    tokens: &Credentials,
    bookmark_id: i64,
) -> Result<(), InstapaperError> {
    let url = format!("{}/api/1/bookmarks/archive", base_url);

    let request = BookmarkArchiveRequest { bookmark_id };
    let secret = tokens.oauth_token_secret.clone().unwrap_or_default();
    let token = oauth1_request::Token::from_parts(
        CONSUMER_KEY,
        CONSUMER_SECRET,
        &tokens.access_token,
        &secret,
    );

    let auth_header = oauth1_request::post(&url, &request, &token, oauth1_request::HmacSha1::new());

    let mut headers = HeaderMap::new();
    headers.insert(
        AUTHORIZATION,
        HeaderValue::from_str(&auth_header).expect("Invalid auth header"),
    );
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/x-www-form-urlencoded"),
    );

    let body = format!("bookmark_id={}", bookmark_id);

    let response = client.post(&url).headers(headers).body(body).send().await?;

    if !response.status().is_success() {
        return Err(error_from_response(response).await);
    }

    let status = response.status().as_u16();
    let body = response.text().await.map_err(InstapaperError::Transport)?;
    if !body.trim().is_empty() {
        let items: Vec<InstapaperResponse> = serde_json::from_str(&body)
            .map_err(|error| InstapaperError::MalformedResponse(error.to_string()))?;
        for item in items {
            if let InstapaperResponse::Error(error) = item {
                return Err(legacy_error(status, error));
            }
        }
    }

    Ok(())
}

pub async fn add_bookmark(
    client: &Client,
    tokens: &Credentials,
    url: &str,
    tags: &[String],
) -> Result<InstapaperBookmark, InstapaperError> {
    add_bookmark_at(client, BASE_URL, tokens, url, tags).await
}

async fn add_bookmark_at(
    client: &Client,
    base_url: &str,
    tokens: &Credentials,
    url: &str,
    tags: &[String],
) -> Result<InstapaperBookmark, InstapaperError> {
    let api_url = format!("{}/api/1/bookmarks/add", base_url);

    let tags_str = if !tags.is_empty() {
        let tags_json: Vec<serde_json::Value> = tags
            .iter()
            .map(|t| serde_json::json!({"name": t}))
            .collect();
        serde_json::to_string(&tags_json).unwrap()
    } else {
        String::new()
    };

    let request = BookmarkAddRequest {
        url,
        tags: &tags_str,
    };
    let secret = tokens.oauth_token_secret.clone().unwrap_or_default();
    let token = oauth1_request::Token::from_parts(
        CONSUMER_KEY,
        CONSUMER_SECRET,
        &tokens.access_token,
        &secret,
    );

    let auth_header =
        oauth1_request::post(&api_url, &request, &token, oauth1_request::HmacSha1::new());

    let mut headers = HeaderMap::new();
    headers.insert(
        AUTHORIZATION,
        HeaderValue::from_str(&auth_header).expect("Invalid auth header"),
    );
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/x-www-form-urlencoded"),
    );

    let mut body = format!("url={}", urlencoding::encode(url));
    if !tags_str.is_empty() {
        body.push_str(&format!("&tags={}", urlencoding::encode(&tags_str)));
    }

    let response = client
        .post(&api_url)
        .headers(headers)
        .body(body)
        .send()
        .await?;

    if !response.status().is_success() {
        return Err(error_from_response(response).await);
    }

    let status = response.status().as_u16();
    let text = response.text().await?;
    let items: Vec<InstapaperResponse> = serde_json::from_str(&text)
        .map_err(|error| InstapaperError::MalformedResponse(error.to_string()))?;

    for item in items {
        match item {
            InstapaperResponse::Bookmark(bookmark) => return Ok(bookmark.into()),
            InstapaperResponse::Error(error) => return Err(legacy_error(status, error)),
            _ => {}
        }
    }

    Err(InstapaperError::MalformedResponse(
        "No bookmark in response".to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mockito::Server;

    fn create_test_tokens() -> Credentials {
        Credentials::new("test_token").with_legacy_secret("test_secret")
    }

    fn bookmark_json(id: i64) -> String {
        format!(
            r#"{{"id":{id},"title":"Article {id}","url":"https://example.com/{id}","time":{id}}}"#
        )
    }

    fn page_body(ids: &[i64], total: i64) -> String {
        let bookmarks = ids
            .iter()
            .map(|id| bookmark_json(*id))
            .collect::<Vec<_>>()
            .join(",");
        format!(r#"{{"bookmarks":[{bookmarks}],"total":{total}}}"#)
    }

    #[tokio::test]
    async fn test_authenticate_success() {
        let mut server = Server::new_async().await;
        let mock = server
            .mock("POST", "/api/1/oauth/access_token")
            .with_status(200)
            .with_body("oauth_token=token123&oauth_token_secret=secret456")
            .create_async()
            .await;

        let client = client();
        let result = authenticate_at(&client, &server.url(), "testuser", "testpass").await;

        mock.assert_async().await;
        assert!(result.is_ok());
        let tokens = result.unwrap();
        assert_eq!(tokens.access_token, "token123");
        assert_eq!(tokens.oauth_token_secret(), Some("secret456"));
    }

    #[tokio::test]
    async fn test_authenticate_invalid_credentials() {
        let mut server = Server::new_async().await;
        let mock = server
            .mock("POST", "/api/1/oauth/access_token")
            .with_status(401)
            .create_async()
            .await;

        let client = client();
        let result = authenticate_at(&client, &server.url(), "testuser", "wrongpass").await;

        mock.assert_async().await;
        assert!(matches!(result, Err(TokenError::InvalidCredentials)));
    }

    #[tokio::test]
    async fn test_authenticate_service_unavailable() {
        let mut server = Server::new_async().await;
        let mock = server
            .mock("POST", "/api/1/oauth/access_token")
            .with_status(503)
            .create_async()
            .await;

        let client = client();
        let result = authenticate_at(&client, &server.url(), "testuser", "testpass").await;

        mock.assert_async().await;
        assert!(matches!(
            result,
            Err(TokenError::ServiceUnavailable { status: 503 })
        ));
    }

    #[tokio::test]
    async fn test_authenticate_parse_error() {
        let mut server = Server::new_async().await;
        let mock = server
            .mock("POST", "/api/1/oauth/access_token")
            .with_status(200)
            .with_body("invalid_response")
            .create_async()
            .await;

        let client = client();
        let result = authenticate_at(&client, &server.url(), "testuser", "testpass").await;

        mock.assert_async().await;
        assert!(matches!(result, Err(TokenError::MalformedResponse(_))));
    }

    #[tokio::test]
    async fn current_user_success_and_bearer_header() {
        let mut server = Server::new_async().await;
        let mock = server
            .mock("GET", "/me")
            .match_header("authorization", "Bearer secret-token")
            .match_header("accept", "application/json")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"id":42,"username":"reader@example.com","premium":true,"unknown":{"nested":true}}"#,
            )
            .create_async()
            .await;

        let client = InstapaperClient::with_base_url(server.url());
        let user = client.get_current_user("secret-token").await.unwrap();

        mock.assert_async().await;
        assert_eq!(user.id, 42);
        assert_eq!(user.username, "reader@example.com");
        assert_eq!(user.premium, Some(true));
        assert!(user.extra.contains_key("unknown"));
    }

    #[tokio::test]
    async fn legacy_token_is_sent_unchanged_to_v2_api() {
        let credentials = crate::persistence::token::parse_credentials(
            r#"{"oauth_token":"legacy-token","oauth_token_secret":"legacy-secret"}"#,
        )
        .unwrap();
        let mut server = Server::new_async().await;
        let mock = server
            .mock("GET", "/me")
            .match_header("authorization", "Bearer legacy-token")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"id":42,"username":"reader@example.com"}"#)
            .create_async()
            .await;

        let client = InstapaperClient::with_base_url(server.url());
        let user = client
            .get_current_user(credentials.access_token())
            .await
            .unwrap();

        mock.assert_async().await;
        assert_eq!(user.id, 42);
        assert_eq!(user.username, "reader@example.com");
    }

    #[test]
    fn authenticated_request_debug_redacts_bearer_token() {
        let client = InstapaperClient::with_base_url("https://api.example.test");
        let request = client.request(Method::GET, "/me", "secret-token").unwrap();
        assert!(!format!("{request:?}").contains("secret-token"));
        let built = request.build().unwrap();
        assert!(!format!("{built:?}").contains("secret-token"));
    }

    #[tokio::test]
    async fn current_user_rejects_malformed_success_json() {
        let mut server = Server::new_async().await;
        let mock = server
            .mock("GET", "/me")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"id":"42","username":"reader"}"#)
            .create_async()
            .await;

        let client = InstapaperClient::with_base_url(server.url());
        let error = client.get_current_user("secret-token").await.unwrap_err();

        mock.assert_async().await;
        assert!(matches!(error, InstapaperError::MalformedResponse(_)));
        assert!(!format!("{error}").contains("secret-token"));
        assert!(!format!("{error:?}").contains("secret-token"));
    }

    #[tokio::test]
    async fn current_user_times_out() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((_stream, _)) = listener.accept() {
                std::thread::sleep(Duration::from_millis(300));
            }
        });

        let client =
            InstapaperClient::with_timeout(format!("http://{address}"), Duration::from_millis(50));
        let error = client.get_current_user("secret-token").await.unwrap_err();

        assert!(matches!(
            error,
            InstapaperError::Transport(ref err) if err.is_timeout()
        ));
        assert!(!format!("{error:?}").contains("secret-token"));
    }

    #[tokio::test]
    async fn current_user_rejects_redirects() {
        let mut server = Server::new_async().await;
        let base_url = server.url();
        let target = server
            .mock("GET", "/redirected")
            .expect(0)
            .with_status(200)
            .with_body(r#"{"id":1,"username":"redirected"}"#)
            .create_async()
            .await;
        let redirect = server
            .mock("GET", "/me")
            .with_status(302)
            .with_header("location", &format!("{base_url}/redirected"))
            .create_async()
            .await;

        let client = InstapaperClient::with_base_url(base_url);
        let error = client.get_current_user("secret-token").await.unwrap_err();

        redirect.assert_async().await;
        target.assert_async().await;
        assert!(matches!(error, InstapaperError::Redirect { status: 302 }));
    }

    #[tokio::test]
    async fn maps_http_errors_with_json_bodies() {
        let cases = [
            (400u16, "validation"),
            (401, "authentication"),
            (402, "quota"),
            (403, "permission"),
            (404, "not_found"),
            (429, "rate_limited"),
            (500, "server"),
            (503, "server"),
        ];

        for (status, category) in cases {
            let mut server = Server::new_async().await;
            let message = format!("error {status}");
            let body = format!(r#"{{"error":{{"code":{status},"message":"{message}"}}}}"#);
            let mock = server
                .mock("GET", "/me")
                .with_status(status as usize)
                .with_header("content-type", "application/json")
                .with_body(body)
                .create_async()
                .await;

            let client = InstapaperClient::with_base_url(server.url());
            let error = client.get_current_user("secret-token").await.unwrap_err();

            mock.assert_async().await;
            match (category, &error) {
                (
                    "validation",
                    InstapaperError::Validation {
                        status: actual,
                        message: actual_message,
                    },
                )
                | (
                    "authentication",
                    InstapaperError::Authentication {
                        status: actual,
                        message: actual_message,
                    },
                )
                | (
                    "quota",
                    InstapaperError::QuotaExceeded {
                        status: actual,
                        message: actual_message,
                    },
                )
                | (
                    "permission",
                    InstapaperError::Permission {
                        status: actual,
                        message: actual_message,
                    },
                )
                | (
                    "not_found",
                    InstapaperError::NotFound {
                        status: actual,
                        message: actual_message,
                    },
                )
                | (
                    "rate_limited",
                    InstapaperError::RateLimited {
                        status: actual,
                        message: actual_message,
                        ..
                    },
                )
                | (
                    "server",
                    InstapaperError::Server {
                        status: actual,
                        message: actual_message,
                    },
                ) => {
                    assert_eq!(*actual, status);
                    assert_eq!(actual_message.as_deref(), Some(message.as_str()));
                }
                _ => panic!("unexpected error for status {status}: {error:?}"),
            }
        }
    }

    #[tokio::test]
    async fn maps_http_errors_with_non_json_or_empty_bodies() {
        let cases = [
            (400u16, "not json"),
            (401, ""),
            (402, "<html>payment required</html>"),
            (403, "denied"),
            (404, ""),
            (429, "slow down"),
            (500, "oops"),
            (503, ""),
        ];

        for (status, body) in cases {
            let mut server = Server::new_async().await;
            let mock = server
                .mock("GET", "/me")
                .with_status(status as usize)
                .with_body(body)
                .create_async()
                .await;

            let client = InstapaperClient::with_base_url(server.url());
            let error = client.get_current_user("secret-token").await.unwrap_err();

            mock.assert_async().await;
            match &error {
                InstapaperError::Validation {
                    status: actual,
                    message,
                }
                | InstapaperError::Authentication {
                    status: actual,
                    message,
                }
                | InstapaperError::QuotaExceeded {
                    status: actual,
                    message,
                }
                | InstapaperError::Permission {
                    status: actual,
                    message,
                }
                | InstapaperError::NotFound {
                    status: actual,
                    message,
                }
                | InstapaperError::RateLimited {
                    status: actual,
                    message,
                    ..
                }
                | InstapaperError::Server {
                    status: actual,
                    message,
                } => {
                    assert_eq!(*actual, status);
                    assert!(message.is_none());
                }
                _ => panic!("unexpected error for status {status}: {error:?}"),
            }
        }
    }

    #[tokio::test]
    async fn rate_limit_exposes_retry_after() {
        let mut server = Server::new_async().await;
        let mock = server
            .mock("GET", "/me")
            .with_status(429)
            .with_header("retry-after", "120")
            .with_header("content-type", "application/json")
            .with_body(r#"{"error":{"code":429,"message":"Rate limit exceeded"}}"#)
            .create_async()
            .await;

        let client = InstapaperClient::with_base_url(server.url());
        let error = client.get_current_user("secret-token").await.unwrap_err();

        mock.assert_async().await;
        match error {
            InstapaperError::RateLimited {
                status,
                message,
                retry_after,
            } => {
                assert_eq!(status, 429);
                assert_eq!(message.as_deref(), Some("Rate limit exceeded"));
                assert_eq!(retry_after, Some(Duration::from_secs(120)));
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn parse_retry_after_supports_seconds_and_http_dates() {
        let mut headers = HeaderMap::new();
        headers.insert(RETRY_AFTER, HeaderValue::from_static("120"));
        let now = chrono::DateTime::parse_from_rfc2822("Wed, 21 Oct 2015 07:26:00 GMT")
            .unwrap()
            .with_timezone(&chrono::Utc);
        assert_eq!(
            parse_retry_after_at(&headers, now),
            Some(Duration::from_secs(120))
        );

        headers.insert(
            RETRY_AFTER,
            HeaderValue::from_static("Wed, 21 Oct 2015 07:28:00 GMT"),
        );
        assert_eq!(
            parse_retry_after_at(&headers, now),
            Some(Duration::from_secs(120))
        );

        let past = chrono::DateTime::parse_from_rfc2822("Wed, 21 Oct 2015 07:29:00 GMT")
            .unwrap()
            .with_timezone(&chrono::Utc);
        assert_eq!(parse_retry_after_at(&headers, past), Some(Duration::ZERO));
    }

    #[tokio::test]
    async fn rate_limit_accepts_http_date_retry_after() {
        let mut server = Server::new_async().await;
        let retry_at = (chrono::Utc::now() + chrono::Duration::minutes(2))
            .format("%a, %d %b %Y %H:%M:%S GMT")
            .to_string();
        let mock = server
            .mock("GET", "/me")
            .with_status(429)
            .with_header("retry-after", &retry_at)
            .create_async()
            .await;

        let client = InstapaperClient::with_base_url(server.url());
        let error = client.get_current_user("secret-token").await.unwrap_err();

        mock.assert_async().await;
        match error {
            InstapaperError::RateLimited { retry_after, .. } => {
                let retry_after = retry_after.expect("retry-after duration");
                assert!(retry_after > Duration::ZERO);
                assert!(retry_after <= Duration::from_secs(120));
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[tokio::test]
    async fn token_rate_limit_exposes_retry_after() {
        let mut server = Server::new_async().await;
        let mock = server
            .mock("POST", "/api/1/oauth/access_token")
            .with_status(429)
            .with_header("retry-after", "30")
            .create_async()
            .await;

        let client = client();
        let result = authenticate_at(&client, &server.url(), "testuser", "testpass").await;

        mock.assert_async().await;
        assert!(matches!(
            result,
            Err(TokenError::RateLimited {
                retry_after: Some(retry_after)
            }) if retry_after == Duration::from_secs(30)
        ));
    }

    #[tokio::test]
    async fn token_errors_are_separate_from_api_errors() {
        let mut server = Server::new_async().await;
        let mock = server
            .mock("GET", "/me")
            .with_status(400)
            .with_header("content-type", "application/json")
            .with_body(r#"{"error":"invalid_grant","error_description":"bad code"}"#)
            .create_async()
            .await;

        let client = InstapaperClient::with_base_url(server.url());
        let error = client.get_current_user("secret-token").await.unwrap_err();

        mock.assert_async().await;
        assert!(matches!(
            error,
            InstapaperError::Validation {
                status: 400,
                message: None
            }
        ));
    }

    #[tokio::test]
    async fn test_get_bookmarks_success() {
        let mut server = Server::new_async().await;
        let mock = server
            .mock("GET", "/api/2/bookmarks?section=home&limit=500&offset=0")
            .match_header("authorization", "Bearer test_token")
            .match_header("accept", "application/json")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{
                "bookmarks": [
                    {
                        "id": 1,
                        "title": "Test Article",
                        "url": "https://example.com",
                        "description": "Test desc",
                        "image": null,
                        "progress": {"percentage": 0.42, "timestamp": 1755000000},
                        "liked": true,
                        "archived": false,
                        "time": 1234567890,
                        "pubtime": null,
                        "author": null,
                        "folder_id": null,
                        "tags": [{"id": 9, "name": "Recipes", "slug": "recipes", "count": 12, "baton": null}],
                        "private_source": null,
                        "category": 0,
                        "unknown_field": {"nested": true}
                    }
                ],
                "total": 1,
                "unknown_page_field": true
            }"#,
            )
            .create_async()
            .await;

        let client = client();
        let tokens = create_test_tokens();
        let result = get_bookmarks_at(&client, &server.url(), &tokens).await;

        mock.assert_async().await;
        assert!(result.is_ok());
        let bookmarks = result.unwrap();
        assert_eq!(bookmarks.len(), 1);
        assert_eq!(bookmarks[0].id, 1);
        assert_eq!(bookmarks[0].title.as_deref(), Some("Test Article"));
        assert_eq!(bookmarks[0].url.as_deref(), Some("https://example.com"));
        assert_eq!(bookmarks[0].time, 1234567890);
        assert!(bookmarks[0].liked);
        assert!(!bookmarks[0].archived);
        assert_eq!(bookmarks[0].progress.as_ref().unwrap().percentage, 0.42);
        assert_eq!(bookmarks[0].tags[0].name, "Recipes");
    }

    #[tokio::test]
    async fn test_get_bookmarks_accepts_null_fields_unknown_category_and_unicode() {
        let mut server = Server::new_async().await;
        let mock = server
            .mock("GET", "/api/2/bookmarks?section=home&limit=500&offset=0")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{
                "bookmarks": [
                    {
                        "id": 9007199254740993,
                        "title": null,
                        "url": null,
                        "description": null,
                        "image": null,
                        "progress": {"percentage": 0.0, "timestamp": 0},
                        "liked": false,
                        "archived": true,
                        "time": 1755000000,
                        "pubtime": null,
                        "author": null,
                        "folder_id": null,
                        "tags": [],
                        "private_source": null,
                        "category": 99
                    },
                    {
                        "id": 2,
                        "title": "日本語の記事",
                        "url": "https://example.com/日本語",
                        "description": "説明",
                        "tags": [{"name": "タグ"}],
                        "time": 1755000001,
                        "category": 5
                    }
                ],
                "total": 2
            }"#,
            )
            .create_async()
            .await;

        let client = client();
        let tokens = create_test_tokens();
        let bookmarks = get_bookmarks_at(&client, &server.url(), &tokens)
            .await
            .unwrap();

        mock.assert_async().await;
        assert_eq!(bookmarks.len(), 2);
        assert_eq!(bookmarks[0].id, 9007199254740993);
        assert_eq!(bookmarks[0].title, None);
        assert_eq!(bookmarks[0].url, None);
        assert_eq!(bookmarks[0].description, None);
        assert!(bookmarks[0].tags.is_empty());
        assert!(bookmarks[0].archived);
        assert_eq!(bookmarks[1].title.as_deref(), Some("日本語の記事"));
        assert_eq!(bookmarks[1].description.as_deref(), Some("説明"));
        assert_eq!(bookmarks[1].tags[0].name, "タグ");
    }

    #[tokio::test]
    async fn test_get_bookmarks_unauthorized() {
        let mut server = Server::new_async().await;
        let mock = server
            .mock("GET", "/api/2/bookmarks?section=home&limit=500&offset=0")
            .with_status(401)
            .with_header("content-type", "application/json")
            .with_body(r#"{"error":{"code":401,"message":"Unauthorized"}}"#)
            .create_async()
            .await;

        let client = client();
        let tokens = create_test_tokens();
        let result = get_bookmarks_at(&client, &server.url(), &tokens).await;

        mock.assert_async().await;
        assert!(matches!(
            result,
            Err(InstapaperError::Authentication { status: 401, .. })
        ));
    }

    #[tokio::test]
    async fn test_get_bookmarks_rejects_malformed_page() {
        let mut server = Server::new_async().await;
        let mock = server
            .mock("GET", "/api/2/bookmarks?section=home&limit=500&offset=0")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"bookmarks":[{"title":"Missing id"}]}"#)
            .create_async()
            .await;

        let client = client();
        let tokens = create_test_tokens();
        let result = get_bookmarks_at(&client, &server.url(), &tokens).await;

        mock.assert_async().await;
        assert!(matches!(result, Err(InstapaperError::MalformedResponse(_))));
    }

    #[tokio::test]
    async fn get_bookmarks_handles_empty_home_list() {
        let mut server = Server::new_async().await;
        let mock = server
            .mock("GET", "/api/2/bookmarks?section=home&limit=500&offset=0")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(page_body(&[], 0))
            .create_async()
            .await;

        let client = client();
        let tokens = create_test_tokens();
        let bookmarks = get_bookmarks_at(&client, &server.url(), &tokens)
            .await
            .unwrap();

        mock.assert_async().await;
        assert!(bookmarks.is_empty());
    }

    #[tokio::test]
    async fn get_bookmarks_fetches_exact_page_multiple_with_trailing_empty_page() {
        let mut server = Server::new_async().await;
        let first: Vec<i64> = (1..=500).collect();
        let first_mock = server
            .mock("GET", "/api/2/bookmarks?section=home&limit=500&offset=0")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(page_body(&first, 500))
            .create_async()
            .await;
        let second_mock = server
            .mock("GET", "/api/2/bookmarks?section=home&limit=500&offset=500")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(page_body(&[], 500))
            .create_async()
            .await;

        let client = client();
        let tokens = create_test_tokens();
        let bookmarks = get_bookmarks_at(&client, &server.url(), &tokens)
            .await
            .unwrap();

        first_mock.assert_async().await;
        second_mock.assert_async().await;
        let ids: Vec<i64> = bookmarks.iter().map(|bookmark| bookmark.id).collect();
        assert_eq!(ids, first);
    }

    #[tokio::test]
    async fn get_bookmarks_fetches_501_bookmarks() {
        let mut server = Server::new_async().await;
        let first: Vec<i64> = (1..=500).collect();
        let first_mock = server
            .mock("GET", "/api/2/bookmarks?section=home&limit=500&offset=0")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(page_body(&first, 501))
            .create_async()
            .await;
        let second_mock = server
            .mock("GET", "/api/2/bookmarks?section=home&limit=500&offset=500")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(page_body(&[501], 501))
            .create_async()
            .await;

        let first_client = client();
        let tokens = create_test_tokens();
        let bookmarks = get_bookmarks_at(&first_client, &server.url(), &tokens)
            .await
            .unwrap();

        first_mock.assert_async().await;
        second_mock.assert_async().await;
        assert_eq!(bookmarks.len(), 501);
        assert_eq!(bookmarks.last().unwrap().id, 501);
    }

    #[tokio::test]
    async fn get_bookmarks_fetches_1000_bookmarks_with_extra_empty_page() {
        let mut server = Server::new_async().await;
        let first: Vec<i64> = (1..=500).collect();
        let second: Vec<i64> = (501..=1000).collect();
        let first_mock = server
            .mock("GET", "/api/2/bookmarks?section=home&limit=500&offset=0")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(page_body(&first, 1000))
            .create_async()
            .await;
        let second_mock = server
            .mock("GET", "/api/2/bookmarks?section=home&limit=500&offset=500")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(page_body(&second, 1000))
            .create_async()
            .await;
        let third_mock = server
            .mock("GET", "/api/2/bookmarks?section=home&limit=500&offset=1000")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(page_body(&[], 1000))
            .create_async()
            .await;

        let client = client();
        let tokens = create_test_tokens();
        let bookmarks = get_bookmarks_at(&client, &server.url(), &tokens)
            .await
            .unwrap();

        first_mock.assert_async().await;
        second_mock.assert_async().await;
        third_mock.assert_async().await;
        assert_eq!(bookmarks.len(), 1000);
        assert_eq!(bookmarks.first().unwrap().id, 1);
        assert_eq!(bookmarks.last().unwrap().id, 1000);
    }

    #[tokio::test]
    async fn get_bookmarks_deduplicates_ids_and_advances_by_raw_page_size() {
        let mut server = Server::new_async().await;
        let mut first: Vec<i64> = (1..=499).collect();
        first.push(499);
        let first_mock = server
            .mock("GET", "/api/2/bookmarks?section=home&limit=500&offset=0")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(page_body(&first, 500))
            .create_async()
            .await;
        let second_mock = server
            .mock("GET", "/api/2/bookmarks?section=home&limit=500&offset=500")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(page_body(&[499, 500], 500))
            .create_async()
            .await;

        let client = client();
        let tokens = create_test_tokens();
        let bookmarks = get_bookmarks_at(&client, &server.url(), &tokens)
            .await
            .unwrap();

        first_mock.assert_async().await;
        second_mock.assert_async().await;
        let ids: Vec<i64> = bookmarks.iter().map(|bookmark| bookmark.id).collect();
        assert_eq!(ids.len(), 500);
        assert_eq!(ids.iter().filter(|id| **id == 499).count(), 1);
        assert!(ids.contains(&500));
    }

    #[tokio::test]
    async fn get_bookmarks_ignores_informational_totals_for_pagination() {
        let mut server = Server::new_async().await;
        let first: Vec<i64> = (1..=500).collect();
        let first_mock = server
            .mock("GET", "/api/2/bookmarks?section=home&limit=500&offset=0")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(page_body(&first, 1))
            .create_async()
            .await;
        let second_mock = server
            .mock("GET", "/api/2/bookmarks?section=home&limit=500&offset=500")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(page_body(&[501], 1))
            .create_async()
            .await;

        let first_client = client();
        let tokens = create_test_tokens();
        let bookmarks = get_bookmarks_at(&first_client, &server.url(), &tokens)
            .await
            .unwrap();

        first_mock.assert_async().await;
        second_mock.assert_async().await;
        assert_eq!(bookmarks.len(), 501);

        let mut server = Server::new_async().await;
        let mock = server
            .mock("GET", "/api/2/bookmarks?section=home&limit=500&offset=0")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(page_body(&[1], 9999))
            .create_async()
            .await;

        let second_client = client();
        let tokens = create_test_tokens();
        let bookmarks = get_bookmarks_at(&second_client, &server.url(), &tokens)
            .await
            .unwrap();

        mock.assert_async().await;
        assert_eq!(bookmarks.len(), 1);
    }

    #[tokio::test]
    async fn get_bookmarks_fails_when_later_page_returns_error() {
        let mut server = Server::new_async().await;
        let first: Vec<i64> = (1..=500).collect();
        let first_mock = server
            .mock("GET", "/api/2/bookmarks?section=home&limit=500&offset=0")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(page_body(&first, 501))
            .create_async()
            .await;
        let second_mock = server
            .mock("GET", "/api/2/bookmarks?section=home&limit=500&offset=500")
            .with_status(500)
            .with_header("content-type", "application/json")
            .with_body(r#"{"error":{"code":500,"message":"Server error"}}"#)
            .create_async()
            .await;

        let client = client();
        let tokens = create_test_tokens();
        let result = get_bookmarks_at(&client, &server.url(), &tokens).await;

        first_mock.assert_async().await;
        second_mock.assert_async().await;
        assert!(matches!(
            result,
            Err(InstapaperError::Server { status: 500, .. })
        ));
    }

    #[tokio::test]
    async fn get_bookmarks_fails_when_later_page_is_invalid_json() {
        let mut server = Server::new_async().await;
        let first: Vec<i64> = (1..=500).collect();
        let first_mock = server
            .mock("GET", "/api/2/bookmarks?section=home&limit=500&offset=0")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(page_body(&first, 501))
            .create_async()
            .await;
        let second_mock = server
            .mock("GET", "/api/2/bookmarks?section=home&limit=500&offset=500")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body("{invalid json")
            .create_async()
            .await;

        let client = client();
        let tokens = create_test_tokens();
        let result = get_bookmarks_at(&client, &server.url(), &tokens).await;

        first_mock.assert_async().await;
        second_mock.assert_async().await;
        assert!(matches!(result, Err(InstapaperError::MalformedResponse(_))));
    }

    #[test]
    fn test_deserialize_v2_bookmark_page_with_complete_fields() {
        let json = r#"{
            "bookmarks": [
                {
                    "id": 12345,
                    "url": "https://example.com/article",
                    "title": "An Article",
                    "description": "The opening lines",
                    "image": "https://example.com/image.jpg",
                    "progress": {"percentage": 0.42, "timestamp": 1755000000},
                    "liked": true,
                    "archived": false,
                    "time": 1755000000,
                    "pubtime": 1705276800,
                    "author": "Jane Doe",
                    "folder_id": 99,
                    "tags": [{"id": 9, "name": "Recipes", "slug": "recipes", "count": 12, "baton": null}],
                    "private_source": null,
                    "category": 0,
                    "future_field": "ignored"
                }
            ],
            "total": 42,
            "deleted_ids": [1, 2],
            "extra": {"ignored": true}
        }"#;

        let page: InstapaperBookmarkPage = serde_json::from_str(json).unwrap();
        assert_eq!(page.bookmarks.len(), 1);
        let bookmark = &page.bookmarks[0];
        assert_eq!(bookmark.id, 12345);
        assert_eq!(bookmark.url.as_deref(), Some("https://example.com/article"));
        assert_eq!(bookmark.title.as_deref(), Some("An Article"));
        assert_eq!(bookmark.description.as_deref(), Some("The opening lines"));
        assert_eq!(
            bookmark.image.as_deref(),
            Some("https://example.com/image.jpg")
        );
        let progress = bookmark.progress.as_ref().unwrap();
        assert_eq!(progress.percentage, 0.42);
        assert_eq!(progress.timestamp, 1755000000);
        assert!(bookmark.liked);
        assert!(!bookmark.archived);
        assert_eq!(bookmark.time, 1755000000);
        assert_eq!(bookmark.pubtime, Some(1705276800));
        assert_eq!(bookmark.author.as_deref(), Some("Jane Doe"));
        assert_eq!(bookmark.folder_id, Some(99));
        assert_eq!(bookmark.tags[0].id, 9);
        assert_eq!(bookmark.tags[0].name, "Recipes");
        assert_eq!(page.total, 42);
    }

    #[tokio::test]
    async fn test_archive_bookmark_success() {
        let mut server = Server::new_async().await;
        let mock = server
            .mock("POST", "/api/1/bookmarks/archive")
            .with_status(200)
            .create_async()
            .await;

        let client = client();
        let tokens = create_test_tokens();
        let result = archive_bookmark_at(&client, &server.url(), &tokens, 12345).await;

        mock.assert_async().await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_archive_bookmark_unauthorized() {
        let mut server = Server::new_async().await;
        let mock = server
            .mock("POST", "/api/1/bookmarks/archive")
            .with_status(401)
            .create_async()
            .await;

        let client = client();
        let tokens = create_test_tokens();
        let result = archive_bookmark_at(&client, &server.url(), &tokens, 12345).await;

        mock.assert_async().await;
        assert!(matches!(
            result,
            Err(InstapaperError::Authentication { status: 401, .. })
        ));
    }

    #[tokio::test]
    async fn test_archive_bookmark_server_error_is_not_success() {
        let mut server = Server::new_async().await;
        let mock = server
            .mock("POST", "/api/1/bookmarks/archive")
            .with_status(500)
            .with_body("not json")
            .create_async()
            .await;

        let client = client();
        let tokens = create_test_tokens();
        let result = archive_bookmark_at(&client, &server.url(), &tokens, 12345).await;

        mock.assert_async().await;
        assert!(matches!(
            result,
            Err(InstapaperError::Server {
                status: 500,
                message: None
            })
        ));
    }

    #[tokio::test]
    async fn test_archive_bookmark_error_payload_is_not_success() {
        let mut server = Server::new_async().await;
        let mock = server
            .mock("POST", "/api/1/bookmarks/archive")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"[{"type":"error","error_code":1040,"message":"Rate limit exceeded"}]"#)
            .create_async()
            .await;

        let client = client();
        let tokens = create_test_tokens();
        let result = archive_bookmark_at(&client, &server.url(), &tokens, 12345).await;

        mock.assert_async().await;
        assert!(matches!(result, Err(InstapaperError::RateLimited { .. })));
    }

    #[tokio::test]
    async fn test_add_bookmark_success() {
        let mut server = Server::new_async().await;
        let mock = server
            .mock("POST", "/api/1/bookmarks/add")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"[
                {"type":"bookmark","bookmark_id":999,"title":"New Article","url":"https://example.com/new","description":"","time":1234567890.0,"progress":0.0,"hash":"xyz","starred":"0"}
            ]"#,
            )
            .create_async()
            .await;

        let client = client();
        let tokens = create_test_tokens();
        let result = add_bookmark_at(
            &client,
            &server.url(),
            &tokens,
            "https://example.com/new",
            &[],
        )
        .await;

        mock.assert_async().await;
        assert!(result.is_ok());
        let bookmark = result.unwrap();
        assert_eq!(bookmark.id, 999);
        assert_eq!(bookmark.title.as_deref(), Some("New Article"));
    }

    #[tokio::test]
    async fn test_add_bookmark_unauthorized() {
        let mut server = Server::new_async().await;
        let mock = server
            .mock("POST", "/api/1/bookmarks/add")
            .with_status(401)
            .create_async()
            .await;

        let client = client();
        let tokens = create_test_tokens();
        let result = add_bookmark_at(
            &client,
            &server.url(),
            &tokens,
            "https://example.com/new",
            &[],
        )
        .await;

        mock.assert_async().await;
        assert!(matches!(
            result,
            Err(InstapaperError::Authentication { status: 401, .. })
        ));
    }

    #[tokio::test]
    async fn test_add_bookmark_rate_limited() {
        let mut server = Server::new_async().await;
        let mock = server
            .mock("POST", "/api/1/bookmarks/add")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"[{"type":"error","error_code":1040,"message":"Rate limit exceeded"}]"#)
            .create_async()
            .await;

        let client = client();
        let tokens = create_test_tokens();
        let result = add_bookmark_at(
            &client,
            &server.url(),
            &tokens,
            "https://example.com/new",
            &[],
        )
        .await;

        mock.assert_async().await;
        assert!(matches!(result, Err(InstapaperError::RateLimited { .. })));
    }

    #[tokio::test]
    async fn test_add_bookmark_with_tags() {
        let mut server = Server::new_async().await;
        let mock = server
            .mock("POST", "/api/1/bookmarks/add")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"[
                {"type":"bookmark","bookmark_id":1000,"title":"Tagged Article","url":"https://example.com/tagged","description":"","time":0.0,"progress":0.0,"hash":"","starred":"0","tags":[{"id":1,"name":"Rust"},{"id":2,"name":"Programming"}]}
            ]"#,
            )
            .create_async()
            .await;

        let client = client();
        let tokens = create_test_tokens();
        let tags = vec!["Rust".to_string(), "Programming".to_string()];
        let result = add_bookmark_at(
            &client,
            &server.url(),
            &tokens,
            "https://example.com/tagged",
            &tags,
        )
        .await;

        mock.assert_async().await;
        assert!(result.is_ok());
        let bookmark = result.unwrap();
        assert_eq!(bookmark.id, 1000);
        assert_eq!(bookmark.tags.len(), 2);
        assert_eq!(bookmark.tags[0].name, "Rust");
        assert_eq!(bookmark.tags[1].name, "Programming");
    }

    #[test]
    fn test_deserialize_bookmark_with_tags() {
        let json = r#"{
            "type": "bookmark",
            "bookmark_id": 1,
            "title": "Test",
            "url": "https://example.com",
            "description": "",
            "time": 0.0,
            "progress": 0.0,
            "hash": "",
            "starred": "0",
            "tags": [{"id": 12, "name": "Rust"}, {"id": 13, "name": "Programming"}]
        }"#;

        let response: InstapaperResponse = serde_json::from_str(json).unwrap();
        if let InstapaperResponse::Bookmark(bookmark) = response {
            assert_eq!(bookmark.tags.len(), 2);
            assert_eq!(bookmark.tags[0].name, "Rust");
            assert_eq!(bookmark.tags[0].id, 12);
            assert_eq!(bookmark.tags[1].name, "Programming");
        } else {
            panic!("Expected Bookmark variant");
        }
    }

    #[test]
    fn test_deserialize_bookmark_without_tags() {
        let json = r#"{
            "type": "bookmark",
            "bookmark_id": 1,
            "title": "Test",
            "url": "https://example.com",
            "description": "",
            "time": 0.0,
            "progress": 0.0,
            "hash": "",
            "starred": "0"
        }"#;

        let response: InstapaperResponse = serde_json::from_str(json).unwrap();
        if let InstapaperResponse::Bookmark(bookmark) = response {
            assert!(bookmark.tags.is_empty());
        } else {
            panic!("Expected Bookmark variant");
        }
    }
}
