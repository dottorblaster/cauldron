use relm4::{
    abstractions::Toaster,
    actions::{RelmAction, RelmActionGroup},
    adw::{self, prelude::AdwDialogExt},
    gtk, main_application, Component, ComponentController, ComponentParts, ComponentSender,
    Controller,
};

use gtk::prelude::{
    ApplicationExt, ButtonExt, Cast, EditableExt, GtkApplicationExt, GtkWindowExt, IsA,
    ListModelExt, OrientableExt, SettingsExt, WidgetExt,
};
use gtk::{gio, glib};

use gettextrs::{gettext, pgettext};

use crate::article::{
    article_from_bookmark, parse_supported_url, resolve_reader_url, sort_articles, Article,
    ArticleRenderer, ArticleRendererInput, ReaderError,
};
use crate::config::{APP_ID, PROFILE};
use crate::modals::about::AboutDialog;
use crate::modals::add_bookmark::{AddBookmarkDialog, AddBookmarkOutput};
use crate::modals::login::{LoginDialog, LoginInput, LoginOutput};
use crate::network::instapaper::{self, InstapaperBookmark, InstapaperError};
use crate::oauth;
use crate::persistence::articles::{self, PersistedArticle, PersistedLibrary};
use crate::persistence::token::{self, Credentials};
use article_scraper::{FtrConfigEntry, FullTextParser, Readability};
use std::collections::HashSet;
use url::Url;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct SessionId(u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct RequestId(u64);

#[derive(Debug)]
pub(super) struct RequestTracker {
    session: SessionId,
    next_request: u64,
    latest_refresh: Option<RequestId>,
    reader: Option<RequestId>,
    active_mutations: Vec<RequestId>,
}

impl Default for RequestTracker {
    fn default() -> Self {
        Self {
            session: SessionId(0),
            next_request: 0,
            latest_refresh: None,
            reader: None,
            active_mutations: Vec::new(),
        }
    }
}

impl RequestTracker {
    pub(super) fn new_session(&mut self) -> SessionId {
        self.session = SessionId(self.session.0 + 1);
        self.latest_refresh = None;
        self.reader = None;
        self.active_mutations.clear();
        self.session
    }

    pub(super) fn is_current(&self, session: SessionId) -> bool {
        session == self.session
    }

    pub(super) fn next_request(&mut self) -> RequestId {
        self.next_request += 1;
        RequestId(self.next_request)
    }

    pub(super) fn start_refresh(&mut self) -> Option<RequestId> {
        if !self.active_mutations.is_empty() {
            return None;
        }
        let request = self.next_request();
        self.latest_refresh = Some(request);
        Some(request)
    }

    pub(super) fn complete_refresh(&mut self, session: SessionId, request: RequestId) -> bool {
        if session != self.session || self.latest_refresh != Some(request) {
            return false;
        }
        self.latest_refresh = None;
        true
    }

    pub(super) fn invalidate_refresh(&mut self) -> bool {
        self.latest_refresh.take().is_some()
    }

    pub(super) fn start_mutation(&mut self, session: SessionId) -> Option<RequestId> {
        if session != self.session {
            return None;
        }
        self.invalidate_refresh();
        let request = self.next_request();
        self.active_mutations.push(request);
        Some(request)
    }

    pub(super) fn finish_mutation(&mut self, session: SessionId, request: RequestId) -> bool {
        if session != self.session {
            return false;
        }
        let Some(position) = self.active_mutations.iter().position(|id| *id == request) else {
            return false;
        };
        self.active_mutations.remove(position);
        true
    }

    pub(super) fn start_reader(&mut self, session: SessionId) -> Option<RequestId> {
        if session != self.session {
            return None;
        }
        let request = self.next_request();
        self.reader = Some(request);
        Some(request)
    }

    pub(super) fn complete_reader(
        &mut self,
        session: SessionId,
        request: RequestId,
        item_id: &str,
        selected_item_id: Option<&str>,
    ) -> bool {
        if session != self.session
            || self.reader != Some(request)
            || selected_item_id != Some(item_id)
        {
            return false;
        }
        self.reader = None;
        true
    }

    pub(super) fn invalidate_reader(&mut self) {
        self.reader = None;
    }
}

#[derive(Debug, Clone)]
pub(super) struct VerifiedAccount {
    id: i64,
    username: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ApiErrorDisposition {
    Reconnect,
    Report,
}

fn api_error_disposition(error: &InstapaperError) -> ApiErrorDisposition {
    match error {
        InstapaperError::Authentication { .. } => ApiErrorDisposition::Reconnect,
        _ => ApiErrorDisposition::Report,
    }
}

fn parse_bookmark_id(item_id: &str) -> Option<i64> {
    item_id.parse::<i64>().ok().filter(|id| *id > 0)
}

fn upsert_article(articles: &mut Vec<Article>, article: Article) {
    let item_id = article.item_id.clone();
    articles.retain(|existing| existing.item_id != item_id);
    articles.push(article);
    sort_articles(articles);
}

fn remove_article(articles: &mut Vec<Article>, item_id: &str) {
    articles.retain(|article| article.item_id != item_id);
}

fn clear_persisted_data<F, G>(clear_credentials: F, clear_articles: G) -> Vec<String>
where
    F: FnOnce() -> anyhow::Result<()>,
    G: FnOnce() -> anyhow::Result<()>,
{
    let mut errors = Vec::new();
    if let Err(error) = clear_credentials() {
        errors.push(format!(
            "{}: {}",
            gettext("Could not clear credentials"),
            error
        ));
    }
    if let Err(error) = clear_articles() {
        errors.push(format!(
            "{}: {}",
            gettext("Could not clear cached articles"),
            error
        ));
    }
    errors
}

pub(super) struct App {
    loading: bool,
    tokens: Option<Credentials>,
    username: String,
    article_html: Option<String>,
    article_title: Option<String>,
    article_uri: Option<Option<String>>,
    article_item_id: Option<String>,
    allow_cache_save: bool,
    library_account_id: Option<i64>,
    toaster: Toaster,
    login_dialog: Option<Controller<LoginDialog>>,
    add_bookmark_dialog: Option<Controller<AddBookmarkDialog>>,
    article_renderer: Controller<ArticleRenderer>,
    tracker: RequestTracker,
    session_id: SessionId,
    login_request: Option<(SessionId, RequestId)>,
    add_bookmark_request: Option<(SessionId, RequestId)>,
    reconnect_required: bool,
    search_mode: bool,
    search_query: String,
    all_articles: Vec<Article>,
    visible_articles: Vec<Article>,
    sidebar: adw::Sidebar,
    sidebar_section: adw::SidebarSection,
    selected_item_id: Option<String>,
    selected_tag: Option<String>,
    available_tags: Vec<String>,
    tag_model: gtk::StringList,
}

#[derive(Debug)]
pub(super) enum AppMsg {
    Quit,
    StartLogin,
    LoginCompleted {
        session: SessionId,
        request_id: RequestId,
        credentials: Credentials,
        username: String,
    },
    LoginCancelled {
        session: SessionId,
        request_id: RequestId,
    },
    Logout,
    ArticleSelected(String, Option<String>, String, String, f64, Vec<String>),
    ArticleActivated(u32),
    RefreshArticles,
    ArchiveArticle,
    CopyArticleUrl,
    OpenArticle,
    ShowAddBookmarkDialog,
    AddBookmarkCompleted {
        session: SessionId,
        request_id: RequestId,
        bookmark: InstapaperBookmark,
    },
    AddBookmarkCancelled {
        session: SessionId,
        request_id: RequestId,
    },
    ToggleSearchMode,
    UpdateSearchQuery(String),
    ClearSearch,
    SetTagFilter(Option<String>),
    AuthUri(oauth::CallbackUri),
}

#[derive(Debug)]
pub(super) enum CommandMsg {
    RefreshedArticles {
        session: SessionId,
        request_id: RequestId,
        entries: Vec<Article>,
        account: Option<VerifiedAccount>,
    },
    RefreshFailed {
        session: SessionId,
        request_id: RequestId,
        error: InstapaperError,
    },
    ScrapedArticle {
        session: SessionId,
        request_id: RequestId,
        item_id: String,
        result: Result<String, ReaderError>,
    },
    ArchiveCompleted {
        session: SessionId,
        request_id: RequestId,
        item_id: String,
        result: Result<InstapaperBookmark, InstapaperError>,
    },
}

relm4::new_action_group!(pub(super) WindowActionGroup, "win");
relm4::new_stateless_action!(PreferencesAction, WindowActionGroup, "preferences");
relm4::new_stateless_action!(pub(super) ShortcutsAction, WindowActionGroup, "show-help-overlay");
relm4::new_stateless_action!(AboutAction, WindowActionGroup, "about");
relm4::new_stateless_action!(LogoutAction, WindowActionGroup, "logout");

#[relm4::component(pub)]
impl Component for App {
    type Init = ();
    type Input = AppMsg;
    type Output = ();
    type CommandOutput = CommandMsg;
    type Widgets = AppWidgets;

    menu! {
        primary_menu: {
            section! {
                &gettext("_Preferences") => PreferencesAction,
                &gettext("_Keyboard") => ShortcutsAction,
                &gettext("_About Cauldron") => AboutAction,
                &gettext("_Logout") => LogoutAction,
            }
        }
    }

    view! {
        main_window = adw::ApplicationWindow::new(&main_application()) {
            set_visible: true,

            connect_close_request[sender] => move |_| {
                sender.input(AppMsg::Quit);
                glib::Propagation::Stop
            },

            add_css_class?: if PROFILE == "Devel" {
                    Some("devel")
                } else {
                    None
                },
            adw::NavigationSplitView {
                #[wrap(Some)]
                set_sidebar = &adw::NavigationPage {
                    adw::ToolbarView {
                        set_top_bar_style: adw::ToolbarStyle::Raised,

                        add_top_bar = if model.search_mode {
                            &adw::HeaderBar {
                                #[wrap(Some)]
                                set_title_widget = &gtk::SearchEntry {
                                    set_placeholder_text: Some(&gettext("Search articles...")),
                                    connect_search_changed[sender] => move |entry| {
                                        sender.input(AppMsg::UpdateSearchQuery(entry.text().to_string()));
                                    },
                                    grab_focus: (),
                                },

                                pack_end = &gtk::Button {
                                    set_icon_name: "window-close-symbolic",
                                    set_tooltip_text: Some(&gettext("Close search")),
                                    connect_clicked => AppMsg::ClearSearch,
                                },
                            }
                        } else {
                            &adw::HeaderBar {
                                pack_start = if model.loading {
                                    &adw::Spinner {
                                        set_halign: gtk::Align::Center,
                                        set_valign: gtk::Align::Center,
                                    }
                                } else {
                                    &gtk::Button {
                                        set_icon_name: "view-refresh-symbolic",
                                        connect_clicked => AppMsg::RefreshArticles
                                    }
                                },

                                #[wrap(Some)]
                                set_title_widget = &gtk::DropDown::new(Some(model.tag_model.clone()), gtk::Expression::NONE) {
                                    #[watch]
                                    set_visible: model.tokens.is_some() && !model.available_tags.is_empty(),
                                    connect_selected_notify[sender] => move |dropdown| {
                                        let selected = dropdown.selected();
                                        if selected == 0 || selected == gtk::INVALID_LIST_POSITION {
                                            sender.input(AppMsg::SetTagFilter(None));
                                        } else if let Some(item) = dropdown.model()
                                            .and_then(|m| m.item(selected))
                                            .and_then(|obj| obj.downcast::<gtk::StringObject>().ok())
                                        {
                                            sender.input(AppMsg::SetTagFilter(Some(item.string().to_string())));
                                        }
                                    },
                                },

                                pack_end = &gtk::Box {
                                    gtk::Button {
                                        #[watch]
                                        set_visible: model.tokens.is_some(),
                                        set_icon_name: "system-search-symbolic",
                                        set_tooltip_text: Some(&gettext("Search articles")),
                                        connect_clicked => AppMsg::ToggleSearchMode,
                                    },

                                    gtk::Button {
                                        #[watch]
                                        set_visible: model.tokens.is_some(),
                                        set_icon_name: "list-add-symbolic",
                                        set_tooltip_text: Some(&gettext("Add bookmark")),
                                        connect_clicked => AppMsg::ShowAddBookmarkDialog,
                                    },

                                    gtk::MenuButton {
                                        set_icon_name: "open-menu-symbolic",
                                        set_menu_model: Some(&primary_menu),
                                    },
                                },
                            }
                        },

                        #[wrap(Some)]
                        set_content = &gtk::Box {
                            set_orientation: gtk::Orientation::Vertical,

                            gtk::Button::with_label(&gettext("Login")) {
                                #[watch]
                                set_visible: model.tokens.is_none(),
                                connect_clicked => AppMsg::StartLogin,
                            },

                            adw::Banner {
                                #[watch]
                                set_revealed: model.reconnect_required,
                                set_title: &gettext("Your session has expired"),
                                set_button_label: Some(&gettext("Reconnect")),
                                connect_button_clicked[sender] => move |_| {
                                    sender.input(AppMsg::StartLogin);
                                },
                            },

                            #[local_ref]
                            sidebar_widget -> adw::Sidebar {
                                set_vexpand: true,

                                #[watch]
                                set_visible: model.tokens.is_some(),
                            }
                        }
                    },
                },

                adw::NavigationPage {
                    #[local_ref]
                    toast_overlay -> adw::ToastOverlay {
                        set_vexpand: true,

                        adw::ToolbarView {
                          set_top_bar_style: adw::ToolbarStyle::Raised,

                          add_top_bar = &adw::HeaderBar {
                                #[name = "back_button"]
                                pack_start = &gtk::Box{
                                    gtk::Button {
                                        set_icon_name: "shoe-box-symbolic",
                                        connect_clicked => AppMsg::ArchiveArticle
                                    },
                                    gtk::Button {
                                        set_icon_name: "edit-copy-symbolic",
                                        #[watch]
                                        set_sensitive: model.article_url().is_some(),
                                        connect_clicked => AppMsg::CopyArticleUrl
                                    },
                                    gtk::Button {
                                        set_icon_name: "compass-symbolic",
                                        #[watch]
                                        set_sensitive: model.article_url().is_some(),
                                        connect_clicked => AppMsg::OpenArticle
                                    },
                                },

                                #[wrap(Some)]
                                set_title_widget = &adw::WindowTitle {
                                    set_title: "Cauldron",
                                }
                            },

                            #[wrap(Some)]
                            set_content = &gtk::Box {
                                set_hexpand: true,
                                 gtk::Label {
                                    #[watch]
                                    set_visible: model.article_item_id.is_none(),
                                    add_css_class: "title-1",
                                    set_hexpand: true,
                                    set_text: &gettext("Select an article"),
                                },
                                #[local_ref]
                                article_renderer_widget -> gtk::ScrolledWindow {
                                    #[watch]
                                    set_visible: model.article_item_id.is_some(),
                                },
                            }
                        },
                    },
                },
            },
        }
    }

    fn init(
        _init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let mut startup_error = None;
        let tokens = match token::load_credentials() {
            Ok(Some(credentials)) => {
                if let Err(error) = token::migrate_legacy_credentials() {
                    startup_error = Some(format!(
                        "{}: {}",
                        gettext("Could not migrate saved credentials"),
                        error
                    ));
                }
                Some(credentials)
            }
            Ok(None) => None,
            Err(error) => {
                startup_error = Some(format!(
                    "{}: {}",
                    gettext("Could not read saved credentials"),
                    error
                ));
                None
            }
        };

        let username = tokens
            .as_ref()
            .and_then(|credentials| credentials.username().map(str::to_string))
            .unwrap_or_default();

        let sidebar_section = adw::SidebarSection::new();
        let sidebar = adw::Sidebar::new();
        sidebar.append(sidebar_section.clone());

        let sidebar_sender = sender.clone();
        sidebar.connect_activated(move |_, position| {
            sidebar_sender.input(AppMsg::ArticleActivated(position));
        });

        let mut tracker = RequestTracker::default();
        let session_id = tracker.new_session();

        let mut allow_cache_save = true;
        let mut library_account_id = None;
        let cached_articles = match (tokens.as_ref(), articles::read_library()) {
            (_, Err(error)) => {
                let message = format!("{}: {}", gettext("Could not read cached articles"), error);
                startup_error = Some(match startup_error {
                    Some(existing) => format!("{existing}\n{message}"),
                    None => message,
                });
                allow_cache_save = false;
                Vec::new()
            }
            (Some(credentials), Ok(Some(library)))
                if library.compatible_with_account(credentials.account_id()) =>
            {
                library_account_id = library.bound_account_id(credentials.account_id());
                library.articles
            }
            (Some(_), Ok(Some(_))) => {
                allow_cache_save = false;
                Vec::new()
            }
            (None, Ok(Some(_))) => {
                allow_cache_save = false;
                Vec::new()
            }
            (Some(_), Ok(None)) => Vec::new(),
            (None, Ok(None)) => {
                allow_cache_save = false;
                Vec::new()
            }
        };

        let all_articles: Vec<Article> = cached_articles
            .iter()
            .map(|article| Article {
                title: article.title.clone(),
                uri: article.uri.clone(),
                item_id: article.item_id.clone(),
                description: article.description.clone(),
                time: article.time,
                tags: article.tags.clone(),
            })
            .collect();

        let article_renderer = ArticleRenderer::builder().launch(()).detach();

        let mut available_tags: Vec<String> = all_articles
            .iter()
            .flat_map(|a| a.tags.iter().cloned())
            .collect::<HashSet<String>>()
            .into_iter()
            .collect();
        available_tags.sort();

        let all_label = gettext("All");
        let mut tag_items: Vec<&str> = vec![&all_label];
        tag_items.extend(available_tags.iter().map(|s| s.as_str()));
        let tag_model = gtk::StringList::new(&tag_items);

        let mut model = Self {
            tokens,
            username,
            sidebar,
            sidebar_section,
            visible_articles: Vec::new(),
            selected_item_id: None,
            article_html: None,
            article_title: None,
            article_uri: None,
            article_item_id: None,
            allow_cache_save,
            library_account_id,
            loading: false,
            toaster: Toaster::default(),
            login_dialog: None,
            add_bookmark_dialog: None,
            article_renderer,
            tracker,
            session_id,
            login_request: None,
            add_bookmark_request: None,
            reconnect_required: false,
            search_mode: false,
            search_query: String::new(),
            all_articles,
            selected_tag: None,
            available_tags,
            tag_model,
        };

        model.rebuild_article_list();

        let toast_overlay = model.toaster.overlay_widget();

        let sidebar_widget = model.sidebar.clone();

        let article_renderer_widget = model.article_renderer.widget();

        let widgets = view_output!();

        if let Some(receiver) = oauth::take_uri_receiver() {
            let uri_sender = sender.clone();
            glib::timeout_add_local(std::time::Duration::from_millis(50), move || {
                while let Ok(uri) = receiver.try_recv() {
                    uri_sender.input(AppMsg::AuthUri(oauth::CallbackUri::new(uri)));
                }
                glib::ControlFlow::Continue
            });
        }

        let mut actions = RelmActionGroup::<WindowActionGroup>::new();

        let shortcuts_action = {
            let main_window = widgets.main_window.clone();
            RelmAction::<ShortcutsAction>::new_stateless(move |_| {
                build_shortcuts_dialog().present(Some(&main_window));
            })
        };

        let about_action = {
            RelmAction::<AboutAction>::new_stateless(move |_| {
                AboutDialog::builder().launch(()).detach();
            })
        };

        let logout_action = {
            let sender_clone = sender.clone();
            RelmAction::<LogoutAction>::new_stateless(move |_| {
                sender_clone.input(AppMsg::Logout);
            })
        };

        actions.add_action(shortcuts_action);
        actions.add_action(about_action);
        actions.add_action(logout_action);
        actions.register_for_widget(&widgets.main_window);

        main_application().set_accels_for_action("win.show-help-overlay", &["<Control>question"]);

        widgets.load_window_size();

        if let Some(error) = startup_error {
            let toast = adw::Toast::builder().title(&error).timeout(8).build();
            model.toaster.add_toast(toast);
        }

        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, _: &Self::Root) {
        match message {
            AppMsg::Quit => main_application().quit(),
            AppMsg::ArticleActivated(position) => {
                if let Some(article) = self.visible_articles.get(position as usize) {
                    self.selected_item_id = Some(article.item_id.clone());
                    sender.input(AppMsg::ArticleSelected(
                        article.title.clone(),
                        article.uri.clone(),
                        article.item_id.clone(),
                        article.description.clone(),
                        article.time,
                        article.tags.clone(),
                    ));
                }
            }
            AppMsg::ArticleSelected(title, uri, item_id, description, time, tags) => {
                let reader_url = resolve_reader_url(uri.as_deref());
                self.article_title = Some(title.clone());
                self.article_uri = Some(uri.clone());
                self.article_item_id = Some(item_id.clone());
                self.article_html = None;

                self.article_renderer
                    .emit(ArticleRendererInput::SetTitle(title));

                self.article_renderer
                    .emit(ArticleRendererInput::SetMetadata {
                        url: uri.clone(),
                        description,
                        time,
                        tags,
                    });
                self.article_renderer
                    .emit(ArticleRendererInput::ClearContent);

                let session = self.session_id;
                match reader_url {
                    Ok(url) => {
                        if let Some(request_id) = self.tracker.start_reader(session) {
                            sender.oneshot_command(async move {
                                let result = get_html(Some(url.to_string())).await;
                                CommandMsg::ScrapedArticle {
                                    session,
                                    request_id,
                                    item_id,
                                    result,
                                }
                            });
                        }
                    }
                    Err(error) => {
                        self.tracker.invalidate_reader();
                        self.article_renderer
                            .emit(ArticleRendererInput::SetError(error.message()));
                    }
                }
            }
            AppMsg::StartLogin => {
                if self.login_dialog.is_some() {
                    return;
                }
                let session = self.session_id;
                let request_id = self.tracker.next_request();
                self.login_request = Some((session, request_id));
                let login_dialog = LoginDialog::builder().launch(()).forward(
                    sender.input_sender(),
                    move |output| match output {
                        LoginOutput::LoggedIn(credentials, username) => AppMsg::LoginCompleted {
                            session,
                            request_id,
                            credentials,
                            username,
                        },
                        LoginOutput::Cancelled => AppMsg::LoginCancelled {
                            session,
                            request_id,
                        },
                    },
                );

                self.login_dialog = Some(login_dialog);
            }
            AppMsg::LoginCompleted {
                session,
                request_id,
                credentials,
                username,
            } => {
                if self.login_request != Some((session, request_id))
                    || !self.tracker.is_current(session)
                {
                    return;
                }
                self.login_request = None;
                self.complete_login(credentials, username, sender);
            }
            AppMsg::LoginCancelled {
                session,
                request_id,
            } => {
                if self.login_request != Some((session, request_id))
                    || !self.tracker.is_current(session)
                {
                    return;
                }
                self.login_request = None;
                self.login_dialog = None;
            }
            AppMsg::Logout => {
                self.start_new_session();
                self.login_request = None;
                self.add_bookmark_request = None;
                self.close_login_dialog();
                self.close_add_bookmark_dialog();
                let errors =
                    clear_persisted_data(token::clear_credentials, articles::clear_articles);
                for message in errors {
                    self.show_toast(message, 8);
                }
                self.tokens = None;
                self.username.clear();
                self.reconnect_required = false;
                self.loading = false;
                self.allow_cache_save = false;
                self.library_account_id = None;
                self.clear_library_view();
            }
            AppMsg::RefreshArticles => {
                if let Some(tokens) = self.tokens.clone() {
                    let Some(request_id) = self.tracker.start_refresh() else {
                        return;
                    };
                    self.loading = true;
                    let session = self.session_id;

                    sender.oneshot_command(async move {
                        let client = instapaper::client();
                        let account = if tokens.account_id().is_none() {
                            let api = instapaper::InstapaperClient::new();
                            match api.get_current_user(tokens.access_token()).await {
                                Ok(user) => Some(VerifiedAccount {
                                    id: user.id,
                                    username: user.username,
                                }),
                                Err(_) => None,
                            }
                        } else {
                            None
                        };

                        match instapaper::get_bookmarks(&client, &tokens).await {
                            Ok(bookmarks) => {
                                let entries = crate::article::parse_instapaper_response(bookmarks);
                                CommandMsg::RefreshedArticles {
                                    session,
                                    request_id,
                                    entries,
                                    account,
                                }
                            }
                            Err(error) => CommandMsg::RefreshFailed {
                                session,
                                request_id,
                                error,
                            },
                        }
                    });
                }
            }
            AppMsg::ArchiveArticle => {
                if let (Some(tokens), Some(item_id)) =
                    (self.tokens.clone(), self.article_item_id.clone())
                {
                    let Some(bookmark_id) = parse_bookmark_id(&item_id) else {
                        self.show_toast(
                            format!(
                                "{}: {}",
                                gettext("Failed to archive article"),
                                gettext("Invalid bookmark ID")
                            ),
                            5,
                        );
                        return;
                    };
                    let session = self.session_id;
                    let Some(request_id) = self.tracker.start_mutation(session) else {
                        return;
                    };
                    self.loading = false;
                    sender.oneshot_command(async move {
                        let client = instapaper::client();
                        let result =
                            instapaper::archive_bookmark(&client, &tokens, bookmark_id).await;
                        CommandMsg::ArchiveCompleted {
                            session,
                            request_id,
                            item_id,
                            result,
                        }
                    });
                }
            }
            AppMsg::CopyArticleUrl => {
                let Some(url) = self.article_url() else {
                    return;
                };
                match crate::persistence::clipboard::copy(url.as_str()) {
                    Ok(()) => self.show_toast(gettext("URL copied to clipboard"), 3),
                    Err(error) => {
                        self.show_toast(format!("{}: {}", gettext("Could not copy URL"), error), 5)
                    }
                }
            }
            AppMsg::OpenArticle => {
                let Some(url) = self.article_url() else {
                    return;
                };
                if let Err(error) = open::that(url.as_str()) {
                    self.show_toast(
                        format!("{}: {}", gettext("Could not open article"), error),
                        5,
                    );
                }
            }
            AppMsg::ShowAddBookmarkDialog => {
                if let Some(tokens) = self.tokens.clone() {
                    if self.add_bookmark_dialog.is_some() {
                        return;
                    }
                    let session = self.session_id;
                    let request_id = self.tracker.next_request();
                    self.add_bookmark_request = Some((session, request_id));
                    let add_bookmark_dialog = AddBookmarkDialog::builder().launch(tokens).forward(
                        sender.input_sender(),
                        move |output| match output {
                            AddBookmarkOutput::BookmarkAdded(bookmark) => {
                                AppMsg::AddBookmarkCompleted {
                                    session,
                                    request_id,
                                    bookmark,
                                }
                            }
                            AddBookmarkOutput::Cancelled => AppMsg::AddBookmarkCancelled {
                                session,
                                request_id,
                            },
                        },
                    );
                    self.add_bookmark_dialog = Some(add_bookmark_dialog);
                }
            }
            AppMsg::AddBookmarkCompleted {
                session,
                request_id,
                bookmark,
            } => {
                if self.add_bookmark_request != Some((session, request_id))
                    || !self.tracker.is_current(session)
                {
                    return;
                }
                self.add_bookmark_request = None;
                self.add_bookmark_dialog = None;
                self.loading = false;
                let Some(mutation_id) = self.tracker.start_mutation(session) else {
                    return;
                };
                self.tracker.finish_mutation(session, mutation_id);
                self.apply_saved_bookmark(bookmark);
                self.show_toast(gettext("Bookmark added successfully"), 3);
                sender.input(AppMsg::RefreshArticles);
            }
            AppMsg::AddBookmarkCancelled {
                session,
                request_id,
            } => {
                if self.add_bookmark_request == Some((session, request_id))
                    && self.tracker.is_current(session)
                {
                    self.add_bookmark_request = None;
                    self.add_bookmark_dialog = None;
                }
            }
            AppMsg::ToggleSearchMode => {
                self.search_mode = !self.search_mode;
                if !self.search_mode {
                    self.search_query.clear();
                    self.rebuild_article_list();
                }
            }
            AppMsg::UpdateSearchQuery(query) => {
                self.search_query = query;
                self.rebuild_article_list();
            }
            AppMsg::ClearSearch => {
                self.search_mode = false;
                self.search_query.clear();
                self.rebuild_article_list();
            }
            AppMsg::SetTagFilter(tag) => {
                self.selected_tag = tag;
                self.rebuild_article_list();
            }
            AppMsg::AuthUri(uri) => {
                if let (Some(dialog), Some(_)) = (&self.login_dialog, self.login_request) {
                    dialog.emit(LoginInput::AuthUri(uri));
                } else {
                    let toast = adw::Toast::builder()
                        .title(&gettext("Sign-in callback was not recognized"))
                        .timeout(3)
                        .build();
                    self.toaster.add_toast(toast);
                }
            }
        }
    }

    fn update_cmd(
        &mut self,
        message: Self::CommandOutput,
        sender: ComponentSender<Self>,
        _: &Self::Root,
    ) {
        match message {
            CommandMsg::RefreshedArticles {
                session,
                request_id,
                entries,
                account,
            } => {
                if !self.tracker.complete_refresh(session, request_id) {
                    return;
                }
                self.loading = false;
                self.allow_cache_save = true;
                if let Some(account) = account {
                    self.apply_verified_account(account);
                }
                self.library_account_id = self.current_account_id();

                self.all_articles = entries;
                if let Some(selected_item_id) = self.selected_item_id.clone() {
                    if !self
                        .all_articles
                        .iter()
                        .any(|article| article.item_id == selected_item_id)
                    {
                        self.selected_item_id = None;
                        if self.article_item_id.as_deref() == Some(selected_item_id.as_str()) {
                            self.article_html = None;
                            self.article_title = None;
                            self.article_uri = None;
                            self.article_item_id = None;
                            self.article_renderer
                                .emit(ArticleRendererInput::ClearContent);
                            self.tracker.invalidate_reader();
                        }
                    }
                }
                self.rebuild_available_tags();
                self.rebuild_article_list();

                if let Err(error) = self.persist_articles_cache() {
                    self.show_toast(
                        format!("{}: {}", gettext("Could not save cached articles"), error),
                        8,
                    );
                }
            }
            CommandMsg::RefreshFailed {
                session,
                request_id,
                error,
            } => {
                if !self.tracker.complete_refresh(session, request_id) {
                    return;
                }
                self.loading = false;
                self.handle_api_error(session, &gettext("Failed to refresh articles"), error);
            }
            CommandMsg::ScrapedArticle {
                session,
                request_id,
                item_id,
                result,
            } => {
                if !self.tracker.complete_reader(
                    session,
                    request_id,
                    &item_id,
                    self.article_item_id.as_deref(),
                ) {
                    return;
                }
                match result {
                    Ok(html) => {
                        self.article_html = Some(html.clone());
                        self.article_renderer
                            .emit(ArticleRendererInput::SetContent(html));
                    }
                    Err(error) => {
                        self.article_html = None;
                        self.article_renderer
                            .emit(ArticleRendererInput::SetError(error.message()));
                    }
                }
            }
            CommandMsg::ArchiveCompleted {
                session,
                request_id,
                item_id,
                result,
            } => {
                if !self.tracker.finish_mutation(session, request_id) {
                    return;
                }
                match result {
                    Ok(_) => {
                        self.apply_archived_bookmark(&item_id);
                        sender.input(AppMsg::RefreshArticles);
                    }
                    Err(error) => {
                        self.handle_api_error(
                            session,
                            &gettext("Failed to archive article"),
                            error,
                        );
                    }
                }
            }
        }
    }

    fn shutdown(&mut self, widgets: &mut Self::Widgets, _output: relm4::Sender<Self::Output>) {
        self.close_login_dialog();
        let _ = self.persist_articles_cache();

        widgets.save_window_size().unwrap();
    }
}

impl App {
    fn article_url(&self) -> Option<Url> {
        self.article_uri
            .as_ref()
            .and_then(|uri| uri.as_deref())
            .and_then(parse_supported_url)
    }

    fn start_new_session(&mut self) -> SessionId {
        let session = self.tracker.new_session();
        self.session_id = session;
        session
    }

    fn show_toast(&self, title: String, timeout: u32) {
        let toast = adw::Toast::builder().title(title).timeout(timeout).build();
        self.toaster.add_toast(toast);
    }

    fn close_login_dialog(&mut self) {
        if let Some(dialog) = self.login_dialog.take() {
            dialog.widget().close();
        }
    }

    fn close_add_bookmark_dialog(&mut self) {
        if let Some(dialog) = self.add_bookmark_dialog.take() {
            dialog.widget().close();
        }
    }

    fn complete_login(
        &mut self,
        credentials: Credentials,
        username: String,
        sender: ComponentSender<Self>,
    ) {
        self.login_request = None;
        self.close_login_dialog();
        match token::save_credentials(&credentials) {
            Ok(()) => {
                let account_changed = self.account_changed_for_login(&credentials);
                self.close_add_bookmark_dialog();
                self.add_bookmark_request = None;
                self.start_new_session();
                if account_changed {
                    self.reset_library_for_account_change();
                }
                self.tokens = Some(credentials);
                self.username = username;
                self.reconnect_required = false;
                self.loading = false;
                sender.input(AppMsg::RefreshArticles);
            }
            Err(error) => {
                self.show_toast(
                    format!("{}: {}", gettext("Could not save credentials"), error),
                    8,
                );
            }
        }
    }

    fn account_changed_for_login(&self, credentials: &Credentials) -> bool {
        let Some(new_account_id) = credentials.account_id() else {
            return false;
        };
        let previous_account_id = self
            .tokens
            .as_ref()
            .and_then(|credentials| credentials.account_id())
            .or(self.library_account_id);
        matches!(previous_account_id, Some(old) if old != new_account_id)
    }

    fn clear_library_view(&mut self) {
        self.sidebar_section.remove_all();
        self.visible_articles.clear();
        self.selected_item_id = None;
        self.selected_tag = None;
        self.available_tags.clear();
        self.sidebar.set_selected(gtk::INVALID_LIST_POSITION);
        self.article_html = None;
        self.article_title = None;
        self.article_uri = None;
        self.article_item_id = None;
        self.article_renderer
            .emit(ArticleRendererInput::ClearContent);
        self.tracker.invalidate_reader();
        self.all_articles.clear();
        self.search_query.clear();
        self.search_mode = false;
        self.tag_model
            .splice(0, self.tag_model.n_items(), &[&gettext("All")]);
    }

    fn reset_library_for_account_change(&mut self) {
        self.clear_library_view();
        self.library_account_id = None;
        self.allow_cache_save = false;
        if let Err(error) = articles::clear_articles() {
            self.show_toast(
                format!("{}: {}", gettext("Could not clear cached articles"), error),
                8,
            );
        }
    }

    fn apply_verified_account(&mut self, account: VerifiedAccount) {
        let previous_account_id = self
            .tokens
            .as_ref()
            .and_then(|credentials| credentials.account_id())
            .or(self.library_account_id);
        if matches!(previous_account_id, Some(old) if old != account.id) {
            self.clear_library_view();
        }
        self.library_account_id = Some(account.id);

        let Some(credentials) = self.tokens.clone() else {
            return;
        };
        let updated = credentials
            .clone()
            .with_account_identity(account.id, account.username.clone());
        self.username = account.username;
        if updated != credentials {
            if let Err(error) = token::save_credentials(&updated) {
                self.show_toast(
                    format!("{}: {}", gettext("Could not save credentials"), error),
                    8,
                );
            }
            self.tokens = Some(updated);
        }
    }

    fn current_account_id(&self) -> Option<i64> {
        self.tokens
            .as_ref()
            .and_then(|credentials| credentials.account_id())
            .or(self.library_account_id)
    }

    fn persisted_articles(&self) -> Vec<PersistedArticle> {
        self.all_articles
            .iter()
            .map(|a| PersistedArticle {
                title: a.title.clone(),
                uri: a.uri.clone(),
                item_id: a.item_id.clone(),
                description: a.description.clone(),
                time: a.time,
                tags: a.tags.clone(),
            })
            .collect()
    }

    fn persist_articles_cache(&self) -> anyhow::Result<()> {
        if !self.allow_cache_save {
            return Ok(());
        }
        articles::save_library(&PersistedLibrary {
            account_id: self.current_account_id(),
            articles: self.persisted_articles(),
        })
    }

    fn apply_saved_bookmark(&mut self, bookmark: InstapaperBookmark) {
        upsert_article(&mut self.all_articles, article_from_bookmark(&bookmark));
        self.rebuild_available_tags();
        self.rebuild_article_list();
        self.persist_articles_cache_or_toast();
    }

    fn apply_archived_bookmark(&mut self, item_id: &str) {
        remove_article(&mut self.all_articles, item_id);
        if self.article_item_id.as_deref() == Some(item_id) {
            self.article_html = None;
            self.article_title = None;
            self.article_uri = None;
            self.article_item_id = None;
            self.article_renderer
                .emit(ArticleRendererInput::ClearContent);
            self.tracker.invalidate_reader();
        }
        if self.selected_item_id.as_deref() == Some(item_id) {
            self.selected_item_id = None;
            self.sidebar.set_selected(gtk::INVALID_LIST_POSITION);
        }
        self.rebuild_available_tags();
        self.rebuild_article_list();
        self.persist_articles_cache_or_toast();
    }

    fn persist_articles_cache_or_toast(&self) {
        if let Err(error) = self.persist_articles_cache() {
            self.show_toast(
                format!("{}: {}", gettext("Could not save cached articles"), error),
                8,
            );
        }
    }

    fn handle_api_error(&mut self, session: SessionId, context: &str, error: InstapaperError) {
        if !self.tracker.is_current(session) {
            return;
        }
        match api_error_disposition(&error) {
            ApiErrorDisposition::Reconnect => {
                self.reconnect_required = true;
            }
            ApiErrorDisposition::Report => {
                self.show_toast(format!("{}: {}", context, error), 5);
            }
        }
    }

    fn rebuild_available_tags(&mut self) {
        let mut tags: Vec<String> = self
            .all_articles
            .iter()
            .flat_map(|a| a.tags.iter().cloned())
            .collect::<HashSet<String>>()
            .into_iter()
            .collect();
        tags.sort();
        self.available_tags = tags;
        if let Some(selected) = &self.selected_tag {
            if !self.available_tags.contains(selected) {
                self.selected_tag = None;
            }
        }
        let all_label = gettext("All");
        let mut tag_items: Vec<&str> = vec![&all_label];
        tag_items.extend(self.available_tags.iter().map(|s| s.as_str()));
        self.tag_model
            .splice(0, self.tag_model.n_items(), &tag_items);
    }

    fn filter_articles(&self) -> Vec<Article> {
        self.all_articles
            .iter()
            .filter(|a| {
                if let Some(ref tag) = self.selected_tag {
                    if !a.tags.contains(tag) {
                        return false;
                    }
                }
                if !self.search_query.is_empty() {
                    let query_lower = self.search_query.to_lowercase();
                    if !a.title.to_lowercase().contains(&query_lower) {
                        return false;
                    }
                }
                true
            })
            .cloned()
            .collect()
    }

    fn rebuild_article_list(&mut self) {
        let filtered = self.filter_articles();

        // AdwSidebar drops its selection when items are removed and
        // auto-selects the first item when items are first added, so restore
        // it explicitly after a rebuild to keep the selection stable across
        // filter changes.
        let restore_pos = self
            .selected_item_id
            .as_ref()
            .and_then(|id| filtered.iter().position(|a| &a.item_id == id));

        self.visible_articles = filtered;

        let section = &self.sidebar_section;
        section.remove_all();
        for article in &self.visible_articles {
            section.append(article.to_sidebar_item());
        }

        let selected = restore_pos.map_or(gtk::INVALID_LIST_POSITION, |pos| pos as u32);
        self.sidebar.set_selected(selected);

        hide_sidebar_item_chrome(&self.sidebar);
    }
}

/// AdwSidebar renders every item as `[icon][title box][suffix]` in a
/// horizontal box, with the built-in title box set to expand.
///
/// Cauldron draws the whole article card through the item's `suffix`, so hide
/// the built-in icon/title box to keep the card left-aligned and let it use the
/// full row width.
fn hide_sidebar_item_chrome(widget: &impl IsA<gtk::Widget>) {
    let widget = widget.upcast_ref::<gtk::Widget>();

    let mut child = widget.first_child();
    while let Some(current) = child {
        if let Ok(row) = current.clone().downcast::<gtk::ListBoxRow>() {
            if let Some(row_child) = gtk::prelude::ListBoxRowExt::child(&row) {
                let mut part = row_child.first_child();
                while let Some(part_widget) = part {
                    if !part_widget.has_css_class("article-card") {
                        part_widget.set_visible(false);
                    }
                    part = part_widget.next_sibling();
                }
            }
        }

        hide_sidebar_item_chrome(&current);
        child = current.next_sibling();
    }
}

impl AppWidgets {
    fn save_window_size(&self) -> Result<(), glib::BoolError> {
        let settings = gio::Settings::new(APP_ID);
        let (width, height) = self.main_window.default_size();

        settings.set_int("window-width", width)?;
        settings.set_int("window-height", height)?;

        settings.set_boolean("is-maximized", self.main_window.is_maximized())?;

        Ok(())
    }

    fn load_window_size(&self) {
        let settings = gio::Settings::new(APP_ID);

        let width = settings.int("window-width");
        let height = settings.int("window-height");
        let is_maximized = settings.boolean("is-maximized");

        self.main_window.set_default_size(width, height);

        if is_maximized {
            self.main_window.maximize();
        }
    }
}

fn build_shortcuts_dialog() -> adw::ShortcutsDialog {
    let dialog = adw::ShortcutsDialog::new();

    let general = adw::ShortcutsSection::new(Some(&pgettext("shortcut window", "General")));
    general.add(adw::ShortcutsItem::from_action(
        &pgettext("shortcut window", "Show Shortcuts"),
        "win.show-help-overlay",
    ));
    general.add(adw::ShortcutsItem::from_action(
        &pgettext("shortcut window", "Quit"),
        "app.quit",
    ));
    dialog.add(general);

    dialog
}

async fn get_html(source_url: Option<String>) -> Result<String, ReaderError> {
    let source_url = resolve_reader_url(source_url.as_deref())?;
    let article = FullTextParser::download(
        &source_url,
        &crate::article::publisher_client(),
        None,
        &FtrConfigEntry::default(),
    )
    .await
    .map_err(|_| ReaderError::Download)?;

    let html = Readability::extract(&article, Some(source_url))
        .await
        .map_err(|_| ReaderError::Extraction)?;
    if !has_readable_content(&html) {
        return Err(ReaderError::Extraction);
    }

    Ok(html)
}

fn has_readable_content(html: &str) -> bool {
    let document = scraper::Html::parse_document(html);
    if document
        .root_element()
        .text()
        .any(|text| !text.trim().is_empty())
    {
        return true;
    }
    let selector = scraper::Selector::parse("img, video, audio, iframe").unwrap();
    document.select(&selector).next().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::widget_inspection;

    fn make_article(title: &str, id: &str, tags: Vec<String>) -> Article {
        Article {
            title: title.to_string(),
            uri: Some(format!("https://example.com/{}", id)),
            item_id: id.to_string(),
            description: format!("About {}", title),
            time: 0.0,
            tags,
        }
    }

    const ARTICLE_FIXTURE: &str = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>Fixture Title</title>
<meta name="author" content="Fixture Author">
<meta property="article:published_time" content="2024-01-02T03:04:05Z">
</head>
<body>
<article>
<header><h1>Fixture Heading</h1></header>
<p>First paragraph with a <a href="/related">related link</a> and Unicode: café 日本語.</p>
<h2>Fixture Subheading</h2>
<p>Second paragraph with enough words to be scored as meaningful article content by the readability extractor.</p>
<figure><img src="/image.png" alt="Fixture image"><figcaption>Image caption</figcaption></figure>
<p>Third paragraph continuing the article body with <strong>strong emphasis</strong> and <em>italic emphasis</em>.</p>
<p>Fourth paragraph with additional prose so that the extraction algorithm identifies the article body reliably.</p>
<blockquote>Fixture quote</blockquote>
<ul><li>First item</li><li>Second item</li></ul>
</article>
</body>
</html>"#;

    #[tokio::test]
    async fn get_html_extracts_public_article_fixture() {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("GET", "/article")
            .match_header("authorization", mockito::Matcher::Missing)
            .with_status(200)
            .with_header("content-type", "text/html; charset=utf-8")
            .with_body(ARTICLE_FIXTURE)
            .create_async()
            .await;

        let html = get_html(Some(format!("{}/article", server.url())))
            .await
            .expect("fixture should extract");

        mock.assert_async().await;
        assert!(html.contains("Fixture Heading"));
        assert!(html.contains("Fixture Subheading"));
        assert!(html.contains("日本語"));
        assert!(html.contains("café"));
        assert!(html.contains(r#"href="http://"#));
        assert!(html.contains(r#"src="http://"#));
        assert!(html.contains("<strong>") || html.contains("<b>"));
        assert!(html.contains("<em>") || html.contains("<i>"));
        assert!(html.contains("Fixture quote"));
    }

    #[tokio::test]
    async fn get_html_rejects_missing_and_unsupported_urls_without_downloading() {
        assert_eq!(get_html(None).await, Err(ReaderError::MissingUrl));
        assert_eq!(
            get_html(Some("ftp://example.com/article".to_string())).await,
            Err(ReaderError::UnsupportedUrl)
        );
        assert_eq!(
            get_html(Some("file:///tmp/article.html".to_string())).await,
            Err(ReaderError::UnsupportedUrl)
        );
    }

    #[tokio::test]
    async fn get_html_reports_download_failure() {
        let server = mockito::Server::new_async().await;
        let url = format!("{}/article", server.url());
        drop(server);

        assert_eq!(get_html(Some(url)).await, Err(ReaderError::Download));
    }

    #[tokio::test]
    async fn get_html_reports_extraction_failure() {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("GET", "/empty")
            .with_status(200)
            .with_header("content-type", "text/plain")
            .with_body("not html content")
            .create_async()
            .await;

        let result = get_html(Some(format!("{}/empty", server.url()))).await;

        mock.assert_async().await;
        assert_eq!(result, Err(ReaderError::Extraction));
    }

    #[test]
    fn debug_redacts_credentials_in_relm4_messages() {
        let credentials = Credentials::new("secret-token")
            .with_account_identity(1, "reader")
            .with_legacy_secret("secret-secret");
        let message = AppMsg::LoginCompleted {
            session: SessionId(1),
            request_id: RequestId(1),
            credentials: credentials.clone(),
            username: "reader".to_string(),
        };
        let output = format!("{message:?}");
        assert!(!output.contains("secret-token"));
        assert!(!output.contains("secret-secret"));

        let output = LoginOutput::LoggedIn(credentials, "reader".to_string());
        let output = format!("{output:?}");
        assert!(!output.contains("secret-token"));
        assert!(!output.contains("secret-secret"));
    }

    #[gtk::test]
    fn test_hide_sidebar_item_chrome_leaves_only_the_card() {
        let section = adw::SidebarSection::new();
        let sidebar = adw::Sidebar::new();
        sidebar.append(section.clone());
        section.append(make_article("A title", "1", vec![]).to_sidebar_item());

        hide_sidebar_item_chrome(&sidebar);

        let list_box: gtk::ListBox =
            widget_inspection::find_descendant_by_type(&sidebar).expect("sidebar list box");

        let mut checked_row = false;
        let mut child = list_box.first_child();
        while let Some(current) = child {
            if let Ok(row) = current.clone().downcast::<gtk::ListBoxRow>() {
                let row_box = gtk::prelude::ListBoxRowExt::child(&row)
                    .and_then(|w| w.downcast::<gtk::Box>().ok())
                    .expect("row content box");

                let mut part = row_box.first_child();
                while let Some(part_widget) = part {
                    assert_eq!(
                        part_widget.has_css_class("article-card"),
                        part_widget.is_visible(),
                        "only the article card should stay visible in the row"
                    );
                    part = part_widget.next_sibling();
                }
                checked_row = true;
            }
            child = current.next_sibling();
        }

        assert!(checked_row, "expected a sidebar row");
    }

    fn filter_by(all_articles: &[Article], query: &str, tag: Option<&str>) -> Vec<Article> {
        all_articles
            .iter()
            .filter(|a| {
                if let Some(tag) = tag {
                    if !a.tags.contains(&tag.to_string()) {
                        return false;
                    }
                }
                if !query.is_empty() {
                    let query_lower = query.to_lowercase();
                    if !a.title.to_lowercase().contains(&query_lower) {
                        return false;
                    }
                }
                true
            })
            .cloned()
            .collect()
    }

    #[test]
    fn test_filter_articles_logic() {
        let all_articles = vec![
            make_article("Rust Programming Language", "1", vec![]),
            make_article("Python Tutorial", "2", vec![]),
            make_article("Advanced Rust Patterns", "3", vec![]),
        ];

        let filtered = filter_by(&all_articles, "rust", None);
        assert_eq!(filtered.len(), 2);
        assert_eq!(filtered[0].title, "Rust Programming Language");
        assert_eq!(filtered[1].title, "Advanced Rust Patterns");

        let filtered_upper = filter_by(&all_articles, "RUST", None);
        assert_eq!(filtered_upper.len(), 2);

        let filtered_none = filter_by(&all_articles, "javascript", None);
        assert_eq!(filtered_none.len(), 0);

        let filtered_empty = filter_by(&all_articles, "", None);
        assert_eq!(filtered_empty.len(), 3);

        let filtered_partial = filter_by(&all_articles, "python", None);
        assert_eq!(filtered_partial.len(), 1);
        assert_eq!(filtered_partial[0].title, "Python Tutorial");
    }

    #[test]
    fn test_filter_articles_by_tag() {
        let all_articles = vec![
            make_article(
                "Rust Book",
                "1",
                vec!["rust".to_string(), "programming".to_string()],
            ),
            make_article("Python Guide", "2", vec!["python".to_string()]),
            make_article("Rust Patterns", "3", vec!["rust".to_string()]),
            make_article("No Tags", "4", vec![]),
        ];

        let filtered = filter_by(&all_articles, "", Some("rust"));
        assert_eq!(filtered.len(), 2);
        assert_eq!(filtered[0].title, "Rust Book");
        assert_eq!(filtered[1].title, "Rust Patterns");

        let filtered_python = filter_by(&all_articles, "", Some("python"));
        assert_eq!(filtered_python.len(), 1);
        assert_eq!(filtered_python[0].title, "Python Guide");

        let filtered_none = filter_by(&all_articles, "", Some("nonexistent"));
        assert_eq!(filtered_none.len(), 0);

        let filtered_all = filter_by(&all_articles, "", None);
        assert_eq!(filtered_all.len(), 4);
    }

    #[test]
    fn test_filter_articles_by_tag_and_search() {
        let all_articles = vec![
            make_article(
                "Rust Book",
                "1",
                vec!["rust".to_string(), "programming".to_string()],
            ),
            make_article("Rust Patterns", "2", vec!["rust".to_string()]),
            make_article("Python Guide", "3", vec!["programming".to_string()]),
        ];

        let filtered = filter_by(&all_articles, "rust", Some("rust"));
        assert_eq!(filtered.len(), 2);

        let filtered2 = filter_by(&all_articles, "book", Some("rust"));
        assert_eq!(filtered2.len(), 1);
        assert_eq!(filtered2[0].title, "Rust Book");

        let filtered3 = filter_by(&all_articles, "guide", Some("rust"));
        assert_eq!(filtered3.len(), 0);
    }

    #[test]
    fn test_collect_available_tags() {
        let articles = vec![
            make_article(
                "A",
                "1",
                vec!["rust".to_string(), "programming".to_string()],
            ),
            make_article(
                "B",
                "2",
                vec!["python".to_string(), "programming".to_string()],
            ),
            make_article("C", "3", vec![]),
        ];

        let mut tags: Vec<String> = articles
            .iter()
            .flat_map(|a| a.tags.iter().cloned())
            .collect::<HashSet<String>>()
            .into_iter()
            .collect();
        tags.sort();

        assert_eq!(tags, vec!["programming", "python", "rust"]);
    }
    #[test]
    fn stale_refreshes_are_ignored_after_logout_and_new_session() {
        let mut tracker = RequestTracker::default();
        let first_session = tracker.new_session();
        let stale_request = tracker.start_refresh().unwrap();

        let second_session = tracker.new_session();
        assert_ne!(first_session, second_session);
        assert!(!tracker.complete_refresh(first_session, stale_request));
        assert!(tracker.is_current(second_session));

        let current_request = tracker.start_refresh().unwrap();
        assert!(tracker.complete_refresh(second_session, current_request));
        assert!(!tracker.complete_refresh(second_session, current_request));
    }

    #[test]
    fn newer_refresh_supersedes_older_one() {
        let mut tracker = RequestTracker::default();
        let session = tracker.new_session();
        let first = tracker.start_refresh().unwrap();
        let second = tracker.start_refresh().unwrap();

        assert!(!tracker.complete_refresh(session, first));
        assert!(tracker.complete_refresh(session, second));
    }

    #[test]
    fn mutations_invalidate_and_block_refreshes_until_finished() {
        let mut tracker = RequestTracker::default();
        let session = tracker.new_session();
        let refresh_before_archive = tracker.start_refresh().unwrap();
        let mutation = tracker.start_mutation(session).unwrap();

        assert!(!tracker.complete_refresh(session, refresh_before_archive));
        assert_eq!(tracker.start_refresh(), None);
        assert!(tracker.finish_mutation(session, mutation));

        let follow_up = tracker.start_refresh().unwrap();
        assert!(tracker.complete_refresh(session, follow_up));
    }

    #[test]
    fn overlapping_mutations_keep_refreshes_blocked_until_all_finish() {
        let mut tracker = RequestTracker::default();
        let session = tracker.new_session();
        let first = tracker.start_mutation(session).unwrap();
        let second = tracker.start_mutation(session).unwrap();

        assert!(tracker.finish_mutation(session, first));
        assert_eq!(tracker.start_refresh(), None);
        assert!(tracker.finish_mutation(session, second));
        assert!(!tracker.finish_mutation(session, second));
        assert!(tracker.start_refresh().is_some());
    }

    #[test]
    fn stale_mutation_from_previous_session_is_ignored() {
        let mut tracker = RequestTracker::default();
        let old_session = tracker.new_session();
        let mutation = tracker.start_mutation(old_session).unwrap();
        let new_session = tracker.new_session();

        assert!(!tracker.finish_mutation(old_session, mutation));
        assert!(tracker.is_current(new_session));
    }

    #[test]
    fn delayed_reader_result_must_match_session_request_and_bookmark() {
        let mut tracker = RequestTracker::default();
        let session = tracker.new_session();
        let first = tracker.start_reader(session).unwrap();
        let second = tracker.start_reader(session).unwrap();

        assert!(!tracker.complete_reader(session, first, "article-a", Some("article-a")));
        assert!(!tracker.complete_reader(session, second, "article-a", Some("article-b")));

        let matching = tracker.start_reader(session).unwrap();
        assert!(tracker.complete_reader(session, matching, "article-b", Some("article-b")));
        assert!(!tracker.complete_reader(session, matching, "article-b", Some("article-b")));

        let before_logout = tracker.start_reader(session).unwrap();
        let new_session = tracker.new_session();
        assert!(!tracker.complete_reader(
            new_session,
            before_logout,
            "article-b",
            Some("article-b")
        ));
    }

    #[test]
    fn api_errors_only_treat_authentication_as_reconnect() {
        assert_eq!(
            api_error_disposition(&InstapaperError::Authentication {
                status: 401,
                message: None,
            }),
            ApiErrorDisposition::Reconnect
        );
        assert_eq!(
            api_error_disposition(&InstapaperError::Permission {
                status: 403,
                message: None,
            }),
            ApiErrorDisposition::Report
        );
        assert_eq!(
            api_error_disposition(&InstapaperError::RateLimited {
                status: 429,
                message: None,
                retry_after: None,
            }),
            ApiErrorDisposition::Report
        );
        assert_eq!(
            api_error_disposition(&InstapaperError::Server {
                status: 503,
                message: None,
            }),
            ApiErrorDisposition::Report
        );
        assert_eq!(
            api_error_disposition(&InstapaperError::MalformedResponse("bad json".to_string())),
            ApiErrorDisposition::Report
        );
    }

    #[test]
    fn parse_bookmark_id_rejects_invalid_local_ids() {
        assert_eq!(parse_bookmark_id("42"), Some(42));
        assert_eq!(parse_bookmark_id("0"), None);
        assert_eq!(parse_bookmark_id("-1"), None);
        assert_eq!(parse_bookmark_id("not-a-number"), None);
    }

    #[test]
    fn re_saving_url_uses_returned_existing_id() {
        let mut articles = vec![
            make_article("Existing", "42", vec!["old".to_string()]),
            make_article("Other", "7", vec![]),
        ];
        let bookmark = InstapaperBookmark {
            id: 42,
            url: Some("https://example.com/existing".to_string()),
            title: Some("Existing updated".to_string()),
            description: Some("Updated description".to_string()),
            image: None,
            progress: None,
            liked: false,
            archived: false,
            time: 10,
            pubtime: None,
            author: None,
            folder_id: None,
            tags: vec![instapaper::InstapaperTag {
                id: 1,
                name: "new".to_string(),
            }],
            private_source: None,
            category: 0,
            extra: Default::default(),
        };

        upsert_article(&mut articles, article_from_bookmark(&bookmark));

        assert_eq!(articles.len(), 2);
        assert_eq!(articles[0].item_id, "42");
        assert_eq!(articles[0].title, "Existing updated");
        assert_eq!(articles[0].description, "Updated description");
        assert_eq!(articles[0].tags, vec!["new"]);
        assert_eq!(articles[1].item_id, "7");
    }

    #[test]
    fn archiving_removes_only_the_archived_article() {
        let mut articles = vec![
            make_article("Archived", "42", vec![]),
            make_article("Still selected", "7", vec![]),
        ];

        remove_article(&mut articles, "42");

        assert_eq!(articles.len(), 1);
        assert_eq!(articles[0].item_id, "7");
    }

    #[test]
    fn logout_reports_both_file_clear_failures() {
        let credentials_called = std::cell::Cell::new(false);
        let articles_called = std::cell::Cell::new(false);

        let errors = clear_persisted_data(
            || {
                credentials_called.set(true);
                Err(anyhow::anyhow!("credential removal denied"))
            },
            || {
                articles_called.set(true);
                Err(anyhow::anyhow!("cache removal denied"))
            },
        );

        assert!(credentials_called.get());
        assert!(articles_called.get());
        assert_eq!(errors.len(), 2);
        assert!(errors[0].contains("credential removal denied"));
        assert!(errors[1].contains("cache removal denied"));
    }
}
