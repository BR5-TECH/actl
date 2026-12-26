//! Turns the command line and the profile into a target and its options.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use actl_core::config::{TargetConfig, duration, toml_error};
use actl_core::scenario::SessionConfig;
use actl_core::{
    AnswerPolicy, ClientOptions, Error, FrontendTool, PermissionMode, Protocol, Result, Target,
    Trace,
};
use serde::Deserialize;

use crate::args::{AgentArgs, Allow, Format};
use crate::{output, registry};

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default)]
    profile: BTreeMap<String, Profile>,
}

/// One agent of `actl.toml`. A command line flag is stronger than its fields.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub protocol: Option<String>,
    pub protocol_version: Option<String>,
    #[serde(default, deserialize_with = "duration")]
    pub timeout: Option<Duration>,
    #[serde(default)]
    pub target: TargetConfig,
    #[serde(default)]
    pub session: SessionConfig,
}

/// All that a command needs to talk to one agent.
pub struct Setup {
    pub protocol: &'static dyn Protocol,
    pub target: Target,
    pub options: ClientOptions,
    pub permissions: PermissionMode,
    pub timeout: Duration,
    pub session: Option<String>,
}

impl Setup {
    pub fn answers(&self) -> AnswerPolicy {
        AnswerPolicy::new(self.permissions)
    }
}

/// Finds the profile and the protocol that `words` start with, and returns the
/// words that are left. The first word is a protocol or a profile, and a
/// profile can follow a protocol.
pub fn split_words<'w>(words: &'w [String], agent: &AgentArgs) -> Result<(Profile, &'w [String])> {
    let name = |word: &'w String| word.strip_prefix('@');
    let (protocol, rest) = match words.first() {
        Some(first) if name(first).is_none() => {
            registry::find(first)?;
            (Some(first.clone()), &words[1..])
        }
        _ => (None, words),
    };
    let Some(profile) = rest.first().and_then(name) else {
        return Ok((Profile { protocol, ..Profile::default() }, rest));
    };
    let mut found = read_profile(&agent.config, profile)?;
    if protocol.is_some() {
        found.protocol = protocol;
    }
    Ok((found, &rest[1..]))
}

fn read_profile(path: &Path, name: &str) -> Result<Profile> {
    let shown = path.display();
    let text = std::fs::read_to_string(path).map_err(|e| {
        Error::usage("no_config", format!("cannot read the profiles in {shown}: {e}"))
            .hint("Give the file with --config, or name a protocol and use --url.")
    })?;
    let mut config: Config = toml::from_str(&text).map_err(|e| {
        Error::usage("bad_config", format!("{shown} is not valid: {}", toml_error(&text, &e)))
    })?;
    let known: Vec<String> = config.profile.keys().cloned().collect();
    config.profile.remove(name).ok_or_else(|| {
        Error::usage("no_profile", format!("{shown} has no profile `{name}`"))
            .hint(format!("Known profiles: {}.", known.join(", ")))
    })
}

/// Joins the parts. `base` is the folder of the relative paths in the profile.
pub fn build(
    profile: &Profile,
    agent: &AgentArgs,
    command: &[String],
    base: &Path,
) -> Result<Setup> {
    let protocol = profile.protocol.as_deref().ok_or_else(|| {
        Error::usage("no_protocol", "the protocol is not given")
            .hint("Name it first, for example `actl prompt acp …`.")
    })?;
    let protocol = registry::find(protocol)?;

    let from_flags = TargetConfig {
        url: agent.url.clone(),
        connect_file: agent.connect_file.clone(),
        command: (!command.is_empty()).then(|| command.to_vec()),
        bearer: agent.bearer.clone(),
        bearer_env: agent.bearer_env.clone(),
        header_env: agent.header_env.iter().cloned().collect(),
        env: BTreeMap::new(),
    };
    let target = if from_flags.is_empty() {
        let mut target = profile.target.clone();
        if from_flags.bearer.is_some() || from_flags.bearer_env.is_some() {
            target.bearer = from_flags.bearer;
            target.bearer_env = from_flags.bearer_env;
        }
        target.header_env.extend(from_flags.header_env);
        target.resolve(base)?
    } else {
        // The credentials of a profile belong to its own address alone.
        from_flags.resolve(Path::new("."))?
    };

    let session = &profile.session;
    let allows = |what: Allow, configured: bool| configured || agent.allow.contains(&what);
    let mut tools = session.tools.clone();
    if let Some(path) = &agent.tools {
        tools.extend(read_tools(path)?);
    }
    let state = match &agent.state {
        Some(text) => Some(serde_json::from_str(text).map_err(|e| {
            Error::usage("bad_state", format!("the value of --state is not JSON: {e}"))
        })?),
        None => session.state.clone(),
    };
    let mut settings: Vec<(String, String)> = session.settings.clone().into_iter().collect();
    settings.extend(agent.set.iter().cloned());
    let options = ClientOptions {
        version: agent.protocol_version.clone().or_else(|| profile.protocol_version.clone()),
        cwd: agent
            .cwd
            .clone()
            .or_else(|| session.cwd.as_ref().map(|cwd| base.join(cwd)))
            .unwrap_or_else(|| PathBuf::from(".")),
        read_files: allows(Allow::Read, session.allow.read),
        write_files: allows(Allow::Write, session.allow.write),
        run_commands: allows(Allow::Commands, session.allow.commands),
        trusted_hosts: agent.trust_host.clone(),
        binding: agent.binding.clone().or_else(|| session.binding.clone()),
        tools,
        settings,
        state,
    };
    for flag in protocol.ignored(&options) {
        eprintln!("warning: {} has no use for {flag}", protocol.title());
    }
    let permissions = if allows(Allow::Permissions, session.allow.permissions) {
        PermissionMode::Allow
    } else {
        PermissionMode::Deny
    };
    Ok(Setup {
        protocol,
        target,
        options,
        permissions,
        timeout: agent.timeout.or(profile.timeout).unwrap_or(DEFAULT_TIMEOUT),
        session: session.id.clone(),
    })
}

/// The setup of a command that names its agent on the command line.
pub fn from_words<'w>(
    words: &'w [String],
    agent: &AgentArgs,
    command: &[String],
) -> Result<(Setup, &'w [String])> {
    let (profile, rest) = split_words(words, agent)?;
    let base = agent.config.parent().unwrap_or(Path::new("."));
    Ok((build(&profile, agent, command, base)?, rest))
}

fn read_tools(path: &Path) -> Result<Vec<FrontendTool>> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Tools {
        tool: Vec<FrontendTool>,
    }
    let shown = path.display();
    let text = std::fs::read_to_string(path)
        .map_err(|e| Error::usage("no_tools", format!("cannot read {shown}: {e}")))?;
    let tools: Tools = toml::from_str(&text)
        .map_err(|e| Error::usage("bad_tools", format!("{shown} is not valid: {e}")))?;
    Ok(tools.tool)
}

/// The trace of a command: hidden secrets, the file of `--trace`, and the wire
/// format on stdout.
pub fn trace(agent: &AgentArgs, target: &Target, format: Format) -> Result<Trace> {
    let mut trace = Trace::default();
    target.secrets().for_each(|secret| trace.hide(secret));
    if let Some(path) = &agent.trace {
        let file = std::fs::File::create(path).map_err(|e| {
            Error::usage("bad_trace", format!("cannot write {}: {e}", path.display()))
        })?;
        trace = trace.to_file(file);
    }
    if format == Format::Wire {
        trace = trace.on_frame(output::wire);
    }
    Ok(trace)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|w| (*w).to_owned()).collect()
    }

    fn agent_with(config: &str) -> (tempfile::TempDir, AgentArgs) {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("actl.toml");
        std::fs::write(&path, config).unwrap();
        (folder, AgentArgs { config: path, ..AgentArgs::default() })
    }

    const CONFIG: &str = r#"
        [profile.local]
        protocol = "acp"
        protocol_version = "2"
        timeout = "5s"
        target = { url = "ws://127.0.0.1:1/acp", bearer_env = "ACTL_NOT_SET" }
    "#;

    #[test]
    fn the_first_words_name_the_agent() {
        let (_folder, agent) = agent_with(CONFIG);
        for (line, protocol, rest) in [
            (&["acp", "hi"][..], "acp", 1),
            (&["@local", "hi", "you"], "acp", 2),
            (&["agui", "@local", "hi"], "agui", 1),
        ] {
            let line = words(line);
            let (profile, left) = split_words(&line, &agent).unwrap();
            assert_eq!(profile.protocol.as_deref(), Some(protocol), "{line:?}");
            assert_eq!(left.len(), rest, "{line:?}");
        }
        for (line, code) in [(&["hi"][..], "unknown_protocol"), (&["@none"], "no_profile")] {
            assert_eq!(split_words(&words(line), &agent).unwrap_err().code, code);
        }
    }

    #[test]
    fn the_secret_of_a_profile_stays_with_its_address() {
        let (_folder, mut agent) = agent_with(CONFIG);
        let line = words(&["@local"]);
        // The variable is not set, so each use of it is an error.
        let code = from_words(&line, &agent, &[]).err().unwrap().code;
        assert_eq!(code, "no_variable");
        agent.bearer = Some(actl_core::target::Secret::new("mine"));
        let (setup, _) = from_words(&line, &agent, &[]).unwrap();
        assert_eq!(setup.target.bearer.unwrap().expose(), "mine");
        agent.bearer = None;
        agent.url = Some("http://elsewhere.example".into());
        let (setup, _) = from_words(&line, &agent, &[]).unwrap();
        assert!(setup.target.bearer.is_none());
        assert_eq!(setup.options.version.as_deref(), Some("2"));
        assert_eq!(setup.timeout, Duration::from_secs(5));
    }
}
