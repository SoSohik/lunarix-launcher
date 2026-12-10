//! Supabase email authentication and fresh, fail-closed subscription checks.
//!
//! One manager must own a cache path. All authenticated operations (including
//! refresh, RPC and logout) hold one async mutex through token rotation and disk
//! persistence. Never serialize internal sessions or return tokens to callers.
//! `AccountView.subscription` is display-only; call `require_active` immediately
//! before **each** protected action. There is no offline entitlement cache.
use anyhow::{anyhow, Result};
use chrono::{DateTime, Utc};
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::sync::Mutex;

// Copied mechanically from core/cloud_configs.py; only the public anon role.
pub(crate) const SUPABASE_URL: &str = "https://bgbglvqfrfswopxukdga.supabase.co";
pub(crate) const SUPABASE_ANON_KEY: &str = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJpc3MiOiJzdXBhYmFzZSIsInJlZiI6ImJnYmdsdnFmcmZzd29weHVrZGdhIiwicm9sZSI6ImFub24iLCJpYXQiOjE3OTQ2MDEzNjQsImV4cCI6MjExMDE3NzM2NH0.rbIiDPtOzyYtt8ytX2BGJJOX8-Ds1Yy-tEMTvF9SsEk";
pub(crate) const DEFAULT_SITE_URL: &str = "https://sosohik.github.io/lunarix-site/";
const CACHE_SCHEMA: &str = "supabase-auth-v1";
const RETRY_MESSAGE: &str =
    "Не вдалося перевірити підписку. Перевірте інтернет і натисніть «Повторити».";
const CREDENTIALS_MESSAGE: &str =
    "Перевірте email і пароль або увійдіть знову. Якщо реєструвались — підтвердьте пошту.";
const CACHE_MESSAGE: &str = "Сесію не збережено. Перевірте права папки лаунчера й повторіть вхід.";
const CLEAR_MESSAGE: &str = "Сесію не видалено. Перевірте права папки лаунчера й повторіть вихід.";
const DUPLICATE_MESSAGE: &str = "акаунт уже існує";

/// Public account data only. `subscription` is not an authorization grant.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AccountView {
    pub username: String,
    pub email: String,
    pub id: String,
    pub subscription: Option<Value>,
    /// Active ban from `public.my_active_ban()`; display + play gate.
    #[serde(default)]
    pub ban: Option<BanInfo>,
    /// `my_2fa_state()` (design/auth-flow.md §3). `satisfied=false` blocks play.
    #[serde(default)]
    pub second_factor: SecondFactor,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SecondFactor {
    pub totp: bool,
    pub email: bool,
    pub satisfied: bool,
}

impl Default for SecondFactor {
    fn default() -> Self {
        Self {
            totp: false,
            email: false,
            satisfied: true,
        }
    }
}

pub const SECOND_FACTOR_MESSAGE: &str = "Підтвердь вхід кодом двофакторного захисту.";
pub const EMAIL_NOT_CONFIRMED: &str =
    "Пошту не підтверджено. Введи 6-значний код із листа (можна надіслати ще раз).";

/// TOTP enrollment data shown in settings (QR as an SVG data URI + secret).
#[derive(Clone, Debug, Serialize)]
pub struct TotpEnrollment {
    pub factor_id: String,
    pub qr_code: String,
    pub secret: String,
}

/// Shared ban contract (lunarix-admin): `banned_until = NULL` means forever.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct BanInfo {
    pub reason: String,
    pub until: Option<String>,
    pub forever: bool,
}

pub const BAN_MESSAGE: &str = "Ваш акаунт заблоковано, зверніться в підтримку.";

/// Accepts a row object, a one-row array (setof) or null/empty (not banned).
/// Expired rows (`banned_until` in the past) are not a ban.
pub fn parse_ban(data: &Value, now: DateTime<Utc>) -> Option<BanInfo> {
    let row = match data {
        Value::Array(rows) => rows.iter().find(|r| r.is_object())?,
        Value::Object(_) => data,
        _ => return None,
    };
    if row.get("user_id").is_none()
        && row.get("reason").is_none()
        && row.get("banned_until").is_none()
    {
        return None;
    }
    let until = match row.get("banned_until") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => {
            let parsed = DateTime::parse_from_rfc3339(text)
                .map(|d| d.to_utc())
                .or_else(|_| {
                    chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f%#z")
                        .map(|d| d.and_utc())
                });
            match parsed {
                Ok(date) if date <= now => return None,
                _ => Some(text.clone()),
            }
        }
        Some(_) => None,
    };
    Some(BanInfo {
        reason: row
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("")
            .chars()
            .take(500)
            .collect(),
        forever: until.is_none(),
        until,
    })
}

/// `account` is present only if Supabase immediately issued a session.
/// Such a signup is memory-only; use login with remember=true to persist it.
/// Otherwise `confirmation_required` is true and the user must confirm email.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignupResult {
    pub account: Option<AccountView>,
    pub confirmation_required: bool,
    pub message: String,
}

#[derive(Deserialize)]
struct User {
    id: String,
    #[serde(default)]
    email: String,
    #[serde(default)]
    user_metadata: Value,
    #[serde(default)]
    factors: Vec<Value>,
}

impl User {
    fn verified_totp(&self) -> Option<String> {
        self.factors.iter().find_map(|f| {
            (f.get("factor_type").and_then(Value::as_str) == Some("totp")
                && f.get("status").and_then(Value::as_str) == Some("verified"))
            .then(|| f.get("id").and_then(Value::as_str).map(str::to_owned))
            .flatten()
        })
    }
}

/// `aal` claim of a Supabase access token (UI gating only; the server checks).
fn token_aal(token: &str) -> Option<String> {
    use base64::Engine;
    let payload = token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .ok()?;
    serde_json::from_slice::<Value>(&bytes)
        .ok()?
        .get("aal")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// Safe id for a URL path segment (factor ids are UUIDs).
fn path_id(id: &str) -> Result<&str> {
    if !id.is_empty()
        && id.len() <= 64
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        Ok(id)
    } else {
        Err(anyhow!(RETRY_MESSAGE))
    }
}

fn validate_code(code: &str) -> Result<String> {
    let code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    if code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()) {
        Ok(code)
    } else {
        Err(anyhow!("Введи 6-значний код."))
    }
}

#[derive(Deserialize)]
struct Session {
    access_token: String,
    refresh_token: String,
    user: User,
}

impl Session {
    fn parse(value: Value) -> Result<Self> {
        let session: Self =
            serde_json::from_value(value).map_err(|_| anyhow!(CREDENTIALS_MESSAGE))?;
        if session.access_token.trim().is_empty()
            || session.refresh_token.trim().is_empty()
            || session.user.id.trim().is_empty()
        {
            return Err(anyhow!(CREDENTIALS_MESSAGE));
        }
        Ok(session)
    }
}

#[derive(Default)]
struct State {
    session: Option<Session>,
    remember: bool,
    subscription: Option<Value>,
    ban: Option<BanInfo>,
    second_factor: SecondFactor,
}

impl State {
    fn view(&self) -> Result<AccountView> {
        let user = &self
            .session
            .as_ref()
            .ok_or_else(|| anyhow!(CREDENTIALS_MESSAGE))?
            .user;
        let username = user
            .user_metadata
            .get("username")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .unwrap_or("Player");
        Ok(AccountView {
            username: username.into(),
            email: user.email.clone(),
            id: user.id.clone(),
            subscription: self.subscription.clone(),
            ban: self.ban.clone(),
            second_factor: self.second_factor.clone(),
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CachedSession {
    schema: String,
    refresh_token: String,
}

/// A single process-local owner for the given refresh-token cache.
pub struct AuthManager {
    session_path: PathBuf,
    client: Option<Client>,
    base_url: String,
    anon_key: String,
    site_url: String,
    state: Mutex<State>,
    /// Ask `my_active_ban()` after sign-in/restore/refresh and before play.
    ban_check: bool,
}

struct RequestError {
    status: Option<StatusCode>,
    duplicate: bool,
    code: String,
}

impl RequestError {
    fn message(&self, signup: bool) -> &'static str {
        if signup && self.duplicate {
            DUPLICATE_MESSAGE
        } else if self.code == "email_not_confirmed" {
            EMAIL_NOT_CONFIRMED
        } else if matches!(self.code.as_str(), "otp_expired" | "invalid_otp") {
            "Код неправильний або застарів. Надішли новий."
        } else if self.code == "mfa_verification_failed" {
            "Код неправильний. Спробуй ще раз."
        } else {
            match self.status.map(|s| s.as_u16()) {
                Some(400 | 401 | 403 | 422) => CREDENTIALS_MESSAGE,
                Some(429) => "Забагато спроб. Спробуйте пізніше.",
                _ => RETRY_MESSAGE,
            }
        }
    }
}

impl AuthManager {
    /// Friendship actions always hold the session lock and send its JWT.
    /// Only an explicit HTTP 401 can trigger one rotation/retry; never replay
    /// an uncertain write after a timeout, 5xx or malformed server response.
    pub async fn social_rpc(&self, action: crate::social_contract::Action) -> Result<Value> {
        use crate::social_contract::{failure, RPC_PATH};
        let payload = action.payload()?;
        let mut state = self.state.lock().await;
        let token = Self::token(&state).map_err(|_| failure("not_authenticated"))?;
        let mut response = self.request(RPC_PATH, &payload, Some(&token), None).await;
        if matches!(&response, Err(e) if e.status == Some(StatusCode::UNAUTHORIZED)) {
            self.rotate_locked(&mut state)
                .await
                .map_err(|_| failure("not_authenticated"))?;
            let token = Self::token(&state).map_err(|_| failure("not_authenticated"))?;
            response = self.request(RPC_PATH, &payload, Some(&token), None).await;
        }
        let data = response.map_err(|e| {
            if e.status == Some(StatusCode::NOT_FOUND)
                || matches!(e.code.as_str(), "PGRST202" | "42883")
            {
                failure("backend_pending")
            } else if e.status == Some(StatusCode::UNAUTHORIZED) {
                failure("not_authenticated")
            } else {
                failure("generic")
            }
        })?;
        action.validate(&data)?;
        Ok(data)
    }

    /// Content queue shares the social lock and exact 401-only rotation policy.
    /// No raw tokens escape and uncertain ACK writes are never replayed.
    pub async fn content_rpc(&self, action: crate::content_sync::ContentAction) -> Result<Value> {
        let payload = action.payload();
        let path = "/rest/v1/rpc/content_sync";
        let mut state = self.state.lock().await;
        let token = Self::token(&state).map_err(|_| anyhow!("not_authenticated"))?;
        let mut response = self.request(path, &payload, Some(&token), None).await;
        if matches!(&response, Err(e) if e.status == Some(StatusCode::UNAUTHORIZED)) {
            self.rotate_locked(&mut state)
                .await
                .map_err(|_| anyhow!("not_authenticated"))?;
            let token = Self::token(&state).map_err(|_| anyhow!("not_authenticated"))?;
            response = self.request(path, &payload, Some(&token), None).await;
        }
        let data = response.map_err(|_| anyhow!("content_unavailable"))?;
        anyhow::ensure!(
            data.is_object() && data.get("error").is_none(),
            "content_rejected"
        );
        if let crate::content_sync::ContentAction::Ack { .. } = action {
            anyhow::ensure!(
                data.get("ok").and_then(Value::as_bool) == Some(true),
                "content_ack_rejected"
            );
        }
        Ok(data)
    }

    pub fn new(session_path: PathBuf) -> Self {
        Self {
            session_path,
            // No redirects: do not forward a user's token to a different host.
            client: Client::builder()
                .timeout(Duration::from_secs(15))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .ok(),
            base_url: SUPABASE_URL.trim_end_matches('/').into(),
            anon_key: SUPABASE_ANON_KEY.into(),
            site_url: std::env::var("SITE_URL").unwrap_or_else(|_| DEFAULT_SITE_URL.into()),
            state: Mutex::new(State::default()),
            ban_check: true,
        }
    }

    /// Authenticate; inactive accounts are valid accounts. RPC failure leaves
    /// subscription=None, never a stale entitlement. Persistence failures error.
    pub async fn login(
        &self,
        email: String,
        password: String,
        remember: bool,
    ) -> Result<AccountView> {
        validate_email(&email)?;
        if password.is_empty() {
            return Err(anyhow!("Введіть email і пароль."));
        }
        let mut state = self.state.lock().await;
        let data = self
            .request(
                "/auth/v1/token?grant_type=password",
                &json!({"email": email.trim(), "password": password}),
                None,
                None,
            )
            .await
            .map_err(|e| anyhow!(e.message(false)))?;
        let session = Session::parse(data)?;
        // Clear another account's cache before changing the in-memory account.
        clear_cache(&self.session_path)?;
        state.session = Some(session);
        state.remember = remember;
        state.subscription = None;
        self.persist(&mut state)?;
        // Signing in does not require buying a subscription or an available DB.
        self.check_locked(&mut state, false).await.ok();
        self.ban_locked(&mut state).await;
        self.second_factor_locked(&mut state).await;
        // A rotated token could not be saved during the RPC retry.
        self.persist(&mut state)?;
        state.view()
    }

    pub async fn signup(
        &self,
        email: String,
        password: String,
        username: String,
    ) -> Result<SignupResult> {
        validate_email(&email)?;
        let username = username.trim();
        if password.chars().count() < 6
            || !(3..=16).contains(&username.len())
            || !username
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_')
        {
            return Err(anyhow!(
                "Нікнейм: 3–16 латинських літер, цифр чи _. Пароль: від 6 символів."
            ));
        }
        let mut state = self.state.lock().await;
        let data = self
            .request(
                "/auth/v1/signup",
                &json!({"email": email.trim(), "password": password,
                    "data": {"username": username}}),
                None,
                None,
            )
            .await
            .map_err(|e| anyhow!(e.message(true)))?;
        let user = data.get("user").unwrap_or(&data);
        // GoTrue deliberately returns an obfuscated user for existing emails.
        if user
            .get("identities")
            .and_then(Value::as_array)
            .is_some_and(|identities| identities.is_empty())
        {
            return Err(anyhow!(DUPLICATE_MESSAGE));
        }
        // Accept both GoTrue's wire response and the wrapped SDK shape.
        let session_data = data
            .get("session")
            .filter(|value| value.is_object())
            .unwrap_or(&data);
        if session_data.get("access_token").is_some() {
            let session = Session::parse(session_data.clone())?;
            clear_cache(&self.session_path)?;
            state.session = Some(session);
            state.remember = false;
            state.subscription = None;
            self.check_locked(&mut state, false).await.ok();
            return Ok(SignupResult {
                account: Some(state.view()?),
                confirmation_required: false,
                message: "Акаунт створено.".into(),
            });
        }
        if user
            .get("id")
            .and_then(Value::as_str)
            .is_none_or(|id| id.trim().is_empty())
        {
            return Err(anyhow!(RETRY_MESSAGE));
        }
        Ok(SignupResult {
            account: None,
            confirmation_required: true,
            message: "Ми надіслали 6-значний код на пошту. Введи його, щоб підтвердити акаунт."
                .into(),
        })
    }

    /// Recovery deliberately returns no information about email existence.
    /// The configured SITE_URL is passed as GoTrue's redirect_to query argument.
    pub async fn recover(&self, email: String) -> Result<()> {
        validate_email(&email)?;
        let site = reqwest::Url::parse(&self.site_url).map_err(|_| anyhow!(RETRY_MESSAGE))?;
        if !matches!(site.scheme(), "https" | "http")
            || !site.username().is_empty()
            || site.password().is_some()
        {
            return Err(anyhow!(RETRY_MESSAGE));
        }
        self.request(
            "/auth/v1/recover",
            &json!({"email": email.trim()}),
            None,
            Some(&self.site_url),
        )
        .await
        .map_err(|e| anyhow!(e.message(false)))?;
        Ok(())
    }

    /// Invalid/legacy caches are removed without any network request.
    /// Network failures keep the refresh token for an explicit retry.
    pub async fn restore(&self) -> Result<Option<AccountView>> {
        let mut state = self.state.lock().await;
        if state.session.is_some() {
            self.check_locked(&mut state, false).await.ok();
            self.persist(&mut state)?;
            return state.view().map(Some);
        }
        let Some(cached) = load_cache(&self.session_path)? else {
            return Ok(None);
        };
        let data = self
            .request(
                "/auth/v1/token?grant_type=refresh_token",
                &json!({"refresh_token": cached.refresh_token}),
                None,
                None,
            )
            .await
            .map_err(|e| anyhow!(e.message(false)))?;
        state.session = Some(Session::parse(data)?);
        state.remember = true;
        state.subscription = None;
        // Rotation is durable even if the subsequent RPC fails or is cancelled.
        self.persist(&mut state)?;
        self.check_locked(&mut state, true).await.ok();
        self.ban_locked(&mut state).await;
        self.second_factor_locked(&mut state).await;
        self.persist(&mut state)?;
        state.view().map(Some)
    }

    /// Always rotates the refresh token, then fetches display subscription data.
    pub async fn refresh(&self) -> Result<AccountView> {
        let mut state = self.state.lock().await;
        self.rotate_locked(&mut state).await?;
        self.check_locked(&mut state, true).await.ok();
        self.ban_locked(&mut state).await;
        self.second_factor_locked(&mut state).await;
        self.persist(&mut state)?;
        state.view()
    }

    /// A fresh server RPC every time; one refresh/retry on an RPC failure.
    /// Malformed, expired or inconsistent active responses return an error.
    pub async fn my_subscription(&self) -> Result<Value> {
        let mut state = self.state.lock().await;
        self.check_locked(&mut state, false).await
    }

    /// Authorize a protected action with a fresh RPC, never with AccountView.
    pub async fn require_active(&self) -> Result<()> {
        let mut state = self.state.lock().await;
        let data = self.check_locked(&mut state, false).await?;
        self.ban_locked(&mut state).await;
        if state.ban.is_some() {
            return Err(anyhow!(BAN_MESSAGE));
        }
        self.second_factor_locked(&mut state).await;
        if !state.second_factor.satisfied {
            return Err(anyhow!(SECOND_FACTOR_MESSAGE));
        }
        if !subscription_active(&data) {
            return Err(anyhow!("Потрібна активна підписка."));
        }
        Ok(())
    }

    /// The signed-in Supabase nickname (no network, no tokens). Community
    /// features use it as the author so the UI cannot choose another identity.
    pub async fn signed_in_username(&self) -> Result<String> {
        let state = self.state.lock().await;
        if state.session.is_none() {
            return Err(anyhow!(
                "Увійди в акаунт Lunarix, щоб користуватися спільнотою."
            ));
        }
        Ok(state.view()?.username)
    }

    /// Public site address (cabinet) for the "open site" button.
    pub fn site_url(&self) -> &str {
        &self.site_url
    }

    /// Always clears memory/disk before attempting best-effort local revocation.
    /// A revocation error is returned but cannot bring the local session back.
    pub async fn logout(&self) -> Result<()> {
        let mut state = self.state.lock().await;
        let session = state.session.take();
        state.subscription = None;
        state.ban = None;
        state.second_factor = SecondFactor::default();
        state.remember = false;
        let local_result = clear_cache(&self.session_path);
        let revoke_result = if let Some(session) = session {
            self.request(
                "/auth/v1/logout?scope=local",
                &json!({}),
                Some(&session.access_token),
                None,
            )
            .await
            .map(|_| ())
            .map_err(|e| anyhow!(e.message(false)))
        } else {
            Ok(())
        };
        local_result?;
        revoke_result
    }

    /// `my_2fa_state()`; before that RPC is live, derive the TOTP part from
    /// the session (verified factor ⇒ needs `aal2`). Email 2FA needs the RPC.
    async fn second_factor_locked(&self, state: &mut State) {
        let Some(session) = state.session.as_ref() else {
            state.second_factor = SecondFactor::default();
            return;
        };
        let token = session.access_token.clone();
        let totp = session.user.verified_totp().is_some();
        let aal2 = token_aal(&token).as_deref() == Some("aal2");
        let local = SecondFactor {
            totp,
            email: false,
            satisfied: !totp || aal2,
        };
        if !self.ban_check {
            state.second_factor = local;
            return;
        }
        state.second_factor = match self
            .request("/rest/v1/rpc/my_2fa_state", &json!({}), Some(&token), None)
            .await
        {
            Ok(data) if data.get("satisfied").and_then(Value::as_bool).is_some() => SecondFactor {
                totp: data.get("totp").and_then(Value::as_bool).unwrap_or(totp),
                email: data.get("email").and_then(Value::as_bool).unwrap_or(false),
                satisfied: data
                    .get("satisfied")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            },
            _ => local,
        };
    }

    fn token(state: &State) -> Result<String> {
        Ok(state
            .session
            .as_ref()
            .ok_or_else(|| anyhow!(CREDENTIALS_MESSAGE))?
            .access_token
            .clone())
    }

    /// Replace the session after verify/MFA (keeps `remember`), then refresh
    /// subscription, ban and 2FA state.
    async fn adopt_session(&self, state: &mut State, data: Value) -> Result<AccountView> {
        let session = Session::parse(data)?;
        state.session = Some(session);
        state.subscription = None;
        self.persist(state)?;
        self.check_locked(state, true).await.ok();
        self.ban_locked(state).await;
        self.second_factor_locked(state).await;
        self.persist(state)?;
        state.view()
    }

    /// §1: confirm signup with the 6-digit email code (retry `signup` type).
    pub async fn verify_signup(
        &self,
        email: String,
        code: String,
        remember: bool,
    ) -> Result<AccountView> {
        validate_email(&email)?;
        let code = validate_code(&code)?;
        let mut state = self.state.lock().await;
        let mut result = self
            .request(
                "/auth/v1/verify",
                &json!({"type": "email", "email": email.trim(), "token": code}),
                None,
                None,
            )
            .await;
        if matches!(&result, Err(e) if e.status.is_some_and(|s| s.is_client_error())) {
            result = self
                .request(
                    "/auth/v1/verify",
                    &json!({"type": "signup", "email": email.trim(), "token": code}),
                    None,
                    None,
                )
                .await;
        }
        let data = result.map_err(|e| anyhow!(e.message(false)))?;
        clear_cache(&self.session_path)?;
        state.remember = remember;
        self.adopt_session(&mut state, data).await
    }

    /// Resend the signup code (UI enforces the 60 s cooldown).
    pub async fn resend_signup(&self, email: String) -> Result<()> {
        validate_email(&email)?;
        self.request(
            "/auth/v1/resend",
            &json!({"type": "signup", "email": email.trim()}),
            None,
            None,
        )
        .await
        .map(|_| ())
        .map_err(|e| anyhow!(e.message(false)))
    }

    /// §3a: login step with the authenticator app → aal2 session.
    pub async fn verify_totp(&self, code: String) -> Result<AccountView> {
        let code = validate_code(&code)?;
        let mut state = self.state.lock().await;
        let token = Self::token(&state)?;
        let factor = state
            .session
            .as_ref()
            .and_then(|s| s.user.verified_totp())
            .ok_or_else(|| anyhow!("Застосунок-автентифікатор не підключено."))?;
        let factor = path_id(&factor)?.to_owned();
        let data = self.totp_challenge_verify(&token, &factor, &code).await?;
        self.adopt_session(&mut state, data).await
    }

    async fn totp_challenge_verify(&self, token: &str, factor: &str, code: &str) -> Result<Value> {
        let challenge = self
            .request(
                &format!("/auth/v1/factors/{factor}/challenge"),
                &json!({}),
                Some(token),
                None,
            )
            .await
            .map_err(|e| anyhow!(e.message(false)))?;
        let challenge_id = challenge
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!(RETRY_MESSAGE))?;
        self.request(
            &format!("/auth/v1/factors/{factor}/verify"),
            &json!({"challenge_id": challenge_id, "code": code}),
            Some(token),
            None,
        )
        .await
        .map_err(|e| anyhow!(e.message(false)))
    }

    /// Settings: start TOTP enrollment (QR + secret).
    pub async fn enroll_totp(&self) -> Result<TotpEnrollment> {
        let state = self.state.lock().await;
        let token = Self::token(&state)?;
        let data = self
            .request(
                "/auth/v1/factors",
                &json!({"factor_type": "totp", "friendly_name": format!("Lunarix {}", uuid::Uuid::new_v4().simple().to_string().get(..6).unwrap_or(""))}),
                Some(&token),
                None,
            )
            .await
            .map_err(|e| anyhow!(e.message(false)))?;
        let text = |v: Option<&Value>| v.and_then(Value::as_str).unwrap_or("").to_owned();
        let enrollment = TotpEnrollment {
            factor_id: text(data.get("id")),
            qr_code: text(data.pointer("/totp/qr_code")),
            secret: text(data.pointer("/totp/secret")),
        };
        if enrollment.factor_id.is_empty() || !enrollment.qr_code.starts_with("data:image/svg+xml")
        {
            return Err(anyhow!(RETRY_MESSAGE));
        }
        Ok(enrollment)
    }

    /// Settings: confirm the new authenticator with its first code (→ aal2).
    pub async fn confirm_totp(&self, factor_id: String, code: String) -> Result<AccountView> {
        let code = validate_code(&code)?;
        let mut state = self.state.lock().await;
        let token = Self::token(&state)?;
        let factor = path_id(&factor_id)?.to_owned();
        let data = self.totp_challenge_verify(&token, &factor, &code).await?;
        self.adopt_session(&mut state, data).await
    }

    /// Settings: remove the authenticator (server requires an aal2 session).
    pub async fn disable_totp(&self) -> Result<AccountView> {
        let mut state = self.state.lock().await;
        let token = Self::token(&state)?;
        let factor = state
            .session
            .as_ref()
            .and_then(|s| s.user.verified_totp())
            .ok_or_else(|| anyhow!("Застосунок-автентифікатор не підключено."))?;
        let factor = path_id(&factor)?.to_owned();
        self.request_with(
            reqwest::Method::DELETE,
            &format!("/auth/v1/factors/{factor}"),
            &json!({}),
            Some(&token),
            None,
        )
        .await
        .map_err(|e| anyhow!(e.message(false)))?;
        self.rotate_locked(&mut state).await?;
        self.second_factor_locked(&mut state).await;
        self.persist(&mut state)?;
        state.view()
    }

    /// §3b: send the email login code (Edge Function `email-2fa`).
    pub async fn send_email_code(&self) -> Result<()> {
        let state = self.state.lock().await;
        let token = Self::token(&state)?;
        let data = self
            .request("/functions/v1/email-2fa", &json!({}), Some(&token), None)
            .await
            .map_err(|e| match e.code.as_str() {
                "rate_limited" => anyhow!("Код уже надіслано. Зачекай хвилину й спробуй ще раз."),
                "not_configured" => anyhow!("Код на пошту поки недоступний. Спробуй пізніше."),
                _ => anyhow!(e.message(false)),
            })?;
        match data.get("error").and_then(Value::as_str) {
            None => Ok(()),
            Some("rate_limited") => Err(anyhow!(
                "Код уже надіслано. Зачекай хвилину й спробуй ще раз."
            )),
            Some(_) => Err(anyhow!("Код на пошту поки недоступний. Спробуй пізніше.")),
        }
    }

    /// §3b: verify the email code for this session (`enable` from settings).
    pub async fn verify_email_code(&self, code: String, enable: bool) -> Result<AccountView> {
        let code = validate_code(&code)?;
        let mut state = self.state.lock().await;
        let token = Self::token(&state)?;
        let data = self
            .request(
                "/rest/v1/rpc/verify_email_2fa",
                &json!({"p_code": code, "p_enable": enable}),
                Some(&token),
                None,
            )
            .await
            .map_err(|e| anyhow!(e.message(false)))?;
        if let Some(error) = data.get("error").and_then(Value::as_str) {
            return Err(anyhow!(match error {
                "invalid_code" => "Код неправильний. Спробуй ще раз.",
                "expired" | "no_code" => "Код застарів. Надішли новий.",
                "too_many_attempts" => "Забагато спроб. Надішли новий код.",
                "totp_enabled" => "Спочатку вимкни застосунок-автентифікатор.",
                _ => RETRY_MESSAGE,
            }));
        }
        self.second_factor_locked(&mut state).await;
        state.view()
    }

    /// Settings: turn the email code off (server requires `satisfied`).
    pub async fn disable_email_code(&self) -> Result<AccountView> {
        let mut state = self.state.lock().await;
        let token = Self::token(&state)?;
        self.request(
            "/rest/v1/rpc/set_email_2fa",
            &json!({"p_enabled": false}),
            Some(&token),
            None,
        )
        .await
        .map_err(|e| anyhow!(e.message(false)))?;
        self.second_factor_locked(&mut state).await;
        state.view()
    }

    /// Fail open while the RPC is not live (404/missing function) or on a
    /// transport error: the subscription gate still fails closed. A ban row
    /// blocks play until a later check returns none.
    async fn ban_locked(&self, state: &mut State) {
        if !self.ban_check {
            return;
        }
        let Some(token) = state.session.as_ref().map(|s| s.access_token.clone()) else {
            state.ban = None;
            return;
        };
        match self
            .request("/rest/v1/rpc/my_active_ban", &json!({}), Some(&token), None)
            .await
        {
            Ok(data) => state.ban = parse_ban(&data, Utc::now()),
            Err(_) => state.ban = None,
        }
    }

    fn persist(&self, state: &mut State) -> Result<()> {
        if state.remember {
            if let Some(session) = &state.session {
                if save_cache(&self.session_path, &session.refresh_token).is_err() {
                    state.subscription = None;
                    return Err(anyhow!(CACHE_MESSAGE));
                }
            }
        }
        Ok(())
    }

    async fn rotate_locked(&self, state: &mut State) -> Result<()> {
        state.subscription = None;
        let session = state
            .session
            .as_ref()
            .ok_or_else(|| anyhow!(CREDENTIALS_MESSAGE))?;
        let data = self
            .request(
                "/auth/v1/token?grant_type=refresh_token",
                &json!({"refresh_token": session.refresh_token}),
                None,
                None,
            )
            .await
            .map_err(|e| anyhow!(e.message(false)))?;
        state.session = Some(Session::parse(data)?);
        self.persist(state)
    }

    async fn check_locked(&self, state: &mut State, already_refreshed: bool) -> Result<Value> {
        // Revoke the last display entitlement before any fallible work.
        state.subscription = None;
        self.persist(state)?;
        let token = &state
            .session
            .as_ref()
            .ok_or_else(|| anyhow!(CREDENTIALS_MESSAGE))?
            .access_token;
        let mut response = self
            .request(
                "/rest/v1/rpc/my_subscription",
                &json!({}),
                Some(token),
                None,
            )
            .await;
        // Mirror Python: any failed RPC may indicate an expired access token.
        if response.is_err() && !already_refreshed {
            self.rotate_locked(state).await?;
            let token = &state
                .session
                .as_ref()
                .expect("rotation sets session")
                .access_token;
            response = self
                .request(
                    "/rest/v1/rpc/my_subscription",
                    &json!({}),
                    Some(token),
                    None,
                )
                .await;
        }
        let data = response.map_err(|e| anyhow!(e.message(false)))?;
        if !valid_inactive(&data) && !subscription_active(&data) {
            return Err(anyhow!(RETRY_MESSAGE));
        }
        state.subscription = Some(data.clone());
        Ok(data)
    }

    async fn request(
        &self,
        path: &str,
        payload: &Value,
        access_token: Option<&str>,
        redirect_to: Option<&str>,
    ) -> std::result::Result<Value, RequestError> {
        self.request_with(
            reqwest::Method::POST,
            path,
            payload,
            access_token,
            redirect_to,
        )
        .await
    }

    async fn request_with(
        &self,
        method: reqwest::Method,
        path: &str,
        payload: &Value,
        access_token: Option<&str>,
        redirect_to: Option<&str>,
    ) -> std::result::Result<Value, RequestError> {
        let transport_error = || RequestError {
            status: None,
            duplicate: false,
            code: String::new(),
        };
        let client = self.client.as_ref().ok_or_else(transport_error)?;
        let mut request = client
            .request(method, format!("{}{}", self.base_url, path))
            .header("apikey", &self.anon_key)
            .bearer_auth(access_token.unwrap_or(&self.anon_key))
            .json(payload);
        if let Some(redirect_to) = redirect_to {
            request = request.query(&[("redirect_to", redirect_to)]);
        }
        // Never return reqwest errors, URLs, response bodies, credentials or PII.
        let response = request.send().await.map_err(|_| transport_error())?;
        let status = response.status();
        let bytes = response.bytes().await.map_err(|_| transport_error())?;
        let body: Value = if bytes.is_empty() {
            Value::Null // GoTrue logout/recover can return an empty 2xx body.
        } else {
            serde_json::from_slice(&bytes).unwrap_or(Value::Null)
        };
        if !status.is_success() {
            let code = body
                .get("error_code")
                .or_else(|| body.get("code"))
                .or_else(|| body.get("error"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
                .take(64)
                .collect();
            return Err(RequestError {
                status: Some(status),
                duplicate: duplicate_error(&body),
                code,
            });
        }
        Ok(body)
    }
}

fn validate_email(email: &str) -> Result<()> {
    if !email.trim().contains('@') || email.trim().is_empty() {
        return Err(anyhow!("Введіть email і пароль."));
    }
    Ok(())
}

fn duplicate_error(data: &Value) -> bool {
    let code = data
        .get("error_code")
        .or_else(|| data.get("code"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if matches!(
        code,
        "user_already_exists" | "email_exists" | "email_address_already_exists"
    ) {
        return true;
    }
    ["msg", "message", "error_description"]
        .iter()
        .filter_map(|field| data.get(*field).and_then(Value::as_str))
        .any(|message| {
            matches!(
                message.to_ascii_lowercase().trim(),
                "user already registered"
                    | "email already registered"
                    | "a user with this email address has already been registered"
            )
        })
}

fn has_error(data: &Value) -> bool {
    match data.get("error") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::String(value)) => !value.is_empty(),
        Some(Value::Number(value)) => value.as_f64() != Some(0.0),
        Some(Value::Array(value)) => !value.is_empty(),
        Some(Value::Object(value)) => !value.is_empty(),
        _ => true,
    }
}

fn valid_inactive(data: &Value) -> bool {
    data.is_object()
        && data.get("active") == Some(&Value::Bool(false))
        && data.get("days_left").and_then(Value::as_i64).is_some()
        && !has_error(data)
}

/// Mirrors Python's strict entitlement rules, including local expiry.
/// A bool/float days_left, naive date, unknown plan or error fails closed.
pub fn subscription_active(data: &Value) -> bool {
    subscription_active_at(data, Utc::now())
}

fn subscription_active_at(data: &Value, now: DateTime<Utc>) -> bool {
    if !data.is_object() || data.get("active") != Some(&Value::Bool(true)) || has_error(data) {
        return false;
    }
    let Some(days) = data.get("days_left").and_then(Value::as_i64) else {
        return false;
    };
    let plan = data.get("plan").and_then(Value::as_str);
    if days == -1 {
        return plan == Some("lifetime") && data.get("expires_at").is_none_or(Value::is_null);
    }
    if days <= 0 || !matches!(plan, Some("30d" | "90d" | "180d" | "365d")) {
        return false;
    }
    data.get("expires_at")
        .and_then(Value::as_str)
        .and_then(|expiry| DateTime::parse_from_rfc3339(expiry).ok())
        .is_some_and(|expiry| expiry > now)
}

pub fn subscription_label(data: &Value) -> String {
    if !subscription_active(data) {
        "Підписки немає".into()
    } else if data.get("days_left").and_then(Value::as_i64) == Some(-1) {
        "Назавжди".into()
    } else {
        format!("Лишилось {} дн.", data["days_left"])
    }
}

fn clear_cache(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(anyhow!(CLEAR_MESSAGE)),
    }
}

fn load_cache(path: &Path) -> Result<Option<CachedSession>> {
    let contents = match fs::read(path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => {
            clear_cache(path)?;
            return Ok(None);
        }
    };
    if let Ok(cache) = serde_json::from_slice::<CachedSession>(&contents) {
        if cache.schema == CACHE_SCHEMA && !cache.refresh_token.trim().is_empty() {
            return Ok(Some(cache));
        }
    }
    clear_cache(path)?;
    Ok(None)
}

fn save_cache(path: &Path, refresh_token: &str) -> Result<()> {
    let directory = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(directory).map_err(|_| anyhow!(CACHE_MESSAGE))?;
    let temp = directory.join(format!(".auth-{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| -> Result<()> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp)?;
        let data = CachedSession {
            schema: CACHE_SCHEMA.into(),
            refresh_token: refresh_token.into(),
        };
        let data = serde_json::to_vec(&data)?;
        file.write_all(&data)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
        return Err(anyhow!(CACHE_MESSAGE));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex as StdMutex};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        sync::Notify,
        task::JoinHandle,
    };

    const TOKEN_PATH: &str = "/auth/v1/token?grant_type=password";
    const REFRESH_PATH: &str = "/auth/v1/token?grant_type=refresh_token";
    const RPC_PATH: &str = "/rest/v1/rpc/my_subscription";

    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            let path =
                std::env::temp_dir().join(format!("lunarix-auth-test-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn cache(&self) -> PathBuf {
            self.0.join("session.json")
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn session(access: &str, refresh: &str) -> Value {
        json!({
            "access_token": access, "refresh_token": refresh,
            "user": {"id": "fixture-user-id", "email": "player@example.invalid",
                     "user_metadata": {"username": "Nightfox"},
                     "identities": [{"id": "fixture-identity"}]}
        })
    }
    fn active() -> Value {
        json!({"active":true, "plan":"30d", "days_left":12,
               "expires_at":"2099-01-01T00:00:00Z"})
    }
    fn lifetime() -> Value {
        json!({"active":true, "plan":"lifetime", "days_left":-1, "expires_at":null})
    }
    fn inactive() -> Value {
        json!({"active":false, "plan":null, "days_left":0, "expires_at":null})
    }

    struct Reply {
        path: String,
        status: u16,
        body: Option<Value>,
        entered: Option<Arc<Notify>>,
        release: Option<Arc<Notify>>,
    }
    impl Reply {
        fn ok(path: &str, body: Value) -> Self {
            Self {
                path: path.into(),
                status: 200,
                body: Some(body),
                entered: None,
                release: None,
            }
        }
        fn error(path: &str, status: u16, body: Value) -> Self {
            Self {
                status,
                ..Self::ok(path, body)
            }
        }
        fn empty(path: &str) -> Self {
            Self {
                body: None,
                status: 204,
                ..Self::ok(path, Value::Null)
            }
        }
    }
    #[derive(Clone)]
    struct Captured {
        headers: String,
        body: Value,
    }
    struct MockServer {
        url: String,
        requests: Arc<StdMutex<Vec<Captured>>>,
        task: JoinHandle<()>,
    }
    impl MockServer {
        async fn start(replies: Vec<Reply>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let requests = Arc::new(StdMutex::new(Vec::new()));
            let captured = requests.clone();
            let task = tokio::spawn(async move {
                for reply in replies {
                    let (mut stream, _) = listener.accept().await.unwrap();
                    let mut bytes = Vec::new();
                    let (header_end, content_length) = loop {
                        let mut chunk = [0; 4096];
                        let n = stream.read(&mut chunk).await.unwrap();
                        assert!(n > 0, "incomplete fixture request");
                        bytes.extend_from_slice(&chunk[..n]);
                        if let Some(pos) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                            let header = String::from_utf8_lossy(&bytes[..pos]);
                            let length: usize = header
                                .lines()
                                .find_map(|line| {
                                    let (key, value) = line.split_once(':')?;
                                    key.eq_ignore_ascii_case("content-length")
                                        .then(|| value.trim().parse().unwrap())
                                })
                                .unwrap_or(0);
                            break (pos + 4, length);
                        }
                    };
                    while bytes.len() < header_end + content_length {
                        let mut chunk = [0; 4096];
                        let n = stream.read(&mut chunk).await.unwrap();
                        assert!(n > 0);
                        bytes.extend_from_slice(&chunk[..n]);
                    }
                    let headers = String::from_utf8(bytes[..header_end].to_vec()).unwrap();
                    let first = headers.lines().next().unwrap();
                    assert_eq!(first, format!("POST {} HTTP/1.1", reply.path));
                    let body =
                        serde_json::from_slice(&bytes[header_end..header_end + content_length])
                            .unwrap();
                    captured.lock().unwrap().push(Captured { headers, body });
                    if let Some(entered) = reply.entered {
                        entered.notify_one();
                    }
                    if let Some(release) = reply.release {
                        release.notified().await;
                    }
                    let body = reply.body.map(|v| v.to_string()).unwrap_or_default();
                    let output = format!(
                        "HTTP/1.1 {} Fixture\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        reply.status, body.len(), body
                    );
                    stream.write_all(output.as_bytes()).await.unwrap();
                }
            });
            Self {
                url,
                requests,
                task,
            }
        }
        fn manager(&self, path: PathBuf) -> AuthManager {
            let mut manager = AuthManager::new(path);
            manager.base_url = self.url.clone();
            manager.anon_key = "fixture-anon".into();
            manager.site_url = "https://fixture.invalid/recover?source=launcher".into();
            manager.ban_check = false;
            manager
        }
        async fn finish(self) -> Vec<Captured> {
            tokio::time::timeout(Duration::from_secs(10), self.task)
                .await
                .unwrap()
                .unwrap();
            self.requests.lock().unwrap().clone()
        }
    }

    #[test]
    fn codes_and_token_aal_are_parsed_strictly() {
        assert_eq!(validate_code(" 123 456 ").unwrap(), "123456");
        for bad in ["12345", "1234567", "12a456", ""] {
            assert!(validate_code(bad).is_err());
        }
        use base64::Engine;
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(br#"{"aal":"aal2"}"#);
        assert_eq!(
            token_aal(&format!("h.{payload}.s")).as_deref(),
            Some("aal2")
        );
        assert!(token_aal("garbage").is_none());
        assert!(path_id("../x").is_err());
        assert!(path_id("2b5d0c1e-aaaa-4bbb-8ccc-1234567890ab").is_ok());
    }

    #[tokio::test]
    async fn content_rpc_preserves_jwt_rotation_and_never_replays_uncertain_ack() {
        use crate::content_sync::ContentAction;
        const CONTENT: &str = "/rest/v1/rpc/content_sync";
        let temp = TempDir::new();
        let server = MockServer::start(vec![
            Reply::error(CONTENT, 401, json!({"secret":"private"})),
            Reply::ok(
                REFRESH_PATH,
                session("content-new-access", "content-new-refresh"),
            ),
            Reply::ok(CONTENT, json!({"enabled":false})),
            Reply::error(CONTENT, 503, json!({"secret":"private"})),
        ])
        .await;
        let manager = server.manager(temp.cache());
        {
            let mut state = manager.state.lock().await;
            state.session =
                Some(Session::parse(session("content-old-access", "content-old-refresh")).unwrap());
            state.remember = true;
        }
        assert_eq!(
            manager.content_rpc(ContentAction::Status).await.unwrap()["enabled"],
            false
        );
        let error = manager
            .content_rpc(ContentAction::Ack {
                id: uuid::Uuid::parse_str("10000000-0000-0000-0000-000000000001").unwrap(),
                attempt: 1,
                installed: true,
            })
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(error, "content_unavailable");
        let requests = server.finish().await;
        assert_eq!(requests.len(), 4);
        assert_eq!(
            requests[0].body,
            json!({"p_action":"status","p_payload":{}})
        );
        assert_eq!(requests[0].body, requests[2].body);
        assert!(requests[0]
            .headers
            .to_lowercase()
            .contains("bearer content-old-access"));
        assert!(requests[2]
            .headers
            .to_lowercase()
            .contains("bearer content-new-access"));
        assert!(requests[3]
            .headers
            .to_lowercase()
            .contains("bearer content-new-access"));
        let cache = fs::read_to_string(temp.cache()).unwrap();
        assert!(cache.contains("content-new-refresh") && !cache.contains("access"));
    }

    #[tokio::test]
    async fn content_startup_disabled_has_no_pending_and_ack_loss_rechecks_receipt() {
        use crate::content_sync::{startup, Target};
        const CONTENT: &str = "/rest/v1/rpc/content_sync";
        let temp = TempDir::new();
        let target = Target {
            minecraft: "1.21.11".into(),
            loader: "fabric".into(),
        };
        let pending = json!({"enabled":true,"items":[{
            "id":"10000000-0000-0000-0000-000000000001", "attempt":1,
            "kind":"config","target":target,"files":[],
            "document":{"schema_version":1,"name":"Fixture","minecraft":"1.21.11","loader":"fabric","mods":[],"resourcepacks":[]}
        }]});
        let server = MockServer::start(vec![
            Reply::ok(CONTENT, json!({"enabled":false})),
            Reply::ok(CONTENT, json!({"enabled":true})),
            Reply::ok(CONTENT, pending.clone()),
            Reply::error(CONTENT, 503, json!({"secret":"never echo"})),
            Reply::ok(CONTENT, json!({"enabled":true})),
            Reply::ok(CONTENT, pending),
            Reply::ok(CONTENT, json!({"ok":true})),
        ])
        .await;
        let manager = server.manager(temp.cache());
        manager.state.lock().await.session =
            Some(Session::parse(session("jwt", "refresh")).unwrap());
        let root = temp.0.join("game");
        startup(&manager, &root, target.clone()).await.unwrap();
        assert!(!root.exists());
        assert!(startup(&manager, &root, target.clone()).await.is_err());
        let receipt = root.join("lunarix-configs/10000000-0000-0000-0000-000000000001.json");
        let before = fs::read(&receipt).unwrap();
        startup(&manager, &root, target).await.unwrap();
        assert_eq!(fs::read(&receipt).unwrap(), before);
        let requests = server.finish().await;
        assert_eq!(
            requests[2].body,
            json!({"p_action":"pending","p_payload":{"minecraft":"1.21.11","loader":"fabric"}})
        );
        assert_eq!(requests[3].body, requests[6].body);
        assert_eq!(requests[6].body["p_payload"]["status"], "installed");
    }

    #[tokio::test]
    async fn content_rejects_wrong_target_and_sends_only_safe_failure_code() {
        use crate::content_sync::{startup, Target};
        const CONTENT: &str = "/rest/v1/rpc/content_sync";
        let temp = TempDir::new();
        let server = MockServer::start(vec![
            Reply::ok(CONTENT, json!({"enabled":true})),
            Reply::ok(
                CONTENT,
                json!({"enabled":true,"items":[{
                    "id":"10000000-0000-0000-0000-000000000001", "attempt":2,
                    "kind":"mod","target":{"minecraft":"1.0","loader":"forge"},"files":[]
                }]}),
            ),
            Reply::ok(CONTENT, json!({"ok":true})),
        ])
        .await;
        let manager = server.manager(temp.cache());
        manager.state.lock().await.session =
            Some(Session::parse(session("jwt", "refresh")).unwrap());
        let root = temp.0.join("game");
        startup(
            &manager,
            &root,
            Target {
                minecraft: "1.21.11".into(),
                loader: "fabric".into(),
            },
        )
        .await
        .unwrap();
        assert!(!root.exists());
        let requests = server.finish().await;
        assert_eq!(requests[2].body["p_payload"]["status"], "failed");
        assert_eq!(requests[2].body["p_payload"]["error"], "install_rejected");
        assert_eq!(requests[2].body["p_payload"]["attempt"], 2);
    }

    #[tokio::test]
    async fn social_uses_jwt_not_metadata_and_rotates_only_once_on_401() {
        use crate::social_contract::{Action, RPC_PATH as SOCIAL};
        let temp = TempDir::new();
        let server = MockServer::start(vec![
            Reply::error(SOCIAL, 401, json!({"code":"PGRST301"})),
            Reply::ok(
                REFRESH_PATH,
                session("social-new-access", "social-new-refresh"),
            ),
            Reply::ok(SOCIAL, json!({"ok":true})),
        ])
        .await;
        let manager = server.manager(temp.cache());
        {
            let mut state = manager.state.lock().await;
            state.session =
                Some(Session::parse(session("social-old-access", "social-old-refresh")).unwrap());
            state.remember = true;
        }
        manager
            .social_rpc(Action::Send("Comet".into()))
            .await
            .unwrap();
        let requests = server.finish().await;
        assert!(requests[0]
            .headers
            .to_lowercase()
            .contains("authorization: bearer social-old-access"));
        assert!(requests[2]
            .headers
            .to_lowercase()
            .contains("authorization: bearer social-new-access"));
        assert_eq!(
            requests[0].body,
            json!({"p_action":"send","p_target":"Comet","p_id":null})
        );
        assert_eq!(requests[0].body, requests[2].body);
        let cache = fs::read_to_string(temp.cache()).unwrap();
        assert!(cache.contains("social-new-refresh"));
        assert!(!cache.contains("social-new-access") && !cache.contains("Nightfox"));
    }

    #[tokio::test]
    async fn social_stops_after_second_401_without_another_refresh() {
        use crate::social_contract::{Action, RPC_PATH as SOCIAL};
        let temp = TempDir::new();
        let server = MockServer::start(vec![
            Reply::error(SOCIAL, 401, json!({"code":"PGRST301"})),
            Reply::ok(REFRESH_PATH, session("rotated-jwt", "rotated-refresh")),
            Reply::error(SOCIAL, 401, json!({"message":"private server details"})),
        ])
        .await;
        let manager = server.manager(temp.cache());
        manager.state.lock().await.session =
            Some(Session::parse(session("expired-jwt", "refresh")).unwrap());
        assert_eq!(
            manager
                .social_rpc(Action::Send("Comet".into()))
                .await
                .unwrap_err()
                .to_string(),
            "social:not_authenticated"
        );
        assert_eq!(server.finish().await.len(), 3);
        assert!(!temp.cache().exists()); // memory-only sessions stay memory-only
    }

    #[tokio::test]
    async fn social_failed_refresh_does_not_replay_or_fall_back_to_anon() {
        use crate::social_contract::{Action, RPC_PATH as SOCIAL};
        let temp = TempDir::new();
        let server = MockServer::start(vec![
            Reply::error(SOCIAL, 401, json!({"code":"PGRST301"})),
            Reply::error(REFRESH_PATH, 400, json!({"error":"invalid_grant"})),
        ])
        .await;
        let manager = server.manager(temp.cache());
        manager.state.lock().await.session =
            Some(Session::parse(session("expired-jwt", "expired-refresh")).unwrap());
        assert_eq!(
            manager
                .social_rpc(Action::Send("Comet".into()))
                .await
                .unwrap_err()
                .to_string(),
            "social:not_authenticated"
        );
        let requests = server.finish().await;
        assert_eq!(requests.len(), 2); // failed rotation must not replay the write
        assert!(requests[0]
            .headers
            .to_lowercase()
            .contains("authorization: bearer expired-jwt"));
        // A fresh signed-out manager must fail locally, not use the anon role.
        let mut signed_out = AuthManager::new(temp.cache());
        signed_out.base_url = "http://127.0.0.1:9".into();
        assert_eq!(
            signed_out
                .social_rpc(Action::Overview)
                .await
                .unwrap_err()
                .to_string(),
            "social:not_authenticated"
        );
    }

    #[tokio::test]
    async fn social_never_replays_uncertain_writes_or_leaks_raw_errors() {
        use crate::social_contract::{Action, RPC_PATH as SOCIAL};
        for (status, body, expected) in [
            (
                503,
                json!({"message":"secret server detail"}),
                "social:generic",
            ),
            (404, json!({"code":"PGRST202"}), "social:backend_pending"),
            (403, json!({"message":"private details"}), "social:generic"),
            (
                200,
                json!({"error":"second_factor_required"}),
                "social:second_factor_required",
            ),
            (
                200,
                json!({"error":"already_exists"}),
                "social:already_exists",
            ),
            (200, json!({"error":"secret SQL detail"}), "social:generic"),
            (200, json!({}), "social:generic"),
        ] {
            let temp = TempDir::new();
            let server = MockServer::start(vec![Reply::error(SOCIAL, status, body)]).await;
            let manager = server.manager(temp.cache());
            manager.state.lock().await.session =
                Some(Session::parse(session("jwt", "refresh")).unwrap());
            assert_eq!(
                manager
                    .social_rpc(Action::Send("Comet".into()))
                    .await
                    .unwrap_err()
                    .to_string(),
                expected
            );
            assert_eq!(server.finish().await.len(), 1);
        }
    }

    #[tokio::test]
    async fn social_overview_uses_verified_identity_and_unlinked_is_not_empty_success() {
        use crate::social_contract::{Action, FriendsData, RPC_PATH as SOCIAL};
        let temp = TempDir::new();
        let server = MockServer::start(vec![
            Reply::ok(SOCIAL, json!({"linked":true,"me":"VerifiedOrbit","requests":[],"truncated":false})),
            Reply::ok(SOCIAL, json!({"linked":false,"me":null,"requests":[],"truncated":false})),
            Reply::ok(SOCIAL, json!({"linked":true,"me":"VerifiedOrbit","requests":"malformed","truncated":false})),
        ]).await;
        let manager = server.manager(temp.cache());
        manager.state.lock().await.session =
            Some(Session::parse(session("jwt", "refresh")).unwrap());
        let data = FriendsData::parse(manager.social_rpc(Action::Overview).await.unwrap()).unwrap();
        assert_eq!(data.me.as_deref(), Some("VerifiedOrbit")); // auth metadata is Nightfox
        let data = FriendsData::parse(manager.social_rpc(Action::Overview).await.unwrap()).unwrap();
        assert!(!data.linked && data.me.is_none());
        assert!(manager.social_rpc(Action::Overview).await.is_err());
        assert_eq!(server.finish().await.len(), 3);
    }

    #[tokio::test]
    async fn social_network_disconnect_is_not_replayed() {
        use crate::social_contract::Action;
        let temp = TempDir::new();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut manager = AuthManager::new(temp.cache());
        manager.base_url = format!("http://{}", listener.local_addr().unwrap());
        manager.anon_key = "fixture-public".into();
        manager.state.lock().await.session =
            Some(Session::parse(session("jwt", "refresh")).unwrap());
        let closed = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buffer = [0; 4096];
            assert!(stream.read(&mut buffer).await.unwrap() > 0);
            // Drop the connection without a response: an uncertain commit.
        });
        assert_eq!(
            manager
                .social_rpc(Action::Send("Comet".into()))
                .await
                .unwrap_err()
                .to_string(),
            "social:generic"
        );
        closed.await.unwrap();
    }

    #[tokio::test]
    async fn social_holds_session_mutex_until_write_finishes_then_logout_clears_it() {
        use crate::social_contract::{Action, RPC_PATH as SOCIAL};
        let temp = TempDir::new();
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let mut blocked = Reply::ok(SOCIAL, json!({"ok":true}));
        blocked.entered = Some(entered.clone());
        blocked.release = Some(release.clone());
        let server =
            MockServer::start(vec![blocked, Reply::empty("/auth/v1/logout?scope=local")]).await;
        let manager = Arc::new(server.manager(temp.cache()));
        manager.state.lock().await.session =
            Some(Session::parse(session("jwt", "refresh")).unwrap());
        let write = {
            let m = manager.clone();
            tokio::spawn(async move { m.social_rpc(Action::Send("Comet".into())).await })
        };
        entered.notified().await;
        let logout = {
            let m = manager.clone();
            tokio::spawn(async move { m.logout().await })
        };
        tokio::task::yield_now().await;
        assert!(!logout.is_finished());
        release.notify_one();
        write.await.unwrap().unwrap();
        logout.await.unwrap().unwrap();
        assert_eq!(
            manager
                .social_rpc(Action::Overview)
                .await
                .unwrap_err()
                .to_string(),
            "social:not_authenticated"
        );
        assert_eq!(server.finish().await.len(), 2);
    }

    /// Full shared SQL contract, orchestrated only by tests/social/run.sh.
    #[tokio::test]
    #[ignore = "requires tests/social/run.sh disposable PostgreSQL + real site adapter"]
    async fn social_shared_database_bidirectional() {
        use crate::social_contract::{Action, FriendsData};
        let base = std::env::var("LUNARIX_SOCIAL_FIXTURE_URL").expect("run tests/social/run.sh");
        let url = reqwest::Url::parse(&base).unwrap();
        assert_eq!(
            url.host_str(),
            Some("127.0.0.1"),
            "fixture must be local only"
        );
        let token = std::env::var("LUNARIX_SOCIAL_FIXTURE_TOKEN").unwrap();
        let temp = TempDir::new();
        let mut manager = AuthManager::new(temp.cache());
        manager.base_url = base.clone();
        manager.anon_key = "fixture-public".into();
        manager.state.lock().await.session =
            Some(Session::parse(session(&token, "fixture-refresh")).unwrap());
        async fn website(base: &str, step: &str) {
            let response = reqwest::Client::new()
                .post(format!("{base}/test/site-step"))
                .json(&json!({"step":step}))
                .send()
                .await
                .unwrap();
            assert!(
                response.status().is_success(),
                "site fixture failed at {step}"
            );
            assert_eq!(response.json::<Value>().await.unwrap()["ok"], true);
            println!("PASS website real adapter: {step}");
        }
        async fn overview(manager: &AuthManager) -> FriendsData {
            FriendsData::parse(manager.social_rpc(Action::Overview).await.unwrap()).unwrap()
        }
        let data = overview(&manager).await;
        assert_eq!(data.me.as_deref(), Some("Orbit")); // not mutable Nightfox metadata
        assert!(data.friends.is_empty() && data.incoming.is_empty() && data.outgoing.is_empty());
        manager
            .social_rpc(Action::Send("Comet".into()))
            .await
            .unwrap();
        website(&base, "accept").await;
        let data = overview(&manager).await;
        assert_eq!(data.friends.len(), 1);
        println!("PASS launcher send → website accept → launcher refresh accepted");
        website(&base, "remove").await;
        assert!(overview(&manager).await.friends.is_empty());
        website(&base, "send").await;
        let data = overview(&manager).await;
        assert_eq!(data.incoming.len(), 1);
        manager
            .social_rpc(Action::Accept(data.incoming[0].id.clone()))
            .await
            .unwrap();
        website(&base, "friend").await;
        let data = overview(&manager).await;
        manager
            .social_rpc(Action::Delete(data.friends[0].id.clone()))
            .await
            .unwrap();
        website(&base, "empty").await;
        println!(
            "PASS website send → launcher accept → website refresh accepted → launcher remove"
        );
        website(&base, "send").await;
        let data = overview(&manager).await;
        manager
            .social_rpc(Action::Delete(data.incoming[0].id.clone()))
            .await
            .unwrap();
        website(&base, "empty").await;
        manager
            .social_rpc(Action::Send("Comet".into()))
            .await
            .unwrap();
        website(&base, "incoming").await;
        let data = overview(&manager).await;
        manager
            .social_rpc(Action::Delete(data.outgoing[0].id.clone()))
            .await
            .unwrap();
        website(&base, "empty").await;
        println!("PASS launcher decline and cancel → website refresh empty; actual SQL rows, not painted fixture state");
    }

    #[tokio::test]
    async fn signup_code_verifies_then_totp_login_reaches_aal2() {
        use base64::Engine;
        let dir = std::env::temp_dir().join(format!("lunarix-mfa-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let aal = |level: &str| {
            format!(
                "h.{}.s",
                base64::engine::general_purpose::URL_SAFE_NO_PAD
                    .encode(format!(r#"{{"aal":"{level}"}}"#))
            )
        };
        let with_factor = |access: &str| {
            let mut value = session(access, "r");
            value["user"]["factors"] =
                json!([{"id":"f-1","factor_type":"totp","status":"verified"}]);
            value
        };
        let server = MockServer::start(vec![
            Reply::error("/auth/v1/verify", 403, json!({"error_code":"otp_expired"})),
            Reply::ok("/auth/v1/verify", with_factor(&aal("aal1"))),
            Reply::ok("/rest/v1/rpc/my_subscription", active()),
            Reply::ok("/rest/v1/rpc/my_subscription", active()),
            Reply::ok("/auth/v1/factors/f-1/challenge", json!({"id":"c-1"})),
            Reply::ok("/auth/v1/factors/f-1/verify", with_factor(&aal("aal2"))),
            Reply::ok("/rest/v1/rpc/my_subscription", active()),
        ])
        .await;
        let manager = server.manager(dir.join("auth_session.json"));
        let view = manager
            .verify_signup("a@b.c".into(), "123 456".into(), false)
            .await
            .unwrap();
        assert!(view.second_factor.totp && !view.second_factor.satisfied);
        assert_eq!(
            manager.require_active().await.unwrap_err().to_string(),
            SECOND_FACTOR_MESSAGE
        );
        let view = manager.verify_totp("654321".into()).await.unwrap();
        assert!(view.second_factor.satisfied);
        let requests = server.finish().await;
        assert_eq!(requests[0].body["type"], "email");
        assert_eq!(requests[1].body["type"], "signup");
        assert_eq!(requests[1].body["token"], "123456");
        assert_eq!(
            requests[5].body,
            json!({"challenge_id":"c-1","code":"654321"})
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn ban_rows_parse_forever_temporary_expired_and_empty() {
        let now = DateTime::parse_from_rfc3339("2030-01-01T00:00:00Z")
            .unwrap()
            .to_utc();
        let forever = parse_ban(
            &json!({"user_id":"u","reason":"cheats","banned_until":null}),
            now,
        )
        .unwrap();
        assert!(forever.forever && forever.until.is_none() && forever.reason == "cheats");
        let temp = parse_ban(
            &json!([{"user_id":"u","reason":"spam","banned_until":"2030-02-01T00:00:00+00:00"}]),
            now,
        )
        .unwrap();
        assert!(!temp.forever && temp.until.as_deref() == Some("2030-02-01T00:00:00+00:00"));
        assert!(parse_ban(
            &json!({"user_id":"u","reason":"old","banned_until":"2029-12-31T00:00:00Z"}),
            now
        )
        .is_none());
        assert!(parse_ban(&json!([]), now).is_none());
        assert!(parse_ban(&Value::Null, now).is_none());
        assert!(parse_ban(&json!({}), now).is_none());
    }

    #[tokio::test]
    async fn ban_blocks_play_and_missing_rpc_fails_open() {
        let dir = std::env::temp_dir().join(format!("lunarix-ban-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let server = MockServer::start(vec![
            Reply::ok("/auth/v1/token?grant_type=password", session("a1", "r1")),
            Reply::ok("/rest/v1/rpc/my_subscription", active()),
            Reply::ok(
                "/rest/v1/rpc/my_active_ban",
                json!([{"user_id":"u","reason":"cheats","banned_until":null}]),
            ),
            Reply::error("/rest/v1/rpc/my_2fa_state", 404, json!({"code":"PGRST202"})),
            Reply::ok("/rest/v1/rpc/my_subscription", active()),
            Reply::ok(
                "/rest/v1/rpc/my_active_ban",
                json!({"user_id":"u","reason":"cheats","banned_until":null}),
            ),
            Reply::ok("/rest/v1/rpc/my_subscription", active()),
            Reply::error(
                "/rest/v1/rpc/my_active_ban",
                404,
                json!({"code":"PGRST202"}),
            ),
            Reply::ok(
                "/rest/v1/rpc/my_2fa_state",
                json!({"totp":false,"email":false,"satisfied":true}),
            ),
        ])
        .await;
        let mut manager = server.manager(dir.join("auth_session.json"));
        manager.ban_check = true;
        let view = manager
            .login("a@b.c".into(), "secret1".into(), false)
            .await
            .unwrap();
        assert!(view.ban.as_ref().unwrap().forever);
        assert_eq!(
            manager.require_active().await.unwrap_err().to_string(),
            BAN_MESSAGE
        );
        // RPC not live yet: fail open, the subscription still decides.
        manager.require_active().await.unwrap();
        let requests = server.finish().await;
        assert!(requests[2]
            .headers
            .to_ascii_lowercase()
            .contains("authorization: bearer a1"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn entitlement_accepts_only_consistent_unexpired_plans() {
        let now = DateTime::parse_from_rfc3339("2030-01-01T00:00:00Z")
            .unwrap()
            .to_utc();
        assert!(subscription_active_at(&active(), now));
        assert!(subscription_active_at(&lifetime(), now));
        for plan in ["30d", "90d", "180d", "365d"] {
            let mut data = active();
            data["plan"] = json!(plan);
            assert!(subscription_active_at(&data, now));
        }
        let mut offset = active();
        offset["expires_at"] = json!("2030-01-01T01:00:01+01:00");
        assert!(subscription_active_at(&offset, now));
        for value in [
            Value::Null,
            json!([]),
            json!({}),
            inactive(),
            json!({"active":"true", "plan":"lifetime", "days_left":-1}),
            json!({"active":true, "plan":"lifetime", "days_left":true}),
            json!({"active":true, "plan":"lifetime", "days_left":-1.0}),
        ] {
            assert!(!subscription_active_at(&value, now));
        }
        for (field, value) in [
            ("active", json!(1)),
            ("error", json!("offline")),
            ("error", json!(true)),
            ("plan", json!("unknown")),
            ("plan", json!("lifetime")),
            ("days_left", json!(0)),
            ("days_left", json!(-1)),
            ("days_left", json!(true)),
            ("days_left", json!(12.0)),
            ("days_left", json!("12")),
            ("expires_at", json!("2000-01-01T00:00:00Z")),
            ("expires_at", json!("2030-01-01T00:00:00Z")),
            ("expires_at", json!("2030-01-01T00:00:00")),
            ("expires_at", json!("not-a-date")),
            ("expires_at", json!(42)),
            ("expires_at", Value::Null),
        ] {
            let mut data = active();
            data[field] = value;
            assert!(!subscription_active_at(&data, now), "{field}: {data}");
        }
        for (field, value) in [
            ("plan", json!("30d")),
            ("days_left", json!(1)),
            ("expires_at", json!("2099-01-01T00:00:00Z")),
        ] {
            let mut data = lifetime();
            data[field] = value;
            assert!(!subscription_active_at(&data, now));
        }
        assert_eq!(subscription_label(&lifetime()), "Назавжди");
        assert_eq!(subscription_label(&active()), "Лишилось 12 дн.");
        assert_eq!(subscription_label(&inactive()), "Підписки немає");
    }

    #[test]
    fn cache_is_refresh_only_atomic_private_and_invalidates_legacy() {
        let temp = TempDir::new();
        let path = temp.cache();
        save_cache(&path, "fixture-refresh").unwrap();
        save_cache(&path, "rotated-refresh").unwrap();
        let value: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            value,
            json!({"schema": CACHE_SCHEMA,"refresh_token":"rotated-refresh"})
        );
        assert_eq!(
            load_cache(&path).unwrap().unwrap().refresh_token,
            "rotated-refresh"
        );
        assert_eq!(fs::read_dir(&temp.0).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        for value in [
            json!({"username":"old","password_hash":"legacy"}),
            json!({"schema":"old","refresh_token":"fixture"}),
            json!({"schema":CACHE_SCHEMA,"refresh_token":""}),
            json!({"schema":CACHE_SCHEMA,"refresh_token":"  "}),
            json!({"schema":CACHE_SCHEMA,"refresh_token":true}),
            json!({"schema":CACHE_SCHEMA,"refresh_token":"fixture","access_token":"forbidden"}),
            json!([]),
            json!(null),
        ] {
            fs::write(&path, value.to_string()).unwrap();
            assert!(load_cache(&path).unwrap().is_none());
            assert!(!path.exists());
        }
        fs::write(&path, b"{bad json").unwrap();
        assert!(load_cache(&path).unwrap().is_none());
        assert!(!path.exists());
        clear_cache(&path).unwrap();
        let blocker = temp.0.join("file");
        fs::write(&blocker, "blocker").unwrap();
        assert!(save_cache(&blocker.join("session.json"), "fixture").is_err());
    }

    #[tokio::test]
    async fn login_preserves_password_trims_email_and_never_serializes_tokens() {
        let temp = TempDir::new();
        let server = MockServer::start(vec![
            Reply::ok(TOKEN_PATH, session("fixture-access", "fixture-refresh")),
            Reply::ok(RPC_PATH, active()),
        ])
        .await;
        let manager = server.manager(temp.cache());
        let account = manager
            .login(
                " player@example.invalid ".into(),
                " spaced password ".into(),
                true,
            )
            .await
            .unwrap();
        assert_eq!(account.username, "Nightfox");
        assert!(subscription_active(account.subscription.as_ref().unwrap()));
        let public = serde_json::to_value(&account).unwrap();
        // username, email, id, subscription, ban, second_factor — never tokens.
        assert_eq!(public.as_object().unwrap().len(), 6);
        assert!(!public.to_string().contains("fixture-access"));
        assert!(!public.to_string().contains("fixture-refresh"));
        assert!(!public.to_string().contains("password"));
        let saved: Value = serde_json::from_slice(&fs::read(temp.cache()).unwrap()).unwrap();
        assert_eq!(
            saved,
            json!({"schema": CACHE_SCHEMA,"refresh_token":"fixture-refresh"})
        );
        let requests = server.finish().await;
        assert_eq!(requests[0].body["email"], "player@example.invalid");
        assert_eq!(requests[0].body["password"], " spaced password ");
        assert!(requests[1]
            .headers
            .to_lowercase()
            .contains("authorization: bearer fixture-access"));
        assert!(requests[1]
            .headers
            .to_lowercase()
            .contains("apikey: fixture-anon"));
    }

    #[tokio::test]
    async fn inactive_is_a_valid_account_and_no_remember_removes_old_cache() {
        let temp = TempDir::new();
        save_cache(&temp.cache(), "old-fixture").unwrap();
        let server = MockServer::start(vec![
            Reply::ok(TOKEN_PATH, session("a", "r")),
            Reply::ok(RPC_PATH, inactive()),
            Reply::ok(RPC_PATH, inactive()),
        ])
        .await;
        let manager = server.manager(temp.cache());
        let view = manager
            .login("player@example.invalid".into(), "fixture".into(), false)
            .await
            .unwrap();
        assert_eq!(view.subscription, Some(inactive()));
        assert!(!temp.cache().exists());
        assert!(manager
            .require_active()
            .await
            .unwrap_err()
            .to_string()
            .contains("активна"));
        server.finish().await;
    }

    #[tokio::test]
    async fn restore_rotates_before_rpc_and_retains_rotation_when_rpc_fails() {
        let temp = TempDir::new();
        save_cache(&temp.cache(), "old-refresh").unwrap();
        let server = MockServer::start(vec![
            Reply::ok(REFRESH_PATH, session("new-access", "new-refresh")),
            Reply::error(RPC_PATH, 503, json!({"secret":"do-not-echo"})),
        ])
        .await;
        let manager = server.manager(temp.cache());
        let view = manager.restore().await.unwrap().unwrap();
        assert!(view.subscription.is_none());
        assert_eq!(
            load_cache(&temp.cache()).unwrap().unwrap().refresh_token,
            "new-refresh"
        );
        let requests = server.finish().await;
        assert_eq!(requests[0].body, json!({"refresh_token":"old-refresh"}));
        assert!(requests[1]
            .headers
            .to_lowercase()
            .contains("bearer new-access"));
    }

    #[tokio::test]
    async fn malformed_cache_does_not_contact_server() {
        let temp = TempDir::new();
        fs::write(
            temp.cache(),
            r#"{"username":"legacy","password_hash":"old"}"#,
        )
        .unwrap();
        let mut manager = AuthManager::new(temp.cache());
        manager.base_url = "http://127.0.0.1:1".into();
        assert!(manager.restore().await.unwrap().is_none());
        assert!(!temp.cache().exists());
        assert!(manager.restore().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn malformed_rpc_clears_prior_entitlement_and_protected_checks_are_fresh() {
        let temp = TempDir::new();
        let server = MockServer::start(vec![
            Reply::ok(TOKEN_PATH, session("a", "r")),
            Reply::ok(RPC_PATH, lifetime()),
            Reply::ok(RPC_PATH, active()),
            Reply::ok(RPC_PATH, json!({"active": true, "days_left": true})),
            Reply::ok(RPC_PATH, inactive()),
        ])
        .await;
        let manager = server.manager(temp.cache());
        manager
            .login("p@example.invalid".into(), "fixture".into(), false)
            .await
            .unwrap();
        manager.require_active().await.unwrap();
        assert!(manager.require_active().await.is_err());
        assert!(manager.state.lock().await.subscription.is_none());
        assert_eq!(manager.my_subscription().await.unwrap(), inactive());
        assert_eq!(server.finish().await.len(), 5);
    }

    #[tokio::test]
    async fn expired_access_refreshes_once_and_persists_even_if_retry_fails() {
        let temp = TempDir::new();
        let server = MockServer::start(vec![
            Reply::ok(TOKEN_PATH, session("a1", "r1")),
            Reply::ok(RPC_PATH, active()),
            Reply::error(RPC_PATH, 401, json!({"msg":"fixture-secret"})),
            Reply::ok(REFRESH_PATH, session("a2", "r2")),
            Reply::error(RPC_PATH, 503, json!({"msg":"fixture-secret"})),
        ])
        .await;
        let manager = server.manager(temp.cache());
        manager
            .login("p@example.invalid".into(), "fixture".into(), true)
            .await
            .unwrap();
        let error = manager.my_subscription().await.unwrap_err().to_string();
        assert!(!error.contains("fixture-secret"));
        assert!(manager.state.lock().await.subscription.is_none());
        assert_eq!(
            load_cache(&temp.cache()).unwrap().unwrap().refresh_token,
            "r2"
        );
        let requests = server.finish().await;
        assert_eq!(requests[3].body["refresh_token"], "r1");
        assert!(requests[4].headers.to_lowercase().contains("bearer a2"));
    }

    #[tokio::test]
    async fn explicit_refresh_rotates_and_uses_rpc_without_second_retry() {
        let temp = TempDir::new();
        let server = MockServer::start(vec![
            Reply::ok(TOKEN_PATH, session("a1", "r1")),
            Reply::ok(RPC_PATH, active()),
            Reply::ok(REFRESH_PATH, session("a2", "r2")),
            Reply::ok(RPC_PATH, lifetime()),
        ])
        .await;
        let manager = server.manager(temp.cache());
        manager
            .login("p@example.invalid".into(), "fixture".into(), true)
            .await
            .unwrap();
        assert_eq!(
            manager.refresh().await.unwrap().subscription,
            Some(lifetime())
        );
        assert_eq!(
            load_cache(&temp.cache()).unwrap().unwrap().refresh_token,
            "r2"
        );
        server.finish().await;
    }

    #[tokio::test]
    async fn failed_cache_write_fails_closed_before_authorizing() {
        let temp = TempDir::new();
        let server = MockServer::start(vec![
            Reply::ok(TOKEN_PATH, session("a", "r")),
            Reply::ok(RPC_PATH, active()),
        ])
        .await;
        let manager = server.manager(temp.cache());
        manager
            .login("p@example.invalid".into(), "fixture".into(), true)
            .await
            .unwrap();
        fs::remove_file(temp.cache()).unwrap();
        fs::create_dir(temp.cache()).unwrap();
        // A directory cannot be atomically replaced with the session file.
        assert!(manager
            .require_active()
            .await
            .unwrap_err()
            .to_string()
            .contains("не збережено"));
        assert!(manager.state.lock().await.subscription.is_none());
        assert_eq!(server.finish().await.len(), 2);
    }

    #[tokio::test]
    async fn signup_confirmation_duplicate_codes_and_obfuscation() {
        let temp = TempDir::new();
        let server = MockServer::start(vec![
            Reply::ok(
                "/auth/v1/signup",
                json!({"id":"new-id", "identities":[{"id":"new"}]}),
            ),
            Reply::error(
                "/auth/v1/signup",
                422,
                json!({"error_code":"user_already_exists","msg":"secret"}),
            ),
            Reply::error(
                "/auth/v1/signup",
                400,
                json!({"msg":"User already registered"}),
            ),
            Reply::ok(
                "/auth/v1/signup",
                json!({"user":{"id":"obfuscated","identities":[]}}),
            ),
        ])
        .await;
        let manager = server.manager(temp.cache());
        let signup = manager
            .signup(
                " p@example.invalid ".into(),
                " password ".into(),
                " Nightfox ".into(),
            )
            .await
            .unwrap();
        assert!(signup.confirmation_required);
        assert!(signup.account.is_none());
        assert!(!temp.cache().exists());
        assert!(serde_json::to_value(signup)
            .unwrap()
            .get("account")
            .unwrap()
            .is_null());
        for _ in 0..3 {
            let error = manager
                .signup(
                    "p@example.invalid".into(),
                    "password".into(),
                    "Nightfox".into(),
                )
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), DUPLICATE_MESSAGE);
        }
        let requests = server.finish().await;
        assert_eq!(requests[0].body["data"]["username"], "Nightfox");
        assert_eq!(requests[0].body["email"], "p@example.invalid");
        assert_eq!(requests[0].body["password"], " password ");
    }

    #[tokio::test]
    async fn immediate_signup_is_memory_only_and_returns_public_account() {
        let temp = TempDir::new();
        let server = MockServer::start(vec![
            Reply::ok(
                "/auth/v1/signup",
                session("signup-access", "signup-refresh"),
            ),
            Reply::ok(RPC_PATH, inactive()),
        ])
        .await;
        let manager = server.manager(temp.cache());
        let result = manager
            .signup(
                "p@example.invalid".into(),
                "password".into(),
                "Nightfox".into(),
            )
            .await
            .unwrap();
        assert!(!result.confirmation_required);
        assert_eq!(result.account.as_ref().unwrap().id, "fixture-user-id");
        let public = serde_json::to_string(&result).unwrap();
        assert!(!public.contains("signup-access"));
        assert!(!public.contains("signup-refresh"));
        assert!(!temp.cache().exists());
        server.finish().await;
    }

    #[tokio::test]
    async fn recovery_uses_encoded_site_redirect_and_accepts_empty_success() {
        let temp = TempDir::new();
        let server = MockServer::start(vec![
            Reply::empty("/auth/v1/recover?redirect_to=https%3A%2F%2Ffixture.invalid%2Frecover%3Fsource%3Dlauncher"),
        ]).await;
        let manager = server.manager(temp.cache());
        manager.recover(" p@example.invalid ".into()).await.unwrap();
        let requests = server.finish().await;
        assert_eq!(requests[0].body, json!({"email":"p@example.invalid"}));
        assert!(requests[0]
            .headers
            .to_lowercase()
            .contains("bearer fixture-anon"));
    }

    #[tokio::test]
    async fn logout_is_local_even_when_revocation_fails() {
        let temp = TempDir::new();
        let server = MockServer::start(vec![
            Reply::ok(TOKEN_PATH, session("a", "r")),
            Reply::ok(RPC_PATH, active()),
            Reply::error(
                "/auth/v1/logout?scope=local",
                503,
                json!({"secret":"no-echo"}),
            ),
        ])
        .await;
        let manager = server.manager(temp.cache());
        manager
            .login("p@example.invalid".into(), "fixture".into(), true)
            .await
            .unwrap();
        let error = manager.logout().await.unwrap_err().to_string();
        assert!(!error.contains("no-echo"));
        assert!(!temp.cache().exists());
        assert!(manager.state.lock().await.session.is_none());
        assert!(manager.require_active().await.is_err());
        manager.logout().await.unwrap(); // idempotent, no second remote action
        server.finish().await;
    }

    #[tokio::test]
    async fn logout_waits_for_rpc_then_cannot_be_undone_by_queued_refresh() {
        let temp = TempDir::new();
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let delayed = Reply {
            entered: Some(entered.clone()),
            release: Some(release.clone()),
            ..Reply::ok(RPC_PATH, active())
        };
        let server = MockServer::start(vec![
            Reply::ok(TOKEN_PATH, session("a", "r")),
            Reply::ok(RPC_PATH, active()),
            delayed,
            Reply::empty("/auth/v1/logout?scope=local"),
        ])
        .await;
        let manager = Arc::new(server.manager(temp.cache()));
        manager
            .login("p@example.invalid".into(), "fixture".into(), true)
            .await
            .unwrap();
        let rpc = {
            let manager = manager.clone();
            tokio::spawn(async move { manager.require_active().await })
        };
        entered.notified().await;
        let logout = {
            let manager = manager.clone();
            tokio::spawn(async move { manager.logout().await })
        };
        // Explicitly yield: logout queues for the held mutex, no polling/sleeps.
        tokio::task::yield_now().await;
        let refresh = {
            let manager = manager.clone();
            tokio::spawn(async move { manager.refresh().await })
        };
        release.notify_one();
        rpc.await.unwrap().unwrap();
        logout.await.unwrap().unwrap();
        assert!(refresh.await.unwrap().is_err());
        assert!(!temp.cache().exists());
        assert!(manager.state.lock().await.session.is_none());
        server.finish().await;
    }

    #[tokio::test]
    async fn errors_and_invalid_inputs_do_not_leak_bodies_or_contact_server() {
        let temp = TempDir::new();
        let server = MockServer::start(vec![
            Reply::error(
                TOKEN_PATH,
                401,
                json!({"msg":"fixture-password-do-not-echo"}),
            ),
            Reply::error(
                TOKEN_PATH,
                429,
                json!({"msg":"fixture-password-do-not-echo"}),
            ),
            Reply::ok(TOKEN_PATH, json!({"access_token":"incomplete"})),
        ])
        .await;
        let manager = server.manager(temp.cache());
        for expected in [
            CREDENTIALS_MESSAGE,
            "Забагато спроб. Спробуйте пізніше.",
            CREDENTIALS_MESSAGE,
        ] {
            let error = manager
                .login("p@example.invalid".into(), "fixture".into(), true)
                .await
                .unwrap_err()
                .to_string();
            assert_eq!(error, expected);
        }
        assert!(manager
            .login("bad-email".into(), "fixture".into(), false)
            .await
            .is_err());
        assert!(manager
            .signup("p@example.invalid".into(), "tiny".into(), "Nightfox".into())
            .await
            .is_err());
        assert!(manager
            .signup(
                "p@example.invalid".into(),
                "password".into(),
                "нелатин".into()
            )
            .await
            .is_err());
        assert!(manager.recover("bad-email".into()).await.is_err());
        assert_eq!(server.finish().await.len(), 3);
    }
}
