use std::collections::HashMap;
use std::time::Duration;

use serde_json::json;
use wiremock::matchers::{body_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;

fn credentials(pairs: &[(&str, &str)]) -> Result<BitbucketCredentials, ForgeError> {
    let values = pairs
        .iter()
        .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
        .collect::<HashMap<_, _>>();
    BitbucketCredentials::from_lookup(|name| values.get(name).cloned())
}

fn basic_credentials() -> BitbucketCredentials {
    credentials(&[
        ("BITBUCKET_USERNAME", "acme"),
        ("BITBUCKET_APP_PASSWORD", "app-password"),
    ])
    .unwrap()
}

fn bearer_credentials(token: &str) -> BitbucketCredentials {
    credentials(&[("BITBUCKET_TOKEN", token)]).unwrap()
}

fn cloud_origin() -> ForgeOrigin {
    parse_origin("https://bitbucket.org/acme/widgets.git").unwrap()
}

async fn test_client(
    credentials: BitbucketCredentials,
    max_response_bytes: usize,
    timeout: Duration,
) -> (MockServer, BitbucketCloudClient) {
    let server = MockServer::start().await;
    let api_base = format!("{}/2.0/", server.uri());
    let web_base = format!("{}/", server.uri());
    let client = BitbucketCloudClient::for_test(
        &api_base,
        &web_base,
        credentials,
        timeout,
        max_response_bytes,
    )
    .unwrap();
    (server, client)
}

fn request() -> ForgeChangeRequest {
    ForgeChangeRequest::new("Ship it", "Opened by a test", "feature/bitbucket", "main")
}

fn pull_request_response(server: &MockServer, id: u64) -> serde_json::Value {
    json!({
        "id": id,
        "title": "Ship it",
        "state": "OPEN",
        "links": {
            "html": {
                "href": format!("{}/acme/widgets/pull-requests/{id}", server.uri())
            }
        }
    })
}

#[test]
fn parses_bitbucket_cloud_https_and_ssh_origins() {
    let cases = [
        ("https://bitbucket.org/acme/widgets.git", "acme", "widgets"),
        ("https://bitbucket.org/acme/widgets", "acme", "widgets"),
        (
            "https://www.bitbucket.org/acme/widgets.git/",
            "acme",
            "widgets",
        ),
        (
            "https://git@bitbucket.org/acme/widgets.git",
            "acme",
            "widgets",
        ),
        ("git@bitbucket.org:acme/widgets.git", "acme", "widgets"),
        (
            "ssh://git@bitbucket.org/acme/widgets.git",
            "acme",
            "widgets",
        ),
        (
            "ssh://git@bitbucket.org:22/acme/widgets.git",
            "acme",
            "widgets",
        ),
        ("git@BitBucket.org:acme/widgets.git", "acme", "widgets"),
    ];
    for (raw, owner, repo) in cases {
        let origin = parse_origin(raw).unwrap_or_else(|error| {
            panic!("expected {raw} to parse: {error}");
        });
        assert_eq!(origin.provider, ForgeProviderKind::BitbucketCloud);
        assert_eq!(origin.host, "bitbucket.org");
        assert_eq!(origin.owner, owner);
        assert_eq!(origin.repo, repo);
        assert_eq!(origin.repository_slug(), format!("{owner}/{repo}"));
    }
}

#[test]
fn bitbucket_origin_rejects_http_ports_and_extra_segments() {
    for raw in [
        "http://bitbucket.org/acme/widgets.git",
        "https://bitbucket.org:8443/acme/widgets.git",
        "ssh://git@bitbucket.org:7999/acme/widgets.git",
        "https://bitbucket.org/acme/widgets/src/main",
        "https://bitbucket.org/acme",
        "git@bitbucket.org:acme",
        "https://bitbucket.org/acme/widgets%2Fevil.git",
        "https://bitbucket.org/../widgets.git",
    ] {
        let error = parse_origin(raw).unwrap_err();
        assert!(
            matches!(
                error.code,
                ToolErrorCode::FORGE_ORIGIN_UNSUPPORTED | ToolErrorCode::FORGE_SERVER_UNSUPPORTED
            ),
            "{raw}: {error}"
        );
    }
}

#[test]
fn bitbucket_server_and_unknown_origins_fail_closed() {
    let server = parse_origin("https://bitbucket.example.com/scm/PROJ/repo.git").unwrap_err();
    assert_eq!(server.code, ToolErrorCode::FORGE_SERVER_UNSUPPORTED);
    assert!(server.message.contains("Server/Data Center"), "{server}");

    let server = parse_origin("ssh://git@bitbucket.example.com:7999/proj/repo.git").unwrap_err();
    assert_eq!(server.code, ToolErrorCode::FORGE_SERVER_UNSUPPORTED);

    let server = parse_origin("https://bitbucket.org/scm/acme/widgets.git").unwrap_err();
    assert_eq!(server.code, ToolErrorCode::FORGE_SERVER_UNSUPPORTED);

    assert_eq!(
        parse_origin("https://gitlab.com/acme/widgets.git")
            .unwrap()
            .provider,
        ForgeProviderKind::GitLab
    );

    let unsupported = parse_origin("https://example.test/acme/widgets").unwrap_err();
    assert_eq!(unsupported.code, ToolErrorCode::FORGE_ORIGIN_UNSUPPORTED);

    let empty = parse_origin("  ").unwrap_err();
    assert_eq!(empty.code, ToolErrorCode::FORGE_ORIGIN_UNSUPPORTED);

    let local = parse_origin("/tmp/bare.git").unwrap_err();
    assert_eq!(local.code, ToolErrorCode::FORGE_ORIGIN_UNSUPPORTED);
}

#[test]
fn inspect_origin_reports_server_without_echoing_userinfo() {
    let inspection = inspect_origin("https://user:secret@bitbucket.example.com/scm/PROJ/repo.git");
    assert!(!inspection.supported);
    assert!(inspection.server_detected);
    assert!(inspection.detail.contains("Server/Data Center"));
    assert!(!inspection.detail.contains("secret"));

    let inspection = inspect_origin("https://bitbucket.org/acme/widgets.git");
    assert!(inspection.supported);
    assert_eq!(inspection.provider, Some(ForgeProviderKind::BitbucketCloud));
    assert_eq!(inspection.repository.as_deref(), Some("acme/widgets"));

    let inspection = inspect_origin("not a remote");
    assert!(!inspection.supported);
    assert!(inspection.host.is_none());
}

#[test]
fn detects_and_resolves_providers_with_explicit_priority() {
    assert_eq!(
        detect_provider("https://bitbucket.org/acme/widgets.git"),
        ForgeProviderKind::BitbucketCloud
    );
    assert_eq!(
        detect_provider("git@gitlab.example.com:group/repo.git"),
        ForgeProviderKind::GitLab
    );
    assert_eq!(
        detect_provider("https://github.com/acme/widgets.git"),
        ForgeProviderKind::GitHub
    );

    let target = resolve_target(
        Some("bitbucket"),
        None,
        "https://bitbucket.org/acme/widgets.git",
    )
    .unwrap();
    assert_eq!(target.provider, ForgeProviderKind::BitbucketCloud);
    assert_eq!(target.selected_by, ForgeSelectionSource::Explicit);
    assert_eq!(target.repository().as_deref(), Some("acme/widgets"));

    let target = resolve_target(
        None,
        Some("forgejo"),
        "https://git.example.com/team/repo.git",
    )
    .unwrap();
    assert_eq!(target.provider, ForgeProviderKind::Gitea);
    assert_eq!(target.selected_by, ForgeSelectionSource::Environment);

    let target = resolve_target(
        Some("gitea"),
        Some("github"),
        "https://example.com/team/repo.git",
    )
    .unwrap();
    assert_eq!(target.provider, ForgeProviderKind::Gitea);
    assert_eq!(target.selected_by, ForgeSelectionSource::Explicit);

    let target = resolve_target(None, None, "https://github.com/acme/widgets.git").unwrap();
    assert_eq!(target.provider, ForgeProviderKind::GitHub);
    assert_eq!(target.selected_by, ForgeSelectionSource::Detected);
    assert_eq!(target.repository().as_deref(), Some("acme/widgets"));

    let error = resolve_target(Some("sourcehut"), None, "https://example.com/a/b").unwrap_err();
    assert_eq!(error.code, ToolErrorCode::FORGE_UNSUPPORTED_PROVIDER);
    assert_eq!(error.provider, None);

    let error =
        resolve_target(Some("bitbucket"), None, "https://gitlab.com/group/repo.git").unwrap_err();
    assert_eq!(error.code, ToolErrorCode::FORGE_ORIGIN_UNSUPPORTED);
    assert_eq!(error.provider, Some(ForgeProviderKind::BitbucketCloud));
}

#[test]
fn provider_aliases_have_stable_metadata() {
    for (raw, kind) in [
        ("github", ForgeProviderKind::GitHub),
        ("gh", ForgeProviderKind::GitHub),
        ("gitlab", ForgeProviderKind::GitLab),
        ("glab", ForgeProviderKind::GitLab),
        ("gitea", ForgeProviderKind::Gitea),
        ("tea", ForgeProviderKind::Gitea),
        ("forgejo", ForgeProviderKind::Gitea),
        ("bitbucket", ForgeProviderKind::BitbucketCloud),
        ("bitbucket-cloud", ForgeProviderKind::BitbucketCloud),
        ("bitbucket_cloud", ForgeProviderKind::BitbucketCloud),
        ("  BITBUCKET ", ForgeProviderKind::BitbucketCloud),
    ] {
        assert_eq!(ForgeProviderKind::parse(raw).unwrap(), kind, "{raw}");
    }
    assert_eq!(ForgeProviderKind::GitLab.change_name(), "MR");
    assert_eq!(ForgeProviderKind::BitbucketCloud.change_name(), "PR");
    assert_eq!(ForgeProviderKind::GitHub.default_cli(), Some("gh"));
    assert_eq!(ForgeProviderKind::BitbucketCloud.default_cli(), None);
    assert_eq!(
        ForgeProviderKind::parse("").unwrap_err().code,
        ToolErrorCode::FORGE_UNSUPPORTED_PROVIDER
    );
}

#[test]
fn bitbucket_credentials_support_basic_and_bearer_auth() {
    let basic = basic_credentials();
    assert_eq!(basic.mode(), BitbucketAuthMode::Basic);
    assert_eq!(
        basic.source_names(),
        "BITBUCKET_USERNAME + BITBUCKET_APP_PASSWORD"
    );
    assert_eq!(
        basic.authorization_header().unwrap(),
        format!("Basic {}", BASE64.encode("acme:app-password"))
    );
    let debug = format!("{basic:?}");
    assert!(!debug.contains("app-password"), "{debug}");
    assert!(!debug.contains("acme:"), "{debug}");

    let bearer = bearer_credentials("ATATT3xFfGF0testtoken1234567890");
    assert_eq!(bearer.mode(), BitbucketAuthMode::Bearer);
    assert_eq!(bearer.source_names(), "BITBUCKET_TOKEN");
    assert_eq!(
        bearer.authorization_header().unwrap(),
        "Bearer ATATT3xFfGF0testtoken1234567890"
    );
    let debug = format!("{bearer:?}");
    assert!(!debug.contains("ATATT"), "{debug}");
}

#[test]
fn bitbucket_credentials_fail_closed_without_secret_leaks() {
    let missing = credentials(&[]).unwrap_err();
    assert_eq!(missing.code, ToolErrorCode::FORGE_AUTH_MISSING);
    assert!(missing.message.contains("BITBUCKET_TOKEN"), "{missing}");

    let missing_username =
        credentials(&[("BITBUCKET_APP_PASSWORD", "super-secret-value")]).unwrap_err();
    assert_eq!(missing_username.code, ToolErrorCode::FORGE_AUTH_MISSING);
    assert!(!missing_username.to_string().contains("super-secret-value"));

    let missing_password = credentials(&[("BITBUCKET_USERNAME", "acme")]).unwrap_err();
    assert_eq!(missing_password.code, ToolErrorCode::FORGE_AUTH_MISSING);

    let conflict = credentials(&[
        ("BITBUCKET_TOKEN", "token-value"),
        ("BITBUCKET_USERNAME", "acme"),
        ("BITBUCKET_APP_PASSWORD", "password-value"),
    ])
    .unwrap_err();
    assert_eq!(conflict.code, ToolErrorCode::FORGE_AUTH_CONFLICT);
    assert!(!conflict.to_string().contains("token-value"));
    assert!(!conflict.to_string().contains("password-value"));

    let invalid = credentials(&[("BITBUCKET_TOKEN", "token with space")]).unwrap_err();
    assert_eq!(invalid.code, ToolErrorCode::FORGE_AUTH_MISSING);
    assert!(!invalid.to_string().contains("token with space"));

    let colon = credentials(&[
        ("BITBUCKET_USERNAME", "acme:admin"),
        ("BITBUCKET_APP_PASSWORD", "password"),
    ])
    .unwrap_err();
    assert_eq!(colon.code, ToolErrorCode::FORGE_AUTH_MISSING);
}

#[tokio::test]
async fn create_pull_request_posts_expected_payload_with_basic_auth() {
    let (server, client) =
        test_client(basic_credentials(), 16 * 1024, Duration::from_secs(5)).await;
    let expected_auth = format!("Basic {}", BASE64.encode("acme:app-password"));
    let response = pull_request_response(&server, 7);
    Mock::given(method("POST"))
        .and(path("/2.0/repositories/acme/widgets/pullrequests"))
        .and(header("authorization", expected_auth.as_str()))
        .and(header("accept", "application/json"))
        .and(body_json(json!({
            "title": "Ship it",
            "description": "Opened by a test",
            "source": {"branch": {"name": "feature/bitbucket"}},
            "destination": {"branch": {"name": "main"}},
            "close_source_branch": false
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(response))
        .expect(1)
        .mount(&server)
        .await;

    let change = client
        .create_pull_request(&cloud_origin(), &request())
        .await
        .unwrap();
    assert_eq!(change.provider, ForgeProviderKind::BitbucketCloud);
    assert_eq!(change.change_name, "PR");
    assert_eq!(change.id, Some(7));
    assert_eq!(change.repository.as_deref(), Some("acme/widgets"));
    assert_eq!(
        change.url,
        format!("{}/acme/widgets/pull-requests/7", server.uri())
    );
    assert_eq!(change.state.as_deref(), Some("OPEN"));
    assert_eq!(change.title, "Ship it");
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
}

#[tokio::test]
async fn create_pull_request_uses_bearer_auth() {
    let token = "ATATT3xFfGF0testtoken1234567890";
    let (server, client) =
        test_client(bearer_credentials(token), 16 * 1024, Duration::from_secs(5)).await;
    Mock::given(method("POST"))
        .and(path("/2.0/repositories/acme/widgets/pullrequests"))
        .and(header("authorization", format!("Bearer {token}").as_str()))
        .respond_with(ResponseTemplate::new(201).set_body_json(pull_request_response(&server, 8)))
        .expect(1)
        .mount(&server)
        .await;

    let change = client
        .create_pull_request(&cloud_origin(), &request())
        .await
        .unwrap();
    assert_eq!(change.id, Some(8));
    assert_eq!(client.auth_mode(), BitbucketAuthMode::Bearer);
}

#[tokio::test]
async fn create_pull_request_falls_back_to_canonical_url() {
    let (server, client) =
        test_client(basic_credentials(), 16 * 1024, Duration::from_secs(5)).await;
    Mock::given(method("POST"))
        .and(path("/2.0/repositories/acme/widgets/pullrequests"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({
            "id": 9,
            "title": "Ship it",
            "state": "OPEN"
        })))
        .mount(&server)
        .await;

    let change = client
        .create_pull_request(&cloud_origin(), &request())
        .await
        .unwrap();
    assert_eq!(change.id, Some(9));
    assert_eq!(
        change.url,
        format!("{}/acme/widgets/pull-requests/9", server.uri())
    );
}

#[tokio::test]
async fn create_pull_request_refuses_cross_origin_html_link() {
    let (server, client) =
        test_client(basic_credentials(), 16 * 1024, Duration::from_secs(5)).await;
    Mock::given(method("POST"))
        .and(path("/2.0/repositories/acme/widgets/pullrequests"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({
            "id": 10,
            "links": {"html": {"href": "https://evil.example/acme/widgets/pull-requests/10"}}
        })))
        .mount(&server)
        .await;

    let change = client
        .create_pull_request(&cloud_origin(), &request())
        .await
        .unwrap();
    assert_eq!(
        change.url,
        format!("{}/acme/widgets/pull-requests/10", server.uri())
    );
    assert!(!change.url.contains("evil.example"));
}

#[tokio::test]
async fn create_pull_request_never_fakes_success_without_url_or_id() {
    let (server, client) =
        test_client(basic_credentials(), 16 * 1024, Duration::from_secs(5)).await;
    Mock::given(method("POST"))
        .and(path("/2.0/repositories/acme/widgets/pullrequests"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"state": "OPEN"})))
        .mount(&server)
        .await;

    let error = client
        .create_pull_request(&cloud_origin(), &request())
        .await
        .unwrap_err();
    assert_eq!(error.code, ToolErrorCode::FORGE_RESPONSE_INVALID);
    assert!(error.message.contains("verify the provider"), "{error}");

    Mock::given(method("POST"))
        .and(path("/2.0/repositories/acme/widgets/pullrequests"))
        .respond_with(ResponseTemplate::new(201).set_body_string("not json"))
        .mount(&server)
        .await;
    let error = client
        .create_pull_request(&cloud_origin(), &request())
        .await
        .unwrap_err();
    assert_eq!(error.code, ToolErrorCode::FORGE_RESPONSE_INVALID);
}

#[tokio::test]
async fn create_pull_request_validates_input_before_any_request() {
    let (server, client) =
        test_client(basic_credentials(), 16 * 1024, Duration::from_secs(5)).await;
    let cases = [
        ForgeChangeRequest::new("", "body", "feature", "main"),
        ForgeChangeRequest::new("line\nbreak", "body", "feature", "main"),
        ForgeChangeRequest::new("x".repeat(300), "body", "feature", "main"),
        ForgeChangeRequest::new("title", "body", "feature", "feature"),
        ForgeChangeRequest::new("title", "body", "feature branch", "main"),
        ForgeChangeRequest::new("title", "body", "-feature", "main"),
        ForgeChangeRequest::new("title", "x".repeat(40_000), "feature", "main"),
    ];
    for request in cases {
        let error = client
            .create_pull_request(&cloud_origin(), &request)
            .await
            .unwrap_err();
        assert_eq!(error.code, ToolErrorCode::FORGE_REQUEST_INVALID);
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn preflight_checks_repository_access_before_push() {
    let (server, client) =
        test_client(basic_credentials(), 16 * 1024, Duration::from_secs(5)).await;
    let expected_auth = format!("Basic {}", BASE64.encode("acme:app-password"));
    Mock::given(method("GET"))
        .and(path("/2.0/repositories/acme/widgets"))
        .and(header("authorization", expected_auth.as_str()))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "full_name": "acme/widgets"
        })))
        .expect(1)
        .mount(&server)
        .await;

    let preflight = client.preflight(&cloud_origin()).await.unwrap();
    assert_eq!(preflight.provider, ForgeProviderKind::BitbucketCloud);
    assert_eq!(preflight.repository.as_deref(), Some("acme/widgets"));
    assert_eq!(preflight.auth, "basic");
    assert!(preflight.detail.contains("credentials accepted"));
}

#[tokio::test]
async fn preflight_maps_missing_auth_and_repository_access() {
    let (server, client) =
        test_client(basic_credentials(), 16 * 1024, Duration::from_secs(5)).await;
    Mock::given(method("GET"))
        .and(path("/2.0/repositories/acme/widgets"))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({
            "error": {"message": "Invalid credentials"}
        })))
        .mount(&server)
        .await;
    let error = client.preflight(&cloud_origin()).await.unwrap_err();
    assert_eq!(error.code, ToolErrorCode::FORGE_AUTH_FAILED);
    assert!(!error.retryable);

    let (server, client) =
        test_client(basic_credentials(), 16 * 1024, Duration::from_secs(5)).await;
    Mock::given(method("GET"))
        .and(path("/2.0/repositories/acme/widgets"))
        .respond_with(ResponseTemplate::new(404).set_body_json(json!({
            "error": {"message": "Repository not found"}
        })))
        .mount(&server)
        .await;
    let error = client.preflight(&cloud_origin()).await.unwrap_err();
    assert_eq!(error.code, ToolErrorCode::FORGE_REPO_NOT_FOUND);
}

#[tokio::test]
async fn maps_http_statuses_to_typed_forge_errors() {
    let cases = [
        (400, ToolErrorCode::FORGE_REQUEST_REJECTED, false),
        (401, ToolErrorCode::FORGE_AUTH_FAILED, false),
        (403, ToolErrorCode::FORGE_PERMISSION_DENIED, false),
        (404, ToolErrorCode::FORGE_REPO_NOT_FOUND, false),
        (409, ToolErrorCode::FORGE_CONFLICT, false),
        (422, ToolErrorCode::FORGE_REQUEST_REJECTED, false),
        (429, ToolErrorCode::FORGE_RATE_LIMITED, true),
        (500, ToolErrorCode::FORGE_SERVICE_UNAVAILABLE, false),
        (503, ToolErrorCode::FORGE_SERVICE_UNAVAILABLE, false),
    ];
    for (status, code, retryable) in cases {
        let (server, client) =
            test_client(basic_credentials(), 16 * 1024, Duration::from_secs(5)).await;
        let mut response = ResponseTemplate::new(status).set_body_json(json!({
            "type": "error",
            "error": {"message": format!("provider detail for {status}")}
        }));
        if status == 429 {
            response = response.insert_header("Retry-After", "30");
        }
        Mock::given(method("POST"))
            .and(path("/2.0/repositories/acme/widgets/pullrequests"))
            .respond_with(response)
            .mount(&server)
            .await;

        let error = client
            .create_pull_request(&cloud_origin(), &request())
            .await
            .unwrap_err();
        assert_eq!(error.code, code, "HTTP {status}: {error}");
        assert_eq!(error.retryable, retryable, "HTTP {status}: {error}");
        assert!(
            error.message.contains("HTTP"),
            "HTTP {status} message: {error}"
        );
        if status == 429 {
            assert!(
                error
                    .evidence
                    .as_deref()
                    .is_some_and(|evidence| evidence.contains("retry_after_secs=30")),
                "{error:?}"
            );
        }
    }
}

#[tokio::test]
async fn mutating_server_error_is_not_auto_retryable() {
    let (server, client) =
        test_client(basic_credentials(), 16 * 1024, Duration::from_secs(5)).await;
    Mock::given(method("POST"))
        .and(path("/2.0/repositories/acme/widgets/pullrequests"))
        .respond_with(ResponseTemplate::new(503).set_body_json(json!({
            "error": {"message": "service down"}
        })))
        .mount(&server)
        .await;
    let error = client
        .create_pull_request(&cloud_origin(), &request())
        .await
        .unwrap_err();
    assert_eq!(error.code, ToolErrorCode::FORGE_SERVICE_UNAVAILABLE);
    assert!(!error.retryable);
    assert!(error.message.contains("may have succeeded"), "{error}");
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn preflight_server_error_is_retryable() {
    let (server, client) =
        test_client(basic_credentials(), 16 * 1024, Duration::from_secs(5)).await;
    Mock::given(method("GET"))
        .and(path("/2.0/repositories/acme/widgets"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let error = client.preflight(&cloud_origin()).await.unwrap_err();
    assert_eq!(error.code, ToolErrorCode::FORGE_SERVICE_UNAVAILABLE);
    assert!(error.retryable);
}

#[tokio::test]
async fn follows_same_origin_redirects() {
    let (server, client) =
        test_client(basic_credentials(), 16 * 1024, Duration::from_secs(5)).await;
    Mock::given(method("GET"))
        .and(path("/2.0/repositories/acme/widgets"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("Location", format!("{}/redirected", server.uri())),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/redirected"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"full_name": "acme/widgets"})),
        )
        .mount(&server)
        .await;
    let preflight = client.preflight(&cloud_origin()).await.unwrap();
    assert_eq!(preflight.repository.as_deref(), Some("acme/widgets"));
}

#[tokio::test]
async fn refuses_cross_origin_redirects() {
    let (server, client) =
        test_client(basic_credentials(), 16 * 1024, Duration::from_secs(5)).await;
    Mock::given(method("GET"))
        .and(path("/2.0/repositories/acme/widgets"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("Location", "https://evil.example/steal-credentials"),
        )
        .mount(&server)
        .await;
    let error = client.preflight(&cloud_origin()).await.unwrap_err();
    assert_eq!(error.code, ToolErrorCode::FORGE_REDIRECT_REFUSED);
    assert!(error.message.contains("another origin"), "{error}");
}

#[tokio::test]
async fn bounds_response_size() {
    let (server, client) = test_client(basic_credentials(), 64, Duration::from_secs(5)).await;
    Mock::given(method("GET"))
        .and(path("/2.0/repositories/acme/widgets"))
        .respond_with(ResponseTemplate::new(200).set_body_string("x".repeat(1024)))
        .mount(&server)
        .await;
    let error = client.preflight(&cloud_origin()).await.unwrap_err();
    assert_eq!(error.code, ToolErrorCode::FORGE_RESPONSE_TOO_LARGE);
}

#[tokio::test]
async fn maps_timeout_without_claiming_the_request_was_not_sent() {
    let (server, client) =
        test_client(basic_credentials(), 16 * 1024, Duration::from_millis(40)).await;
    Mock::given(method("POST"))
        .and(path("/2.0/repositories/acme/widgets/pullrequests"))
        .respond_with(
            ResponseTemplate::new(201)
                .set_delay(Duration::from_millis(300))
                .set_body_json(pull_request_response(&server, 11)),
        )
        .mount(&server)
        .await;
    let error = client
        .create_pull_request(&cloud_origin(), &request())
        .await
        .unwrap_err();
    assert_eq!(error.code, ToolErrorCode::FORGE_TIMEOUT);
    assert!(!error.retryable);
    assert!(
        error.message.contains("may have reached the server"),
        "{error}"
    );
}

#[tokio::test]
async fn upstream_error_text_is_bounded_and_redacted() {
    let secret = "ATATT3xFfGF0superSecretToken123456";
    let (server, client) =
        test_client(basic_credentials(), 16 * 1024, Duration::from_secs(5)).await;
    Mock::given(method("POST"))
        .and(path("/2.0/repositories/acme/widgets/pullrequests"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "type": "error",
            "error": {
                "message": format!("bad token {secret}"),
                "detail": "authorization: Bearer another-secret-value"
            }
        })))
        .mount(&server)
        .await;
    let error = client
        .create_pull_request(&cloud_origin(), &request())
        .await
        .unwrap_err();
    assert_eq!(error.code, ToolErrorCode::FORGE_REQUEST_REJECTED);
    let rendered = error.to_string();
    assert!(!rendered.contains(secret), "{rendered}");
    assert!(!rendered.contains("another-secret-value"), "{rendered}");
    assert!(rendered.contains("[redacted"), "{rendered}");
    assert!(error.message.chars().count() <= MAX_ERROR_MESSAGE_CHARS);
}

#[tokio::test]
async fn invalid_error_body_still_maps_the_status() {
    let (server, client) =
        test_client(basic_credentials(), 16 * 1024, Duration::from_secs(5)).await;
    Mock::given(method("GET"))
        .and(path("/2.0/repositories/acme/widgets"))
        .respond_with(ResponseTemplate::new(403).set_body_string("<html>forbidden</html>"))
        .mount(&server)
        .await;
    let error = client.preflight(&cloud_origin()).await.unwrap_err();
    assert_eq!(error.code, ToolErrorCode::FORGE_PERMISSION_DENIED);
    assert!(!error.message.contains("<html>"), "{error}");
}

#[test]
fn invalid_client_configuration_fails_closed() {
    let error =
        BitbucketCloudConfig::for_test("file:///tmp/api", "https://bitbucket.org").unwrap_err();
    assert_eq!(error.code, ToolErrorCode::FORGE_CONFIG_INVALID);

    let error =
        BitbucketCloudConfig::for_test("https://api.bitbucket.org/2.0", "ftp://bitbucket.org")
            .unwrap_err();
    assert_eq!(error.code, ToolErrorCode::FORGE_CONFIG_INVALID);

    let config =
        BitbucketCloudConfig::for_test("https://api.bitbucket.org/2.0", "https://bitbucket.org")
            .unwrap();
    let config = config
        .with_timeout(Duration::from_millis(1))
        .with_max_response_bytes(0);
    assert_eq!(config.timeout(), Duration::from_millis(1));
    assert_eq!(config.max_response_bytes(), 1);
}

#[test]
fn command_availability_does_not_spawn_a_process() {
    assert!(command_available("/bin/sh"));
    assert!(!command_available("/definitely/not/a/command"));
    assert!(!command_available(""));
    assert_eq!(display_command("/tmp/fake-gh"), "fake-gh");
}

#[test]
fn provider_snapshots_cover_all_transports() {
    let snapshots = provider_snapshots();
    assert_eq!(snapshots.len(), 4);
    let bitbucket = snapshots
        .iter()
        .find(|snapshot| snapshot.provider == ForgeProviderKind::BitbucketCloud)
        .unwrap();
    assert!(bitbucket.supported);
    assert!(bitbucket.command.is_none());
    assert_eq!(bitbucket.provider.transport(), "rest");
    let github = snapshots
        .iter()
        .find(|snapshot| snapshot.provider == ForgeProviderKind::GitHub)
        .unwrap();
    assert_eq!(github.provider.transport(), "cli");
    assert!(github.auth_configured.is_none());
}

#[test]
fn every_forge_error_code_is_cataloged_with_a_hint() {
    let codes = [
        ToolErrorCode::FORGE_UNSUPPORTED_PROVIDER,
        ToolErrorCode::FORGE_ORIGIN_UNSUPPORTED,
        ToolErrorCode::FORGE_SERVER_UNSUPPORTED,
        ToolErrorCode::FORGE_AUTH_MISSING,
        ToolErrorCode::FORGE_AUTH_CONFLICT,
        ToolErrorCode::FORGE_AUTH_FAILED,
        ToolErrorCode::FORGE_PERMISSION_DENIED,
        ToolErrorCode::FORGE_REPO_NOT_FOUND,
        ToolErrorCode::FORGE_CONFLICT,
        ToolErrorCode::FORGE_RATE_LIMITED,
        ToolErrorCode::FORGE_SERVICE_UNAVAILABLE,
        ToolErrorCode::FORGE_TIMEOUT,
        ToolErrorCode::FORGE_NETWORK_FAILED,
        ToolErrorCode::FORGE_RESPONSE_INVALID,
        ToolErrorCode::FORGE_RESPONSE_TOO_LARGE,
        ToolErrorCode::FORGE_REDIRECT_REFUSED,
        ToolErrorCode::FORGE_REQUEST_REJECTED,
        ToolErrorCode::FORGE_REQUEST_INVALID,
        ToolErrorCode::FORGE_CLI_UNAVAILABLE,
        ToolErrorCode::FORGE_CONFIG_INVALID,
    ];
    for code in codes {
        assert!(code.is_known(), "{code} is missing");
        assert_eq!(code.category(), "forge");
        assert!(code.default_hint().len() >= 20);
    }
}

#[test]
fn forge_failure_contract_and_data_are_redacted() {
    let secret = "ghp_abcdefghijklmnop";
    let error = ForgeError::new(
        ToolErrorCode::FORGE_AUTH_FAILED,
        format!("token {secret} rejected"),
    )
    .with_provider(ForgeProviderKind::BitbucketCloud)
    .with_evidence(format!("token={secret}"));
    let failure = error.to_tool_failure();
    assert_eq!(failure.code, ToolErrorCode::FORGE_AUTH_FAILED);
    assert!(!failure.message.contains(secret));
    assert!(!failure.render().contains(secret));
    let data = error.data();
    assert_eq!(data["code"], "FORGE_AUTH_FAILED");
    assert_eq!(data["provider"], "bitbucket");
    assert!(!value_contains_secret(&data, secret));
}

#[test]
fn parses_github_enterprise_and_nested_gitlab_origins() {
    let origin = parse_origin("git@github.example.com:acme/widgets.git").unwrap();
    assert_eq!(origin.provider, ForgeProviderKind::GitHub);
    assert_eq!(origin.host, "github.example.com");
    assert_eq!(origin.repository_slug(), "acme/widgets");

    let origin = parse_origin("https://gitlab.example.com/group/subgroup/repo.git").unwrap();
    assert_eq!(origin.provider, ForgeProviderKind::GitLab);
    assert_eq!(origin.owner, "group/subgroup");
    assert_eq!(origin.repo, "repo");
    assert_eq!(origin.repository_slug(), "group/subgroup/repo");

    let origin = parse_origin("ssh://git@gitlab.example.com:22/team/repo.git").unwrap();
    assert_eq!(origin.provider, ForgeProviderKind::GitLab);

    let error = parse_origin("https://gitlab.example.com/group").unwrap_err();
    assert_eq!(error.code, ToolErrorCode::FORGE_ORIGIN_UNSUPPORTED);
}

#[test]
fn inspect_origin_reports_github_enterprise() {
    let inspection = inspect_origin("https://github.example.com/acme/widgets.git");
    assert!(inspection.supported);
    assert_eq!(inspection.provider, Some(ForgeProviderKind::GitHub));
    assert_eq!(inspection.host.as_deref(), Some("github.example.com"));
    assert_eq!(inspection.repository.as_deref(), Some("acme/widgets"));
}

#[test]
fn parse_origin_trims_surrounding_whitespace() {
    let origin = parse_origin(
        "  https://bitbucket.org/acme/widgets.git
",
    )
    .unwrap();
    assert_eq!(origin.repository_slug(), "acme/widgets");
    let origin = parse_origin("  git@bitbucket.org:acme/widgets.git  ").unwrap();
    assert_eq!(origin.repository_slug(), "acme/widgets");
}

#[test]
fn request_validation_accepts_boundary_values() {
    let title = "t".repeat(MAX_TITLE_CHARS);
    let description = "d".repeat(MAX_DESCRIPTION_CHARS);
    let branch = "b".repeat(MAX_BRANCH_CHARS);
    let request = ForgeChangeRequest::new(title, description, branch, "main");
    request.validate().unwrap();

    let error = ForgeChangeRequest::new("t".repeat(MAX_TITLE_CHARS + 1), "", "feature", "main")
        .validate()
        .unwrap_err();
    assert_eq!(error.code, ToolErrorCode::FORGE_REQUEST_INVALID);

    let error = ForgeChangeRequest::new(
        "title",
        "d".repeat(MAX_DESCRIPTION_CHARS + 1),
        "feature",
        "main",
    )
    .validate()
    .unwrap_err();
    assert_eq!(error.code, ToolErrorCode::FORGE_REQUEST_INVALID);

    let error = ForgeChangeRequest::new("title", "", "b".repeat(MAX_BRANCH_CHARS + 1), "main")
        .validate()
        .unwrap_err();
    assert_eq!(error.code, ToolErrorCode::FORGE_REQUEST_INVALID);

    let error = ForgeChangeRequest::new("title", "nul\0inside", "feature", "main")
        .validate()
        .unwrap_err();
    assert_eq!(error.code, ToolErrorCode::FORGE_REQUEST_INVALID);
}

#[test]
fn credentials_reject_an_oversized_token() {
    let token = "a".repeat(4097);
    let error = credentials(&[("BITBUCKET_TOKEN", token.as_str())]).unwrap_err();
    assert_eq!(error.code, ToolErrorCode::FORGE_AUTH_MISSING);
    assert!(error.message.contains("4096"), "{error}");
}

#[test]
fn bitbucket_target_requires_a_parsed_origin() {
    let target = ForgeTarget {
        provider: ForgeProviderKind::BitbucketCloud,
        origin: None,
        selected_by: ForgeSelectionSource::Explicit,
    };
    let error = target.require_origin().unwrap_err();
    assert_eq!(error.code, ToolErrorCode::FORGE_ORIGIN_UNSUPPORTED);
    assert_eq!(error.provider, Some(ForgeProviderKind::BitbucketCloud));
}

#[test]
fn status_text_sanitizer_redacts_and_truncates() {
    let secret = "ghp_abcdefghijklmnop";
    let text = sanitize_status_text(&format!("token={secret} {}", "x".repeat(100)), 40);
    assert!(!text.contains(secret));
    assert!(text.chars().count() <= 40);
    assert_eq!(sanitize_status_text("line\nbreak", 40), "line\nbreak");
}

#[test]
fn value_contains_secret_walks_nested_structures() {
    let value = json!({
        "nested": {"array": ["safe", {"token": "sentinel-value"}]},
        "count": 2
    });
    assert!(value_contains_secret(&value, "sentinel-value"));
    assert!(!value_contains_secret(&value, "not-present"));
    assert!(!value_contains_secret(&value, ""));
}

#[tokio::test]
async fn rate_limit_hint_names_the_retry_window() {
    let (server, client) =
        test_client(basic_credentials(), 16 * 1024, Duration::from_secs(5)).await;
    Mock::given(method("POST"))
        .and(path("/2.0/repositories/acme/widgets/pullrequests"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("Retry-After", "12")
                .set_body_json(json!({"error": {"message": "slow down"}})),
        )
        .mount(&server)
        .await;
    let error = client
        .create_pull_request(&cloud_origin(), &request())
        .await
        .unwrap_err();
    assert_eq!(error.code, ToolErrorCode::FORGE_RATE_LIMITED);
    assert!(error.retryable);
    assert!(error.hint.contains("12 second"), "{error:?}");
    assert!(error.message.contains("slow down"), "{error}");
}

#[tokio::test]
async fn create_pull_request_accepts_a_200_response() {
    let (server, client) =
        test_client(basic_credentials(), 16 * 1024, Duration::from_secs(5)).await;
    Mock::given(method("POST"))
        .and(path("/2.0/repositories/acme/widgets/pullrequests"))
        .respond_with(ResponseTemplate::new(200).set_body_json(pull_request_response(&server, 12)))
        .mount(&server)
        .await;
    let change = client
        .create_pull_request(&cloud_origin(), &request())
        .await
        .unwrap();
    assert_eq!(change.id, Some(12));
}

#[test]
fn forged_origin_labels_do_not_expose_userinfo() {
    let origin = parse_origin("https://user:password@bitbucket.org/acme/widgets.git").unwrap();
    assert_eq!(origin.repository_slug(), "acme/widgets");
    assert_eq!(origin.web_url(), "https://bitbucket.org/acme/widgets");
    assert!(!origin.web_url().contains("password"));
}
