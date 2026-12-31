use auth_protocol::{BuildProfile, ErrorCode};
use cauldron_oauth_broker::flow::*;

const VERIFIER: &str = "verifier_for_tests_1234567890abcdefghijklmnopqrstuvwxyz";
const HANDOFF: &str = "handoff_for_tests_1234567890abcdefghijklmnop";
const LAUNCH: &str = "launch_for_tests_1234567890abcdefghijklmnopqrstuvwxyz";
const SESSION: &str = "session_for_tests_1234567890abcdefghijklmnopqrstuvwx";
const STATE: &str = "state_for_tests_1234567890abcdefghijklmnopqrstuvwxyz";
const NOW: u64 = 1_800_000_000;

fn new_transaction() -> AuthTransaction {
    AuthTransaction::new(
        "attempt-1".to_string(),
        sha256_hex(VERIFIER),
        BuildProfile::Stable,
        NOW,
        NOW + ATTEMPT_TTL_SECONDS,
        LAUNCH,
    )
    .unwrap()
}

fn authorized_transaction() -> AuthTransaction {
    let mut transaction = new_transaction();
    transaction
        .authorize(LAUNCH, SESSION, STATE, NOW + 1)
        .unwrap();
    transaction
        .handle_callback(
            STATE,
            SESSION,
            Some("authorization-code"),
            false,
            HANDOFF,
            NOW + 2,
        )
        .unwrap();
    transaction
}

#[test]
fn successful_authorization_and_redemption() {
    let mut transaction = authorized_transaction();
    assert_eq!(transaction.status, AttemptStatus::AwaitingRedemption);
    let claim = transaction
        .claim_redemption(HANDOFF, VERIFIER, NOW + 3)
        .unwrap();
    assert_eq!(
        claim,
        RedeemClaim::Authorized {
            code: "authorization-code".to_string()
        }
    );
    assert_eq!(transaction.status, AttemptStatus::Redeeming);
    assert!(transaction.handoff_hash.is_none());
}

#[test]
fn authorization_denied() {
    let mut transaction = new_transaction();
    transaction
        .authorize(LAUNCH, SESSION, STATE, NOW + 1)
        .unwrap();
    let outcome = transaction
        .handle_callback(STATE, SESSION, None, true, HANDOFF, NOW + 2)
        .unwrap();
    assert_eq!(outcome, CallbackOutcome::Denied);
    assert_eq!(transaction.status, AttemptStatus::Denied);
    assert_eq!(
        transaction.claim_redemption(HANDOFF, VERIFIER, NOW + 3),
        Ok(RedeemClaim::Denied)
    );
    assert!(matches!(
        transaction.claim_redemption(HANDOFF, VERIFIER, NOW + 4),
        Err(error) if error.code == ErrorCode::ExchangeFailed
    ));
}

#[test]
fn missing_and_mismatched_oauth_state_are_rejected() {
    let mut transaction = new_transaction();
    transaction
        .authorize(LAUNCH, SESSION, STATE, NOW + 1)
        .unwrap();
    let error = transaction
        .handle_callback(
            "wrong-state",
            SESSION,
            Some("authorization-code"),
            false,
            HANDOFF,
            NOW + 2,
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidOAuthState);
    assert_eq!(transaction.status, AttemptStatus::AwaitingCallback);

    let mut unbound = new_transaction();
    unbound.status = AttemptStatus::AwaitingCallback;
    let error = unbound
        .handle_callback(STATE, SESSION, Some("code"), false, HANDOFF, NOW + 2)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidOAuthState);
}

#[test]
fn browser_session_mismatch_is_rejected() {
    let mut transaction = new_transaction();
    transaction
        .authorize(LAUNCH, SESSION, STATE, NOW + 1)
        .unwrap();
    let error = transaction
        .handle_callback(
            STATE,
            "wrong-session",
            Some("authorization-code"),
            false,
            HANDOFF,
            NOW + 2,
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::BrowserSessionMismatch);
    assert_eq!(transaction.status, AttemptStatus::AwaitingCallback);
}

#[test]
fn invalid_browser_launch_is_rejected_once() {
    let mut transaction = new_transaction();
    let error = transaction
        .authorize("wrong-launch", SESSION, STATE, NOW + 1)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidLaunch);
    transaction
        .authorize(LAUNCH, SESSION, STATE, NOW + 1)
        .unwrap();
    let error = transaction
        .authorize(LAUNCH, "other-session", "other-state", NOW + 2)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidLaunch);
}

#[test]
fn invalid_verifier_is_rejected_without_claiming() {
    let mut transaction = authorized_transaction();
    let error = transaction
        .claim_redemption(HANDOFF, "wrong-verifier", NOW + 3)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidVerifier);
    assert_eq!(transaction.status, AttemptStatus::AwaitingRedemption);
    assert!(transaction
        .claim_redemption(HANDOFF, VERIFIER, NOW + 4)
        .is_ok());
}

#[test]
fn invalid_handoff_is_rejected() {
    let mut transaction = authorized_transaction();
    let error = transaction
        .claim_redemption("wrong-handoff", VERIFIER, NOW + 3)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidHandoff);
    assert_eq!(transaction.status, AttemptStatus::AwaitingRedemption);
}

#[test]
fn expired_transaction_is_rejected_on_every_access() {
    let mut transaction = new_transaction();
    let error = transaction
        .authorize(LAUNCH, SESSION, STATE, NOW + ATTEMPT_TTL_SECONDS)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::AttemptExpired);

    let mut authorized = authorized_transaction();
    let error = authorized
        .claim_redemption(HANDOFF, VERIFIER, NOW + ATTEMPT_TTL_SECONDS)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::AttemptExpired);

    let mut awaiting_callback = new_transaction();
    awaiting_callback
        .authorize(LAUNCH, SESSION, STATE, NOW + 1)
        .unwrap();
    let error = awaiting_callback
        .handle_callback(
            STATE,
            SESSION,
            Some("code"),
            false,
            HANDOFF,
            NOW + ATTEMPT_TTL_SECONDS + 5,
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::AttemptExpired);

    let expired = new_transaction();
    assert!(expired.is_expired(NOW + ATTEMPT_TTL_SECONDS));
}

#[test]
fn duplicate_callback_is_rejected() {
    let mut transaction = authorized_transaction();
    let error = transaction
        .handle_callback(
            STATE,
            SESSION,
            Some("authorization-code"),
            false,
            "second-handoff",
            NOW + 3,
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::AttemptConsumed);
    assert_eq!(transaction.status, AttemptStatus::AwaitingRedemption);
}

#[test]
fn replayed_handoff_is_rejected() {
    let mut transaction = authorized_transaction();
    transaction
        .claim_redemption(HANDOFF, VERIFIER, NOW + 3)
        .unwrap();
    let error = transaction
        .claim_redemption(HANDOFF, VERIFIER, NOW + 4)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::ExchangeInProgress);
}

#[test]
fn concurrent_redemption_only_claims_once() {
    let mut stored = authorized_transaction();
    let mut first = stored.clone();
    let first_result = first.claim_redemption(HANDOFF, VERIFIER, NOW + 3);
    stored = first;
    let mut second = stored.clone();
    let second_result = second.claim_redemption(HANDOFF, VERIFIER, NOW + 3);
    assert!(matches!(first_result, Ok(RedeemClaim::Authorized { .. })));
    assert!(matches!(
        second_result,
        Err(error) if error.code == ErrorCode::ExchangeInProgress
    ));
}

#[test]
fn failed_exchange_requires_fresh_attempt() {
    let mut transaction = authorized_transaction();
    transaction
        .claim_redemption(HANDOFF, VERIFIER, NOW + 3)
        .unwrap();
    transaction.fail_exchange();
    assert_eq!(transaction.status, AttemptStatus::Failed);
    assert!(transaction.authorization_code.is_none());
    let error = transaction
        .claim_redemption(HANDOFF, VERIFIER, NOW + 4)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::ExchangeFailed);
}

#[test]
fn missing_authorization_code_is_rejected() {
    let mut transaction = new_transaction();
    transaction
        .authorize(LAUNCH, SESSION, STATE, NOW + 1)
        .unwrap();
    let error = transaction
        .handle_callback(STATE, SESSION, Some(""), false, HANDOFF, NOW + 2)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    let error = transaction
        .handle_callback(STATE, SESSION, None, false, HANDOFF, NOW + 2)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidRequest);
}

#[test]
fn challenge_validation() {
    assert!(is_valid_challenge(&sha256_hex("value")));
    assert!(!is_valid_challenge("short"));
    assert!(!is_valid_challenge(&"z".repeat(64)));
    let error = AuthTransaction::new(
        "attempt".to_string(),
        "not-a-challenge".to_string(),
        BuildProfile::Development,
        NOW,
        NOW + 10,
        LAUNCH,
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidChallenge);
}

#[test]
fn token_response_parsing() {
    let success = parse_token_response(
        200,
        r#"{"token_type":"Bearer","access_token":"token","user":{"id":42,"username":"reader@example.com"}}"#,
    )
    .unwrap();
    assert_eq!(success.access_token, "token");
    assert_eq!(success.user.id, 42);
    assert_eq!(success.user.username, "reader@example.com");

    for (status, body) in [
        (
            400,
            r#"{"error":"invalid_grant","error_description":"bad code"}"#,
        ),
        (401, r#"{"error":"invalid_client"}"#),
        (403, r#"{"error":"unauthorized_client"}"#),
        (500, "not json"),
    ] {
        let error = parse_token_response(status, body).unwrap_err();
        assert_eq!(error.code, ErrorCode::ExchangeFailed);
    }

    for body in [
        "not json",
        r#"{"token_type":"Bearer","access_token":"","user":{"id":1,"username":"a"}}"#,
        r#"{"token_type":"Mac","access_token":"token","user":{"id":1,"username":"a"}}"#,
        r#"{"token_type":"Bearer","access_token":"token","user":{"id":1,"username":""}}"#,
    ] {
        let error = parse_token_response(200, body).unwrap_err();
        assert_eq!(error.code, ErrorCode::ExchangeFailed);
    }
}

#[test]
fn instapaper_urls_are_constructed_with_expected_parameters() {
    let url = build_instapaper_authorize_url(
        "client-id",
        "https://auth.example.test/oauth/callback",
        STATE,
    )
    .unwrap();
    assert!(url.starts_with("https://www.instapaper.com/oauth2/authorize?"));
    assert!(url.contains("client_id=client-id"));
    assert!(url.contains("response_type=code"));
    assert!(url.contains(&format!("state={STATE}")));
    assert!(url.contains("redirect_uri=https%3A%2F%2Fauth.example.test%2Foauth%2Fcallback"));

    let body = build_token_request_body(
        "client-id",
        "client-secret",
        "https://auth.example.test/oauth/callback",
        "code",
    );
    assert!(body.contains("client_id=client-id"));
    assert!(body.contains("client_secret=client-secret"));
    assert!(body.contains("code=code"));
    assert!(body.contains("redirect_uri=https%3A%2F%2Fauth.example.test%2Foauth%2Fcallback"));
}

#[test]
fn desktop_redirects_are_restricted_to_known_profiles() {
    let stable = build_desktop_redirect_url(BuildProfile::Stable, HANDOFF).unwrap();
    assert!(stable.starts_with("it.dottorblaster.cauldron://oauth/complete?handoff="));
    let development = build_desktop_redirect_url(BuildProfile::Development, HANDOFF).unwrap();
    assert!(development.starts_with("it.dottorblaster.cauldron.devel://oauth/complete?handoff="));
    assert!(build_desktop_redirect_url(BuildProfile::Stable, "bad handoff").is_err());
}

#[test]
fn handoff_page_escapes_the_desktop_uri() {
    let page = build_handoff_page(
        "it.dottorblaster.cauldron://oauth/complete?handoff=a&b=\"c\"",
        false,
    );
    assert!(page.contains("Open Cauldron"));
    assert!(
        page.contains("it.dottorblaster.cauldron://oauth/complete?handoff=a&amp;b=&quot;c&quot;")
    );
    assert!(page.contains("no-referrer"));
}

#[test]
fn error_status_mapping() {
    assert_eq!(protocol_error_status(ErrorCode::InvalidRequest), 400);
    assert_eq!(protocol_error_status(ErrorCode::RateLimited), 429);
    assert_eq!(protocol_error_status(ErrorCode::ExchangeInProgress), 409);
    assert_eq!(protocol_error_status(ErrorCode::ExchangeFailed), 502);
    assert_eq!(protocol_error_status(ErrorCode::InternalError), 500);
}
