//! A target as a file describes it: a scenario, or a profile of `actl.toml`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Deserializer};

use crate::error::{Error, Result};
use crate::target::{Address, Secret, Target};

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetConfig {
    pub url: Option<String>,
    /// The program and its arguments.
    pub command: Option<Vec<String>>,
    /// Environment variables of the command.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// A JSON file with `url` and `token`, which a running agent writes.
    pub connect_file: Option<PathBuf>,
    /// The bearer token. Only the command line gives it: a file names a variable,
    /// so that nobody stores a token by accident.
    #[serde(skip)]
    pub bearer: Option<Secret>,
    /// The environment variable that holds the bearer token.
    pub bearer_env: Option<String>,
    /// Header names with the environment variables that hold their values.
    #[serde(default)]
    pub header_env: BTreeMap<String, String>,
}

impl TargetConfig {
    pub fn is_empty(&self) -> bool {
        self.url.is_none() && self.command.is_none() && self.connect_file.is_none()
    }

    /// Reads the files and the variables that the target names. `base` is the
    /// folder that a relative path starts from.
    pub fn resolve(&self, base: &Path) -> Result<Target> {
        let given = [self.url.is_some(), self.command.is_some(), self.connect_file.is_some()];
        if given.iter().filter(|g| **g).count() > 1 {
            return Err(Error::usage(
                "two_targets",
                "give one of a URL, a command, or a connect file",
            ));
        }
        let mut target = if let Some(path) = &self.connect_file {
            read_connect_file(&base.join(path))?
        } else if let Some(url) = &self.url {
            Target::url(url)
        } else if let Some((program, args)) = self.command.as_ref().and_then(|c| c.split_first()) {
            let mut target = Target::command(program, args.to_vec());
            if let Address::Command { env, .. } = &mut target.address {
                env.extend(self.env.clone());
            }
            target
        } else {
            return Err(Error::usage("no_target", "the agent to test is not given")
                .hint("Give --url <url>, --connect-file <file>, @profile, or `-- <command>`."));
        };
        if let Some(token) = &self.bearer {
            target.bearer = Some(token.clone());
        } else if let Some(name) = &self.bearer_env {
            target.bearer = Some(from_env(name)?);
        }
        for (header, name) in &self.header_env {
            target.headers.push((header.clone(), from_env(name)?));
        }
        Ok(target)
    }
}

fn from_env(name: &str) -> Result<Secret> {
    std::env::var(name).map(Secret::new).map_err(|_| {
        Error::usage("no_variable", format!("the environment variable `{name}` is not set"))
    })
}

fn read_connect_file(path: &Path) -> Result<Target> {
    #[derive(Deserialize)]
    struct Connect {
        url: String,
        token: Option<String>,
    }
    let shown = path.display();
    let text = std::fs::read_to_string(path).map_err(|e| {
        Error::usage("no_connect_file", format!("cannot read {shown}: {e}"))
            .hint("The agent writes this file while it runs. Start the agent first.")
    })?;
    // The error of the parser could show a part of the file, so it is left out.
    let connect: Connect = serde_json::from_str(&text).map_err(|_| {
        Error::usage("bad_connect_file", format!("{shown} is not a JSON object with `url`"))
    })?;
    let mut target = Target::url(connect.url);
    target.bearer = connect.token.map(Secret::new);
    Ok(target)
}

/// Says what is wrong in a TOML file. It leaves out the line itself, which the
/// parser would show and which can hold a token.
pub fn toml_error(text: &str, error: &toml::de::Error) -> String {
    let start = error.span().and_then(|span| text.get(..span.start));
    let line = start.map(|before| format!("line {}: ", before.matches('\n').count() + 1));
    format!("{}{}", line.unwrap_or_default(), error.message())
}

/// Reads `500ms`, `30s` or `2m`.
pub fn parse_duration(text: &str) -> Result<Duration> {
    let digits = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = match &text[digits.len()..] {
        "ms" => Some(1),
        "s" | "" => Some(1000),
        "m" => Some(60_000),
        _ => None,
    };
    let number = digits.parse::<u64>().ok();
    number
        .zip(unit)
        .and_then(|(n, unit)| n.checked_mul(unit))
        .filter(|ms| *ms > 0)
        .map(Duration::from_millis)
        .ok_or_else(|| {
            Error::usage("bad_duration", format!("`{text}` is not a duration"))
                .hint("Write for example 500ms, 30s or 2m.")
        })
}

pub fn duration<'de, D: Deserializer<'de>>(
    from: D,
) -> std::result::Result<Option<Duration>, D::Error> {
    let text = Option::<String>::deserialize(from)?;
    text.map(|t| parse_duration(&t).map_err(serde::de::Error::custom)).transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        for (text, ms) in [("500ms", 500), ("30s", 30_000), ("7", 7000), ("2m", 120_000)] {
            assert_eq!(parse_duration(text).unwrap(), Duration::from_millis(ms));
        }
        for text in ["", "s", "0s", "-1s", "1h", "1.5s", "99999999999999999999s"] {
            assert_eq!(parse_duration(text).unwrap_err().code, "bad_duration", "{text}");
        }
    }

    #[test]
    fn a_target_has_one_address() {
        let parse = |text: &str| toml::from_str::<TargetConfig>(text).unwrap();
        let base = Path::new(".");
        let code = |text: &str| parse(text).resolve(base).unwrap_err().code;
        assert_eq!(code("url='http://x'\ncommand=['y']"), "two_targets");
        assert_eq!(code(""), "no_target");
        assert_eq!(code("command=[]"), "no_target");
        assert_eq!(code("url='http://x'\nbearer_env='ACTL_NOT_SET'"), "no_variable");
        assert_eq!(code("connect_file='missing.json'"), "no_connect_file");
    }

    #[test]
    fn a_toml_error_names_the_line_and_does_not_show_it() {
        let text = "url = 'http://x'\nbearer = 'abc'";
        let error = toml_error(text, &toml::from_str::<TargetConfig>(text).unwrap_err());
        assert!(error.starts_with("line 2: unknown field `bearer`"), "{error}");
        assert!(!error.contains("abc"), "{error}");
    }

    #[test]
    fn a_connect_file_gives_the_url_and_the_token() {
        let folder = tempfile::tempdir().unwrap();
        let write = |text: &str| std::fs::write(folder.path().join("c.json"), text).unwrap();
        let config: TargetConfig = toml::from_str("connect_file='c.json'").unwrap();
        write(r#"{"url":"ws://127.0.0.1:1/acp","token":"abc","pid":3}"#);
        let target = config.resolve(folder.path()).unwrap();
        assert_eq!(target.as_url().unwrap(), "ws://127.0.0.1:1/acp");
        assert_eq!(target.bearer.unwrap().expose(), "abc");
        // The token of the command line is stronger.
        let flagged = TargetConfig { bearer: Some(Secret::new("mine")), ..config.clone() };
        assert_eq!(flagged.resolve(folder.path()).unwrap().bearer.unwrap().expose(), "mine");
        write(r#"{"token":"abc""#);
        let error = config.resolve(folder.path()).unwrap_err();
        assert_eq!(error.code, "bad_connect_file");
        assert!(!error.message.contains("abc"));
    }
}
