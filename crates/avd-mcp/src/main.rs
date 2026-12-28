//! `avd-mcp`: MCP server (stdio) and CLI helper for agents driving Android emulators.
//!
//! - `avd-mcp` / `avd-mcp mcp`  serve MCP on stdin/stdout
//! - `avd-mcp call <tool> [json]` run one tool directly and print its text result
//! - `avd-mcp skill [install [--dir DIR] [--scope project]]` print or install the agent skill
//! - `avd-mcp --help`, `avd-mcp --version`

mod mcp;
mod tools;

use std::path::PathBuf;
use std::process::ExitCode;

const SKILL: &str = include_str!("../../../skills/avd-emulator/SKILL.md");
const SKILL_NAME: &str = "avd-emulator";

const HELP: &str = "\
avd-mcp — MCP server and CLI for managing Android Virtual Devices and driving emulators

USAGE:
    avd-mcp [mcp]                 Serve the MCP server on stdio (default)
    avd-mcp call <tool> [JSON]    Run one tool and print its result (JSON args, default {})
    avd-mcp skill                 Print the agent skill file (SKILL.md)
    avd-mcp skill install         Install the skill for detected agent folders
        [--dir DIR]               Install into DIR/avd-emulator/SKILL.md only
        [--scope project]         Install into ./.opencode, ./.claude and ./.agents instead of $HOME
    avd-mcp --help | --version

The emulator tools talk to the Android SDK found via ANDROID_HOME / ANDROID_SDK_ROOT, an
`emulator` on PATH, or ~/Android/Sdk. MCP client configuration:

    { \"mcpServers\": { \"avd\": { \"command\": \"avd-mcp\" } } }

In OpenCode (opencode.json):

    { \"mcp\": { \"avd\": { \"type\": \"local\", \"command\": [\"avd-mcp\"] } } }
";

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn install_skill(args: &[String]) -> Result<(), String> {
    let mut dir: Option<PathBuf> = None;
    let mut project = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dir" => {
                let value = args.get(i + 1).ok_or("--dir needs a path")?;
                dir = Some(PathBuf::from(value));
                i += 2;
            }
            "--scope" => {
                let value = args.get(i + 1).ok_or("--scope needs a value (project)")?;
                if value == "project" {
                    project = true;
                } else if value != "user" {
                    return Err(format!("unknown scope \"{value}\" (use project or user)"));
                }
                i += 2;
            }
            other => return Err(format!("unknown option \"{other}\" for skill install")),
        }
    }
    let targets: Vec<PathBuf> = if let Some(dir) = dir {
        vec![dir.join(SKILL_NAME).join("SKILL.md")]
    } else if project {
        vec![
            PathBuf::from(".opencode/skills")
                .join(SKILL_NAME)
                .join("SKILL.md"),
            PathBuf::from(".claude/skills")
                .join(SKILL_NAME)
                .join("SKILL.md"),
            PathBuf::from(".agents/skills")
                .join(SKILL_NAME)
                .join("SKILL.md"),
        ]
    } else {
        let home = home();
        vec![
            home.join(".config/opencode/skills")
                .join(SKILL_NAME)
                .join("SKILL.md"),
            home.join(".claude/skills")
                .join(SKILL_NAME)
                .join("SKILL.md"),
            home.join(".agents/skills")
                .join(SKILL_NAME)
                .join("SKILL.md"),
        ]
    };
    for target in targets {
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        std::fs::write(&target, SKILL)
            .map_err(|e| format!("cannot write {}: {e}", target.display()))?;
        println!("installed {}", target.display());
    }
    Ok(())
}

fn run_call(args: &[String]) -> Result<(), String> {
    let name = args.first().ok_or("usage: avd-mcp call <tool> [json]")?;
    let raw = args.get(1).map(String::as_str).unwrap_or("{}");
    let json: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| format!("invalid JSON arguments: {e}"))?;
    let mut host = tools::Host::new();
    match tools::dispatch(&mut host, name, &json) {
        Ok(outcome) => {
            println!("{}", outcome.text);
            Ok(())
        }
        Err(error) => Err(error),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None | Some("mcp") | Some("serve") => {
            mcp::serve();
            ExitCode::SUCCESS
        }
        Some("--help" | "-h" | "help") => {
            println!("{HELP}");
            ExitCode::SUCCESS
        }
        Some("--version" | "-V") => {
            println!("avd-mcp {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some("skill") => match args.get(1).map(String::as_str) {
            None => {
                print!("{SKILL}");
                ExitCode::SUCCESS
            }
            Some("print") => {
                print!("{SKILL}");
                ExitCode::SUCCESS
            }
            Some("install") => match install_skill(&args[2..]) {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("error: {error}");
                    ExitCode::FAILURE
                }
            },
            Some(other) => {
                eprintln!(
                    "error: unknown skill subcommand \"{other}\" (use: skill, skill install)"
                );
                ExitCode::from(2)
            }
        },
        Some("call") => match run_call(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        },
        Some(other) => {
            eprintln!("error: unknown command \"{other}\"\n\n{HELP}");
            ExitCode::from(2)
        }
    }
}
