use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default = "default_listen")]
    pub listen: SocketAddr,
    /// Book folders (EPUB/PDF/CBZ). The app writes `.kutup-home-books/db-backup/` inside it and
    /// rewrites a book file when an admin edits its metadata; nothing else.
    #[serde(default = "default_library")]
    pub library_dir: PathBuf,
    /// Database and caches (covers, thumbnails). Must be a local disk, not a network share.
    #[serde(default = "default_data")]
    pub data_dir: PathBuf,
    /// Built frontend (web/dist). When unset only the APIs are served.
    pub static_dir: Option<PathBuf>,
    /// Origins allowed to make state-changing web requests, e.g. "https://books.example.com".
    pub allowed_origins: Vec<String>,
    /// Public base URL: the OPDS/KOReader addresses shown to the user and the OIDC redirect URI.
    /// Defaults to the first allowed origin.
    pub public_url: Option<String>,
    #[serde(default = "yes")]
    pub cookie_secure: bool,
    #[serde(default = "default_session_days")]
    pub session_days: u32,
    /// Seconds between library scans (changed files are picked up by size + mtime).
    #[serde(default = "default_scan_interval")]
    pub scan_interval_secs: u64,
    /// Daily database backups kept in `<library_dir>/.kutup-home-books/db-backup/` (0 = off).
    #[serde(default = "default_backup_keep")]
    pub db_backups_keep: u32,
    /// "Sign in with Kutup" (kutup-home-accounts).
    pub oidc: Option<kutup_home_oidc_client::OidcConfig>,
    /// Names of the categories (the library's top-level folders) per interface language, e.g.
    /// `[category_names.en]` `"Edebiyat" = "Literature"`. A folder without one shows its own name.
    #[serde(default)]
    pub category_names: std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
}

fn default_listen() -> SocketAddr {
    "0.0.0.0:8097".parse().expect("valid address")
}
fn default_library() -> PathBuf {
    "/srv/books".into()
}
fn default_data() -> PathBuf {
    "/var/lib/kutup-home-books".into()
}
fn yes() -> bool {
    true
}
fn default_session_days() -> u32 {
    30
}
fn default_scan_interval() -> u64 {
    60
}
fn default_backup_keep() -> u32 {
    7
}

impl Config {
    fn validate(&self) -> anyhow::Result<()> {
        if self.allowed_origins.is_empty() {
            bail!("allowed_origins must list at least one origin");
        }
        for o in &self.allowed_origins {
            if !(o.starts_with("https://") || o.starts_with("http://")) || o.ends_with('/') {
                bail!("allowed origin {o:?} must look like https://host[:port] (no trailing slash)");
            }
        }
        if self.session_days == 0 {
            bail!("session_days must be > 0");
        }
        if !(5..=86_400).contains(&self.scan_interval_secs) {
            bail!("scan_interval_secs must be 5-86400");
        }
        Ok(())
    }

    pub fn db_path(&self) -> PathBuf {
        self.data_dir.join("kutup-home-books.db")
    }
    pub fn covers_dir(&self) -> PathBuf {
        self.data_dir.join("covers")
    }
    pub fn thumbs_dir(&self) -> PathBuf {
        self.data_dir.join("thumbs")
    }
    pub fn backup_dir(&self) -> PathBuf {
        self.library_dir.join(".kutup-home-books").join("db-backup")
    }
    pub fn base_url(&self) -> String {
        self.public_url
            .clone()
            .unwrap_or_else(|| self.allowed_origins[0].clone())
            .trim_end_matches('/')
            .to_string()
    }
}

pub fn parse(text: &str) -> anyhow::Result<Config> {
    let cfg: Config = toml::from_str(text)?;
    cfg.validate()?;
    Ok(cfg)
}

pub fn load(path: &Path) -> anyhow::Result<Config> {
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    parse(&text).with_context(|| format!("parsing {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_validation() {
        let c = parse(r#"allowed_origins = ["https://books.example.com"]"#).unwrap();
        assert_eq!(c.listen.port(), 8097);
        assert_eq!(c.base_url(), "https://books.example.com");
        assert_eq!(c.db_path(), PathBuf::from("/var/lib/kutup-home-books/kutup-home-books.db"));
        assert!(parse(r#"allowed_origins = []"#).is_err());
        assert!(parse(r#"allowed_origins = ["https://x/"]"#).is_err());
        assert!(parse("allowed_origins = [\"https://x\"]\nbogus = 1").is_err());
    }

    /// `config.example.toml` must load as shipped, and again with every commented setting
    /// (`#key = …`, `#[table]`) switched on, where the values shown are the defaults.
    #[test]
    fn example_config_parses() {
        let text = include_str!("../config.example.toml");
        let c = parse(text).unwrap();
        assert_eq!(c.allowed_origins, vec!["https://books.example.com".to_string()]);
        assert!(c.oidc.is_none() && c.category_names.is_empty());

        let all: String = text
            .lines()
            .map(|l| match l.strip_prefix('#') {
                Some(rest) if rest.starts_with(|ch: char| ch.is_ascii_lowercase() || ch == '[' || ch == '"') => rest,
                _ => l,
            })
            .collect::<Vec<_>>()
            .join("\n");
        let full = parse(&all).unwrap();
        let minimal = parse(r#"allowed_origins = ["https://books.example.com"]"#).unwrap();
        assert_eq!(full.listen, minimal.listen);
        assert_eq!((&full.library_dir, &full.data_dir), (&minimal.library_dir, &minimal.data_dir));
        assert_eq!((full.cookie_secure, full.session_days, full.scan_interval_secs, full.db_backups_keep), (minimal.cookie_secure, minimal.session_days, minimal.scan_interval_secs, minimal.db_backups_keep));
        assert_eq!(full.base_url(), minimal.base_url());
        assert_eq!(full.category_names["en"]["Edebiyat"], "Literature");
        let o = full.oidc.expect("[oidc] example");
        assert_eq!((o.issuer.as_str(), o.client_id.as_str()), ("https://accounts.example.com", "books"));
        assert!(o.password_login && o.auto_create && o.allowed_groups.is_empty());
        assert_eq!((o.label.as_str(), o.admin_group.as_str(), o.session_hours), ("Kutup Home", "admins", 24));
    }

    #[test]
    fn category_names() {
        let c = parse("allowed_origins = [\"https://x\"]\n[category_names.en]\n\"Edebiyat\" = \"Literature\"\n\"İş ve Kişisel Gelişim\" = \"Business & Self-Development\"").unwrap();
        assert_eq!(c.category_names["en"]["Edebiyat"], "Literature");
        assert_eq!(c.category_names["en"]["İş ve Kişisel Gelişim"], "Business & Self-Development");
        assert!(parse(r#"allowed_origins = ["https://x"]"#).unwrap().category_names.is_empty());
    }
}
