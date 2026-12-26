//! The command line.

use std::path::PathBuf;
use std::time::Duration;

use actl_core::config::parse_duration;
use actl_core::target::Secret;
use clap::{Args, Parser, Subcommand, ValueEnum};

const EXIT_CODES: &str = "\
Exit codes:
  0    success
  1    the agent failed, or broke its protocol
  2    wrong use of actl
  3    timeout
  4    an expectation or a check failed
  5    the agent asked for permission, and each request was denied
  130  interrupted

Examples:
  actl prompt acp --url ws://127.0.0.1:4000/acp \"Where are we?\"
  actl prompt acp \"List the files\" --allow read -- my-agent --acp
  actl check a2a --url http://127.0.0.1:9999
  actl test scenario.toml
  actl mock agui --listen 127.0.0.1:0

`actl skill print` shows a guide for AI agents.";

#[derive(Debug, Parser)]
#[command(name = "actl", version, about, after_help = EXIT_CODES)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Send one or more prompts to an agent, in one session
    #[command(
        override_usage = "actl prompt <PROTOCOL|@PROFILE> [OPTIONS] <PROMPT>... [-- <COMMAND>...]"
    )]
    Prompt(PromptArgs),
    /// Show what an agent says about itself
    #[command(override_usage = "actl inspect <PROTOCOL|@PROFILE> [OPTIONS] [-- <COMMAND>...]")]
    Inspect(InspectArgs),
    /// Send one raw call of the protocol and print its result
    #[command(
        override_usage = "actl call <PROTOCOL|@PROFILE> [OPTIONS] <METHOD> [JSON] [-- <COMMAND>...]"
    )]
    Call(CallArgs),
    /// Run test files with prompts and expectations
    Test(TestArgs),
    /// Test that an agent follows the rules of its protocol
    #[command(override_usage = "actl check <PROTOCOL|@PROFILE> [OPTIONS] [-- <COMMAND>...]")]
    Check(CheckArgs),
    /// Serve a scripted agent
    Mock(MockArgs),
    /// Join stdio to a remote ACP agent, for a client that only starts processes
    Bridge(BridgeArgs),
    /// List the protocols, their versions and their transports
    Protocols(ProtocolsArgs),
    /// Install or print the skill that teaches an AI agent to use actl
    Skill(SkillArgs),
}

impl Command {
    pub fn format(&self) -> Format {
        match self {
            Self::Prompt(args) => args.format,
            Self::Inspect(args) => args.format,
            Self::Call(args) => args.format,
            Self::Protocols(args) => args.format,
            Self::Test(args) => args.format.into(),
            Self::Check(args) => args.format.into(),
            Self::Mock(_) | Self::Bridge(_) | Self::Skill(_) => Format::Text,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
pub enum Format {
    /// For a person
    #[default]
    Text,
    /// One JSON object at the end
    Json,
    /// Each message of the protocol, one on each line
    Wire,
    /// Only the text of the agent
    Quiet,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
pub enum ReportFormat {
    /// For a person
    #[default]
    Text,
    /// One JSON object at the end
    Json,
    /// JUnit XML, for a CI system
    Junit,
}

impl From<ReportFormat> for Format {
    fn from(format: ReportFormat) -> Self {
        if format == ReportFormat::Json { Self::Json } else { Self::Text }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Allow {
    /// Say yes to each permission request
    Permissions,
    /// Let the agent read files in the session folder (ACP 1)
    Read,
    /// Let the agent write files in the session folder (ACP 1)
    Write,
    /// Let the agent run commands on this computer (ACP 1)
    Commands,
}

/// Where the agent is, and how to talk to it.
#[derive(Debug, Clone, Default, Args)]
pub struct AgentArgs {
    /// The URL of the agent. Its scheme selects the transport
    #[arg(long)]
    pub url: Option<String>,
    /// A JSON file with `url` and `token`, which a running agent writes
    #[arg(long, value_name = "FILE")]
    pub connect_file: Option<PathBuf>,
    /// The bearer token. Other users of this computer can see it while actl runs
    #[arg(long, value_name = "TOKEN", value_parser = token, conflicts_with = "bearer_env")]
    pub bearer: Option<Secret>,
    /// The environment variable that holds the bearer token
    #[arg(long, value_name = "NAME")]
    pub bearer_env: Option<String>,
    /// A header whose value is in an environment variable
    #[arg(long, value_name = "HEADER=NAME", value_parser = pair)]
    pub header_env: Vec<(String, String)>,
    /// The version of the protocol, for example 2
    #[arg(long, value_name = "VERSION")]
    pub protocol_version: Option<String>,
    /// The HTTP binding of A2A: jsonrpc or rest
    #[arg(long)]
    pub binding: Option<String>,
    /// Another host that can get the token, where the card of an A2A agent names it
    #[arg(long, value_name = "HOST")]
    pub trust_host: Vec<String>,
    /// The folder of the session
    #[arg(long, value_name = "FOLDER")]
    pub cwd: Option<PathBuf>,
    /// What the agent may do. The default is nothing
    #[arg(long, value_delimiter = ',')]
    pub allow: Vec<Allow>,
    /// A setting of the session (ACP config option)
    #[arg(long, value_name = "NAME=VALUE", value_parser = pair)]
    pub set: Vec<(String, String)>,
    /// A TOML file with tools that the client offers (AG-UI)
    #[arg(long, value_name = "FILE")]
    pub tools: Option<PathBuf>,
    /// The first shared state, as JSON (AG-UI)
    #[arg(long, value_name = "JSON")]
    pub state: Option<String>,
    /// The limit of each turn, for example 90s or 5m
    #[arg(long, value_parser = parse_duration)]
    pub timeout: Option<Duration>,
    /// Write each message with its time to this file
    #[arg(long, value_name = "FILE")]
    pub trace: Option<PathBuf>,
    /// The file that holds the profiles
    #[arg(long, value_name = "FILE", default_value = "actl.toml")]
    pub config: PathBuf,
}

#[derive(Debug, Args)]
pub struct PromptArgs {
    /// The protocol or a profile, then the prompts. `-` reads one from stdin
    #[arg(required = true, value_name = "PROMPT")]
    pub words: Vec<String>,
    #[command(flatten)]
    pub agent: AgentArgs,
    /// A session to continue
    #[arg(long, value_name = "ID")]
    pub session: Option<String>,
    /// Answers for the questions of the agent, in order: an option id, kind or name
    #[arg(long, value_name = "OPTION")]
    pub answer: Vec<String>,
    #[arg(long, value_enum, default_value_t)]
    pub format: Format,
    /// The command of a stdio agent
    #[arg(last = true)]
    pub command: Vec<String>,
}

#[derive(Debug, Args)]
pub struct InspectArgs {
    /// The protocol or a profile
    #[arg(required = true, value_name = "PROTOCOL")]
    pub words: Vec<String>,
    #[command(flatten)]
    pub agent: AgentArgs,
    #[arg(long, value_enum, default_value_t)]
    pub format: Format,
    /// The command of a stdio agent
    #[arg(last = true)]
    pub command: Vec<String>,
}

#[derive(Debug, Args)]
pub struct CallArgs {
    /// The protocol or a profile, the method, and the parameters as JSON
    #[arg(required = true, value_name = "METHOD")]
    pub words: Vec<String>,
    #[command(flatten)]
    pub agent: AgentArgs,
    #[arg(long, value_enum, default_value_t)]
    pub format: Format,
    /// The command of a stdio agent
    #[arg(last = true)]
    pub command: Vec<String>,
}

#[derive(Debug, Args)]
pub struct TestArgs {
    /// The test files
    #[arg(required = true)]
    pub files: Vec<PathBuf>,
    /// The protocol or a profile, in place of the one in the files
    #[arg(long = "on", value_name = "PROTOCOL|@PROFILE")]
    pub on: Option<String>,
    #[command(flatten)]
    pub agent: AgentArgs,
    #[arg(long, value_enum, default_value_t)]
    pub format: ReportFormat,
    /// The command of a stdio agent, in place of the target in the files
    #[arg(last = true)]
    pub command: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
pub enum LevelArg {
    /// Only the absolute rules
    Must,
    /// Also the recommended rules
    #[default]
    Should,
}

#[derive(Debug, Args)]
pub struct CheckArgs {
    /// The protocol or a profile
    #[arg(required = true, value_name = "PROTOCOL")]
    pub words: Vec<String>,
    #[command(flatten)]
    pub agent: AgentArgs,
    /// The lowest level of a rule to test
    #[arg(long, value_enum, default_value_t)]
    pub level: LevelArg,
    /// Run only the checks whose id starts with this
    #[arg(long, value_name = "ID")]
    pub only: Vec<String>,
    /// Skip each check that sends a prompt, so no model works
    #[arg(long)]
    pub no_prompt: bool,
    /// The prompt of the test turn
    #[arg(long, default_value = "Reply with the word ok.")]
    pub prompt: String,
    #[arg(long, value_enum, default_value_t)]
    pub format: ReportFormat,
    /// The command of a stdio agent
    #[arg(last = true)]
    pub command: Vec<String>,
}

#[derive(Debug, Args)]
pub struct MockArgs {
    /// The protocol to speak
    pub protocol: String,
    /// The loopback address of the server. Port 0 selects a free one
    #[arg(long, default_value = "127.0.0.1:0", conflicts_with = "stdio")]
    pub listen: String,
    /// Speak on stdin and stdout (ACP)
    #[arg(long)]
    pub stdio: bool,
    /// A TOML file with the turns of the agent
    #[arg(long, value_name = "FILE")]
    pub script: Option<PathBuf>,
    /// Break one rule on purpose. `actl protocols --faults` lists the ids
    #[arg(long, value_name = "ID")]
    pub fault: Option<String>,
    /// Accept only these versions
    #[arg(long, value_name = "VERSION")]
    pub protocol_version: Vec<String>,
    /// The environment variable with the token that a client must send
    #[arg(long, value_name = "NAME")]
    pub bearer_env: Option<String>,
}

#[derive(Debug, Args)]
pub struct BridgeArgs {
    /// The protocol. Only acp has a stdio transport
    #[arg(default_value = "acp")]
    pub protocol: String,
    #[command(flatten)]
    pub agent: AgentArgs,
}

#[derive(Debug, Args)]
pub struct ProtocolsArgs {
    /// List the conformance checks
    #[arg(long)]
    pub checks: bool,
    /// List the faults of the mock agents
    #[arg(long, conflicts_with = "checks")]
    pub faults: bool,
    #[arg(long, value_enum, default_value_t)]
    pub format: Format,
}

#[derive(Debug, Args)]
pub struct SkillArgs {
    #[command(subcommand)]
    pub action: SkillAction,
}

#[derive(Debug, Subcommand)]
pub enum SkillAction {
    /// Write the skill to a folder of skills
    Install {
        /// The folder of skills
        #[arg(long, default_value = ".claude/skills")]
        dir: PathBuf,
    },
    /// Print the skill, or one of its reference files
    Print {
        /// For example scenarios
        reference: Option<String>,
    },
}

/// A token is empty where the command that had to print it failed.
fn token(text: &str) -> Result<Secret, String> {
    if text.trim().is_empty() { Err("the token is empty".into()) } else { Ok(Secret::new(text)) }
}

fn pair(text: &str) -> Result<(String, String), String> {
    match text.split_once('=') {
        Some((name, value)) if !name.is_empty() => Ok((name.to_owned(), value.to_owned())),
        _ => Err("write it as NAME=VALUE".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn the_command_line_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn prompts_and_the_command_of_the_agent_stay_apart() {
        let line =
            ["actl", "prompt", "acp", "a b", "c", "--allow", "read,write", "--", "x", "--url"];
        let Command::Prompt(args) = Cli::parse_from(line).command else { panic!("not a prompt") };
        assert_eq!(args.words, ["acp", "a b", "c"]);
        assert_eq!(args.command, ["x", "--url"]);
        assert_eq!(args.agent.allow, [Allow::Read, Allow::Write]);
        assert_eq!(args.agent.url, None);
    }
}
