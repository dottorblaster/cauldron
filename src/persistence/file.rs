use anyhow::{Context, Result};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FileAccess {
    Default,
    OwnerOnly,
}

/// A single JSON-like data file managed with atomic replacement and cleanup.
///
/// The description names the file in user-facing error messages, and the
/// access policy decides whether the file is created with owner-only
/// permissions.
pub struct DataFile {
    path: PathBuf,
    description: &'static str,
    access: FileAccess,
}

impl DataFile {
    pub fn new(path: PathBuf, description: &'static str, access: FileAccess) -> Self {
        Self {
            path,
            description,
            access,
        }
    }

    pub fn read_to_string(&self) -> Result<Option<String>> {
        let mut file = match File::open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(error).with_context(|| {
                    format!(
                        "Could not open {} at {}",
                        self.description,
                        self.path.display()
                    )
                });
            }
        };
        let mut contents = String::new();
        file.read_to_string(&mut contents).with_context(|| {
            format!(
                "Could not read {} at {}",
                self.description,
                self.path.display()
            )
        })?;
        Ok(Some(contents))
    }

    pub fn write_atomic(&self, contents: &[u8]) -> Result<()> {
        let parent = self.parent();
        fs::create_dir_all(parent).with_context(|| {
            format!(
                "Could not create {} directory {}",
                self.description,
                parent.display()
            )
        })?;

        let temp_path = self.temp_path_for();
        let result = (|| -> Result<()> {
            let mut options = OpenOptions::new();
            options.write(true).create_new(true).truncate(true);
            if self.access == FileAccess::OwnerOnly {
                restrict_new_file_to_owner(&mut options);
            }
            let mut file = options.open(&temp_path).with_context(|| {
                format!(
                    "Could not create temporary {} file {}",
                    self.description,
                    temp_path.display()
                )
            })?;
            if self.access == FileAccess::OwnerOnly {
                restrict_file_to_owner(&file)?;
            }
            file.write_all(contents).with_context(|| {
                format!(
                    "Could not write temporary {} file {}",
                    self.description,
                    temp_path.display()
                )
            })?;
            file.sync_all().with_context(|| {
                format!(
                    "Could not sync temporary {} file {}",
                    self.description,
                    temp_path.display()
                )
            })?;
            drop(file);
            fs::rename(&temp_path, &self.path).with_context(|| {
                format!(
                    "Could not replace {} file {} with {}",
                    self.description,
                    self.path.display(),
                    temp_path.display()
                )
            })?;
            self.sync_directory()
        })();

        if result.is_err() {
            let _ = fs::remove_file(&temp_path);
        }
        result
    }

    pub fn clear(&self) -> Result<()> {
        self.remove_if_exists(&self.path)?;
        self.remove_temp_files()
    }

    fn parent(&self) -> &Path {
        self.path.parent().unwrap_or_else(|| Path::new("."))
    }

    fn file_name(&self) -> String {
        self.path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "data".to_string())
    }

    fn temp_path_for(&self) -> PathBuf {
        let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let file_name = self.file_name();
        let temp_name = format!(".{}.tmp.{}.{}", file_name, std::process::id(), counter);
        match self.path.parent() {
            Some(parent) => parent.join(temp_name),
            None => PathBuf::from(temp_name),
        }
    }

    fn sync_directory(&self) -> Result<()> {
        let parent = self.parent();
        let directory = File::open(parent).with_context(|| {
            format!(
                "Could not open {} directory {}",
                self.description,
                parent.display()
            )
        })?;
        directory.sync_all().with_context(|| {
            format!(
                "Could not sync {} directory {}",
                self.description,
                parent.display()
            )
        })
    }

    fn remove_if_exists(&self, path: &Path) -> Result<()> {
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error).with_context(|| {
                format!(
                    "Could not remove {} file {}",
                    self.description,
                    path.display()
                )
            }),
        }
    }

    fn remove_temp_files(&self) -> Result<()> {
        let parent = self.parent();
        let prefix = format!(".{}.tmp.", self.file_name());
        let entries = match fs::read_dir(parent) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                return Err(error).with_context(|| {
                    format!(
                        "Could not read {} directory {}",
                        self.description,
                        parent.display()
                    )
                });
            }
        };
        for entry in entries {
            let entry = entry.with_context(|| {
                format!(
                    "Could not read {} directory {}",
                    self.description,
                    parent.display()
                )
            })?;
            let name = entry.file_name();
            if name.to_string_lossy().starts_with(&prefix) {
                self.remove_if_exists(&entry.path())?;
            }
        }
        Ok(())
    }
}

#[cfg(unix)]
fn restrict_new_file_to_owner(options: &mut OpenOptions) {
    use std::os::unix::fs::OpenOptionsExt;
    options.mode(0o600);
}

#[cfg(not(unix))]
fn restrict_new_file_to_owner(_options: &mut OpenOptions) {}

#[cfg(unix)]
fn restrict_file_to_owner(file: &File) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    file.set_permissions(fs::Permissions::from_mode(0o600))
        .context("Could not set owner-only permissions")
}

#[cfg(not(unix))]
fn restrict_file_to_owner(_file: &File) -> Result<()> {
    Ok(())
}
