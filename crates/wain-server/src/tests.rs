//! API tests. Each runs against its own freshly migrated database, which
//! `#[sqlx::test]` creates from `DATABASE_URL` (see `scripts/dev-db.sh`).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::header::{
    ACCESS_CONTROL_ALLOW_CREDENTIALS, ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_ORIGIN,
    ACCESS_CONTROL_REQUEST_HEADERS, ACCESS_CONTROL_REQUEST_METHOD, AUTHORIZATION, CONTENT_TYPE,
    COOKIE, HOST, ORIGIN, SET_COOKIE,
};
use axum::http::{Request, StatusCode};
use base64::Engine;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;
use wain_core::{Length, Project, StyleKind, UnitSystem};

use crate::billing::{Billing, CheckoutRequest, Pack, Payments};
use crate::mail::{BoxFuture, Mailer};
use crate::render::{Picture, RenderError, RenderInput, Renderer};
use crate::suggest::{RawSuggestion, RawSuggestions, SuggestError, SuggestInput, Suggester};
use crate::{AppState, Settings, app, credits};

const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F'];

/// Records what would have been emailed.
#[derive(Default)]
struct Outbox(Mutex<Vec<(String, String)>>);

impl Mailer for Outbox {
    fn send_code<'a>(&'a self, email: &'a str, code: &'a str) -> BoxFuture<'a, Result<(), String>> {
        self.0
            .lock()
            .unwrap()
            .push((email.to_owned(), code.to_owned()));
        Box::pin(async { Ok(()) })
    }
}

/// What a [`FakeSuggester`] answers with.
type Answer = fn() -> Result<RawSuggestions, SuggestError>;

/// Answers every request the same way and remembers what it was asked.
struct FakeSuggester {
    answer: Answer,
    calls: AtomicUsize,
    last_brief: Mutex<String>,
}

impl FakeSuggester {
    fn new(answer: Answer) -> Arc<FakeSuggester> {
        Arc::new(FakeSuggester {
            answer,
            calls: AtomicUsize::new(0),
            last_brief: Mutex::default(),
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl Suggester for FakeSuggester {
    fn suggest<'a>(
        &'a self,
        input: &'a SuggestInput,
    ) -> BoxFuture<'a, Result<RawSuggestions, SuggestError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        *self.last_brief.lock().unwrap() = input.brief.clone();
        assert_eq!(input.media_type, "image/jpeg");
        Box::pin(async { (self.answer)() })
    }
}

fn suggestion(style: StyleKind, height_mm: f64) -> RawSuggestion {
    RawSuggestion {
        title: "A title".into(),
        rationale: "A reason.".into(),
        style,
        height_mm,
        target_spacing_mm: 400.0,
        member_width_mm: 65.0,
        rail_width_mm: 90.0,
    }
}

fn good_answer() -> Result<RawSuggestions, SuggestError> {
    Ok(RawSuggestions {
        observations: "A plain wall with a low sill.".into(),
        suggestions: vec![
            suggestion(StyleKind::BoardAndBatten, 1370.0),
            // Taller than the ceiling: the engine cannot build it.
            suggestion(StyleKind::ShakerPanel, 5000.0),
            suggestion(StyleKind::PictureFrame, 900.0),
        ],
    })
}

struct Harness {
    app: Router,
    db: PgPool,
    outbox: Arc<Outbox>,
}

fn harness(db: PgPool, dev: bool, suggester: Option<Arc<dyn Suggester>>) -> Harness {
    build(db, dev, suggester, None, None)
}

/// A harness with an image model for renderings, or none.
fn studio(db: PgPool, renderer: Option<Arc<dyn Renderer>>) -> Harness {
    build(db, false, None, renderer, None)
}

const WEBHOOK_SECRET: &[u8] = b"whsec_test_secret";

/// Stands in for Stripe: hands back a fixed checkout URL and remembers where
/// each checkout was told to send the browser afterwards.
#[derive(Clone, Default)]
struct RecordingPayments(Arc<Mutex<Vec<String>>>);

impl Payments for RecordingPayments {
    fn create_checkout<'a>(
        &'a self,
        request: &'a CheckoutRequest<'a>,
    ) -> BoxFuture<'a, Result<String, String>> {
        self.0.lock().unwrap().push(format!(
            "{} {} {} -> {}",
            request.email, request.pack.id, request.pack.credits, request.success_url
        ));
        Box::pin(async { Ok("https://checkout.test/session".to_owned()) })
    }
}

/// A harness that sells one 25-credit pack.
fn shop(db: PgPool) -> (Harness, RecordingPayments) {
    let payments = RecordingPayments::default();
    let billing = Billing {
        packs: vec![Pack {
            id: "price_25".into(),
            credits: 25,
            amount: 500,
            currency: "usd".into(),
        }],
        payments: Box::new(payments.clone()),
        webhook_secret: WEBHOOK_SECRET.to_vec(),
    };
    (
        build(db, false, None, None, Some(Arc::new(billing))),
        payments,
    )
}

fn build(
    db: PgPool,
    dev: bool,
    suggester: Option<Arc<dyn Suggester>>,
    renderer: Option<Arc<dyn Renderer>>,
    billing: Option<Arc<Billing>>,
) -> Harness {
    let outbox = Arc::new(Outbox::default());
    let state = AppState {
        db: db.clone(),
        settings: Arc::new(Settings {
            secret: b"a test secret that is long enough".to_vec(),
            dev,
            app_origins: crate::config::parse_origins(crate::config::DEFAULT_APP_ORIGINS),
        }),
        mailer: outbox.clone(),
        suggester,
        renderer,
        billing,
    };
    Harness {
        app: app(state),
        db,
        outbox,
    }
}

struct Reply {
    status: StatusCode,
    cookie: Option<String>,
    body: Value,
}

impl Harness {
    async fn send(&self, request: Request<Body>) -> Reply {
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let cookie = response
            .headers()
            .get(SET_COOKIE)
            .map(|value| value.to_str().unwrap().to_owned());
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Reply {
            status,
            cookie,
            body,
        }
    }

    async fn post(&self, path: &str, body: Value, session: Option<&str>) -> Reply {
        let mut request = Request::post(format!("/api/v1{path}"))
            .header(HOST, "app.test")
            .header(ORIGIN, "https://app.test")
            .header(CONTENT_TYPE, "application/json");
        if let Some(session) = session {
            request = request.header(COOKIE, session);
        }
        self.send(request.body(Body::from(body.to_string())).unwrap())
            .await
    }

    async fn get(&self, path: &str, session: Option<&str>) -> Reply {
        let mut request = Request::get(format!("/api/v1{path}")).header(HOST, "app.test");
        if let Some(session) = session {
            request = request.header(COOKIE, session);
        }
        self.send(request.body(Body::empty()).unwrap()).await
    }

    /// Signs in and returns the `Cookie` header value for the session.
    async fn sign_in(&self, email: &str) -> String {
        let started = self
            .post("/auth/start", json!({ "email": email }), None)
            .await;
        assert_eq!(started.status, StatusCode::OK, "{}", started.body);
        let code = self.outbox.0.lock().unwrap().last().unwrap().1.clone();
        let verified = self
            .post(
                "/auth/verify",
                json!({ "challenge_id": started.body["challenge_id"], "code": code }),
                None,
            )
            .await;
        assert_eq!(verified.status, StatusCode::OK, "{}", verified.body);
        let cookie = verified.cookie.expect("a session cookie");
        cookie.split(';').next().unwrap().to_owned()
    }

    async fn credits(&self, session: &str) -> i64 {
        self.get("/me", Some(session)).await.body["credits"]
            .as_i64()
            .unwrap()
    }

    /// Delivers a webhook signed as Stripe would sign it now.
    async fn webhook(&self, event: &Value) -> Reply {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let body = event.to_string();
        let signature = crate::billing::tests::sign(WEBHOOK_SECRET, body.as_bytes(), now);
        self.webhook_signed(body, &signature).await
    }

    async fn webhook_signed(&self, body: String, signature: &str) -> Reply {
        // Stripe is not a browser: no Origin and no cookie.
        let request = Request::post("/api/v1/billing/webhook")
            .header(HOST, "app.test")
            .header(CONTENT_TYPE, "application/json")
            .header("stripe-signature", signature)
            .body(Body::from(body))
            .unwrap();
        self.send(request).await
    }

    async fn suggest(&self, project: &Project, image: &[u8], session: Option<&str>) -> Reply {
        let project = serde_json::to_string(project).unwrap();
        let parts = [
            ("project", None, project.as_bytes()),
            ("wall", None, b"0".as_slice()),
            ("image", Some("wall.jpg"), image),
        ];
        self.upload("/suggestions", &parts, session).await
    }

    /// Asks for a rendering of wall `wall`. `sketch` can be left out, to
    /// see that it is required.
    async fn render(
        &self,
        project: &Project,
        wall: &str,
        photo: &[u8],
        sketch: Option<&[u8]>,
        session: Option<&str>,
    ) -> Reply {
        let project = serde_json::to_string(project).unwrap();
        let mut parts = vec![
            ("project", None, project.as_bytes()),
            ("wall", None, wall.as_bytes()),
            ("photo", Some("wall.jpg"), photo),
        ];
        if let Some(sketch) = sketch {
            parts.push(("sketch", Some("sketch.jpg"), sketch));
        }
        self.upload("/renderings", &parts, session).await
    }

    /// Posts a multipart form of `(name, file name, content)` parts.
    async fn upload(
        &self,
        path: &str,
        parts: &[(&str, Option<&str>, &[u8])],
        session: Option<&str>,
    ) -> Reply {
        let boundary = "wain-test-boundary";
        let mut body = Vec::new();
        for (name, filename, content) in parts {
            let file = filename
                .map(|f| format!("; filename=\"{f}\""))
                .unwrap_or_default();
            body.extend(
                format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"{file}\r\n\r\n"
                )
                .into_bytes(),
            );
            body.extend(*content);
            body.extend(b"\r\n");
        }
        body.extend(format!("--{boundary}--\r\n").into_bytes());

        let mut request = Request::post(format!("/api/v1{path}"))
            .header(HOST, "app.test")
            .header(ORIGIN, "https://app.test")
            .header(
                CONTENT_TYPE,
                format!("multipart/form-data; boundary={boundary}"),
            );
        if let Some(session) = session {
            request = request.header(COOKIE, session);
        }
        self.send(request.body(Body::from(body)).unwrap()).await
    }
}

fn project() -> Project {
    Project::starter(UnitSystem::Imperial)
}

// ---- Sign-in ----------------------------------------------------------------

#[sqlx::test]
async fn signing_in_creates_an_account_with_starting_credits(db: PgPool) {
    let h = harness(db, false, None);
    assert_eq!(h.get("/me", None).await.status, StatusCode::UNAUTHORIZED);

    let session = h.sign_in("Ada@Example.com").await;
    let me = h.get("/me", Some(&session)).await;
    assert_eq!(me.status, StatusCode::OK);
    assert_eq!(
        me.body,
        json!({ "email": "ada@example.com", "credits": credits::SIGNUP_GRANT })
    );
    assert_eq!(h.outbox.0.lock().unwrap()[0].0, "ada@example.com");

    // Signing in again, however the address is typed, is the same account
    // and earns no second grant.
    let again = h.sign_in("  ada@EXAMPLE.com ").await;
    assert_ne!(again, session);
    assert_eq!(h.credits(&again).await, i64::from(credits::SIGNUP_GRANT));
    let users: i64 = sqlx::query_scalar("select count(*) from users")
        .fetch_one(&h.db)
        .await
        .unwrap();
    assert_eq!(users, 1);
}

#[sqlx::test]
async fn production_mode_never_reveals_the_code_and_secures_the_cookie(db: PgPool) {
    let h = harness(db, false, None);
    let started = h
        .post("/auth/start", json!({ "email": "ada@example.com" }), None)
        .await;
    assert_eq!(started.body["dev_code"], Value::Null);

    let code = h.outbox.0.lock().unwrap()[0].1.clone();
    let verified = h
        .post(
            "/auth/verify",
            json!({ "challenge_id": started.body["challenge_id"], "code": code }),
            None,
        )
        .await;
    let cookie = verified.cookie.unwrap();
    for attribute in [
        "HttpOnly",
        "SameSite=Lax",
        "Secure",
        "Path=/",
        "Max-Age=2592000",
    ] {
        assert!(cookie.contains(attribute), "{cookie} lacks {attribute}");
    }
    // Only a hash of the token is stored.
    let token = cookie
        .split(';')
        .next()
        .unwrap()
        .split_once('=')
        .unwrap()
        .1
        .to_owned();
    let stored: Vec<u8> = sqlx::query_scalar("select token_hash from sessions")
        .fetch_one(&h.db)
        .await
        .unwrap();
    assert_ne!(stored, token.as_bytes());
    assert_eq!(stored.len(), 32);
}

#[sqlx::test]
async fn development_mode_returns_the_code_for_local_sign_in(db: PgPool) {
    let h = harness(db, true, None);
    let started = h
        .post("/auth/start", json!({ "email": "ada@example.com" }), None)
        .await;
    let code = started.body["dev_code"].as_str().unwrap().to_owned();
    assert_eq!(code, h.outbox.0.lock().unwrap()[0].1);
    let verified = h
        .post(
            "/auth/verify",
            json!({ "challenge_id": started.body["challenge_id"], "code": code }),
            None,
        )
        .await;
    assert_eq!(verified.status, StatusCode::OK);
    assert!(!verified.cookie.unwrap().contains("Secure"));
}

#[sqlx::test]
async fn a_wrong_code_fails_and_guesses_are_limited(db: PgPool) {
    let h = harness(db, false, None);
    let started = h
        .post("/auth/start", json!({ "email": "ada@example.com" }), None)
        .await;
    let challenge = started.body["challenge_id"].clone();
    let code = h.outbox.0.lock().unwrap()[0].1.clone();
    let wrong = if code == "000000" { "000001" } else { "000000" };

    for _ in 0..5 {
        let reply = h
            .post(
                "/auth/verify",
                json!({ "challenge_id": challenge, "code": wrong }),
                None,
            )
            .await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
        assert!(reply.cookie.is_none());
    }
    // After five misses even the right code no longer works.
    let reply = h
        .post(
            "/auth/verify",
            json!({ "challenge_id": challenge, "code": code }),
            None,
        )
        .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    let users: i64 = sqlx::query_scalar("select count(*) from users")
        .fetch_one(&h.db)
        .await
        .unwrap();
    assert_eq!(users, 0);
}

#[sqlx::test]
async fn a_code_works_once_and_not_after_it_expires(db: PgPool) {
    let h = harness(db, false, None);
    let verify = |challenge: Value, code: String| {
        h.post(
            "/auth/verify",
            json!({ "challenge_id": challenge, "code": code }),
            None,
        )
    };

    let first = h
        .post("/auth/start", json!({ "email": "ada@example.com" }), None)
        .await;
    let code = h.outbox.0.lock().unwrap()[0].1.clone();
    let challenge = first.body["challenge_id"].clone();
    assert_eq!(
        verify(challenge.clone(), code.clone()).await.status,
        StatusCode::OK
    );
    assert_eq!(
        verify(challenge, code).await.status,
        StatusCode::BAD_REQUEST
    );

    let second = h
        .post("/auth/start", json!({ "email": "ada@example.com" }), None)
        .await;
    let code = h.outbox.0.lock().unwrap()[1].1.clone();
    sqlx::query("update login_challenges set expires_at = now() - interval '1 second' where consumed_at is null")
        .execute(&h.db)
        .await
        .unwrap();
    assert_eq!(
        verify(second.body["challenge_id"].clone(), code)
            .await
            .status,
        StatusCode::BAD_REQUEST
    );

    // A code is no use with someone else's challenge id.
    let third = h
        .post("/auth/start", json!({ "email": "ada@example.com" }), None)
        .await;
    assert_eq!(third.status, StatusCode::OK);
    let code = h.outbox.0.lock().unwrap()[2].1.clone();
    assert_eq!(
        verify(json!(Uuid::new_v4()), code).await.status,
        StatusCode::BAD_REQUEST
    );
}

#[sqlx::test]
async fn codes_are_rate_limited_per_address_and_bad_addresses_rejected(db: PgPool) {
    let h = harness(db, false, None);
    for _ in 0..5 {
        let reply = h
            .post("/auth/start", json!({ "email": "ada@example.com" }), None)
            .await;
        assert_eq!(reply.status, StatusCode::OK);
    }
    let reply = h
        .post("/auth/start", json!({ "email": "ada@example.com" }), None)
        .await;
    assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(reply.body["error"], "too_many_requests");
    // Someone else is unaffected.
    let other = h
        .post("/auth/start", json!({ "email": "grace@example.com" }), None)
        .await;
    assert_eq!(other.status, StatusCode::OK);

    let bad = h
        .post("/auth/start", json!({ "email": "not an email" }), None)
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    let malformed = h.post("/auth/start", json!({ "address": "x" }), None).await;
    assert_eq!(malformed.status, StatusCode::BAD_REQUEST);
    assert_eq!(malformed.body["error"], "bad_request");
}

#[sqlx::test]
async fn signing_out_ends_the_session(db: PgPool) {
    let h = harness(db, false, None);
    let session = h.sign_in("ada@example.com").await;
    assert_eq!(h.get("/me", Some(&session)).await.status, StatusCode::OK);

    let out = h.post("/auth/signout", json!({}), Some(&session)).await;
    assert_eq!(out.status, StatusCode::OK);
    assert!(out.cookie.unwrap().contains("Max-Age=0"));
    assert_eq!(
        h.get("/me", Some(&session)).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        h.get("/me", Some("wain_session=made-up")).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[sqlx::test]
async fn an_expired_session_is_not_accepted(db: PgPool) {
    let h = harness(db, false, None);
    let session = h.sign_in("ada@example.com").await;
    sqlx::query("update sessions set expires_at = now() - interval '1 second'")
        .execute(&h.db)
        .await
        .unwrap();
    assert_eq!(
        h.get("/me", Some(&session)).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[sqlx::test]
async fn posts_from_another_site_are_refused(db: PgPool) {
    let h = harness(db, false, None);
    let request = |origin: Option<&str>| {
        let mut request = Request::post("/api/v1/auth/start")
            .header(HOST, "app.test:443")
            .header(CONTENT_TYPE, "application/json");
        if let Some(origin) = origin {
            request = request.header(ORIGIN, origin);
        }
        request
            .body(Body::from(
                json!({ "email": "ada@example.com" }).to_string(),
            ))
            .unwrap()
    };

    let foreign = h.send(request(Some("https://evil.example"))).await;
    assert_eq!(foreign.status, StatusCode::FORBIDDEN);
    assert_eq!(foreign.body["error"], "forbidden");
    assert_eq!(
        h.send(request(Some("null"))).await.status,
        StatusCode::FORBIDDEN
    );

    // The same host on any port or scheme is the app itself, and a client
    // that sends no Origin (a script) is not a browser being tricked.
    assert_eq!(
        h.send(request(Some("https://APP.test"))).await.status,
        StatusCode::OK
    );
    assert_eq!(
        h.send(request(Some("http://app.test:5173"))).await.status,
        StatusCode::OK
    );
    assert_eq!(h.send(request(None)).await.status, StatusCode::OK);
}

// ---- Credits ----------------------------------------------------------------

/// What the mobile apps do: sign in from the web view's own origin, asking
/// to hold the session token themselves.
async fn app_request(
    h: &Harness,
    origin: &str,
    path: &str,
    body: Option<Value>,
    headers: &[(axum::http::HeaderName, &str)],
) -> Reply {
    let mut request = match &body {
        Some(_) => Request::post(format!("/api/v1{path}")).header(CONTENT_TYPE, "application/json"),
        None => Request::get(format!("/api/v1{path}")),
    }
    .header(HOST, "api.test")
    .header(ORIGIN, origin);
    for (name, value) in headers {
        request = request.header(name, *value);
    }
    let body = body.map_or_else(Body::empty, |body| Body::from(body.to_string()));
    h.send(request.body(body).unwrap()).await
}

#[sqlx::test(migrator = "crate::MIGRATIONS")]
async fn the_mobile_apps_sign_in_with_a_token_instead_of_a_cookie(db: PgPool) {
    let h = harness(db, false, None);
    for origin in ["capacitor://localhost", "https://localhost"] {
        let email = format!("ada+{}@example.com", origin.len());
        let started = app_request(
            &h,
            origin,
            "/auth/start",
            Some(json!({ "email": email })),
            &[],
        )
        .await;
        assert_eq!(started.status, StatusCode::OK, "{}", started.body);
        let code = h.outbox.0.lock().unwrap().last().unwrap().1.clone();
        let verified = app_request(
            &h,
            origin,
            "/auth/verify",
            Some(json!({
                "challenge_id": started.body["challenge_id"],
                "code": code,
                "session": "token"
            })),
            &[],
        )
        .await;
        assert_eq!(verified.status, StatusCode::OK, "{}", verified.body);
        assert_eq!(verified.body["email"], email);
        assert_eq!(verified.cookie, None, "a token session sets no cookie");
        let token = verified.body["token"].as_str().expect("a token").to_owned();
        let bearer = format!("Bearer {token}");

        // The token is the session, on reads and on writes.
        let me = app_request(&h, origin, "/me", None, &[(AUTHORIZATION, &bearer)]).await;
        assert_eq!(me.status, StatusCode::OK);
        assert_eq!(me.body["email"], email);
        let anonymous = app_request(&h, origin, "/me", None, &[]).await;
        assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);

        let signed_out = app_request(
            &h,
            origin,
            "/auth/signout",
            Some(json!({})),
            &[(AUTHORIZATION, &bearer)],
        )
        .await;
        assert_eq!(signed_out.status, StatusCode::OK);
        let after = app_request(&h, origin, "/me", None, &[(AUTHORIZATION, &bearer)]).await;
        assert_eq!(after.status, StatusCode::UNAUTHORIZED);
    }
}

#[sqlx::test(migrator = "crate::MIGRATIONS")]
async fn a_browser_never_gets_its_token_and_an_app_origin_cannot_use_a_cookie(db: PgPool) {
    let h = harness(db, false, None);

    // The ordinary browser sign-in: a cookie, and no token in the reply.
    let started = h
        .post("/auth/start", json!({ "email": "ada@example.com" }), None)
        .await;
    let code = h.outbox.0.lock().unwrap().last().unwrap().1.clone();
    let verified = h
        .post(
            "/auth/verify",
            json!({ "challenge_id": started.body["challenge_id"], "code": code }),
            None,
        )
        .await;
    assert_eq!(verified.status, StatusCode::OK);
    assert_eq!(verified.body["email"], "ada@example.com");
    assert!(verified.body.get("token").is_none(), "{}", verified.body);
    let cookie = verified.cookie.expect("a session cookie");
    let cookie = cookie.split(';').next().unwrap();

    // A page on an app origin that somehow carried that cookie is refused:
    // those origins may only act with a token.
    let with_cookie = app_request(
        &h,
        "https://localhost",
        "/auth/signout",
        Some(json!({})),
        &[(COOKIE, cookie)],
    )
    .await;
    assert_eq!(with_cookie.status, StatusCode::FORBIDDEN);
    assert_eq!(h.get("/me", Some(cookie)).await.status, StatusCode::OK);

    // And an origin that is not an app's is refused outright.
    let foreign = app_request(
        &h,
        "capacitor://elsewhere",
        "/auth/start",
        Some(json!({ "email": "ada@example.com" })),
        &[],
    )
    .await;
    assert_eq!(foreign.status, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "crate::MIGRATIONS")]
async fn only_the_app_origins_may_call_across_origins(db: PgPool) {
    let h = harness(db, false, None);
    let preflight = |origin: &str| {
        let request = Request::builder()
            .method("OPTIONS")
            .uri("/api/v1/suggestions")
            .header(HOST, "api.test")
            .header(ORIGIN, origin)
            .header(ACCESS_CONTROL_REQUEST_METHOD, "POST")
            .header(ACCESS_CONTROL_REQUEST_HEADERS, "authorization")
            .body(Body::empty())
            .unwrap();
        h.app.clone().oneshot(request)
    };

    for origin in ["capacitor://localhost", "https://localhost"] {
        let response = preflight(origin).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let headers = response.headers();
        assert_eq!(headers.get(ACCESS_CONTROL_ALLOW_ORIGIN).unwrap(), origin);
        let allowed = headers.get(ACCESS_CONTROL_ALLOW_HEADERS).unwrap();
        assert!(allowed.to_str().unwrap().contains("authorization"));
        // Cookies are never allowed across origins.
        assert!(headers.get(ACCESS_CONTROL_ALLOW_CREDENTIALS).is_none());
    }

    let response = preflight("https://evil.example").await.unwrap();
    assert!(
        response
            .headers()
            .get(ACCESS_CONTROL_ALLOW_ORIGIN)
            .is_none()
    );

    // An actual answer carries the header too, or the web view would hide it.
    let packs = app_request(&h, "capacitor://localhost", "/billing/packs", None, &[]).await;
    assert_eq!(packs.status, StatusCode::OK);
}

async fn user_id(db: &PgPool) -> Uuid {
    sqlx::query_scalar("select id from users")
        .fetch_one(db)
        .await
        .unwrap()
}

#[sqlx::test]
async fn credits_are_spent_refunded_and_never_overdrawn(db: PgPool) {
    let h = harness(db, false, None);
    h.sign_in("ada@example.com").await;
    let user = user_id(&h.db).await;
    let grant = credits::SIGNUP_GRANT;

    let spend = credits::spend(&h.db, user, 4, "test").await.unwrap();
    assert_eq!(credits::balance(&h.db, user).await.unwrap(), grant - 4);

    // Refunding twice gives the credits back once.
    credits::refund(&h.db, spend).await.unwrap();
    credits::refund(&h.db, spend).await.unwrap();
    assert_eq!(credits::balance(&h.db, user).await.unwrap(), grant);

    // More than the balance is refused and takes nothing.
    let too_much = credits::spend(&h.db, user, grant + 1, "test").await;
    assert!(matches!(
        too_much,
        Err(crate::error::ApiError::InsufficientCredits)
    ));
    assert_eq!(credits::balance(&h.db, user).await.unwrap(), grant);

    // A grant cannot be "refunded" into extra credits.
    let grant_entry: Uuid =
        sqlx::query_scalar("select id from credit_entries where reason = 'signup_grant'")
            .fetch_one(&h.db)
            .await
            .unwrap();
    credits::refund(&h.db, grant_entry).await.unwrap();
    assert_eq!(credits::balance(&h.db, user).await.unwrap(), grant);
}

#[sqlx::test]
async fn simultaneous_spends_cannot_share_the_last_credit(db: PgPool) {
    let h = harness(db, false, None);
    h.sign_in("ada@example.com").await;
    let user = user_id(&h.db).await;
    credits::spend(&h.db, user, credits::SIGNUP_GRANT - 1, "test")
        .await
        .unwrap();

    let attempts = (0..8).map(|_| {
        let db = h.db.clone();
        tokio::spawn(async move { credits::spend(&db, user, 1, "test").await.is_ok() })
    });
    let mut succeeded = 0;
    for attempt in attempts.collect::<Vec<_>>() {
        succeeded += usize::from(attempt.await.unwrap());
    }
    assert_eq!(succeeded, 1);
    assert_eq!(credits::balance(&h.db, user).await.unwrap(), 0);
}

// ---- Suggestions ------------------------------------------------------------

#[sqlx::test]
async fn suggestions_cost_a_credit_and_return_buildable_designs(db: PgPool) {
    let fake = FakeSuggester::new(good_answer);
    let h = harness(db, false, Some(fake.clone()));
    let session = h.sign_in("ada@example.com").await;

    let reply = h.suggest(&project(), JPEG, Some(&session)).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert_eq!(reply.body["observations"], "A plain wall with a low sill.");
    assert_eq!(
        reply.body["credits"],
        credits::SIGNUP_GRANT - credits::SUGGESTION_COST
    );

    // The suggestion taller than the ceiling was dropped; the rest are real
    // designs that plan cleanly on this project.
    let suggestions = reply.body["suggestions"].as_array().unwrap();
    let kinds: Vec<&str> = suggestions
        .iter()
        .map(|s| s["design"]["style"]["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["board_and_batten", "picture_frame"]);
    for suggestion in suggestions {
        let mut trial = project();
        trial.design = serde_json::from_value(suggestion["design"].clone()).unwrap();
        assert!(wain_core::plan(&trial).is_ok());
    }
    // 1370 mm is rounded to the nearest half inch for an imperial project.
    assert_eq!(
        suggestions[0]["design"]["style"]["height"],
        Length::inches(54).nm()
    );

    assert_eq!(fake.calls(), 1);
    assert!(fake.last_brief.lock().unwrap().contains("3658 mm wide"));
}

#[sqlx::test]
async fn a_failed_suggestion_is_refunded(db: PgPool) {
    let cases: [(Answer, &str); 3] = [
        (
            || Err(SuggestError::Failed("timeout".into())),
            "did not respond",
        ),
        (|| Err(SuggestError::Refused), "could not analyse"),
        (
            // Nothing the engine can build.
            || {
                Ok(RawSuggestions {
                    observations: String::new(),
                    suggestions: vec![suggestion(StyleKind::ShakerPanel, 5000.0)],
                })
            },
            "No workable designs",
        ),
    ];
    for (index, (answer, message)) in cases.into_iter().enumerate() {
        let fake = FakeSuggester::new(answer);
        let h = harness(db.clone(), false, Some(fake.clone()));
        let session = h.sign_in(&format!("user{index}@example.com")).await;

        let reply = h.suggest(&project(), JPEG, Some(&session)).await;
        assert_eq!(reply.status, StatusCode::BAD_GATEWAY);
        assert_eq!(reply.body["error"], "upstream");
        assert!(
            reply.body["message"].as_str().unwrap().contains(message),
            "{}",
            reply.body
        );
        assert_eq!(fake.calls(), 1);
        assert_eq!(h.credits(&session).await, i64::from(credits::SIGNUP_GRANT));
    }
}

#[sqlx::test]
async fn suggestions_are_refused_before_any_charge_or_ai_call(db: PgPool) {
    let fake = FakeSuggester::new(good_answer);
    let h = harness(db.clone(), false, Some(fake.clone()));

    // Not signed in.
    assert_eq!(
        h.suggest(&project(), JPEG, None).await.status,
        StatusCode::UNAUTHORIZED
    );

    let session = h.sign_in("ada@example.com").await;
    // Not an image, whatever it is called.
    let reply = h
        .suggest(&project(), b"<svg onload=alert(1)>", Some(&session))
        .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    // A project the engine rejects.
    let mut invalid = project();
    invalid.walls[0].width = Length::ZERO;
    let reply = h.suggest(&invalid, JPEG, Some(&session)).await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(reply.body["issues"][0]["path"], "walls[0].width");
    // A photo over the size limit.
    let mut huge = JPEG.to_vec();
    huge.resize(7 * 1024 * 1024, 0);
    assert_eq!(
        h.suggest(&project(), &huge, Some(&session)).await.status,
        StatusCode::BAD_REQUEST
    );

    // Out of credits.
    let user = user_id(&h.db).await;
    credits::spend(&h.db, user, credits::SIGNUP_GRANT, "test")
        .await
        .unwrap();
    let reply = h.suggest(&project(), JPEG, Some(&session)).await;
    assert_eq!(reply.status, StatusCode::PAYMENT_REQUIRED);
    assert_eq!(reply.body["error"], "insufficient_credits");

    assert_eq!(fake.calls(), 0);
    assert_eq!(h.credits(&session).await, 0);

    // And with no AI provider configured at all.
    let unconfigured = harness(db, false, None);
    let session = unconfigured.sign_in("grace@example.com").await;
    let reply = unconfigured.suggest(&project(), JPEG, Some(&session)).await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        unconfigured.credits(&session).await,
        i64::from(credits::SIGNUP_GRANT)
    );
}

// ---- Renderings -------------------------------------------------------------

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n and the rest of a picture";

/// What a [`FakeRenderer`] answers with.
type Painted = fn() -> Result<Picture, RenderError>;

/// The photo, the sketch and the brief a renderer was handed.
type Given = (Vec<u8>, Vec<u8>, String);

/// Answers every request the same way and remembers what it was given.
struct FakeRenderer {
    answer: Painted,
    calls: AtomicUsize,
    last: Mutex<Option<Given>>,
}

impl FakeRenderer {
    fn new(answer: Painted) -> Arc<FakeRenderer> {
        Arc::new(FakeRenderer {
            answer,
            calls: AtomicUsize::new(0),
            last: Mutex::default(),
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl Renderer for FakeRenderer {
    fn render<'a>(&'a self, input: &'a RenderInput) -> BoxFuture<'a, Result<Picture, RenderError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        *self.last.lock().unwrap() = Some((
            input.photo.bytes.clone(),
            input.sketch.bytes.clone(),
            input.brief.clone(),
        ));
        assert_eq!(input.photo.media_type, "image/jpeg");
        Box::pin(async { (self.answer)() })
    }
}

fn a_painting() -> Result<Picture, RenderError> {
    // The model says JPEG; the bytes say PNG. The bytes are believed.
    Ok(Picture {
        bytes: PNG.to_vec(),
        media_type: "image/jpeg",
    })
}

#[sqlx::test]
async fn a_rendering_costs_credits_and_returns_the_picture(db: PgPool) {
    let fake = FakeRenderer::new(a_painting);
    let h = studio(db, Some(fake.clone()));
    let session = h.sign_in("ada@example.com").await;

    let sketch = [JPEG, b" with trim drawn on"].concat();
    let reply = h
        .render(&project(), "0", JPEG, Some(&sketch), Some(&session))
        .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert_eq!(reply.body["media_type"], "image/png");
    let image = base64::engine::general_purpose::STANDARD
        .decode(reply.body["image"].as_str().unwrap())
        .unwrap();
    assert_eq!(image, PNG);
    assert_eq!(
        reply.body["credits"],
        credits::SIGNUP_GRANT - credits::RENDERING_COST
    );

    // The model got the photo, the sketch, and a brief that says what the
    // sketch shows, worked out here from the project itself.
    assert_eq!(fake.calls(), 1);
    let (photo, given_sketch, brief) = fake.last.lock().unwrap().clone().unwrap();
    assert_eq!(photo, JPEG);
    assert_eq!(given_sketch, sketch);
    assert!(brief.contains("board and batten"), "{brief}");
    assert!(brief.contains("10 flat vertical battens"), "{brief}");
    assert!(brief.contains("54\" above the floor"), "{brief}");
    assert!(brief.contains("The wall is 144\" wide"), "{brief}");
    assert!(brief.contains("which is white (#f7f5ef)"), "{brief}");
}

#[sqlx::test]
async fn the_brief_describes_whichever_style_the_design_uses(db: PgPool) {
    let fake = FakeRenderer::new(a_painting);
    let h = studio(db, Some(fake.clone()));
    let session = h.sign_in("ada@example.com").await;

    for (style, expected) in [
        (StyleKind::PictureFrame, "picture-frame wainscoting"),
        (StyleKind::ShakerPanel, "shaker panelling"),
    ] {
        let mut project = project();
        project.design = wain_core::Design::default_for(style, UnitSystem::Imperial);
        project.design.baseboard.existing = false;
        project.design.paint = wain_core::Paint::parse("#1f3a5f").unwrap();
        let reply = h
            .render(&project, "0", JPEG, Some(JPEG), Some(&session))
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
        let (_, _, brief) = fake.last.lock().unwrap().clone().unwrap();
        assert!(brief.contains(expected), "{brief}");
        assert!(brief.contains("A new baseboard"), "{brief}");
        assert!(brief.contains("which is dark blue (#1f3a5f)"), "{brief}");
        assert!(brief.contains("finish in dark blue"), "{brief}");
    }
}

#[sqlx::test]
async fn a_rendering_that_fails_is_refunded(db: PgPool) {
    let answers: [(Painted, &str); 3] = [
        (|| Err(RenderError::Refused), "could not make a picture"),
        (
            || Err(RenderError::Failed("timeout".into())),
            "did not respond",
        ),
        // Something came back, but it is not a picture.
        (
            || {
                Ok(Picture {
                    bytes: b"<html>".to_vec(),
                    media_type: "image/jpeg",
                })
            },
            "could not be made",
        ),
    ];
    for (index, (answer, message)) in answers.into_iter().enumerate() {
        let fake = FakeRenderer::new(answer);
        let h = studio(db.clone(), Some(fake.clone()));
        let session = h.sign_in(&format!("ada{index}@example.com")).await;

        let reply = h
            .render(&project(), "0", JPEG, Some(JPEG), Some(&session))
            .await;
        assert_eq!(reply.status, StatusCode::BAD_GATEWAY, "{}", reply.body);
        assert!(
            reply.body["message"].as_str().unwrap().contains(message),
            "{}",
            reply.body
        );
        assert_eq!(fake.calls(), 1);
        assert_eq!(
            h.credits(&session).await,
            i64::from(credits::SIGNUP_GRANT),
            "the charge was returned"
        );
    }
}

#[sqlx::test]
async fn renderings_are_refused_before_any_charge_or_ai_call(db: PgPool) {
    let fake = FakeRenderer::new(a_painting);
    let h = studio(db.clone(), Some(fake.clone()));

    // Not signed in.
    let reply = h.render(&project(), "0", JPEG, Some(JPEG), None).await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);

    let session = h.sign_in("ada@example.com").await;
    let ask = |project: Project, wall: &'static str, photo: &'static [u8], sketch| {
        let (h, session) = (&h, &session);
        async move { h.render(&project, wall, photo, sketch, Some(session)).await }
    };
    // Neither picture may be anything but an image, whatever it is called.
    let reply = ask(project(), "0", b"<svg onload=alert(1)>", Some(JPEG)).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    let reply = ask(project(), "0", JPEG, Some(b"not a picture")).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    // The sketch is required, and the wall must be one of the project's.
    let reply = ask(project(), "0", JPEG, None).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    let reply = ask(project(), "7", JPEG, Some(JPEG)).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    // A project the engine rejects.
    let mut invalid = project();
    invalid.walls[0].width = Length::ZERO;
    let reply = ask(invalid, "0", JPEG, Some(JPEG)).await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);

    // Too few credits for a rendering, though not quite none.
    let user = user_id(&h.db).await;
    let spare = credits::RENDERING_COST - 1;
    credits::spend(&h.db, user, credits::SIGNUP_GRANT - spare, "test")
        .await
        .unwrap();
    let reply = ask(project(), "0", JPEG, Some(JPEG)).await;
    assert_eq!(reply.status, StatusCode::PAYMENT_REQUIRED);
    assert_eq!(reply.body["error"], "insufficient_credits");

    assert_eq!(fake.calls(), 0);
    assert_eq!(h.credits(&session).await, i64::from(spare));

    // And with no image model configured at all.
    let unconfigured = studio(db, None);
    let session = unconfigured.sign_in("grace@example.com").await;
    let reply = unconfigured
        .render(&project(), "0", JPEG, Some(JPEG), Some(&session))
        .await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        unconfigured.credits(&session).await,
        i64::from(credits::SIGNUP_GRANT)
    );
}

#[sqlx::test]
async fn the_development_renderer_hands_the_sketch_back(db: PgPool) {
    let h = studio(db, Some(Arc::new(crate::render::CannedRenderer)));
    let session = h.sign_in("ada@example.com").await;
    let sketch = [JPEG, b" with trim drawn on"].concat();
    let reply = h
        .render(&project(), "0", JPEG, Some(&sketch), Some(&session))
        .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    let image = base64::engine::general_purpose::STANDARD
        .decode(reply.body["image"].as_str().unwrap())
        .unwrap();
    assert_eq!(image, sketch);
}

// ---- Billing ----------------------------------------------------------------

/// The event Stripe sends when a checkout finishes.
fn checkout_completed(session_id: &str, user: Uuid, payment_status: &str) -> Value {
    json!({
        "id": "evt_test",
        "type": "checkout.session.completed",
        "data": { "object": {
            "id": session_id,
            "payment_status": payment_status,
            "client_reference_id": user.to_string(),
            "metadata": { "credits": "25" },
            "amount_total": 500,
            "currency": "usd",
        } },
    })
}

#[sqlx::test]
async fn packs_are_listed_and_checkout_needs_an_account(db: PgPool) {
    // A server that does not sell credits says so with an empty list.
    let plain = harness(db.clone(), false, None);
    assert_eq!(
        plain.get("/billing/packs", None).await.body,
        json!({ "packs": [] })
    );
    let session = plain.sign_in("grace@example.com").await;
    let reply = plain
        .post(
            "/billing/checkout",
            json!({ "pack": "price_25" }),
            Some(&session),
        )
        .await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);

    let (h, payments) = shop(db);
    let listed = h.get("/billing/packs", None).await;
    assert_eq!(
        listed.body,
        json!({ "packs": [{ "id": "price_25", "credits": 25, "amount": 500, "currency": "usd" }] })
    );

    let reply = h
        .post("/billing/checkout", json!({ "pack": "price_25" }), None)
        .await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);

    let session = h.sign_in("ada@example.com").await;
    let reply = h
        .post(
            "/billing/checkout",
            json!({ "pack": "price_nope" }),
            Some(&session),
        )
        .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);

    let reply = h
        .post(
            "/billing/checkout",
            json!({ "pack": "price_25" }),
            Some(&session),
        )
        .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert_eq!(
        reply.body,
        json!({ "url": "https://checkout.test/session" })
    );
    // The browser comes back to the site it started from.
    assert_eq!(
        *payments.0.lock().unwrap(),
        ["ada@example.com price_25 25 -> https://app.test/account?purchase=success"]
    );
    // Starting a checkout grants nothing by itself.
    assert_eq!(h.credits(&session).await, i64::from(credits::SIGNUP_GRANT));
}

#[sqlx::test]
async fn a_paid_checkout_adds_the_credits_exactly_once(db: PgPool) {
    let (h, _) = shop(db);
    let session = h.sign_in("ada@example.com").await;
    let user = user_id(&h.db).await;
    let event = checkout_completed("cs_test_1", user, "paid");

    let reply = h.webhook(&event).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert_eq!(
        h.credits(&session).await,
        i64::from(credits::SIGNUP_GRANT) + 25
    );

    // Stripe delivers at least once; a repeat must not pay out again.
    assert_eq!(h.webhook(&event).await.status, StatusCode::OK);
    assert_eq!(
        h.credits(&session).await,
        i64::from(credits::SIGNUP_GRANT) + 25
    );

    // A second, separate purchase does.
    h.webhook(&checkout_completed("cs_test_2", user, "paid"))
        .await;
    assert_eq!(
        h.credits(&session).await,
        i64::from(credits::SIGNUP_GRANT) + 50
    );

    let recorded: (i32, i64, String) =
        sqlx::query_as("select credits, amount_total, currency from purchases where stripe_session_id = 'cs_test_1'")
            .fetch_one(&h.db)
            .await
            .unwrap();
    assert_eq!(recorded, (25, 500, "usd".to_owned()));
}

#[sqlx::test]
async fn credits_wait_until_the_payment_has_cleared(db: PgPool) {
    let (h, _) = shop(db);
    let session = h.sign_in("ada@example.com").await;
    let user = user_id(&h.db).await;

    // A bank debit completes checkout before the money arrives.
    let pending = checkout_completed("cs_slow", user, "unpaid");
    assert_eq!(h.webhook(&pending).await.status, StatusCode::OK);
    assert_eq!(h.credits(&session).await, i64::from(credits::SIGNUP_GRANT));

    let mut cleared = checkout_completed("cs_slow", user, "paid");
    cleared["type"] = json!("checkout.session.async_payment_succeeded");
    assert_eq!(h.webhook(&cleared).await.status, StatusCode::OK);
    assert_eq!(
        h.credits(&session).await,
        i64::from(credits::SIGNUP_GRANT) + 25
    );
}

#[sqlx::test]
async fn unsigned_or_unusable_webhooks_grant_nothing(db: PgPool) {
    let (h, _) = shop(db);
    let session = h.sign_in("ada@example.com").await;
    let user = user_id(&h.db).await;
    let event = checkout_completed("cs_forged", user, "paid");
    let unchanged = i64::from(credits::SIGNUP_GRANT);

    // No signature, a made-up one, and one made with the wrong secret.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let wrong_secret =
        crate::billing::tests::sign(b"whsec_other", event.to_string().as_bytes(), now);
    for signature in ["", "t=1,v1=00", wrong_secret.as_str()] {
        let reply = h.webhook_signed(event.to_string(), signature).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{signature:?}");
    }
    // A real signature replayed long after it was made.
    let stale =
        crate::billing::tests::sign(WEBHOOK_SECRET, event.to_string().as_bytes(), now - 3600);
    assert_eq!(
        h.webhook_signed(event.to_string(), &stale).await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(h.credits(&session).await, unchanged);

    // Properly signed, but nothing we can act on. These are acknowledged so
    // Stripe stops retrying, and change nothing.
    let mut other_type = event.clone();
    other_type["type"] = json!("customer.created");
    let unknown_user = checkout_completed("cs_stranger", Uuid::new_v4(), "paid");
    let mut no_credits = checkout_completed("cs_blank", user, "paid");
    no_credits["data"]["object"]["metadata"] = json!({});
    for odd in [other_type, unknown_user, no_credits] {
        assert_eq!(h.webhook(&odd).await.status, StatusCode::OK, "{odd}");
    }
    assert_eq!(h.credits(&session).await, unchanged);
    let purchases: i64 = sqlx::query_scalar("select count(*) from purchases")
        .fetch_one(&h.db)
        .await
        .unwrap();
    assert_eq!(purchases, 0);
}

// ---- Plan -------------------------------------------------------------------

#[sqlx::test]
async fn the_plan_endpoint_needs_no_account(db: PgPool) {
    let h = harness(db, false, None);
    let health = h
        .send(Request::get("/healthz").body(Body::empty()).unwrap())
        .await;
    assert_eq!(health.status, StatusCode::OK);

    let planned = h
        .post("/plan", serde_json::to_value(project()).unwrap(), None)
        .await;
    assert_eq!(planned.status, StatusCode::OK);
    assert_eq!(planned.body["cut_list"][0]["kind"], "batten");
    assert_eq!(planned.body["cut_list"][0]["quantity"], 10);

    let mut invalid = project();
    invalid.walls[0].width = Length::ZERO;
    let rejected = h
        .post("/plan", serde_json::to_value(invalid).unwrap(), None)
        .await;
    assert_eq!(rejected.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(rejected.body["error"], "invalid_project");
    assert_eq!(rejected.body["issues"][0]["path"], "walls[0].width");

    let malformed = h.post("/plan", json!({ "name": 1 }), None).await;
    assert_eq!(malformed.status, StatusCode::BAD_REQUEST);
    assert_eq!(malformed.body["error"], "bad_request");
}
