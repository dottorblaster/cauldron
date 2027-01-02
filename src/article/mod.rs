pub mod renderer;

use gettextrs::gettext;
use relm4::adw;
use relm4::gtk;

use gtk::prelude::*;

use crate::network::instapaper::InstapaperBookmark;
use url::Url;

pub use renderer::{ArticleRenderer, ArticleRendererInput};

#[derive(Debug, Clone)]
pub struct Article {
    pub title: String,
    pub uri: Option<String>,
    pub item_id: String,
    pub description: String,
    pub time: f64,
    pub tags: Vec<String>,
}

impl Article {
    fn format_date(&self) -> String {
        if self.time == 0.0 {
            return String::from("Unknown date");
        }

        let timestamp = self.time as i64;
        let datetime = chrono::DateTime::from_timestamp(timestamp, 0);

        match datetime {
            Some(dt) => {
                let now = chrono::Utc::now();
                let duration = now.signed_duration_since(dt);

                if duration.num_days() == 0 {
                    String::from("Today")
                } else if duration.num_days() == 1 {
                    String::from("Yesterday")
                } else if duration.num_days() < 7 {
                    format!("{} days ago", duration.num_days())
                } else if duration.num_weeks() < 4 {
                    let weeks = duration.num_weeks();
                    if weeks == 1 {
                        String::from("1 week ago")
                    } else {
                        format!("{} weeks ago", weeks)
                    }
                } else {
                    dt.format("%b %d, %Y").to_string()
                }
            }
            None => String::from("Unknown date"),
        }
    }

    fn truncated_description(&self) -> String {
        if self.description.is_empty() {
            return String::new();
        }
        if self.description.len() > 100 {
            // Find the last char boundary at or before byte index 100
            let mut end = 100;
            while !self.description.is_char_boundary(end) {
                end -= 1;
            }
            format!("{}...", &self.description[..end])
        } else {
            self.description.clone()
        }
    }

    fn calculate_reading_time(&self) -> String {
        let text = format!("{} {}", self.title, self.description);
        let word_count = text.split_whitespace().count();
        let minutes = (word_count as f32 / 200.0).ceil() as usize;

        if minutes < 1 {
            String::from("< 1 min read")
        } else if minutes == 1 {
            String::from("1 min read")
        } else {
            format!("{} min read", minutes)
        }
    }

    /// Subtitle shown in the sidebar row: truncated description (when
    /// present) plus date and reading time, one per line.
    fn sidebar_subtitle(&self) -> String {
        let mut parts = Vec::new();

        let truncated_desc = self.truncated_description();
        if !truncated_desc.is_empty() {
            parts.push(truncated_desc);
        }

        let metadata = format!("{} · {}", self.format_date(), self.calculate_reading_time());
        parts.push(metadata);

        parts.join("\n")
    }

    /// One `.pill` label per tag.
    fn sidebar_tag_pills(&self) -> Vec<gtk::Label> {
        self.tags
            .iter()
            .map(|tag| {
                let pill = gtk::Label::new(Some(&format!("#{}", tag)));
                pill.add_css_class("pill");
                pill.set_halign(gtk::Align::Start);
                pill
            })
            .collect()
    }

    /// Builds the `AdwSidebarItem` used for this article in the sidebar.
    ///
    /// The whole card is rendered through the item's `suffix` because
    /// `AdwSidebarItem` always ellipsizes its built-in title/subtitle to a
    /// single line. Using our own labels lets the title wrap and the tags sit
    /// under the metadata; `App` hides the built-in title box so the card can
    /// span the full row width.
    pub fn to_sidebar_item(&self) -> adw::SidebarItem {
        let card = gtk::Box::new(gtk::Orientation::Vertical, 6);
        card.add_css_class("article-card");
        card.set_hexpand(true);

        let title = gtk::Label::new(Some(&self.title));
        title.add_css_class("article-card-title");
        title.set_xalign(0.0);
        title.set_wrap(true);
        title.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        card.append(&title);

        let subtitle_text = self.sidebar_subtitle();
        let subtitle = gtk::Label::new(Some(&subtitle_text));
        subtitle.add_css_class("article-card-subtitle");
        subtitle.set_xalign(0.0);
        subtitle.set_wrap(true);
        subtitle.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        card.append(&subtitle);

        if !self.tags.is_empty() {
            let tags_box = adw::WrapBox::new();
            tags_box.set_halign(gtk::Align::Fill);
            tags_box.set_hexpand(true);
            for pill in self.sidebar_tag_pills() {
                tags_box.append(&pill);
            }
            card.append(&tags_box);
        }

        adw::SidebarItem::builder()
            .title(&self.title)
            .subtitle(subtitle_text)
            .suffix(&card)
            .build()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReaderError {
    MissingUrl,
    UnsupportedUrl,
    Download,
    Extraction,
}

impl ReaderError {
    pub fn message(&self) -> String {
        match self {
            ReaderError::MissingUrl => {
                gettext("This bookmark has no URL, so its content cannot be loaded.")
            }
            ReaderError::UnsupportedUrl => {
                gettext("This bookmark's URL cannot be loaded in the reader.")
            }
            ReaderError::Download => gettext("Could not download the article content."),
            ReaderError::Extraction => gettext("Could not extract the article content."),
        }
    }
}

impl std::fmt::Display for ReaderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message())
    }
}

impl std::error::Error for ReaderError {}

pub fn parse_supported_url(raw: &str) -> Option<Url> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return None;
    }
    Some(url)
}

pub fn resolve_reader_url(raw: Option<&str>) -> Result<Url, ReaderError> {
    let Some(raw) = raw.map(str::trim).filter(|raw| !raw.is_empty()) else {
        return Err(ReaderError::MissingUrl);
    };
    parse_supported_url(raw).ok_or(ReaderError::UnsupportedUrl)
}

pub fn publisher_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .expect("Unable to build publisher client")
}

pub fn article_from_bookmark(bookmark: &InstapaperBookmark) -> Article {
    let uri = bookmark.url.clone().filter(|url| !url.trim().is_empty());
    let title = bookmark
        .title
        .clone()
        .filter(|title| !title.trim().is_empty())
        .or_else(|| uri.clone())
        .unwrap_or_else(|| gettext("Untitled"));

    Article {
        item_id: bookmark.id.to_string(),
        title,
        uri,
        description: bookmark.description.clone().unwrap_or_default(),
        time: bookmark.time as f64,
        tags: bookmark.tags.iter().map(|tag| tag.name.clone()).collect(),
    }
}

pub fn sort_articles(articles: &mut [Article]) {
    articles.sort_by_key(|element| std::cmp::Reverse(element.item_id.parse::<i64>().unwrap_or(0)));
}

pub fn parse_instapaper_response(bookmarks: Vec<InstapaperBookmark>) -> Vec<Article> {
    let mut parsed_articles: Vec<Article> = bookmarks.iter().map(article_from_bookmark).collect();

    sort_articles(&mut parsed_articles);

    parsed_articles
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::testing::widget_inspection;

    fn make_article(title: &str, id: &str, tags: Vec<String>) -> Article {
        Article {
            title: title.to_string(),
            uri: Some(format!("https://example.com/{}", id)),
            item_id: id.to_string(),
            description: format!("About {}", title),
            time: 1234567890.0,
            tags,
        }
    }

    fn make_bookmark(id: i64, title: Option<&str>, url: Option<&str>) -> InstapaperBookmark {
        InstapaperBookmark {
            id,
            url: url.map(str::to_owned),
            title: title.map(str::to_owned),
            description: Some("A sample description".to_owned()),
            image: None,
            progress: None,
            liked: false,
            archived: false,
            time: 1234567890,
            pubtime: None,
            author: None,
            folder_id: None,
            tags: vec![],
            private_source: None,
            category: 0,
            extra: HashMap::new(),
        }
    }

    #[test]
    fn test_parse_instapaper_response() {
        let articles = parse_instapaper_response(vec![make_bookmark(
            12345,
            Some("Test Article Title"),
            Some("https://example.com/article"),
        )]);

        assert_eq!(articles[0].item_id, "12345");
        assert_eq!(articles[0].title, "Test Article Title");
        assert_eq!(
            articles[0].uri.as_deref(),
            Some("https://example.com/article")
        );
        assert_eq!(articles[0].description, "A sample description");
        assert_eq!(articles[0].time, 1234567890.0);
        assert!(articles[0].tags.is_empty());
    }

    #[test]
    fn test_parse_instapaper_response_empty_title() {
        let articles = parse_instapaper_response(vec![make_bookmark(
            12345,
            Some(""),
            Some("https://example.com/article"),
        )]);

        assert_eq!(articles[0].title, "https://example.com/article");
    }

    #[test]
    fn test_parse_instapaper_response_missing_title_and_url() {
        let mut bookmark = make_bookmark(12345, None, None);
        bookmark.description = None;

        let articles = parse_instapaper_response(vec![bookmark]);

        assert_eq!(articles[0].title, gettext("Untitled"));
        assert_eq!(articles[0].uri, None);
        assert_eq!(articles[0].description, "");
    }

    #[test]
    fn test_parse_instapaper_response_null_url_uses_untitled_without_url() {
        let mut bookmark = make_bookmark(7, None, None);
        bookmark.title = Some("No URL".to_owned());

        let articles = parse_instapaper_response(vec![bookmark]);

        assert_eq!(articles[0].title, "No URL");
        assert_eq!(articles[0].uri, None);
    }

    #[test]
    fn test_parse_instapaper_response_with_tags() {
        use crate::network::instapaper::InstapaperTag;

        let mut bookmark = make_bookmark(
            100,
            Some("Tagged Article"),
            Some("https://example.com/tagged"),
        );
        bookmark.description = None;
        bookmark.time = 0;
        bookmark.tags = vec![
            InstapaperTag {
                id: 1,
                name: "Rust".to_owned(),
            },
            InstapaperTag {
                id: 2,
                name: "Programmazione".to_owned(),
            },
        ];

        let articles = parse_instapaper_response(vec![bookmark]);
        assert_eq!(articles[0].tags, vec!["Rust", "Programmazione"]);
    }

    #[test]
    fn test_parse_instapaper_response_orders_by_id_descending() {
        let bookmarks = vec![
            make_bookmark(2, Some("Older"), Some("https://example.com/2")),
            make_bookmark(
                9007199254740993,
                Some("Newest"),
                Some("https://example.com/3"),
            ),
            make_bookmark(10, Some("Middle"), Some("https://example.com/1")),
        ];

        let articles = parse_instapaper_response(bookmarks);
        let ids: Vec<&str> = articles.iter().map(|a| a.item_id.as_str()).collect();
        assert_eq!(ids, vec!["9007199254740993", "10", "2"]);
    }

    #[test]
    fn test_format_date() {
        let unknown = Article {
            title: "Test".to_string(),
            uri: Some("https://example.com/1".to_string()),
            item_id: "1".to_string(),
            description: "".to_string(),
            time: 0.0,
            tags: vec![],
        };
        assert_eq!(unknown.format_date(), "Unknown date");

        let recent_time = chrono::Utc::now().timestamp() as f64;
        let recent = Article {
            title: "Test".to_string(),
            uri: Some("https://example.com/1".to_string()),
            item_id: "1".to_string(),
            description: "".to_string(),
            time: recent_time,
            tags: vec![],
        };
        assert_eq!(recent.format_date(), "Today");
    }

    #[test]
    fn test_calculate_reading_time() {
        // Zero words (empty title and description) -> "< 1 min read"
        let empty = Article {
            title: "".to_owned(),
            uri: Some("https://example.com/1".to_owned()),
            item_id: "1".to_owned(),
            description: "".to_owned(),
            time: 0.0,
            tags: vec![],
        };
        assert_eq!(empty.calculate_reading_time(), "< 1 min read");

        // Exactly one word -> "1 min read"
        let one_word = Article {
            title: "Word".to_owned(),
            uri: Some("https://example.com/2".to_owned()),
            item_id: "2".to_owned(),
            description: "".to_owned(),
            time: 0.0,
            tags: vec![],
        };
        assert_eq!(one_word.calculate_reading_time(), "1 min read");

        // ~200 words still rounds to "1 min read"
        let long = Article {
            title: "".to_owned(),
            uri: Some("https://example.com/3".to_owned()),
            item_id: "3".to_owned(),
            description: "word ".repeat(199),
            time: 0.0,
            tags: vec![],
        };
        assert_eq!(long.calculate_reading_time(), "1 min read");
    }

    #[test]
    fn test_truncated_description_with_multibyte_char_at_boundary() {
        // Build a description where a multi-byte character spans the 100-byte boundary.
        // '\u{a0}' (non-breaking space) is 2 bytes in UTF-8 (0xC2 0xA0).
        // Place it so bytes 99..101 contain '\u{a0}', making byte index 100 not a char boundary.
        let mut desc = "a".repeat(99); // 99 ASCII bytes
        desc.push('\u{a0}'); // bytes 99..101
        desc.push_str(&"b".repeat(10)); // pad to exceed 100 bytes total

        let article = Article {
            title: "Test".to_owned(),
            uri: Some("https://example.com/1".to_owned()),
            item_id: "1".to_owned(),
            description: desc.clone(),
            time: 0.0,
            tags: vec![],
        };

        // This should not panic and should produce a valid truncated string
        let result = article.truncated_description();
        assert!(result.ends_with("..."));
        assert!(result.len() <= 103); // at most 100 bytes of content + "..."

        // Verify it ends at a valid char boundary
        assert!(result.is_char_boundary(result.len() - 3));
    }

    #[test]
    fn test_sidebar_subtitle_contains_description_and_metadata() {
        let article = make_article("Test Article", "1", vec![]);

        let subtitle = article.sidebar_subtitle();
        assert!(subtitle.contains("About Test Article"));
        assert!(subtitle.contains('·'));
        assert!(subtitle.contains("min read"));
    }

    #[test]
    fn test_sidebar_subtitle_without_description_only_has_metadata() {
        let article = Article {
            title: "No Description".to_owned(),
            uri: Some("https://example.com/1".to_owned()),
            item_id: "1".to_owned(),
            description: "".to_owned(),
            time: 0.0,
            tags: vec![],
        };

        let subtitle = article.sidebar_subtitle();
        assert!(!subtitle.contains("No Description"));
        assert!(subtitle.contains("Unknown date"));
    }

    #[gtk::test]
    fn test_to_sidebar_item_renders_wrapping_card() {
        let article = make_article("Test Article", "1", vec![]);
        let item = article.to_sidebar_item();

        // The item keeps title/subtitle for semantics, but the card rendered
        // through the suffix is what is actually shown.
        let title: String = item.property_value("title").get().unwrap();
        assert_eq!(title, "Test Article");

        let card: gtk::Widget = item.property_value("suffix").get().unwrap();
        assert!(card.has_css_class("article-card"));

        let title_label =
            widget_inspection::find_descendant_by_css_class(&card, "article-card-title")
                .expect("card should render a title label")
                .downcast::<gtk::Label>()
                .unwrap();
        assert_eq!(title_label.text(), "Test Article");
        assert!(
            title_label.wraps(),
            "title should wrap instead of being ellipsized"
        );

        let subtitle_label =
            widget_inspection::find_descendant_by_css_class(&card, "article-card-subtitle")
                .expect("card should render a subtitle label")
                .downcast::<gtk::Label>()
                .unwrap();
        assert!(subtitle_label.text().contains("About Test Article"));
        assert!(subtitle_label.text().contains("min read"));
    }

    #[gtk::test]
    fn test_to_sidebar_item_renders_tag_pills() {
        let article = make_article(
            "Tagged Article",
            "1",
            vec!["Rust".to_owned(), "UI".to_owned()],
        );
        let item = article.to_sidebar_item();

        let suffix: gtk::Widget = item.property_value("suffix").get().unwrap();
        let pills = widget_inspection::find_all_descendants_by_css_class(&suffix, "pill");
        assert_eq!(pills.len(), 2, "Should render one pill per tag");

        let pill_texts: Vec<String> = pills
            .iter()
            .filter_map(|w| w.clone().dynamic_cast::<gtk::Label>().ok())
            .map(|label| label.text().to_string())
            .collect();
        assert!(pill_texts.contains(&"#Rust".to_string()));
        assert!(pill_texts.contains(&"#UI".to_string()));
    }

    #[gtk::test]
    fn test_to_sidebar_item_without_tags_has_no_pills() {
        let article = make_article("Untagged Article", "2", vec![]);
        let item = article.to_sidebar_item();

        let suffix: gtk::Widget = item.property_value("suffix").get().unwrap();
        assert!(
            widget_inspection::find_all_descendants_by_css_class(&suffix, "pill").is_empty(),
            "Articles without tags should not render any pills"
        );
    }

    #[test]
    fn parse_supported_url_only_accepts_http_urls_with_hosts() {
        assert_eq!(
            parse_supported_url("https://example.com/article")
                .unwrap()
                .as_str(),
            "https://example.com/article"
        );
        assert_eq!(
            parse_supported_url("http://127.0.0.1:8080/article")
                .unwrap()
                .as_str(),
            "http://127.0.0.1:8080/article"
        );
        assert!(parse_supported_url("").is_none());
        assert!(parse_supported_url("example.com/article").is_none());
        assert!(parse_supported_url("ftp://example.com/article").is_none());
        assert!(parse_supported_url("file:///tmp/article.html").is_none());
        assert!(parse_supported_url("javascript:alert(1)").is_none());
    }

    #[test]
    fn resolve_reader_url_distinguishes_missing_and_unsupported_urls() {
        assert_eq!(resolve_reader_url(None), Err(ReaderError::MissingUrl));
        assert_eq!(
            resolve_reader_url(Some("   ")),
            Err(ReaderError::MissingUrl)
        );
        assert_eq!(
            resolve_reader_url(Some("ftp://example.com/article")),
            Err(ReaderError::UnsupportedUrl)
        );
        assert_eq!(
            resolve_reader_url(Some("not a url")),
            Err(ReaderError::UnsupportedUrl)
        );
        assert!(resolve_reader_url(Some("https://example.com/article")).is_ok());
    }

    #[tokio::test]
    async fn publisher_client_sends_no_instapaper_authorization() {
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("GET", "/article")
            .match_header("authorization", mockito::Matcher::Missing)
            .with_status(200)
            .with_body("<html></html>")
            .create_async()
            .await;

        let response = publisher_client()
            .get(format!("{}/article", server.url()))
            .send()
            .await
            .unwrap();

        assert_eq!(response.status(), 200);
        mock.assert_async().await;
    }
}
