use gtk::prelude::*;
use html_escape::encode_text;
use relm4::{adw, gtk, ComponentParts, ComponentSender, SimpleComponent};
use scraper::{ElementRef, Html, Node, Selector};

use gettextrs::{gettext, ngettext};

use super::parse_supported_url;

pub struct ArticleRenderer {
    content_box: gtk::Box,
    title_label: gtk::Label,
    metadata_box: gtk::Box,
    vadjustment: gtk::Adjustment,
}

#[derive(Debug)]
pub enum ArticleRendererInput {
    SetTitle(String),
    SetContent(String),
    ClearContent,
    SetError(String),
    SetMetadata {
        url: Option<String>,
        description: String,
        time: f64,
        tags: Vec<String>,
    },
}

impl SimpleComponent for ArticleRenderer {
    type Init = ();
    type Input = ArticleRendererInput;
    type Output = ();
    type Root = gtk::ScrolledWindow;
    type Widgets = ArticleRendererWidgets;

    fn init_root() -> Self::Root {
        gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .propagate_natural_height(true)
            .hexpand(true)
            .build()
    }

    fn init(
        _init: Self::Init,
        root: Self::Root,
        _sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let main_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(0)
            .margin_start(48)
            .margin_end(48)
            .margin_top(16)
            .margin_bottom(16)
            .build();

        let title_label = gtk::Label::builder()
            .wrap(true)
            .xalign(0.0)
            .selectable(true)
            .visible(false)
            .build();
        title_label.add_css_class("article-title");

        let metadata_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .margin_top(8)
            .margin_bottom(16)
            .visible(false)
            .build();
        metadata_box.add_css_class("article-metadata");

        let content_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(0)
            .build();

        main_box.append(&title_label);
        main_box.append(&metadata_box);
        main_box.append(&content_box);

        root.set_child(Some(&main_box));

        Self::load_css();

        let vadjustment = root.vadjustment();

        let model = Self {
            content_box,
            title_label,
            metadata_box,
            vadjustment,
        };
        let widgets = ArticleRendererWidgets {};

        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, _sender: ComponentSender<Self>) {
        match message {
            ArticleRendererInput::SetTitle(title) => {
                self.title_label.set_text(&title);
                self.title_label.set_visible(true);
            }
            ArticleRendererInput::SetContent(html) => {
                self.render_html(&html);
                self.vadjustment.set_value(0.0);
            }
            ArticleRendererInput::ClearContent => {
                self.clear_content();
                self.vadjustment.set_value(0.0);
            }
            ArticleRendererInput::SetError(message) => {
                self.clear_content();
                let label = gtk::Label::builder()
                    .label(&message)
                    .wrap(true)
                    .xalign(0.0)
                    .selectable(true)
                    .build();
                label.add_css_class("article-error");
                self.content_box.append(&label);
                self.vadjustment.set_value(0.0);
            }
            ArticleRendererInput::SetMetadata {
                url,
                description,
                time,
                tags,
            } => {
                self.render_metadata(url.as_deref(), &description, time, &tags);
            }
        }
    }
}

impl ArticleRenderer {
    fn load_css() {
        use crate::config::RESOURCES_FILE;
        use gtk::{gio, glib};

        // Try to load resources, but don't panic if they're not available (e.g., in tests)
        let res = match gio::Resource::load(RESOURCES_FILE) {
            Ok(r) => r,
            Err(_) => {
                eprintln!("Warning: Could not load gresource file (may be running in test mode)");
                return;
            }
        };

        gio::resources_register(&res);

        let data = match res.lookup_data(
            "/it/dottorblaster/cauldron/article_view/native_style.css",
            gio::ResourceLookupFlags::NONE,
        ) {
            Ok(d) => d,
            Err(_) => {
                eprintln!("Warning: Could not load native_style.css from resources");
                return;
            }
        };

        let css_string = match glib::GString::from_utf8_checked(data.to_vec()) {
            Ok(s) => s,
            Err(_) => {
                eprintln!("Warning: CSS file is not valid UTF-8");
                return;
            }
        };

        let provider = gtk::CssProvider::new();
        provider.load_from_string(&css_string);

        if let Some(display) = gtk::gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
    }

    fn render_metadata(&self, url: Option<&str>, description: &str, time: f64, tags: &[String]) {
        // Clear existing metadata
        while let Some(child) = self.metadata_box.first_child() {
            self.metadata_box.remove(&child);
        }

        // Extract domain from URL
        let domain = url.and_then(Self::extract_domain);

        // Create metadata row with domain and date
        let metadata_row = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(8)
            .build();

        if let Some(domain_text) = domain {
            let domain_label = gtk::Label::builder()
                .label(&domain_text)
                .xalign(0.0)
                .selectable(true)
                .build();
            domain_label.add_css_class("article-domain");
            metadata_row.append(&domain_label);

            let separator = gtk::Label::builder().label("·").build();
            separator.add_css_class("article-metadata-separator");
            metadata_row.append(&separator);
        }

        let date_label = gtk::Label::builder()
            .label(&Self::format_date(time))
            .xalign(0.0)
            .selectable(true)
            .build();
        date_label.add_css_class("article-date");
        metadata_row.append(&date_label);

        self.metadata_box.append(&metadata_row);

        // Add description if available
        if !description.is_empty() {
            let desc_label = gtk::Label::builder()
                .label(description)
                .wrap(true)
                .xalign(0.0)
                .selectable(true)
                .build();
            desc_label.add_css_class("article-description");
            self.metadata_box.append(&desc_label);
        }

        if !tags.is_empty() {
            let tag_box = adw::WrapBox::new();
            tag_box.set_halign(gtk::Align::Start);
            tag_box.set_child_spacing(6);
            tag_box.set_line_spacing(6);
            tag_box.add_css_class("article-tags");

            for tag in tags {
                let pill = gtk::Label::new(Some(&format!("#{}", tag)));
                pill.add_css_class("pill");
                tag_box.append(&pill);
            }

            self.metadata_box.append(&tag_box);
        }

        self.metadata_box.set_visible(true);
    }

    fn extract_domain(url: &str) -> Option<String> {
        use url::Url;

        if let Ok(parsed_url) = Url::parse(url) {
            if let Some(host) = parsed_url.host_str() {
                let domain = host.strip_prefix("www.").unwrap_or(host);
                return Some(domain.to_string());
            }
        }
        None
    }

    fn format_date(time: f64) -> String {
        use chrono::DateTime;

        if time == 0.0 {
            return gettext("Unknown date");
        }

        let timestamp = time as i64;
        let datetime = DateTime::from_timestamp(timestamp, 0);

        match datetime {
            Some(dt) => {
                let now = chrono::Utc::now();
                let duration = now.signed_duration_since(dt);

                if duration.num_days() == 0 {
                    gettext("Today")
                } else if duration.num_days() == 1 {
                    gettext("Yesterday")
                } else if duration.num_days() < 7 {
                    let days = duration.num_days();
                    ngettext("{} day ago", "{} days ago", days as u32)
                        .replace("{}", &days.to_string())
                } else if duration.num_weeks() < 4 {
                    let weeks = duration.num_weeks();
                    ngettext("{} week ago", "{} weeks ago", weeks as u32)
                        .replace("{}", &weeks.to_string())
                } else {
                    dt.format("%B %d, %Y").to_string()
                }
            }
            None => gettext("Unknown date"),
        }
    }

    fn clear_content(&self) {
        while let Some(child) = self.content_box.first_child() {
            self.content_box.remove(&child);
        }
    }

    fn render_html(&self, html: &str) {
        self.clear_content();
        if html.trim().is_empty() {
            return;
        }

        let document = Html::parse_document(html);
        self.process_elements(&document);
    }

    fn process_elements(&self, document: &Html) {
        let body_selector = Selector::parse("body > *").unwrap();
        let mut found_elements = false;

        for element in document.select(&body_selector) {
            if let Some(widget) = self.element_to_widget(element) {
                self.content_box.append(&widget);
                found_elements = true;
            }
        }

        if !found_elements {
            let root_selector = Selector::parse("html > *").unwrap();
            for element in document.select(&root_selector) {
                if let Some(widget) = self.element_to_widget(element) {
                    self.content_box.append(&widget);
                    found_elements = true;
                }
            }
        }

        if !found_elements {
            let all_selector =
                Selector::parse("p, h1, h2, h3, h4, h5, h6, pre, blockquote, ul, ol, img").unwrap();
            for element in document.select(&all_selector) {
                if let Some(widget) = self.element_to_widget(element) {
                    self.content_box.append(&widget);
                }
            }
        }
    }

    fn element_to_widget(&self, element: ElementRef) -> Option<gtk::Widget> {
        match element.value().name() {
            "h1" => Some(self.create_heading(element, 1).upcast()),
            "h2" => Some(self.create_heading(element, 2).upcast()),
            "h3" => Some(self.create_heading(element, 3).upcast()),
            "h4" => Some(self.create_heading(element, 4).upcast()),
            "h5" => Some(self.create_heading(element, 5).upcast()),
            "h6" => Some(self.create_heading(element, 6).upcast()),
            "p" => Some(self.create_paragraph(element).upcast()),
            "pre" => Some(self.create_code_block(element).upcast()),
            "blockquote" => Some(self.create_blockquote(element).upcast()),
            "ul" => Some(self.create_list(element, false).upcast()),
            "ol" => Some(self.create_list(element, true).upcast()),
            "img" => Some(self.create_image(element).upcast()),
            _ => None,
        }
    }

    fn attach_link_activation(label: &gtk::Label) {
        label.connect_activate_link(|_, uri| {
            if let Some(url) = parse_supported_url(uri) {
                let _ = open::that(url.as_str());
            }
            gtk::glib::Propagation::Stop
        });
    }

    fn create_heading(&self, element: ElementRef, level: u8) -> gtk::Label {
        let text = self.extract_text_with_formatting(element);
        let label = gtk::Label::builder()
            .label(&text)
            .use_markup(true)
            .wrap(true)
            .xalign(0.0)
            .selectable(true)
            .build();

        Self::attach_link_activation(&label);
        label.add_css_class(&format!("article-h{}", level));
        label
    }

    fn create_paragraph(&self, element: ElementRef) -> gtk::Label {
        let text = self.extract_text_with_formatting(element);
        let label = gtk::Label::builder()
            .label(&text)
            .use_markup(true)
            .wrap(true)
            .xalign(0.0)
            .selectable(true)
            .build();

        Self::attach_link_activation(&label);
        label.add_css_class("article-text");
        label
    }

    fn create_code_block(&self, element: ElementRef) -> gtk::Box {
        let code_text = element.text().collect::<String>();

        let buffer = gtk::TextBuffer::builder().text(&code_text).build();

        let text_view = gtk::TextView::builder()
            .buffer(&buffer)
            .editable(false)
            .cursor_visible(false)
            .wrap_mode(gtk::WrapMode::Word)
            .monospace(true)
            .build();

        text_view.add_css_class("article-code-block");

        let container = gtk::Box::new(gtk::Orientation::Vertical, 0);
        container.append(&text_view);
        container
    }

    fn create_blockquote(&self, element: ElementRef) -> gtk::Box {
        let container = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .build();

        container.add_css_class("article-blockquote");

        for child in element.children() {
            if let Some(child_element) = ElementRef::wrap(child) {
                if let Some(widget) = self.element_to_widget(child_element) {
                    container.append(&widget);
                }
            }
        }

        container
    }

    fn create_list(&self, element: ElementRef, ordered: bool) -> gtk::Box {
        let container = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .build();

        let li_selector = Selector::parse("li").unwrap();
        for (index, li) in element.select(&li_selector).enumerate() {
            let item_box = gtk::Box::builder()
                .orientation(gtk::Orientation::Horizontal)
                .spacing(8)
                .build();

            let prefix = if ordered {
                format!("{}.", index + 1)
            } else {
                "•".to_string()
            };

            let bullet = gtk::Label::new(Some(&prefix));
            bullet.set_xalign(0.0);
            bullet.set_valign(gtk::Align::Start);
            bullet.add_css_class("article-text");
            item_box.append(&bullet);

            let text = self.extract_text_with_formatting(li);
            let content = gtk::Label::builder()
                .label(&text)
                .use_markup(true)
                .wrap(true)
                .xalign(0.0)
                .hexpand(true)
                .selectable(true)
                .build();

            Self::attach_link_activation(&content);
            content.add_css_class("article-text");

            item_box.append(&content);
            container.append(&item_box);
        }

        container
    }

    fn create_image(&self, element: ElementRef) -> gtk::Box {
        let img_url = element.value().attr("src").unwrap_or("").to_string();

        let container = gtk::Box::new(gtk::Orientation::Vertical, 0);
        container.add_css_class("article-image");

        if !img_url.is_empty() {
            let button = gtk::Button::builder()
                .label("Load Image")
                .halign(gtk::Align::Center)
                .margin_top(20)
                .margin_bottom(20)
                .build();

            let container_clone = container.clone();
            let url_owned = img_url.clone();

            button.connect_clicked(move |btn| {
                btn.set_sensitive(false);
                btn.set_label("Loading...");

                let container_clone2 = container_clone.clone();
                let url_for_load = url_owned.clone();
                let url_for_error = url_owned.clone();
                let btn_clone = btn.clone();

                gtk::glib::MainContext::default().spawn_local(async move {
                    let result =
                        gtk::gio::spawn_blocking(move || Self::download_image_bytes(&url_for_load))
                            .await;

                    container_clone2.remove(&btn_clone);

                    match result {
                        Ok(Ok(bytes)) => match Self::bytes_to_texture(&bytes) {
                            Ok(texture) => {
                                eprintln!(
                                    "Texture created successfully, size: {}x{}",
                                    texture.width(),
                                    texture.height()
                                );

                                let picture = gtk::Picture::new();
                                picture.set_paintable(Some(&texture));
                                picture.set_content_fit(gtk::ContentFit::Contain);
                                picture.set_can_shrink(true);
                                picture.set_halign(gtk::Align::Center);
                                picture.set_margin_top(20);
                                picture.set_margin_bottom(20);
                                picture.add_css_class("article-image-picture");

                                let natural_width = 2048
                                    .min(texture.width().min(container_clone2.allocated_width()));
                                let aspect_ratio = texture.height() as f64 / texture.width() as f64;
                                let natural_height = (natural_width as f64 * aspect_ratio) as i32;
                                picture.set_size_request(-1, natural_height);

                                container_clone2.append(&picture);
                                eprintln!("Picture widget added with height: {}", natural_height);
                            }
                            Err(e) => {
                                eprintln!("Failed to create pixbuf: {}", e);
                                let error_icon = gtk::Image::from_icon_name("image-missing");
                                error_icon.set_pixel_size(48);
                                error_icon.set_halign(gtk::Align::Center);
                                error_icon.set_margin_top(20);
                                error_icon.set_margin_bottom(20);
                                container_clone2.append(&error_icon);
                            }
                        },
                        Ok(Err(e)) => {
                            eprintln!("Failed to load image from {}: {}", url_for_error, e);
                            let error_icon = gtk::Image::from_icon_name("image-missing");
                            error_icon.set_pixel_size(48);
                            error_icon.set_halign(gtk::Align::Center);
                            error_icon.set_margin_top(20);
                            error_icon.set_margin_bottom(20);
                            container_clone2.append(&error_icon);
                        }
                        Err(_) => {
                            eprintln!("Failed to spawn blocking task");
                            let error_icon = gtk::Image::from_icon_name("image-missing");
                            error_icon.set_pixel_size(48);
                            error_icon.set_halign(gtk::Align::Center);
                            error_icon.set_margin_top(20);
                            error_icon.set_margin_bottom(20);
                            container_clone2.append(&error_icon);
                        }
                    }
                });
            });

            container.append(&button);
        }

        container
    }

    fn download_image_bytes(
        url: &str,
    ) -> Result<Vec<u8>, Box<dyn std::error::Error + Send + Sync>> {
        let url = parse_supported_url(url).ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "Unsupported image URL")
        })?;

        let client = image_client()?;
        let response = client.get(url).send()?;
        if !response.status().is_success() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                format!("Image request failed with status {}", response.status()),
            )
            .into());
        }

        let bytes = response.bytes()?;

        Ok(bytes.to_vec())
    }

    fn bytes_to_texture(bytes: &[u8]) -> Result<gtk::gdk::Texture, Box<dyn std::error::Error>> {
        use gtk::gdk;
        use gtk::gdk_pixbuf;

        eprintln!("Converting {} bytes to texture on main thread", bytes.len());

        let loader = gdk_pixbuf::PixbufLoader::new();
        loader.write(bytes)?;
        loader.close()?;

        let pixbuf = loader.pixbuf().ok_or("Failed to get pixbuf from loader")?;

        eprintln!(
            "Successfully created pixbuf: {}x{}",
            pixbuf.width(),
            pixbuf.height()
        );

        let texture = gdk::Texture::for_pixbuf(&pixbuf);
        eprintln!(
            "Converted to texture: {}x{}",
            texture.width(),
            texture.height()
        );

        Ok(texture)
    }

    fn extract_text_with_formatting(&self, element: ElementRef) -> String {
        let mut result = String::new();

        for child in element.children() {
            match child.value() {
                Node::Text(text) => {
                    result.push_str(&encode_text(text.text.as_ref()));
                }
                Node::Element(_) => {
                    if let Some(child_element) = ElementRef::wrap(child) {
                        let tag_name = child_element.value().name();
                        match tag_name {
                            "strong" | "b" => {
                                result.push_str("<b>");
                                result.push_str(&self.extract_text_with_formatting(child_element));
                                result.push_str("</b>");
                            }
                            "em" | "i" => {
                                result.push_str("<i>");
                                result.push_str(&self.extract_text_with_formatting(child_element));
                                result.push_str("</i>");
                            }
                            "code" => {
                                result.push_str("<tt>");
                                let code_text = child_element.text().collect::<String>();
                                result.push_str(&encode_text(&code_text));
                                result.push_str("</tt>");
                            }
                            "a" => {
                                if let Some(href) = child_element.value().attr("href") {
                                    result.push_str(&format!(
                                        "<a href=\"{}\">{}</a>",
                                        encode_text(href),
                                        self.extract_text_with_formatting(child_element)
                                    ));
                                } else {
                                    result.push_str(
                                        &self.extract_text_with_formatting(child_element),
                                    );
                                }
                            }
                            _ => {
                                result.push_str(&child_element.text().collect::<String>());
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        result
    }
}

pub(crate) fn image_client() -> Result<reqwest::blocking::Client, reqwest::Error> {
    reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
}

pub struct ArticleRendererWidgets {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::ComponentTester;
    use gtk::prelude::*;

    #[gtk::test]
    fn test_init_component() {
        let tester = ComponentTester::<ArticleRenderer>::launch(());

        // Verify the root widget is a ScrolledWindow
        let root = tester.widget();
        assert_eq!(root.type_().name(), "GtkScrolledWindow");
    }

    #[gtk::test]
    fn test_set_title() {
        let tester = ComponentTester::<ArticleRenderer>::launch(());

        // Send SetTitle message
        tester.send_input(ArticleRendererInput::SetTitle(
            "Test Article Title".to_string(),
        ));
        tester.process_events();

        // Deep assertions: verify the title label was updated and is visible
        let title_label = tester.find_label_by_css_class("article-title");
        assert!(title_label.is_some(), "Title label should exist");

        let title_label = title_label.unwrap();
        assert_eq!(title_label.text().as_str(), "Test Article Title");
        assert!(title_label.is_visible(), "Title label should be visible");
    }

    #[gtk::test]
    fn test_set_metadata() {
        let tester = ComponentTester::<ArticleRenderer>::launch(());

        // Send SetMetadata message
        tester.send_input(ArticleRendererInput::SetMetadata {
            url: Some("https://www.example.com/article".to_string()),
            description: "A sample article description".to_string(),
            time: 1234567890.0,
            tags: vec![],
        });
        tester.process_events();

        // Deep assertions: verify metadata box is visible
        let metadata_box = tester.find_widget_by_css_class("article-metadata");
        assert!(metadata_box.is_some(), "Metadata box should exist");
        assert!(
            metadata_box.unwrap().is_visible(),
            "Metadata box should be visible"
        );

        // Verify domain label exists and contains the domain
        let domain_label = tester.find_label_by_css_class("article-domain");
        assert!(domain_label.is_some(), "Domain label should exist");
        assert_eq!(domain_label.unwrap().text().as_str(), "example.com");

        // Verify date label exists
        let date_label = tester.find_label_by_css_class("article-date");
        assert!(date_label.is_some(), "Date label should exist");

        // Verify description label exists and has the correct text
        let desc_label = tester.find_label_by_css_class("article-description");
        assert!(desc_label.is_some(), "Description label should exist");
        assert_eq!(
            desc_label.unwrap().text().as_str(),
            "A sample article description"
        );
    }

    #[gtk::test]
    fn test_set_metadata_without_url_hides_domain_but_keeps_other_metadata() {
        let tester = ComponentTester::<ArticleRenderer>::launch(());

        tester.send_input(ArticleRendererInput::SetMetadata {
            url: None,
            description: "No URL description".to_string(),
            time: 1234567890.0,
            tags: vec!["Rust".to_string()],
        });
        tester.process_events();

        assert!(
            tester.find_label_by_css_class("article-domain").is_none(),
            "Missing URL should not render a domain label"
        );
        let desc_label = tester
            .find_label_by_css_class("article-description")
            .expect("Description label should exist");
        assert_eq!(desc_label.text().as_str(), "No URL description");
        assert_eq!(tester.find_all_widgets_by_css_class("pill").len(), 1);
    }

    #[test]
    fn test_extract_domain() {
        // Test normal URL
        let domain = ArticleRenderer::extract_domain("https://www.example.com/article");
        assert_eq!(domain, Some("example.com".to_string()));

        // Test URL without www
        let domain = ArticleRenderer::extract_domain("https://github.com/user/repo");
        assert_eq!(domain, Some("github.com".to_string()));

        // Test invalid URL
        let domain = ArticleRenderer::extract_domain("not a url");
        assert_eq!(domain, None);

        // Test URL with subdomain
        let domain = ArticleRenderer::extract_domain("https://blog.example.com/post");
        assert_eq!(domain, Some("blog.example.com".to_string()));
    }

    #[test]
    fn test_format_date_zero() {
        // Test with zero timestamp
        let formatted = ArticleRenderer::format_date(0.0);
        assert_eq!(formatted, "Unknown date");
    }

    #[test]
    fn test_format_date_recent() {
        use chrono::Utc;

        // Test with a timestamp from 2 days ago
        let now = Utc::now();
        let two_days_ago = now - chrono::Duration::days(2);
        let timestamp = two_days_ago.timestamp() as f64;

        let formatted = ArticleRenderer::format_date(timestamp);
        assert_eq!(formatted, "2 days ago");
    }

    #[test]
    fn test_format_date_weeks() {
        use chrono::Utc;

        // Test with a timestamp from 2 weeks ago
        let now = Utc::now();
        let two_weeks_ago = now - chrono::Duration::weeks(2);
        let timestamp = two_weeks_ago.timestamp() as f64;

        let formatted = ArticleRenderer::format_date(timestamp);
        assert_eq!(formatted, "2 weeks ago");
    }

    #[test]
    fn test_format_date_old() {
        // Test with a very old timestamp (January 1, 2020)
        let timestamp = 1577836800.0; // 2020-01-01 00:00:00 UTC

        let formatted = ArticleRenderer::format_date(timestamp);
        // Should be in "Month Day, Year" format
        assert!(formatted.contains("2020"));
        assert!(formatted.contains("January") || formatted.contains("Jan"));
    }

    #[gtk::test]
    fn test_set_content_empty() {
        let tester = ComponentTester::<ArticleRenderer>::launch(());

        // Send empty HTML content - testing that it doesn't panic
        tester.send_input(ArticleRendererInput::SetContent("".to_string()));
        tester.process_events();

        // If we get here without panicking, the test passed
    }

    #[gtk::test]
    fn test_set_content_with_paragraph() {
        let tester = ComponentTester::<ArticleRenderer>::launch(());

        // Send HTML with a paragraph
        tester.send_input(ArticleRendererInput::SetContent(
            "<p>This is a test paragraph.</p>".to_string(),
        ));
        tester.process_events();

        // Deep assertions: verify paragraph was rendered
        let paragraph_labels = tester.find_all_widgets_by_css_class("article-text");
        assert!(
            !paragraph_labels.is_empty(),
            "At least one paragraph should be rendered"
        );

        // Verify the paragraph content is correct
        let first_paragraph = paragraph_labels
            .first()
            .unwrap()
            .clone()
            .dynamic_cast::<gtk::Label>()
            .unwrap();
        assert_eq!(first_paragraph.text().as_str(), "This is a test paragraph.");
    }

    #[gtk::test]
    fn test_multiple_inputs() {
        let tester = ComponentTester::<ArticleRenderer>::launch(());

        // Send multiple inputs in sequence
        tester.send_input(ArticleRendererInput::SetTitle("My Article".to_string()));
        tester.send_input(ArticleRendererInput::SetMetadata {
            url: Some("https://example.com".to_string()),
            description: "Description here".to_string(),
            time: 1234567890.0,
            tags: vec![],
        });
        tester.send_input(ArticleRendererInput::SetContent(
            "<h1>Header</h1><p>Content</p>".to_string(),
        ));
        tester.process_events();

        // Deep assertions: verify all components are present and correct

        // Verify title
        let title_label = tester
            .find_label_by_css_class("article-title")
            .expect("Title should exist");
        assert_eq!(title_label.text().as_str(), "My Article");
        assert!(title_label.is_visible());

        // Verify metadata
        assert!(
            tester.has_widget_with_css_class("article-metadata"),
            "Metadata should exist"
        );
        assert!(
            tester.has_widget_with_css_class("article-domain"),
            "Domain label should exist"
        );

        // Verify content has both heading and paragraph
        let heading_labels = tester.find_all_widgets_by_css_class("article-h1");
        assert!(!heading_labels.is_empty(), "Heading should be rendered");

        let paragraph_labels = tester.find_all_widgets_by_css_class("article-text");
        assert!(!paragraph_labels.is_empty(), "Paragraph should be rendered");
    }

    #[gtk::test]
    fn test_set_content_with_complex_html() {
        let tester = ComponentTester::<ArticleRenderer>::launch(());

        // Send HTML with multiple elements
        let html = r#"
            <h1>Main Title</h1>
            <p>First paragraph with <strong>bold</strong> text.</p>
            <h2>Subtitle</h2>
            <p>Second paragraph with <em>italic</em> text.</p>
        "#;

        tester.send_input(ArticleRendererInput::SetContent(html.to_string()));
        tester.process_events();

        // Deep assertions: verify all elements are rendered correctly

        // Should have one h1 heading
        let h1_labels = tester.find_all_widgets_by_css_class("article-h1");
        assert_eq!(h1_labels.len(), 1, "Should have exactly one h1 heading");

        // Should have one h2 heading
        let h2_labels = tester.find_all_widgets_by_css_class("article-h2");
        assert_eq!(h2_labels.len(), 1, "Should have exactly one h2 heading");

        // Should have two paragraphs
        let paragraph_labels = tester.find_all_widgets_by_css_class("article-text");
        assert_eq!(
            paragraph_labels.len(),
            2,
            "Should have exactly two paragraphs"
        );

        // Verify the h1 content includes the text "Main Title"
        let h1_widget = h1_labels
            .first()
            .unwrap()
            .clone()
            .dynamic_cast::<gtk::Label>()
            .unwrap();
        let h1_text = h1_widget.text();
        assert!(
            h1_text.contains("Main Title"),
            "H1 should contain 'Main Title', got: {}",
            h1_text
        );

        // Verify first paragraph contains bold markup
        let first_para = paragraph_labels
            .first()
            .unwrap()
            .clone()
            .dynamic_cast::<gtk::Label>()
            .unwrap();
        assert!(first_para.uses_markup(), "Paragraph should use markup");
    }

    #[gtk::test]
    fn test_visibility_changes() {
        let tester = ComponentTester::<ArticleRenderer>::launch(());

        // Initially, title should not be visible (or not exist yet in a meaningful way)
        // After setting title, it should become visible
        tester.send_input(ArticleRendererInput::SetTitle(
            "Now Visible Title".to_string(),
        ));
        tester.process_events();

        let title_label = tester
            .find_label_by_css_class("article-title")
            .expect("Title label should exist");
        assert!(
            title_label.is_visible(),
            "Title should be visible after SetTitle"
        );

        // Metadata should become visible after SetMetadata
        tester.send_input(ArticleRendererInput::SetMetadata {
            url: Some("https://test.com".to_string()),
            description: "Test description".to_string(),
            time: 1234567890.0,
            tags: vec![],
        });
        tester.process_events();

        let metadata_box = tester
            .find_widget_by_css_class("article-metadata")
            .expect("Metadata box should exist");
        assert!(
            metadata_box.is_visible(),
            "Metadata should be visible after SetMetadata"
        );
    }

    #[gtk::test]
    fn test_set_metadata_with_tags() {
        let tester = ComponentTester::<ArticleRenderer>::launch(());

        tester.send_input(ArticleRendererInput::SetMetadata {
            url: Some("https://www.example.com/article".to_string()),
            description: "A sample article description".to_string(),
            time: 1234567890.0,
            tags: vec!["Rust".to_string(), "Programming".to_string()],
        });
        tester.process_events();

        // One `.pill` widget per tag, rendered inside a wrapping WrapBox
        let pills = tester.find_all_widgets_by_css_class("pill");
        assert_eq!(pills.len(), 2, "Should render one pill per tag");

        let pill_texts: Vec<String> = pills
            .iter()
            .filter_map(|w| w.clone().dynamic_cast::<gtk::Label>().ok())
            .map(|label| label.text().to_string())
            .collect();
        assert!(pill_texts.contains(&"#Rust".to_string()));
        assert!(pill_texts.contains(&"#Programming".to_string()));

        let tag_boxes = tester.find_all_widgets_by_css_class("article-tags");
        assert_eq!(
            tag_boxes.len(),
            1,
            "Tags should be wrapped in an AdwWrapBox"
        );
    }

    #[gtk::test]
    fn test_set_metadata_without_tags_shows_no_pills() {
        let tester = ComponentTester::<ArticleRenderer>::launch(());

        tester.send_input(ArticleRendererInput::SetMetadata {
            url: Some("https://www.example.com/article".to_string()),
            description: "No tags here".to_string(),
            time: 1234567890.0,
            tags: vec![],
        });
        tester.process_events();

        assert!(
            tester.find_all_widgets_by_css_class("pill").is_empty(),
            "No pills should be rendered when there are no tags"
        );
    }

    #[gtk::test]
    fn test_set_error_replaces_existing_content() {
        let tester = ComponentTester::<ArticleRenderer>::launch(());

        tester.send_input(ArticleRendererInput::SetContent(
            "<p>Old article body</p>".to_string(),
        ));
        tester.process_events();
        assert!(!tester
            .find_all_widgets_by_css_class("article-text")
            .is_empty());

        tester.send_input(ArticleRendererInput::SetError(
            "Could not load content".to_string(),
        ));
        tester.process_events();

        assert!(tester
            .find_all_widgets_by_css_class("article-text")
            .is_empty());
        let error_label = tester
            .find_label_by_css_class("article-error")
            .expect("Error label should be rendered");
        assert_eq!(error_label.text(), "Could not load content");
    }

    #[gtk::test]
    fn test_clear_content_removes_rendered_article() {
        let tester = ComponentTester::<ArticleRenderer>::launch(());

        tester.send_input(ArticleRendererInput::SetContent(
            "<h1>Heading</h1><p>Paragraph</p>".to_string(),
        ));
        tester.process_events();
        assert!(!tester
            .find_all_widgets_by_css_class("article-h1")
            .is_empty());

        tester.send_input(ArticleRendererInput::ClearContent);
        tester.process_events();

        assert!(tester
            .find_all_widgets_by_css_class("article-h1")
            .is_empty());
        assert!(tester
            .find_all_widgets_by_css_class("article-text")
            .is_empty());
    }

    #[gtk::test]
    fn test_article_fixture_preserves_links_images_unicode_and_metadata() {
        let tester = ComponentTester::<ArticleRenderer>::launch(());

        tester.send_input(ArticleRendererInput::SetTitle(
            "Titolo con ünïcode".to_string(),
        ));
        tester.send_input(ArticleRendererInput::SetMetadata {
            url: Some("https://www.example.com/post".to_string()),
            description: "Descrizione 日本語".to_string(),
            time: 1234567890.0,
            tags: vec!["Rust".to_string()],
        });
        tester.send_input(ArticleRendererInput::SetContent(
            r#"<article><h1>Heading 日本語</h1><p>Hello <a href="https://example.com/link">link</a> <strong>bold</strong></p><img src="https://example.com/image.png" alt="Image"></article>"#
                .to_string(),
        ));
        tester.process_events();

        let title = tester
            .find_label_by_css_class("article-title")
            .expect("title label");
        assert_eq!(title.text(), "Titolo con ünïcode");

        let heading = tester
            .find_label_by_css_class("article-h1")
            .expect("heading label");
        assert!(heading.text().contains("Heading 日本語"));

        let paragraph = tester
            .find_label_by_css_class("article-text")
            .expect("paragraph label");
        assert!(paragraph
            .label()
            .contains(r#"<a href="https://example.com/link">"#));
        assert!(paragraph.label().contains("<b>bold</b>"));

        let load_image = tester.find_label_by_css_class("article-image");
        assert!(load_image.is_none());
        let image_button = tester
            .find_all_widgets_by_type::<gtk::Button>()
            .into_iter()
            .find(|button| button.label().as_deref() == Some("Load Image"));
        assert!(image_button.is_some());

        assert_eq!(
            tester
                .find_label_by_css_class("article-domain")
                .unwrap()
                .text(),
            "example.com"
        );
        assert_eq!(
            tester
                .find_label_by_css_class("article-description")
                .unwrap()
                .text(),
            "Descrizione 日本語"
        );
        assert_eq!(tester.find_all_widgets_by_css_class("pill").len(), 1);
    }

    #[test]
    fn image_client_sends_no_instapaper_authorization() {
        let mut server = mockito::Server::new();
        let mock = server
            .mock("GET", "/image")
            .match_header("authorization", mockito::Matcher::Missing)
            .with_status(200)
            .with_body("bytes")
            .create();

        let response = image_client()
            .unwrap()
            .get(format!("{}/image", server.url()))
            .send()
            .unwrap();

        assert_eq!(response.status(), 200);
        mock.assert();
    }
}
