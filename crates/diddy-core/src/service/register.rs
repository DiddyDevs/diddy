use super::oauth::LoginStore;
use anyhow::{Context, Result, bail};
use diddy_i18n::t;
use matrix_sdk::{
    Client,
    reqwest::Url,
    ruma::api::{
        client::{
            account::{get_username_availability, register, request_registration_token_via_email},
            discovery::get_authorization_server_metadata,
            uiaa::{
                AuthData, AuthFlow, AuthType, Dummy, FallbackAcknowledgement, LoginTermsParams,
                RegistrationToken, Terms, ThirdpartyIdCredentials, UiaaInfo,
            },
        },
        error::ErrorKind,
    },
    ruma::{ClientSecret, OwnedClientSecret, OwnedSessionId, UInt},
};
use serde::Deserialize;
use tracing::warn;

use super::{Core, CoreFuture};
use crate::session::{self, StoredAuth, StoredSession};

pub struct RegistrationRequest {
    pub homeserver: String,
    pub username: String,
    pub password: String,
    /// Typed into the form next to the password; sent when the server's flow
    /// asks for it, so no extra step follows.
    pub token: Option<String>,
    /// The terms checkbox of the form.
    pub accept_terms: bool,
    /// "Email (Optional)" of the form: verified in the app when the server's
    /// flow asks for an address (#598).
    pub email: Option<String>,
}

pub enum RegistrationCommand {
    Start(RegistrationRequest),
    Submit(RegistrationAction),
}

#[derive(Debug, PartialEq, Eq)]
pub enum RegistrationAction {
    Token(String),
    AcceptTerms,
    Continue,
    /// Send the verification mail (again) to this address.
    Email(String),
}

#[derive(Debug, PartialEq, Eq)]
pub enum RegistrationStep {
    Token,
    Terms {
        policies: Vec<RegistrationPolicy>,
    },
    Fallback {
        url: String,
        verification: RegistrationVerification,
    },
    /// The server wants a verified email address and Diddy has none to send
    /// the mail to (none was typed, or sending failed: see the error).
    EmailAddress {
        /// What was tried last, to fill in the field again.
        address: Option<String>,
    },
    /// The verification mail went to `address`; registration continues once
    /// the link in it was opened.
    EmailSent {
        address: String,
    },
    BrowserSignup {
        url: Option<String>,
        /// The issuer can show its sign-up form from the OAuth login
        /// (`prompt=create`), so Diddy can start the sign-up itself.
        can_create: bool,
    },
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegistrationPolicy {
    pub name: String,
    pub url: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum RegistrationVerification {
    Captcha,
    Email,
}

/// What the registration form has to ask for, read from the server's flows
/// before anything is typed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RegistrationForm {
    /// The server wants a registration token.
    pub token: bool,
    /// The policies to accept; empty when the server asks for none.
    pub terms: Vec<RegistrationPolicy>,
    /// The server wants a CAPTCHA, done in the browser after the form.
    pub captcha: bool,
    /// Whether the form has an email field, and whether it must be filled in.
    pub email: EmailField,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EmailField {
    #[default]
    None,
    Optional,
    Required,
}

impl EmailField {
    fn from_flows(flows: &[AuthFlow]) -> Self {
        let with_email = supported_flows(flows)
            .map(|flow| flow.stages.contains(&AuthType::EmailIdentity))
            .collect::<Vec<_>>();
        if with_email.is_empty() || !with_email.contains(&true) {
            Self::None
        } else if with_email.iter().all(|&email| email) {
            Self::Required
        } else {
            Self::Optional
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Required => t!("Email"),
            Self::None | Self::Optional => t!("Email (Optional)"),
        }
    }
}

impl RegistrationForm {
    /// The form for the flow Diddy would follow without an address
    /// (`choose_flow`), plus the email field.
    fn from_flows(flows: &[AuthFlow], terms: Option<&LoginTermsParams>) -> Self {
        let Some(stages) = choose_flow(flows, false) else {
            return Self::default();
        };
        let has = |wanted: AuthType| stages.contains(&wanted);
        Self {
            token: has(AuthType::RegistrationToken),
            terms: if has(AuthType::Terms) {
                policies(terms).unwrap_or_default()
            } else {
                Vec::new()
            },
            captcha: has(AuthType::ReCaptcha),
            email: EmailField::from_flows(flows),
        }
    }
}

pub struct RegistrationProgress {
    pub step: RegistrationStep,
    pub error: Option<&'static str>,
}

/// Registration accepts a Matrix localpart. Normalize ASCII case and surrounding whitespace.
pub fn normalize_registration_username(username: &str) -> Result<String> {
    let username = username.trim().to_ascii_lowercase();
    if username.is_empty() {
        bail!(diddy_i18n::t!("Enter a username."));
    }
    if !username
        .bytes()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"._=/+-".contains(&byte))
    {
        bail!(diddy_i18n::t!(
            "Use only letters a–z, digits, or . _ = / + - in your username."
        ));
    }
    Ok(username)
}

impl Core {
    pub fn register(&self, command: RegistrationCommand) -> CoreFuture<RegistrationProgress> {
        let core = self.clone();
        self.run(async move {
            let mut pending = core.inner.registration.lock().await;
            if core.inner.active.lock().await.is_some() {
                bail!(diddy_i18n::t!("You are already signed in."));
            }

            let result = match command {
                RegistrationCommand::Start(request) => {
                    pending.take();
                    let mut registration = PendingRegistration::new(&core, request).await?;
                    let result = registration.advance(None).await?;
                    *pending = Some(registration);
                    result
                }
                RegistrationCommand::Submit(RegistrationAction::Email(address)) => {
                    let registration = pending
                        .as_mut()
                        .context(diddy_i18n::t!("Start registration again."))?;
                    Some(registration.send_email(address).await?)
                }
                RegistrationCommand::Submit(action) => {
                    let registration = pending
                        .as_mut()
                        .context(diddy_i18n::t!("Start registration again."))?;
                    let auth = registration.flow.auth(action)?;
                    registration.advance(Some(auth)).await?
                }
            };

            match result {
                Some(progress) => {
                    if matches!(progress.step, RegistrationStep::BrowserSignup { .. }) {
                        pending.take();
                    }
                    Ok(progress)
                }
                None => {
                    let registration = pending
                        .take()
                        .context(diddy_i18n::t!("Start registration again."))?;
                    Ok(core.finish_registration(registration).await)
                }
            }
        })
    }

    pub fn cancel_registration(&self) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            core.inner.registration.lock().await.take();
            Ok(())
        })
    }

    async fn finish_registration(&self, registration: PendingRegistration) -> RegistrationProgress {
        let PendingRegistration {
            client,
            store,
            passphrase,
            ..
        } = registration;
        let stored = async {
            let session = client
                .matrix_auth()
                .session()
                .context("no session after registration")?;
            let stored = StoredSession {
                homeserver: client.homeserver().to_string(),
                store_dir: store.path().to_path_buf(),
                store_passphrase: passphrase,
                session: StoredAuth::Matrix(session),
            };
            self.save_session(stored.clone()).await?;
            Ok(stored)
        }
        .await;
        let result = match stored {
            Ok(stored) => {
                let _ = store.keep();
                self.activate(client, stored).await
            }
            Err(error) => {
                drop(client);
                Err(error)
            }
        };

        RegistrationProgress {
            step: RegistrationStep::Done,
            error: result.err().map(|err| {
                warn!("starting the registered session failed: {err:#}");
                t!("Your account was created. Sign in to continue.")
            }),
        }
    }
}

pub(super) struct PendingRegistration {
    client: Client,
    // Clean up the unused store on cancellation or when the homeserver declines registration.
    store: LoginStore,
    passphrase: String,
    request: register::v3::Request,
    flow: Flow,
    /// Typed into the form; each is sent once, when its stage comes up.
    token: Option<String>,
    accept_terms: bool,
    email: Option<String>,
    /// Stages answered from the form: the server refusing one of those goes
    /// back to the form with an error instead of asking again.
    answered_from_form: Vec<AuthType>,
}

impl PendingRegistration {
    async fn new(
        core: &Core,
        RegistrationRequest {
            homeserver,
            username,
            password,
            token,
            accept_terms,
            email,
        }: RegistrationRequest,
    ) -> Result<Self> {
        let homeserver = homeserver.trim();
        if homeserver.is_empty() || password.is_empty() {
            bail!(diddy_i18n::t!("Enter a homeserver and password."));
        }
        let username = normalize_registration_username(&username)?;
        let store = LoginStore::create(&core.inner.paths.stores_dir())?;
        let passphrase = session::random_string(32);
        let client = core
            .client_builder()
            .server_name_or_homeserver_url(homeserver);
        #[cfg(not(target_family = "wasm"))]
        let client = client.sqlite_store_with_config_and_cache_path(
            super::store_config(store.path(), &passphrase),
            None::<std::path::PathBuf>,
        );
        #[cfg(target_family = "wasm")]
        let client = client.indexeddb_store(&store.path().to_string_lossy(), Some(&passphrase));
        let client = core
            .with_sender_trust(client)
            .handle_refresh_tokens()
            .build()
            .await
            .map_err(crate::tasks::error)
            .context(diddy_i18n::t!("Homeserver not found."))?;

        // Some homeservers omit the endpoint. Registration is authoritative.
        if let Some(status) = availability(&client, &username).await
            && status != UsernameAvailability::Free
        {
            bail!("{}", status.message());
        }

        let mut request = register::v3::Request::new();
        request.username = Some(username);
        request.password = Some(password);
        request.initial_device_display_name = Some(crate::device_display_name().to_owned());
        request.refresh_token = true;
        let email = email
            .map(|email| email.trim().to_owned())
            .filter(|email| !email.is_empty());
        Ok(Self {
            client,
            store,
            passphrase,
            request,
            flow: Flow {
                with_email: email.is_some(),
                ..Flow::default()
            },
            token: token
                .map(|token| token.trim().to_owned())
                .filter(|token| !token.is_empty()),
            accept_terms,
            email,
            answered_from_form: Vec::new(),
        })
    }

    /// Returns a UI prompt or reports that the server created the account.
    async fn advance(
        &mut self,
        mut auth: Option<AuthData>,
    ) -> Result<Option<RegistrationProgress>> {
        // For fallback acknowledgements auth.type is deliberately absent. Keep track of
        // which stage the user was answering so an incomplete browser task can be retried.
        let mut submitted = auth.as_ref().and(self.flow.stage.clone());

        loop {
            let mut request = self.request.clone();
            request.auth = auth.take();
            let err = match self.client.matrix_auth().register(request).await {
                Ok(_) => return Ok(None),
                Err(err) => err,
            };
            let Some(info) = err.as_uiaa_response() else {
                let kind = err.client_api_error_kind();
                if submitted.is_none()
                    && (matches!(kind, Some(ErrorKind::Forbidden | ErrorKind::Unrecognized))
                        || err.as_client_api_error().is_some_and(|err| {
                            matches!(err.status_code.as_u16(), 401 | 403 | 404 | 405 | 501)
                        }))
                {
                    if let Some(step) = browser_signup(&self.client).await {
                        return Ok(Some(RegistrationProgress { step, error: None }));
                    }
                    bail!(diddy_i18n::t!("Registration is disabled on this server."));
                }
                let message = kind
                    .map_or(t!("Could not complete registration. Try again."), |kind| {
                        registration_error(Some(kind), submitted.as_ref())
                    });
                bail!("{message}");
            };

            let kind = info.auth_error.as_ref().map(|error| &error.kind);
            if matches!(
                kind,
                Some(
                    ErrorKind::WeakPassword
                        | ErrorKind::UserInUse
                        | ErrorKind::InvalidUsername
                        | ErrorKind::Exclusive
                )
            ) {
                bail!("{}", registration_error(kind, submitted.as_ref()));
            }
            let Some(stage) = self.flow.update(info)? else {
                if let Some(step) = browser_signup(&self.client).await {
                    return Ok(Some(RegistrationProgress { step, error: None }));
                }
                bail!(diddy_i18n::t!(
                    "This server requires a registration method Diddy does not support."
                ));
            };
            let repeated = submitted.as_ref() == Some(&stage);
            if repeated && self.answered_from_form.contains(&stage) {
                bail!("{}", registration_error(kind, submitted.as_ref()));
            }
            if let Some(action) = form_action(&stage, &mut self.token, &mut self.accept_terms) {
                auth = Some(self.flow.auth(action)?);
                self.answered_from_form.push(stage.clone());
                submitted = Some(stage);
                continue;
            }
            if stage == AuthType::EmailIdentity && !self.flow.email_in_browser {
                if let Some(verification) = self.flow.email.as_ref()
                    && verification.sid.is_some()
                {
                    // The mail went out; the server wants the link opened first.
                    return Ok(Some(RegistrationProgress {
                        step: RegistrationStep::EmailSent {
                            address: verification.address.clone(),
                        },
                        error: repeated.then_some(diddy_i18n::text(EMAIL_NOT_CONFIRMED)),
                    }));
                }
                if let Some(address) = self.email.take() {
                    return self.send_email(address).await.map(Some);
                }
                return Ok(Some(RegistrationProgress {
                    step: RegistrationStep::EmailAddress { address: None },
                    error: None,
                }));
            }
            if stage == AuthType::Dummy {
                if repeated || kind.is_some() {
                    bail!("{}", registration_error(kind, submitted.as_ref()));
                }
                let mut dummy = Dummy::new();
                dummy.session.clone_from(&self.flow.session);
                auth = Some(AuthData::Dummy(dummy));
                submitted = Some(stage);
                continue;
            }

            let error =
                (repeated || kind.is_some()).then(|| registration_error(kind, submitted.as_ref()));
            let step = self.flow.prompt(&self.client.homeserver())?;
            return Ok(Some(RegistrationProgress { step, error }));
        }
    }
}

impl PendingRegistration {
    /// Asks the homeserver to mail a verification link to `address`
    /// (`/register/email/requestToken`). The same address keeps its client
    /// secret and counts up the send attempt, so asking again resends the
    /// mail. A server that cannot do this sends the person to its browser
    /// page instead.
    async fn send_email(&mut self, address: String) -> Result<RegistrationProgress> {
        let address = address.trim().to_owned();
        if let Some(problem) = email_problem(&address) {
            return Ok(RegistrationProgress {
                step: RegistrationStep::EmailAddress {
                    address: Some(address),
                },
                error: Some(problem),
            });
        }
        let verification = match &mut self.flow.email {
            Some(verification) if verification.address == address => verification,
            slot => slot.insert(EmailVerification::new(address.clone())),
        };
        verification.send_attempt += 1;
        let request = request_registration_token_via_email::v3::Request::new(
            verification.client_secret.clone(),
            address.clone(),
            UInt::from(verification.send_attempt),
        );
        match self.client.send(request).await {
            Ok(response) => {
                verification.sid = Some(response.sid);
                Ok(RegistrationProgress {
                    step: RegistrationStep::EmailSent { address },
                    error: None,
                })
            }
            Err(err) => {
                let status = err
                    .as_client_api_error()
                    .map(|err| err.status_code.as_u16());
                match email_send_error(err.client_api_error_kind(), status) {
                    Some(message) => {
                        // A new try starts with a new mail.
                        if let Some(verification) = &mut self.flow.email {
                            verification.sid = None;
                        }
                        Ok(RegistrationProgress {
                            step: RegistrationStep::EmailAddress {
                                address: Some(address),
                            },
                            error: Some(message),
                        })
                    }
                    None => {
                        warn!("the homeserver cannot send registration mails, using its web page");
                        self.flow.email_in_browser = true;
                        self.flow.email = None;
                        Ok(RegistrationProgress {
                            step: self.flow.prompt(&self.client.homeserver())?,
                            error: None,
                        })
                    }
                }
            }
        }
    }
}

/// A verification mail of the email stage.
struct EmailVerification {
    address: String,
    client_secret: OwnedClientSecret,
    /// How often the mail was asked for; the server sends again only for a
    /// higher number.
    send_attempt: u32,
    /// The server's id of the mail, once it was sent.
    sid: Option<OwnedSessionId>,
}

impl EmailVerification {
    fn new(address: String) -> Self {
        Self {
            address,
            client_secret: ClientSecret::new(),
            send_attempt: 0,
            sid: None,
        }
    }
}

const EMAIL_NOT_CONFIRMED: &str = diddy_i18n::t_mark!(
    "Open the link in the email first, then continue. Check your spam folder if it is not there."
);

/// Why `address` cannot be a verification address, if it cannot: one `@`
/// with something on both sides, a dot in the domain, no spaces.
pub fn email_problem(address: &str) -> Option<&'static str> {
    let address = address.trim();
    if address.is_empty() {
        return Some(diddy_i18n::t!("Enter your email address."));
    }
    let valid = address.split_once('@').is_some_and(|(local, domain)| {
        !local.is_empty()
            && !domain.contains('@')
            && domain.split('.').filter(|part| !part.is_empty()).count() >= 2
            && !domain.starts_with('.')
            && !domain.ends_with('.')
    }) && !address.chars().any(char::is_whitespace);
    (!valid).then_some(diddy_i18n::t!("Enter a valid email address."))
}

/// What to tell the person when the server did not send the verification
/// mail. `None` when the server cannot send it at all (no such endpoint, or
/// no mail set up), which falls back to its browser page.
fn email_send_error(kind: Option<&ErrorKind>, status: Option<u16>) -> Option<&'static str> {
    match kind {
        Some(ErrorKind::ThreepidInUse) => {
            Some(diddy_i18n::t!("This email address is already in use."))
        }
        Some(ErrorKind::ThreepidDenied) => Some(diddy_i18n::t!(
            "This server does not accept this email address."
        )),
        Some(ErrorKind::InvalidParam | ErrorKind::BadJson) => {
            Some(diddy_i18n::t!("Enter a valid email address."))
        }
        Some(ErrorKind::LimitExceeded(_)) => {
            Some(diddy_i18n::t!("Too many attempts. Try again later."))
        }
        Some(
            ErrorKind::Unrecognized
            | ErrorKind::ThreepidMediumNotSupported
            | ErrorKind::ServerNotTrusted,
        ) => None,
        _ if matches!(status, Some(404 | 405 | 501)) => None,
        _ => Some(diddy_i18n::t!("Failed to send verification Email request.")),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsernameAvailability {
    Free,
    Taken,
    Reserved,
    Invalid,
}

impl UsernameAvailability {
    pub fn message(self) -> &'static str {
        match self {
            Self::Free => diddy_i18n::t!("This username is free."),
            Self::Taken => diddy_i18n::t!("This username is already taken."),
            Self::Reserved => diddy_i18n::t!("This username is reserved."),
            Self::Invalid => diddy_i18n::t!("The server rejected that username."),
        }
    }

    fn from_error(kind: &ErrorKind) -> Option<Self> {
        match kind {
            ErrorKind::UserInUse => Some(Self::Taken),
            ErrorKind::Exclusive => Some(Self::Reserved),
            ErrorKind::InvalidUsername => Some(Self::Invalid),
            _ => None,
        }
    }
}

impl Core {
    /// An advisory check. A missing endpoint or transient error must never
    /// be advertised as an available name.
    pub fn username_availability(
        &self,
        homeserver: String,
        username: String,
    ) -> CoreFuture<Option<UsernameAvailability>> {
        let core = self.clone();
        self.run(async move {
            let username = normalize_registration_username(&username)?;
            let builder = core
                .client_builder()
                .server_name_or_homeserver_url(&homeserver);
            let client = super::homeserver::build(builder, &homeserver).await?;
            Ok(availability(&client, &username).await)
        })
    }
}

impl Core {
    /// What the form should ask for. Probes the server the way other clients
    /// do: a registration request without a body, which only answers with the
    /// flows it would accept. `None` when the server does not list any (it
    /// registers in the browser, or could not be asked).
    pub fn registration_form(&self, homeserver: String) -> CoreFuture<Option<RegistrationForm>> {
        let core = self.clone();
        self.run(async move {
            let builder = core
                .client_builder()
                .server_name_or_homeserver_url(&homeserver);
            let client = super::homeserver::build(builder, &homeserver).await?;
            let Err(err) = client.send(register::v3::Request::new()).await else {
                return Ok(None);
            };
            let Some(info) = err.as_uiaa_response() else {
                return Ok(None);
            };
            let terms = info
                .params::<LoginTermsParams>(&AuthType::Terms)
                .ok()
                .flatten();
            Ok(choose_flow(&info.flows, false)
                .map(|_| RegistrationForm::from_flows(&info.flows, terms.as_ref())))
        })
    }
}

async fn availability(client: &Client, username: &str) -> Option<UsernameAvailability> {
    match client
        .send(get_username_availability::v3::Request::new(
            username.to_owned(),
        ))
        .await
    {
        Ok(response) if response.available => Some(UsernameAvailability::Free),
        Ok(_) => Some(UsernameAvailability::Taken),
        Err(err) => err
            .client_api_error_kind()
            .and_then(UsernameAvailability::from_error),
    }
}

#[derive(Default)]
struct Flow {
    stages: Vec<AuthType>,
    session: Option<String>,
    stage: Option<AuthType>,
    terms: Option<LoginTermsParams>,
    /// An address was typed, so a flow that verifies it is preferred.
    with_email: bool,
    /// The verification mail Diddy asked the server for.
    email: Option<EmailVerification>,
    /// The server cannot send the mail for Diddy: the email stage is done on
    /// its web page, as a CAPTCHA.
    email_in_browser: bool,
}

impl Flow {
    fn update(&mut self, info: &UiaaInfo) -> Result<Option<AuthType>> {
        let new_session = info.session.is_some() && self.session != info.session;
        if self.stages.is_empty() || new_session {
            let Some(stages) = choose_flow(&info.flows, self.with_email) else {
                return Ok(None);
            };
            self.stages = stages.to_vec();
            self.session.clone_from(&info.session);
            self.terms = None;
        }
        if let Ok(Some(terms)) = info.params::<LoginTermsParams>(&AuthType::Terms) {
            self.terms = Some(terms);
        }
        let stage = self
            .stages
            .iter()
            .find(|stage| !info.completed.contains(stage))
            .context(diddy_i18n::t!(
                "The server did not finish registration after verification."
            ))?;
        self.stage = Some(stage.clone());
        Ok(self.stage.clone())
    }

    fn prompt(&self, homeserver: &Url) -> Result<RegistrationStep> {
        match &self.stage {
            Some(AuthType::RegistrationToken) => Ok(RegistrationStep::Token),
            Some(AuthType::Terms) => Ok(RegistrationStep::Terms {
                policies: policies(self.terms.as_ref())?,
            }),
            Some(stage @ (AuthType::ReCaptcha | AuthType::EmailIdentity)) => {
                let session = self
                    .session
                    .as_deref()
                    .context(diddy_i18n::t!("Missing registration session."))?;
                let mut url = homeserver.clone();
                url.set_query(None);
                url.set_fragment(None);
                url.path_segments_mut()
                    .map_err(|()| anyhow::anyhow!(diddy_i18n::t!("Invalid homeserver URL.")))?
                    .pop_if_empty()
                    .extend([
                        "_matrix",
                        "client",
                        "v3",
                        "auth",
                        stage.as_str(),
                        "fallback",
                        "web",
                    ]);
                url.query_pairs_mut().append_pair("session", session);
                let verification = if *stage == AuthType::ReCaptcha {
                    RegistrationVerification::Captcha
                } else {
                    RegistrationVerification::Email
                };
                Ok(RegistrationStep::Fallback {
                    url: url.into(),
                    verification,
                })
            }
            _ => bail!(diddy_i18n::t!(
                "The server did not provide a registration step."
            )),
        }
    }

    fn auth(&self, action: RegistrationAction) -> Result<AuthData> {
        match (&self.stage, action) {
            (Some(AuthType::RegistrationToken), RegistrationAction::Token(token)) => {
                let token = token.trim();
                if token.is_empty() {
                    bail!(diddy_i18n::t!("Enter the registration token."));
                }
                let mut auth = RegistrationToken::new(token.to_owned());
                auth.session.clone_from(&self.session);
                Ok(AuthData::RegistrationToken(auth))
            }
            (Some(AuthType::Terms), RegistrationAction::AcceptTerms) => {
                let mut auth = Terms::new();
                auth.session.clone_from(&self.session);
                Ok(AuthData::Terms(auth))
            }
            (Some(AuthType::EmailIdentity), RegistrationAction::Continue)
                if !self.email_in_browser =>
            {
                let verification = self
                    .email
                    .as_ref()
                    .context(diddy_i18n::t!("Enter your email address first."))?;
                let sid = verification
                    .sid
                    .clone()
                    .context(diddy_i18n::t!("Send the verification email first."))?;
                let credentials =
                    ThirdpartyIdCredentials::new(sid, verification.client_secret.clone());
                let mut data = serde_json::Map::new();
                data.insert(
                    "threepid_creds".to_owned(),
                    serde_json::to_value(credentials)?,
                );
                Ok(AuthData::new(
                    AuthType::EmailIdentity.as_str(),
                    self.session.clone(),
                    data,
                )?)
            }
            (Some(AuthType::ReCaptcha | AuthType::EmailIdentity), RegistrationAction::Continue) => {
                let session = self
                    .session
                    .clone()
                    .context(diddy_i18n::t!("Missing registration session."))?;
                Ok(AuthData::FallbackAcknowledgement(
                    FallbackAcknowledgement::new(session),
                ))
            }
            _ => bail!(diddy_i18n::t!(
                "That action does not match the current registration step."
            )),
        }
    }
}

/// The answer the form already holds for `stage`, taken so that it is sent
/// once.
fn form_action(
    stage: &AuthType,
    token: &mut Option<String>,
    accept_terms: &mut bool,
) -> Option<RegistrationAction> {
    match stage {
        AuthType::RegistrationToken => token.take().map(RegistrationAction::Token),
        AuthType::Terms if std::mem::take(accept_terms) => Some(RegistrationAction::AcceptTerms),
        _ => None,
    }
}

/// The flows whose every stage Diddy can complete.
fn supported_flows(flows: &[AuthFlow]) -> impl Iterator<Item = &AuthFlow> + Clone {
    flows.iter().filter(|flow| {
        !flow.stages.is_empty()
            && flow.stages.iter().all(|stage| {
                matches!(
                    stage,
                    AuthType::Dummy
                        | AuthType::RegistrationToken
                        | AuthType::Terms
                        | AuthType::ReCaptcha
                        | AuthType::EmailIdentity
                )
            })
    })
}

fn choose_flow(flows: &[AuthFlow], with_email: bool) -> Option<&[AuthType]> {
    let supported = supported_flows(flows);
    supported
        .clone()
        .find(|flow| flow.stages.contains(&AuthType::EmailIdentity) == with_email)
        .or_else(|| supported.clone().next())
        .map(|flow| flow.stages.as_slice())
}

fn policies(terms: Option<&LoginTermsParams>) -> Result<Vec<RegistrationPolicy>> {
    let terms = terms.context(diddy_i18n::t!(
        "The server did not provide links to its terms."
    ))?;
    if terms.policies.is_empty() {
        bail!(diddy_i18n::t!(
            "The server did not provide links to its terms."
        ));
    }
    terms
        .policies
        .values()
        .map(|policy| {
            let translation = policy
                .translations
                .get("en")
                .or_else(|| policy.translations.get("en-US"))
                .or_else(|| policy.translations.get("en_US"))
                .or_else(|| policy.translations.values().next())
                .context(diddy_i18n::t!(
                    "The server did not provide a link to a required policy."
                ))?;
            let url = web_url(&translation.url).context(diddy_i18n::t!(
                "The server provided an invalid policy link."
            ))?;
            Ok(RegistrationPolicy {
                name: translation.name.clone(),
                url,
            })
        })
        .collect()
}

fn web_url(value: &str) -> Option<String> {
    let url = Url::parse(value).ok()?;
    (matches!(url.scheme(), "http" | "https") && url.host().is_some()).then(|| url.into())
}

#[derive(Deserialize)]
struct BrowserSignupMetadata {
    issuer: String,
    account_management_uri: Option<String>,
    #[serde(rename = "org.matrix.msc4191.account_management_uri")]
    unstable_account_management_uri: Option<String>,
    #[serde(default)]
    prompt_values_supported: Vec<String>,
    registration_endpoint: Option<String>,
}

impl BrowserSignupMetadata {
    fn step(&self) -> Option<RegistrationStep> {
        web_url(&self.issuer)?;
        // OAuth registration_endpoint registers OAuth clients. Offer the user-facing account URL.
        let url = [
            self.account_management_uri.as_deref(),
            self.unstable_account_management_uri.as_deref(),
        ]
        .into_iter()
        .flatten()
        .find_map(web_url);
        // The OAuth login needs a way to get a client id, as in `oauth::discover`.
        let can_create = self.registration_endpoint.is_some()
            && self
                .prompt_values_supported
                .iter()
                .any(|prompt| prompt == "create");
        Some(RegistrationStep::BrowserSignup { url, can_create })
    }
}

async fn browser_signup(client: &Client) -> Option<RegistrationStep> {
    let response = client
        .send(get_authorization_server_metadata::v1::Request::new())
        .await
        .ok()?;
    // Only a browser link and whether `prompt=create` is on offer; the OAuth login proper is in `oauth.rs`.
    response
        .metadata
        .deserialize_as_unchecked::<BrowserSignupMetadata>()
        .ok()?
        .step()
}

fn registration_error(kind: Option<&ErrorKind>, submitted: Option<&AuthType>) -> &'static str {
    match (kind, submitted) {
        (Some(ErrorKind::UserInUse), _) => UsernameAvailability::Taken.message(),
        (Some(ErrorKind::Exclusive), _) => UsernameAvailability::Reserved.message(),
        (Some(ErrorKind::InvalidUsername), _) => {
            diddy_i18n::t!("The server rejected that username.")
        }
        (Some(ErrorKind::WeakPassword), _) => {
            diddy_i18n::t!("The password is too weak. Choose a stronger password.")
        }
        (Some(ErrorKind::LimitExceeded(_)), _) => {
            diddy_i18n::t!("Too many attempts. Try again later.")
        }
        (
            None
            | Some(
                ErrorKind::Unauthorized
                | ErrorKind::Forbidden
                | ErrorKind::InvalidParam
                | ErrorKind::NotFound
                | ErrorKind::UnknownToken(_),
            ),
            Some(AuthType::RegistrationToken),
        ) => diddy_i18n::t!("That registration token is invalid or expired."),
        (
            None | Some(ErrorKind::Unauthorized | ErrorKind::Forbidden),
            Some(AuthType::ReCaptcha | AuthType::EmailIdentity),
        ) => diddy_i18n::t!("Finish verification in your browser, then try again."),
        (None | Some(ErrorKind::Unauthorized | ErrorKind::Forbidden), Some(AuthType::Terms)) => {
            diddy_i18n::t!("The server did not accept the terms confirmation.")
        }
        (Some(ErrorKind::Forbidden | ErrorKind::Unrecognized), None) => {
            diddy_i18n::t!("Registration is disabled on this server.")
        }
        _ => diddy_i18n::t!("Registration failed. Try again."),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{json, to_value};

    use super::*;

    #[test]
    fn username_is_a_normalized_localpart() {
        assert_eq!(
            normalize_registration_username("  Alice-9._=/+ ").unwrap(),
            "alice-9._=/+",
        );
        for username in [
            "",
            "  ",
            "@alice:example.org",
            "alice:example.org",
            "Ålice",
            "a b",
            "a%20b",
        ] {
            assert!(
                normalize_registration_username(username).is_err(),
                "{username}"
            );
        }
    }

    #[test]
    fn chooses_first_flow_with_all_stages_supported() {
        let first = vec![
            AuthType::Terms,
            AuthType::RegistrationToken,
            AuthType::EmailIdentity,
        ];
        let flows = [
            AuthFlow::new(vec![AuthType::Dummy, AuthType::Msisdn]),
            AuthFlow::default(),
            AuthFlow::new(first.clone()),
            AuthFlow::new(vec![AuthType::Dummy]),
        ];
        // Only one supported flow: it is followed with or without an address.
        assert_eq!(choose_flow(&flows[..3], true), Some(first.as_slice()));
        assert_eq!(choose_flow(&flows[..3], false), Some(first.as_slice()));
        assert_eq!(choose_flow(&flows[..2], false), None);
        assert_eq!(choose_flow(&flows, true), Some(first.as_slice()));
        assert_eq!(
            choose_flow(&flows, false),
            Some([AuthType::Dummy].as_slice())
        );
    }

    #[test]
    fn the_email_field_is_optional_when_some_flows_skip_it() {
        let email = AuthFlow::new(vec![AuthType::EmailIdentity]);
        let dummy = AuthFlow::new(vec![AuthType::Dummy]);
        let phone = AuthFlow::new(vec![AuthType::Msisdn]);
        assert_eq!(EmailField::from_flows(&[]), EmailField::None);
        assert_eq!(
            EmailField::from_flows(std::slice::from_ref(&dummy)),
            EmailField::None
        );
        assert_eq!(
            EmailField::from_flows(&[email.clone(), dummy]),
            EmailField::Optional
        );
        // A flow Diddy cannot follow does not make the address optional.
        assert_eq!(
            EmailField::from_flows(&[email.clone(), phone]),
            EmailField::Required
        );
        assert_eq!(EmailField::Required.label(), "Email");
        assert_eq!(EmailField::Optional.label(), "Email (Optional)");
    }

    #[test]
    fn only_plausible_addresses_get_a_mail() {
        assert_eq!(email_problem(" alice@example.org "), None);
        assert_eq!(email_problem("a.b+c@mail.example.co.uk"), None);
        assert_eq!(email_problem(""), Some("Enter your email address."));
        assert_eq!(email_problem("   "), Some("Enter your email address."));
        for wrong in [
            "alice",
            "alice@",
            "@example.org",
            "alice@example",
            "alice@@example.org",
            "alice@example.org.",
            "alice@.example.org",
            "al ice@example.org",
        ] {
            assert_eq!(
                email_problem(wrong),
                Some("Enter a valid email address."),
                "{wrong}"
            );
        }
    }

    #[test]
    fn a_server_without_mail_falls_back_to_its_web_page() {
        assert_eq!(email_send_error(Some(&ErrorKind::Unrecognized), None), None);
        assert_eq!(
            email_send_error(Some(&ErrorKind::ThreepidMediumNotSupported), Some(400)),
            None
        );
        assert_eq!(email_send_error(None, Some(404)), None);
        assert_eq!(
            email_send_error(Some(&ErrorKind::ThreepidInUse), Some(400)),
            Some("This email address is already in use.")
        );
        assert_eq!(
            email_send_error(Some(&ErrorKind::ThreepidDenied), Some(403)),
            Some("This server does not accept this email address.")
        );
        assert_eq!(
            email_send_error(None, Some(500)),
            Some("Failed to send verification Email request.")
        );
        assert_eq!(
            email_send_error(None, None),
            Some("Failed to send verification Email request.")
        );
    }

    #[test]
    fn a_sent_mail_is_answered_with_its_credentials() {
        let mut flow = Flow {
            stages: vec![AuthType::EmailIdentity],
            session: Some("abc".into()),
            stage: Some(AuthType::EmailIdentity),
            ..Flow::default()
        };
        // Nothing sent yet: nothing to answer with.
        assert!(flow.auth(RegistrationAction::Continue).is_err());
        let mut verification = EmailVerification::new("alice@example.org".into());
        verification.sid = Some(OwnedSessionId::try_from("sid1").unwrap());
        let secret = verification.client_secret.clone();
        flow.email = Some(verification);
        let auth = flow.auth(RegistrationAction::Continue).unwrap();
        assert_eq!(
            to_value(&auth).unwrap(),
            json!({
                "type": "m.login.email.identity",
                "session": "abc",
                "threepid_creds": { "sid": "sid1", "client_secret": secret.as_str() },
            })
        );
        // Done in the browser, the stage is acknowledged as a fallback.
        flow.email_in_browser = true;
        assert!(matches!(
            flow.auth(RegistrationAction::Continue).unwrap(),
            AuthData::FallbackAcknowledgement(_)
        ));
    }

    #[test]
    fn the_form_follows_the_chosen_flow() {
        let terms: LoginTermsParams = serde_json::from_value(json!({ "policies": { "privacy": {
            "version": "1.0", "en": { "name": "Privacy Policy", "url": "https://example.org/privacy" }
        } } }))
        .unwrap();
        let flows = [
            AuthFlow::new(vec![AuthType::Msisdn]),
            AuthFlow::new(vec![
                AuthType::RegistrationToken,
                AuthType::Terms,
                AuthType::ReCaptcha,
                AuthType::EmailIdentity,
            ]),
        ];
        let form = RegistrationForm::from_flows(&flows, Some(&terms));
        assert!(form.token && form.captcha);
        assert_eq!(form.email, EmailField::Required);
        assert_eq!(
            form.terms,
            vec![RegistrationPolicy {
                name: "Privacy Policy".into(),
                url: "https://example.org/privacy".into(),
            }]
        );
        // Open registration needs nothing but the account details.
        let open = [AuthFlow::new(vec![AuthType::Dummy])];
        assert_eq!(
            RegistrationForm::from_flows(&open, None),
            RegistrationForm::default()
        );
        // Terms without usable policy links stay a step of their own.
        let only_terms = [AuthFlow::new(vec![AuthType::Terms])];
        assert!(
            RegistrationForm::from_flows(&only_terms, None)
                .terms
                .is_empty()
        );
    }

    #[test]
    fn form_answers_are_sent_once_when_their_stage_comes_up() {
        let mut token = Some("secret".to_owned());
        let mut accepted = true;
        assert_eq!(
            form_action(&AuthType::Dummy, &mut token, &mut accepted),
            None
        );
        assert_eq!(
            form_action(&AuthType::RegistrationToken, &mut token, &mut accepted),
            Some(RegistrationAction::Token("secret".into()))
        );
        assert_eq!(
            form_action(&AuthType::RegistrationToken, &mut token, &mut accepted),
            None
        );
        assert_eq!(
            form_action(&AuthType::Terms, &mut token, &mut accepted),
            Some(RegistrationAction::AcceptTerms)
        );
        assert_eq!(
            form_action(&AuthType::Terms, &mut token, &mut accepted),
            None
        );
        // An unchecked box is not an acceptance.
        let mut declined = false;
        assert_eq!(
            form_action(&AuthType::Terms, &mut None, &mut declined),
            None
        );
    }

    #[test]
    fn availability_distinguishes_reserved_names_and_unknown_failures() {
        use UsernameAvailability as Status;
        assert_eq!(Status::Free.message(), "This username is free.");
        assert_eq!(
            Status::from_error(&ErrorKind::UserInUse),
            Some(Status::Taken)
        );
        assert_eq!(
            Status::from_error(&ErrorKind::Exclusive),
            Some(Status::Reserved)
        );
        assert_eq!(Status::Reserved.message(), "This username is reserved.");
        assert_eq!(
            Status::from_error(&ErrorKind::InvalidUsername),
            Some(Status::Invalid)
        );
        assert_eq!(Status::from_error(&ErrorKind::Unrecognized), None);
    }

    #[test]
    fn maps_account_and_stage_errors() {
        assert_eq!(
            registration_error(Some(&ErrorKind::UserInUse), None),
            "This username is already taken."
        );
        assert_eq!(
            registration_error(Some(&ErrorKind::WeakPassword), Some(&AuthType::Dummy)),
            "The password is too weak. Choose a stronger password.",
        );
        assert_eq!(
            registration_error(
                Some(&ErrorKind::Unauthorized),
                Some(&AuthType::RegistrationToken)
            ),
            "That registration token is invalid or expired.",
        );
        assert_eq!(
            registration_error(Some(&ErrorKind::Forbidden), None),
            "Registration is disabled on this server."
        );
        assert_eq!(
            registration_error(None, Some(&AuthType::EmailIdentity)),
            "Finish verification in your browser, then try again.",
        );
    }

    #[test]
    fn follows_server_completed_stages_and_keeps_the_session() {
        let mut info: UiaaInfo = serde_json::from_value(json!({
            "flows": [{ "stages": [
                "m.login.dummy", "m.login.registration_token", "m.login.terms",
                "m.login.recaptcha", "m.login.email.identity"
            ] }],
            "session": "a&b#c",
            "params": {
                "m.login.terms": { "policies": { "privacy": {
                    "version": "1.0", "en": { "name": "Privacy Policy", "url": "https://example.org/privacy" }
                } } }
            }
        })).unwrap();
        let homeserver = Url::parse("https://matrix.example.org/matrix/").unwrap();
        let mut flow = Flow::default();

        assert_eq!(flow.update(&info).unwrap(), Some(AuthType::Dummy));
        info.params = None;
        info.completed.push(AuthType::Dummy);
        assert_eq!(
            flow.update(&info).unwrap(),
            Some(AuthType::RegistrationToken)
        );
        assert_eq!(flow.prompt(&homeserver).unwrap(), RegistrationStep::Token);
        assert!(flow.auth(RegistrationAction::AcceptTerms).is_err());
        assert_eq!(
            to_value(
                flow.auth(RegistrationAction::Token(" invite ".into()))
                    .unwrap()
            )
            .unwrap(),
            json!({"type": "m.login.registration_token", "token": "invite", "session": "a&b#c"}),
        );
        assert_eq!(
            flow.update(&info).unwrap(),
            Some(AuthType::RegistrationToken)
        );

        info.completed.push(AuthType::RegistrationToken);
        assert_eq!(flow.update(&info).unwrap(), Some(AuthType::Terms));
        assert_eq!(
            flow.prompt(&homeserver).unwrap(),
            RegistrationStep::Terms {
                policies: vec![RegistrationPolicy {
                    name: "Privacy Policy".into(),
                    url: "https://example.org/privacy".into(),
                }]
            },
        );
        assert_eq!(
            to_value(flow.auth(RegistrationAction::AcceptTerms).unwrap()).unwrap(),
            json!({"type": "m.login.terms", "session": "a&b#c"}),
        );

        info.completed.push(AuthType::Terms);
        assert_eq!(flow.update(&info).unwrap(), Some(AuthType::ReCaptcha));
        assert_eq!(
            flow.prompt(&homeserver).unwrap(),
            RegistrationStep::Fallback {
                url: "https://matrix.example.org/matrix/_matrix/client/v3/auth/m.login.recaptcha/fallback/web?session=a%26b%23c".into(),
                verification: RegistrationVerification::Captcha,
            },
        );
        assert_eq!(
            to_value(flow.auth(RegistrationAction::Continue).unwrap()).unwrap(),
            json!({"session": "a&b#c"}),
        );
        assert_eq!(flow.update(&info).unwrap(), Some(AuthType::ReCaptcha));
        info.completed.push(AuthType::ReCaptcha);
        assert_eq!(flow.update(&info).unwrap(), Some(AuthType::EmailIdentity));
        assert_eq!(
            flow.prompt(&homeserver).unwrap(),
            RegistrationStep::Fallback {
                url: "https://matrix.example.org/matrix/_matrix/client/v3/auth/m.login.email.identity/fallback/web?session=a%26b%23c".into(),
                verification: RegistrationVerification::Email,
            },
        );
        info.completed.push(AuthType::EmailIdentity);
        assert!(flow.update(&info).is_err());
    }

    #[test]
    fn accepts_only_web_urls_from_server_metadata() {
        assert!(web_url("https://auth.example.org/account").is_some());
        assert!(web_url("http://localhost:8008/terms").is_some());
        assert!(web_url("file:///etc/hosts").is_none());
        assert!(web_url("javascript:alert(1)").is_none());
    }

    #[test]
    fn browser_signup_uses_account_metadata_when_available() {
        let metadata: BrowserSignupMetadata = serde_json::from_value(json!({
            "issuer": "https://auth.example.org/",
            "registration_endpoint": "https://auth.example.org/clients/register",
        }))
        .unwrap();
        assert_eq!(
            metadata.step(),
            Some(RegistrationStep::BrowserSignup {
                url: None,
                can_create: false,
            })
        );

        let metadata: BrowserSignupMetadata = serde_json::from_value(json!({
            "issuer": "https://auth.example.org/",
            "account_management_uri": "https://auth.example.org/account",
            "org.matrix.msc4191.account_management_uri": "https://auth.example.org/legacy",
        }))
        .unwrap();
        assert_eq!(
            metadata.step(),
            Some(RegistrationStep::BrowserSignup {
                url: Some("https://auth.example.org/account".into()),
                can_create: false,
            })
        );
    }

    #[test]
    fn browser_signup_can_create_when_the_issuer_supports_prompt_create() {
        let metadata: BrowserSignupMetadata = serde_json::from_value(json!({
            "issuer": "https://auth.example.org/",
            "registration_endpoint": "https://auth.example.org/clients/register",
            "prompt_values_supported": ["none", "login", "create"],
        }))
        .unwrap();
        assert!(matches!(
            metadata.step(),
            Some(RegistrationStep::BrowserSignup {
                can_create: true,
                ..
            })
        ));

        // Without a way to register the client the sign-up cannot start.
        let metadata: BrowserSignupMetadata = serde_json::from_value(json!({
            "issuer": "https://auth.example.org/",
            "prompt_values_supported": ["create"],
        }))
        .unwrap();
        assert!(matches!(
            metadata.step(),
            Some(RegistrationStep::BrowserSignup {
                can_create: false,
                ..
            })
        ));
    }
}
