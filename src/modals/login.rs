use std::sync::Arc;
use std::time::Duration;

use auth_protocol::{BuildProfile, ErrorCode, RedeemAuthResponse};
use gettextrs::gettext;
use relm4::{
    adw,
    adw::prelude::{AdwDialogExt, PreferencesGroupExt},
    gtk,
    gtk::glib,
    gtk::prelude::{BoxExt, ButtonExt, GtkApplicationExt, OrientableExt, WidgetExt},
    Component, ComponentParts, ComponentSender, RelmWidgetExt,
};
use reqwest::Client;

use crate::oauth::{self, CallbackUri, OAuthError, PendingAttempt};
use crate::persistence::token::Credentials;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginStatus {
    Ready,
    Starting,
    Waiting,
    Redeeming,
    Failed,
}

type BrowserLauncher = Arc<dyn Fn(&str) -> Result<(), OAuthError> + Send + Sync>;
type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

pub struct LoginDialog {
    status: LoginStatus,
    error_message: Option<String>,
    action_label: String,
    progress_text: String,
    is_busy: bool,
    pending: Option<PendingAttempt>,
    terminal: bool,
    generation: u64,
    client: Client,
    broker_url: String,
    profile: BuildProfile,
    launcher: BrowserLauncher,
    now: Clock,
    #[cfg(test)]
    test_launched_urls: Arc<std::sync::Mutex<Vec<String>>>,
}

#[derive(Debug)]
pub enum LoginInput {
    Start,
    Cancel,
    Dismiss,
    Closed,
    AuthUri(CallbackUri),
    Timeout {
        generation: u64,
    },
    #[cfg(test)]
    ConfigureForTest {
        broker_url: String,
        profile: BuildProfile,
        launch_succeeds: bool,
        now: u64,
    },
}

#[derive(Debug, Clone)]
pub enum LoginOutput {
    LoggedIn(Credentials, String),
    Cancelled,
}

#[derive(Debug)]
pub enum LoginCommandOutput {
    StartFinished {
        generation: u64,
        result: Result<PendingAttempt, OAuthError>,
    },
    RedeemFinished {
        generation: u64,
        result: Result<RedeemAuthResponse, OAuthError>,
    },
}

fn login_error_message(error: &OAuthError) -> String {
    match error {
        OAuthError::BrowserLaunch => gettext("Could not open the browser. Please try again."),
        OAuthError::Network => {
            gettext("Could not reach the authentication service. Please try again.")
        }
        OAuthError::Configuration => gettext("Sign-in is not configured for this build."),
        OAuthError::Expired => gettext("The sign-in attempt expired. Please try again."),
        OAuthError::InvalidCallbackUri => gettext("The sign-in callback was rejected."),
        OAuthError::Protocol(error) => match error.code {
            ErrorCode::AuthorizationDenied => gettext("Sign-in was cancelled in the browser."),
            ErrorCode::AttemptExpired => gettext("The sign-in attempt expired. Please try again."),
            ErrorCode::RateLimited => {
                gettext("Too many sign-in attempts. Please wait and try again.")
            }
            ErrorCode::ExchangeFailed => {
                gettext("Instapaper could not complete sign-in. Please try again.")
            }
            ErrorCode::InvalidHandoff
            | ErrorCode::InvalidVerifier
            | ErrorCode::AttemptConsumed
            | ErrorCode::AttemptCancelled
            | ErrorCode::InvalidOAuthState
            | ErrorCode::BrowserSessionMismatch
            | ErrorCode::InvalidLaunch
            | ErrorCode::AttemptNotFound => {
                gettext("The sign-in callback is no longer valid. Please try again.")
            }
            _ => format!("{}: {}", gettext("Sign-in failed"), error),
        },
        _ => format!("{}: {}", gettext("Sign-in failed"), error),
    }
}

#[relm4::component(pub)]
impl Component for LoginDialog {
    type Init = ();
    type Input = LoginInput;
    type Output = LoginOutput;
    type CommandOutput = LoginCommandOutput;

    view! {
        adw::Dialog {
            set_title: &gettext("Login to Instapaper"),
            set_content_width: 400,
            set_content_height: 280,

            #[wrap(Some)]
            set_child = &adw::ToolbarView {
                add_top_bar = &adw::HeaderBar {
                    #[wrap(Some)]
                    set_title_widget = &adw::WindowTitle {
                        set_title: &gettext("Login to Instapaper"),
                    },
                },

                #[wrap(Some)]
                set_content = &gtk::Box {
                    set_orientation: gtk::Orientation::Vertical,
                    set_margin_all: 24,
                    set_spacing: 16,

                    adw::PreferencesGroup {
                        set_title: &gettext("Browser sign-in"),
                        set_description: Some(&gettext(
                            "Cauldron will open Instapaper in your browser. Sign in there and return here to finish."
                        )),
                    },

                    gtk::Box {
                        set_orientation: gtk::Orientation::Horizontal,
                        set_spacing: 12,
                        set_halign: gtk::Align::Center,

                        #[watch]
                        set_visible: model.is_busy,

                        adw::Spinner {
                            set_halign: gtk::Align::Center,
                            set_valign: gtk::Align::Center,
                        },

                        gtk::Label {
                            #[watch]
                            set_label: model.progress_text.as_str(),
                        },
                    },

                    gtk::Label {
                        #[watch]
                        set_visible: model.error_message.is_some(),
                        #[watch]
                        set_label: model.error_message.as_deref().unwrap_or(""),
                        add_css_class: "error",
                        set_wrap: true,
                    },

                    gtk::Box {
                        set_orientation: gtk::Orientation::Horizontal,
                        set_spacing: 12,
                        set_halign: gtk::Align::End,
                        set_valign: gtk::Align::End,
                        set_vexpand: true,

                        gtk::Button {
                            set_label: &gettext("Cancel"),
                            connect_clicked => LoginInput::Cancel,
                        },

                        if model.is_busy {
                            adw::Spinner {
                                set_halign: gtk::Align::Center,
                                set_valign: gtk::Align::Center,
                            }
                        } else {
                            gtk::Button {
                                #[watch]
                                set_label: model.action_label.as_str(),
                                add_css_class: "suggested-action",
                                connect_clicked => LoginInput::Start,
                            }
                        },
                    },
                },
            },

            connect_closed[sender] => move |_| {
                sender.input(LoginInput::Closed);
            },
        }
    }

    fn init(
        _init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let mut model = Self {
            status: LoginStatus::Ready,
            error_message: None,
            action_label: gettext("Sign in with browser"),
            progress_text: String::new(),
            is_busy: false,
            pending: None,
            terminal: false,
            generation: 0,
            client: oauth::client(),
            broker_url: oauth::broker_url().to_string(),
            profile: oauth::build_profile(),
            launcher: Arc::new(oauth::open_browser),
            now: Arc::new(oauth::now_seconds),
            #[cfg(test)]
            test_launched_urls: Arc::new(std::sync::Mutex::new(Vec::new())),
        };
        model.apply_status(LoginStatus::Ready);

        let widgets = view_output!();

        if !cfg!(test) {
            root.present(Some(&relm4::main_application().windows()[0]));
        }

        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, root: &Self::Root) {
        match message {
            LoginInput::Start => {
                if self.terminal || self.is_busy {
                    return;
                }
                self.generation = self.generation.wrapping_add(1);
                let generation = self.generation;
                self.pending = None;
                self.error_message = None;
                self.apply_status(LoginStatus::Starting);

                let client = self.client.clone();
                let broker_url = self.broker_url.clone();
                let profile = self.profile;
                let launcher = self.launcher.clone();
                let now = self.now.clone();

                sender.oneshot_command(async move {
                    let result = async {
                        let (pending, launch_url) =
                            oauth::start_login_for(&client, &broker_url, profile).await?;
                        launcher(&launch_url)?;
                        if pending.is_expired(now()) {
                            return Err(OAuthError::Expired);
                        }
                        Ok(pending)
                    }
                    .await;
                    LoginCommandOutput::StartFinished { generation, result }
                });
            }
            LoginInput::AuthUri(uri) => {
                if self.terminal || self.status != LoginStatus::Waiting {
                    return;
                }
                let Some(pending) = self.pending.as_ref() else {
                    return;
                };
                let handoff = match pending.validate_callback_at(uri.as_str(), (self.now)()) {
                    Ok(handoff) => handoff,
                    Err(OAuthError::Expired) => {
                        self.pending = None;
                        self.error_message = Some(login_error_message(&OAuthError::Expired));
                        self.apply_status(LoginStatus::Failed);
                        return;
                    }
                    Err(_) => {
                        self.error_message = Some(gettext("Sign-in callback was rejected"));
                        return;
                    }
                };

                let pending = self.pending.take().expect("pending login");
                self.generation = self.generation.wrapping_add(1);
                let generation = self.generation;
                self.error_message = None;
                self.apply_status(LoginStatus::Redeeming);

                let client = self.client.clone();
                let broker_url = self.broker_url.clone();
                sender.oneshot_command(async move {
                    let result = oauth::redeem(&client, &broker_url, &pending, handoff).await;
                    LoginCommandOutput::RedeemFinished { generation, result }
                });
            }
            LoginInput::Timeout { generation } => {
                if generation != self.generation || self.status != LoginStatus::Waiting {
                    return;
                }
                if self
                    .pending
                    .as_ref()
                    .is_none_or(|pending| pending.is_expired((self.now)()))
                {
                    self.pending = None;
                    self.error_message = Some(login_error_message(&OAuthError::Expired));
                    self.apply_status(LoginStatus::Failed);
                }
            }
            LoginInput::Cancel => {
                if self.terminal {
                    return;
                }
                self.terminal = true;
                self.generation = self.generation.wrapping_add(1);
                self.pending = None;
                root.close();
                let _ = sender.output(LoginOutput::Cancelled);
            }
            LoginInput::Dismiss => {
                self.terminal = true;
                self.generation = self.generation.wrapping_add(1);
                self.pending = None;
                root.close();
            }
            LoginInput::Closed => {
                if self.terminal {
                    return;
                }
                self.terminal = true;
                self.generation = self.generation.wrapping_add(1);
                self.pending = None;
                let _ = sender.output(LoginOutput::Cancelled);
            }
            #[cfg(test)]
            LoginInput::ConfigureForTest {
                broker_url,
                profile,
                launch_succeeds,
                now,
            } => {
                self.broker_url = broker_url;
                self.profile = profile;
                let launched_urls = self.test_launched_urls.clone();
                self.launcher = Arc::new(move |url| {
                    launched_urls.lock().unwrap().push(url.to_string());
                    if launch_succeeds {
                        Ok(())
                    } else {
                        Err(OAuthError::BrowserLaunch)
                    }
                });
                self.now = Arc::new(move || now);
            }
        }
    }

    fn update_cmd(
        &mut self,
        message: Self::CommandOutput,
        sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        match message {
            LoginCommandOutput::StartFinished { generation, result } => {
                if generation != self.generation || self.status != LoginStatus::Starting {
                    return;
                }
                match result {
                    Ok(pending) => {
                        let expires_at = pending.expires_at();
                        self.pending = Some(pending);
                        self.error_message = None;
                        self.apply_status(LoginStatus::Waiting);
                        if let Some(expires_at) = expires_at {
                            let remaining = expires_at.saturating_sub((self.now)()).max(1);
                            let generation = self.generation;
                            let sender = sender.clone();
                            glib::timeout_add_local_once(
                                Duration::from_secs(remaining),
                                move || {
                                    sender.input(LoginInput::Timeout { generation });
                                },
                            );
                        }
                    }
                    Err(error) => {
                        self.pending = None;
                        self.error_message = Some(login_error_message(&error));
                        self.apply_status(LoginStatus::Failed);
                    }
                }
            }
            LoginCommandOutput::RedeemFinished { generation, result } => {
                if generation != self.generation || self.status != LoginStatus::Redeeming {
                    return;
                }
                match result {
                    Ok(response) => {
                        let credentials = oauth::tokens_from_response(&response);
                        let username = response.user.username;
                        self.pending = None;
                        self.error_message = None;
                        self.terminal = true;
                        let _ = sender.output(LoginOutput::LoggedIn(credentials, username));
                    }
                    Err(error) => {
                        self.pending = None;
                        self.error_message = Some(login_error_message(&error));
                        self.apply_status(LoginStatus::Failed);
                    }
                }
            }
        }
    }
}

impl LoginDialog {
    fn apply_status(&mut self, status: LoginStatus) {
        self.status = status;
        match status {
            LoginStatus::Ready => {
                self.is_busy = false;
                self.progress_text.clear();
                self.action_label = gettext("Sign in with browser");
            }
            LoginStatus::Starting => {
                self.is_busy = true;
                self.progress_text = gettext("Opening your browser...");
            }
            LoginStatus::Waiting => {
                self.is_busy = true;
                self.progress_text = gettext("Waiting for sign-in in your browser...");
            }
            LoginStatus::Redeeming => {
                self.is_busy = true;
                self.progress_text = gettext("Completing sign-in...");
            }
            LoginStatus::Failed => {
                self.is_busy = false;
                self.progress_text.clear();
                self.action_label = gettext("Try again");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::ComponentTester;
    use mockito::Server;
    use std::time::{Duration, Instant};

    const NOW: u64 = 1_800_000_000;

    fn configure(
        tester: &ComponentTester<LoginDialog>,
        broker_url: &str,
        profile: BuildProfile,
        launch_succeeds: bool,
        now: u64,
    ) {
        tester.send_input(LoginInput::ConfigureForTest {
            broker_url: broker_url.to_string(),
            profile,
            launch_succeeds,
            now,
        });
        tester.process_events();
    }

    fn wait_until<F>(tester: &ComponentTester<LoginDialog>, predicate: F)
    where
        F: Fn(&LoginDialog) -> bool,
    {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            tester.process_events();
            if predicate(&tester.model()) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for state");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn start_mock(server: &mut Server) -> mockito::Mock {
        server
            .mock("POST", "/v1/auth/start")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(format!(
                r#"{{"attempt_id":"attempt-1","launch_url":"https://auth.example.test/v1/auth/authorize?attempt=attempt-1&launch=launch","expires_at":{}}}"#,
                NOW + 600
            ))
            .create()
    }

    fn redeem_mock(server: &mut Server) -> mockito::Mock {
        server
            .mock("POST", "/v1/auth/redeem")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"token_type":"Bearer","access_token":"access-token","user":{"id":42,"username":"reader@example.com"}}"#,
            )
            .create()
    }

    fn handoff_uri(handoff: &str) -> CallbackUri {
        CallbackUri::new(format!(
            "it.dottorblaster.cauldron://oauth/complete?handoff={handoff}"
        ))
    }

    #[gtk::test]
    fn test_init_component() {
        let tester = ComponentTester::<LoginDialog>::launch(());
        tester.process_events();

        assert_eq!(tester.model().status, LoginStatus::Ready);
        assert_eq!(tester.model().error_message, None);
        assert!(!tester.model().is_busy);
        assert!(!tester.model().terminal);
        assert!(tester.model().pending.is_none());
    }

    #[gtk::test]
    fn browser_sign_in_waits_for_callback_and_launches_browser() {
        let mut server = Server::new();
        let start = start_mock(&mut server);
        let tester = ComponentTester::<LoginDialog>::launch(());
        configure(&tester, &server.url(), BuildProfile::Stable, true, NOW);
        tester.send_input(LoginInput::Start);
        wait_until(&tester, |model| model.status == LoginStatus::Waiting);

        start.assert();
        assert_eq!(
            tester.model().pending.as_ref().unwrap().attempt_id(),
            "attempt-1"
        );
        assert_eq!(
            tester.model().pending.as_ref().unwrap().expires_at(),
            Some(NOW + 600)
        );
        assert_eq!(tester.model().test_launched_urls.lock().unwrap().len(), 1);
        assert!(tester.model().test_launched_urls.lock().unwrap()[0].contains("/v1/auth/authorize"));
    }

    #[gtk::test]
    fn browser_launch_failure_is_recoverable() {
        let mut server = Server::new();
        let start = server
            .mock("POST", "/v1/auth/start")
            .expect(2)
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(format!(
                r#"{{"attempt_id":"attempt-1","launch_url":"https://auth.example.test/v1/auth/authorize?attempt=attempt-1&launch=launch","expires_at":{}}}"#,
                NOW + 600
            ))
            .create();
        let tester = ComponentTester::<LoginDialog>::launch(());
        configure(&tester, &server.url(), BuildProfile::Stable, false, NOW);
        tester.send_input(LoginInput::Start);
        wait_until(&tester, |model| model.status == LoginStatus::Failed);
        assert!(tester.model().pending.is_none());
        assert!(tester
            .model()
            .error_message
            .as_deref()
            .unwrap()
            .contains("open the browser"));

        configure(&tester, &server.url(), BuildProfile::Stable, true, NOW);
        tester.send_input(LoginInput::Start);
        wait_until(&tester, |model| model.status == LoginStatus::Waiting);
        start.assert();
    }

    #[gtk::test]
    fn completed_authorization_emits_one_terminal_result() {
        let mut server = Server::new();
        let start = start_mock(&mut server);
        let redeem = redeem_mock(&mut server);
        let tester = ComponentTester::<LoginDialog>::launch(());
        configure(&tester, &server.url(), BuildProfile::Stable, true, NOW);
        tester.send_input(LoginInput::Start);
        wait_until(&tester, |model| model.status == LoginStatus::Waiting);

        tester.send_input(LoginInput::AuthUri(handoff_uri("handoff-token")));
        wait_until(&tester, |model| model.terminal);
        tester.process_events();

        let output = tester.try_recv_output();
        match output {
            Some(LoginOutput::LoggedIn(credentials, username)) => {
                assert_eq!(credentials.access_token(), "access-token");
                assert_eq!(credentials.account_id(), Some(42));
                assert_eq!(username, "reader@example.com");
            }
            other => panic!("unexpected output: {other:?}"),
        }
        assert!(tester.try_recv_output().is_none());

        tester.send_input(LoginInput::Closed);
        tester.process_events();
        assert!(tester.try_recv_output().is_none());
        start.assert();
        redeem.assert();
    }

    #[gtk::test]
    fn cancellation_invalidates_pending_attempt() {
        let mut server = Server::new();
        let start = start_mock(&mut server);
        let redeem = server.mock("POST", "/v1/auth/redeem").expect(0).create();
        let tester = ComponentTester::<LoginDialog>::launch(());
        configure(&tester, &server.url(), BuildProfile::Stable, true, NOW);
        tester.send_input(LoginInput::Start);
        wait_until(&tester, |model| model.status == LoginStatus::Waiting);

        tester.send_input(LoginInput::Cancel);
        tester.process_events();
        assert!(matches!(
            tester.try_recv_output(),
            Some(LoginOutput::Cancelled)
        ));
        assert!(tester.model().pending.is_none());
        assert!(tester.model().terminal);

        tester.send_input(LoginInput::AuthUri(handoff_uri("late-handoff")));
        tester.send_input(LoginInput::Cancel);
        tester.send_input(LoginInput::Closed);
        tester.process_events();
        assert!(tester.try_recv_output().is_none());
        start.assert();
        redeem.assert();
    }

    #[gtk::test]
    fn mismatched_callback_is_rejected_without_consuming_attempt() {
        let mut server = Server::new();
        let start = start_mock(&mut server);
        let redeem = redeem_mock(&mut server);
        let tester = ComponentTester::<LoginDialog>::launch(());
        configure(&tester, &server.url(), BuildProfile::Stable, true, NOW);
        tester.send_input(LoginInput::Start);
        wait_until(&tester, |model| model.status == LoginStatus::Waiting);

        tester.send_input(LoginInput::AuthUri(CallbackUri::new(
            "it.dottorblaster.cauldron.devel://oauth/complete?handoff=wrong",
        )));
        tester.process_events();
        assert_eq!(tester.model().status, LoginStatus::Waiting);
        assert!(tester.model().pending.is_some());
        assert!(tester.model().error_message.is_some());

        tester.send_input(LoginInput::AuthUri(handoff_uri("right-handoff")));
        wait_until(&tester, |model| model.terminal);
        tester.process_events();
        assert!(matches!(
            tester.try_recv_output(),
            Some(LoginOutput::LoggedIn(_, _))
        ));
        start.assert();
        redeem.assert();
    }

    #[gtk::test]
    fn duplicate_callbacks_only_redeem_once() {
        let mut server = Server::new();
        let start = start_mock(&mut server);
        let redeem = server
            .mock("POST", "/v1/auth/redeem")
            .expect(1)
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"token_type":"Bearer","access_token":"access-token","user":{"id":42,"username":"reader@example.com"}}"#,
            )
            .create();
        let tester = ComponentTester::<LoginDialog>::launch(());
        configure(&tester, &server.url(), BuildProfile::Stable, true, NOW);
        tester.send_input(LoginInput::Start);
        wait_until(&tester, |model| model.status == LoginStatus::Waiting);

        tester.send_input(LoginInput::AuthUri(handoff_uri("handoff-token")));
        tester.send_input(LoginInput::AuthUri(handoff_uri("handoff-token")));
        wait_until(&tester, |model| model.terminal);
        tester.process_events();

        assert!(matches!(
            tester.try_recv_output(),
            Some(LoginOutput::LoggedIn(_, _))
        ));
        tester.send_input(LoginInput::AuthUri(handoff_uri("handoff-token")));
        tester.process_events();
        assert!(tester.try_recv_output().is_none());
        start.assert();
        redeem.assert();
    }

    #[gtk::test]
    fn expired_handoff_is_rejected() {
        let mut server = Server::new();
        let start = start_mock(&mut server);
        let redeem = server.mock("POST", "/v1/auth/redeem").expect(0).create();
        let tester = ComponentTester::<LoginDialog>::launch(());
        configure(&tester, &server.url(), BuildProfile::Stable, true, NOW);
        tester.send_input(LoginInput::Start);
        wait_until(&tester, |model| model.status == LoginStatus::Waiting);

        configure(
            &tester,
            &server.url(),
            BuildProfile::Stable,
            true,
            NOW + 601,
        );
        tester.send_input(LoginInput::AuthUri(handoff_uri("handoff-token")));
        tester.process_events();
        assert_eq!(tester.model().status, LoginStatus::Failed);
        assert!(tester.model().pending.is_none());
        assert!(tester
            .model()
            .error_message
            .as_deref()
            .unwrap()
            .contains("expired"));
        start.assert();
        redeem.assert();
    }

    #[gtk::test]
    fn waiting_attempt_times_out() {
        let mut server = Server::new();
        let start = start_mock(&mut server);
        let tester = ComponentTester::<LoginDialog>::launch(());
        configure(&tester, &server.url(), BuildProfile::Stable, true, NOW);
        tester.send_input(LoginInput::Start);
        wait_until(&tester, |model| model.status == LoginStatus::Waiting);
        let generation = tester.model().generation;

        configure(
            &tester,
            &server.url(),
            BuildProfile::Stable,
            true,
            NOW + 601,
        );
        tester.send_input(LoginInput::Timeout { generation });
        tester.process_events();

        assert_eq!(tester.model().status, LoginStatus::Failed);
        assert!(tester.model().pending.is_none());
        assert!(tester
            .model()
            .error_message
            .as_deref()
            .unwrap()
            .contains("expired"));
        assert!(tester.try_recv_output().is_none());
        start.assert();
    }

    #[gtk::test]
    fn unsolicited_callback_is_ignored() {
        let tester = ComponentTester::<LoginDialog>::launch(());
        tester.send_input(LoginInput::AuthUri(handoff_uri("unsolicited")));
        tester.process_events();
        assert_eq!(tester.model().status, LoginStatus::Ready);
        assert!(tester.model().pending.is_none());
        assert!(tester.try_recv_output().is_none());
    }

    #[gtk::test]
    fn denied_authorization_allows_retry() {
        let mut server = Server::new();
        let start = server
            .mock("POST", "/v1/auth/start")
            .expect(2)
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(format!(
                r#"{{"attempt_id":"attempt-1","launch_url":"https://auth.example.test/v1/auth/authorize?attempt=attempt-1&launch=launch","expires_at":{}}}"#,
                NOW + 600
            ))
            .create();
        let redeem = server
            .mock("POST", "/v1/auth/redeem")
            .with_status(400)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"error":{"code":"authorization_denied","message":"The user denied the authorization request"}}"#,
            )
            .create();
        let tester = ComponentTester::<LoginDialog>::launch(());
        configure(&tester, &server.url(), BuildProfile::Stable, true, NOW);
        tester.send_input(LoginInput::Start);
        wait_until(&tester, |model| model.status == LoginStatus::Waiting);
        tester.send_input(LoginInput::AuthUri(handoff_uri("handoff-token")));
        wait_until(&tester, |model| model.status == LoginStatus::Failed);
        assert!(tester.model().pending.is_none());
        assert!(tester
            .model()
            .error_message
            .as_deref()
            .unwrap()
            .contains("cancelled"));
        assert!(tester.try_recv_output().is_none());

        tester.send_input(LoginInput::Start);
        wait_until(&tester, |model| model.status == LoginStatus::Waiting);
        start.assert();
        redeem.assert();
    }
}
