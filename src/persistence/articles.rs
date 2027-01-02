use crate::config::APP_ID;
use anyhow::{Context, Result};
use relm4::gtk::glib;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use super::file::{DataFile, FileAccess};

const ARTICLES_FILE: &str = "articles.json";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PersistedArticle {
    pub title: String,
    #[serde(default)]
    pub uri: Option<String>,
    pub item_id: String,
    pub description: String,
    pub time: f64,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PersistedLibrary {
    #[serde(default)]
    pub account_id: Option<i64>,
    pub articles: Vec<PersistedArticle>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum CacheFile {
    Legacy(Vec<PersistedArticle>),
    Bound {
        #[serde(default)]
        account_id: Option<i64>,
        articles: Vec<PersistedArticle>,
    },
}

impl PersistedLibrary {
    pub fn compatible_with_account(&self, account_id: Option<i64>) -> bool {
        match (account_id, self.account_id) {
            (Some(current), Some(cached)) => current == cached,
            _ => true,
        }
    }

    pub fn bound_account_id(&self, account_id: Option<i64>) -> Option<i64> {
        account_id.or(self.account_id)
    }
}

pub fn articles_path() -> PathBuf {
    let mut path = glib::user_data_dir();
    path.push(APP_ID);
    path.push(ARTICLES_FILE);
    path
}

fn articles_file(path: PathBuf) -> DataFile {
    DataFile::new(path, "article cache", FileAccess::Default)
}

#[cfg(test)]
pub fn save_articles_at(path: &Path, articles: &[PersistedArticle]) -> Result<()> {
    let json = serde_json::to_vec(articles).context("Could not serialize article cache")?;
    articles_file(path.to_path_buf()).write_atomic(&json)
}

pub fn save_library_at(path: &Path, library: &PersistedLibrary) -> Result<()> {
    let json = serde_json::to_vec(library).context("Could not serialize article cache")?;
    articles_file(path.to_path_buf()).write_atomic(&json)
}

pub fn save_library(library: &PersistedLibrary) -> Result<()> {
    save_library_at(&articles_path(), library)
}

pub fn read_library_at(path: &Path) -> Result<Option<PersistedLibrary>> {
    let Some(contents) = articles_file(path.to_path_buf()).read_to_string()? else {
        return Ok(None);
    };
    let cache: CacheFile = serde_json::from_str(&contents)
        .with_context(|| format!("Could not parse article cache at {}", path.display()))?;
    Ok(Some(match cache {
        CacheFile::Legacy(articles) => PersistedLibrary {
            account_id: None,
            articles,
        },
        CacheFile::Bound {
            account_id,
            articles,
        } => PersistedLibrary {
            account_id,
            articles,
        },
    }))
}

pub fn read_library() -> Result<Option<PersistedLibrary>> {
    read_library_at(&articles_path())
}

#[cfg(test)]
pub fn read_articles_at(path: &Path) -> Result<Option<Vec<PersistedArticle>>> {
    Ok(read_library_at(path)?.map(|library| library.articles))
}

pub fn clear_articles_at(path: &Path) -> Result<()> {
    articles_file(path.to_path_buf()).clear()
}

pub fn clear_articles() -> Result<()> {
    clear_articles_at(&articles_path())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "cauldron-articles-test-{}-{}-{}",
                label,
                std::process::id(),
                counter
            ));
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(0o755));
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn cache_path(dir: &TempDir) -> PathBuf {
        dir.path().join("articles.json")
    }

    #[test]
    fn test_deserialize_persisted_article_without_tags() {
        let json = r#"{
            "title": "Test",
            "uri": "https://example.com",
            "item_id": "1",
            "description": "desc",
            "time": 1234567890.5
        }"#;

        let article: PersistedArticle = serde_json::from_str(json).unwrap();
        assert_eq!(article.uri.as_deref(), Some("https://example.com"));
        assert_eq!(article.item_id, "1");
        assert_eq!(article.time, 1234567890.5);
        assert_eq!(article.description, "desc");
        assert!(article.tags.is_empty());
    }

    #[test]
    fn test_deserialize_legacy_cache_fixture_with_string_ids_and_no_uri() {
        let json = r#"[
            {
                "title": "Legacy",
                "uri": "https://example.com/legacy",
                "item_id": "9007199254740993",
                "description": "Old description",
                "time": 1710000000.0,
                "tags": ["Rust", "Unicode: 日本語"]
            },
            {
                "title": "No URL",
                "item_id": "8",
                "description": "",
                "time": 0.0
            }
        ]"#;

        let articles: Vec<PersistedArticle> = serde_json::from_str(json).unwrap();
        assert_eq!(articles[0].item_id, "9007199254740993");
        assert_eq!(articles[0].time, 1710000000.0);
        assert_eq!(articles[0].description, "Old description");
        assert_eq!(articles[0].tags, vec!["Rust", "Unicode: 日本語"]);
        assert_eq!(articles[1].uri, None);
        assert!(articles[1].tags.is_empty());
    }

    #[test]
    fn test_roundtrip_persisted_article_with_tags_and_missing_uri() {
        let article = PersistedArticle {
            title: "Test".to_string(),
            uri: None,
            item_id: "1".to_string(),
            description: "desc".to_string(),
            time: 0.0,
            tags: vec!["Rust".to_string(), "Programming".to_string()],
        };

        let json = serde_json::to_string(&article).unwrap();
        let deserialized: PersistedArticle = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized, article);
    }

    #[test]
    fn missing_cache_is_not_an_error() {
        let dir = TempDir::new("missing");
        assert_eq!(read_articles_at(&cache_path(&dir)).unwrap(), None);
    }

    #[test]
    fn corrupt_or_unreadable_cache_is_an_error() {
        let dir = TempDir::new("corrupt");
        let path = cache_path(&dir);

        fs::write(&path, "not json").unwrap();
        assert!(read_articles_at(&path).is_err());

        let directory_path = dir.path().join("directory-cache");
        fs::create_dir(&directory_path).unwrap();
        assert!(read_articles_at(&directory_path).is_err());
    }

    #[test]
    fn saves_and_reads_articles_atomically() {
        let dir = TempDir::new("save-load");
        let path = dir.path().join("nested").join("articles.json");
        let articles = vec![PersistedArticle {
            title: "Saved".to_string(),
            uri: Some("https://example.com".to_string()),
            item_id: "2".to_string(),
            description: "desc".to_string(),
            time: 12.5,
            tags: vec!["tag".to_string()],
        }];

        save_articles_at(&path, &articles).unwrap();
        assert_eq!(read_articles_at(&path).unwrap(), Some(articles.clone()));

        let replacement = vec![PersistedArticle {
            title: "Replacement".to_string(),
            uri: None,
            item_id: "3".to_string(),
            description: String::new(),
            time: 0.0,
            tags: vec![],
        }];
        save_articles_at(&path, &replacement).unwrap();
        assert_eq!(read_articles_at(&path).unwrap(), Some(replacement));
    }

    #[test]
    fn failed_write_leaves_previous_cache_readable_and_removes_temp_file() {
        let dir = TempDir::new("failed-write");
        let path = cache_path(&dir);
        let original = vec![PersistedArticle {
            title: "Original".to_string(),
            uri: Some("https://example.com".to_string()),
            item_id: "1".to_string(),
            description: "desc".to_string(),
            time: 0.0,
            tags: vec![],
        }];
        save_articles_at(&path, &original).unwrap();

        let original_permissions = fs::metadata(dir.path()).unwrap().permissions();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o555)).unwrap();
        let replacement = vec![PersistedArticle {
            title: "Replacement".to_string(),
            uri: None,
            item_id: "2".to_string(),
            description: String::new(),
            time: 0.0,
            tags: vec![],
        }];
        let result = save_articles_at(&path, &replacement);
        fs::set_permissions(dir.path(), original_permissions).unwrap();

        if result.is_err() {
            assert_eq!(read_articles_at(&path).unwrap(), Some(original));
            assert!(fs::read_dir(dir.path()).unwrap().all(|entry| !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains(".tmp.")));
        }
    }

    #[test]
    fn failed_replace_removes_temp_file_and_keeps_old_content() {
        let dir = TempDir::new("failed-replace");
        let path = cache_path(&dir);
        let old_contents = "not touched";
        fs::write(&path, old_contents).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
        let parent_permissions = fs::metadata(dir.path()).unwrap().permissions();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o555)).unwrap();

        let result = save_articles_at(&path, &[]);
        fs::set_permissions(dir.path(), parent_permissions).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();

        if result.is_err() {
            assert_eq!(fs::read_to_string(&path).unwrap(), old_contents);
            assert!(fs::read_dir(dir.path()).unwrap().all(|entry| !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains(".tmp.")));
        }
    }

    #[test]
    fn reads_legacy_article_array_as_unbound_library() {
        let dir = TempDir::new("legacy-library");
        let path = cache_path(&dir);
        let articles = vec![PersistedArticle {
            title: "Legacy".to_string(),
            uri: None,
            item_id: "1".to_string(),
            description: String::new(),
            time: 0.0,
            tags: vec![],
        }];
        fs::write(&path, serde_json::to_vec(&articles).unwrap()).unwrap();

        let library = read_library_at(&path).unwrap().unwrap();
        assert_eq!(library.account_id, None);
        assert_eq!(library.articles, articles);
        assert!(library.compatible_with_account(Some(42)));
        assert_eq!(library.bound_account_id(Some(42)), Some(42));
    }

    #[test]
    fn roundtrips_account_bound_library() {
        let dir = TempDir::new("bound-library");
        let path = cache_path(&dir);
        let library = PersistedLibrary {
            account_id: Some(42),
            articles: vec![PersistedArticle {
                title: "Bound".to_string(),
                uri: Some("https://example.com".to_string()),
                item_id: "2".to_string(),
                description: "desc".to_string(),
                time: 1.0,
                tags: vec!["tag".to_string()],
            }],
        };

        save_library_at(&path, &library).unwrap();
        let loaded = read_library_at(&path).unwrap().unwrap();
        assert_eq!(loaded, library);
        assert!(loaded.compatible_with_account(Some(42)));
        assert!(loaded.compatible_with_account(None));
        assert!(!loaded.compatible_with_account(Some(7)));
        assert_eq!(loaded.bound_account_id(None), Some(42));
        assert_eq!(
            read_articles_at(&path).unwrap(),
            Some(library.articles.clone())
        );
    }

    #[test]
    fn clear_articles_removes_temp_files_and_reports_failures() {
        let dir = TempDir::new("clear-temp");
        let path = cache_path(&dir);
        save_articles_at(&path, &[]).unwrap();
        let temp = dir.path().join(".articles.json.tmp.stale");
        fs::write(&temp, "stale").unwrap();

        clear_articles_at(&path).unwrap();
        assert!(!path.exists());
        assert!(!temp.exists());

        let directory_path = dir.path().join("directory-cache");
        fs::create_dir(&directory_path).unwrap();
        let error = clear_articles_at(&directory_path).unwrap_err();
        assert!(format!("{error:#}").contains(&directory_path.display().to_string()));
    }

    #[test]
    fn clear_articles_ignores_missing_file() {
        let dir = TempDir::new("clear");
        let path = cache_path(&dir);
        clear_articles_at(&path).unwrap();
        save_articles_at(&path, &[]).unwrap();
        clear_articles_at(&path).unwrap();
        assert_eq!(read_articles_at(&path).unwrap(), None);
    }
}
