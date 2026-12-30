use crate::core::{Config, PathStyle, Result};
use std::{ffi::OsString, path::PathBuf};

pub const HELP: &str = "AiImgPaste\n\n--replace: Close a running Rust instance and start again\n--exit: Close a running Rust instance without starting another\n--save-dir <path>: Override the image directory (absolute Windows path)\n--storage-mode <temporary|permanent>: Override storage policy\n--retention-days <days>: Temporary cache lifetime (0 disables expiry)\n--path-style <auto|raw|escape|quote>: Format paths containing spaces\n--help: Show this help\n\nOptions override config.ini for this launch only.";

#[derive(Default, Debug)]
pub struct Options {
    pub replace: bool,
    pub exit: bool,
    pub startup: bool,
    pub help: bool,
    pub save_dir: Option<PathBuf>,
    pub permanent: Option<bool>,
    pub retention_days: Option<u64>,
    pub path_style: Option<PathStyle>,
}

impl Options {
    pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Self> {
        let mut opts = Self::default();
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            let flag = arg.to_str().ok_or("Invalid argument")?;
            match flag {
                "--replace" => opts.replace = true,
                "--exit" => opts.exit = true,
                "--startup" => opts.startup = true,
                "--help" | "-h" => opts.help = true,
                "--save-dir" | "--save-root" => {
                    let value = args.next().ok_or("--save-dir requires an absolute path")?;
                    let path = PathBuf::from(value);
                    if !path.is_absolute() {
                        return Err("--save-dir requires an absolute Windows path".into());
                    }
                    opts.save_dir = Some(path);
                }
                "--storage-mode" => {
                    let value = args
                        .next()
                        .ok_or("--storage-mode requires temporary or permanent")?;
                    opts.permanent = Some(match value.to_str() {
                        Some("temporary" | "cache") => false,
                        Some("permanent") => true,
                        _ => return Err("--storage-mode must be temporary or permanent".into()),
                    });
                }
                "--retention-days" => {
                    let value = args.next().ok_or("--retention-days requires a number")?;
                    opts.retention_days =
                        Some(value.to_str().ok_or("Invalid retention days")?.parse()?);
                }
                "--path-style" => {
                    let value = args.next().ok_or("--path-style requires a value")?;
                    opts.path_style = Some(PathStyle::parse(
                        value.to_str().ok_or("Invalid path style")?,
                    )?);
                }
                _ => return Err(format!("Unknown argument: {flag}. Use --help.").into()),
            }
        }
        if opts.exit && (opts.replace || opts.startup) {
            return Err("--exit cannot be combined with --replace or --startup".into());
        }
        Ok(opts)
    }

    pub fn apply(&self, config: &mut Config) {
        if let Some(path) = &self.save_dir {
            config.directory = path.clone();
        }
        if let Some(permanent) = self.permanent {
            config.permanent = permanent;
        }
        if let Some(days) = self.retention_days {
            config.retention_days = days;
        }
        if let Some(style) = self.path_style {
            config.path_style = style;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn options(args: &[&str]) -> Result<Options> {
        Options::parse(args.iter().map(OsString::from))
    }
    #[test]
    fn accepts_replace_and_storage_overrides() {
        let o = options(&[
            "--replace",
            "--save-dir",
            r"D:\repository\aiimgpaste",
            "--storage-mode",
            "temporary",
            "--retention-days",
            "3",
        ])
        .unwrap();
        assert!(o.replace);
        assert_eq!(o.save_dir, Some(PathBuf::from(r"D:\repository\aiimgpaste")));
        assert_eq!(o.permanent, Some(false));
        assert_eq!(o.retention_days, Some(3));
        assert_eq!(
            options(&["--storage-mode", "permanent"]).unwrap().permanent,
            Some(true)
        );
    }
    #[test]
    fn exit_is_standalone() {
        assert!(options(&["--exit"]).unwrap().exit);
        assert!(options(&["--exit", "--replace"]).is_err());
        assert!(options(&["--exit", "--startup"]).is_err());
    }
    #[test]
    fn rejects_invalid_values() {
        assert!(options(&["--save-dir", "relative"]).is_err());
        assert!(options(&["--save-dir"]).is_err());
        assert!(options(&["--storage-mode", "other"]).is_err());
        assert!(options(&["--retention-days", "-1"]).is_err());
        assert!(options(&["--unknown"]).is_err());
    }
}
