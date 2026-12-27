//! `lode`, the Lode command line client.
//!
//! Human output goes to stdout and diagnostics to stderr. With `--json` stdout carries
//! exactly one JSON document, `{"ok":true,…}` or `{"ok":false,"error":{…}}`. Exit codes follow
//! SPEC §9: 0 success, 1 operation failed, 2 usage, 3 authentication or permission, 4
//! network or server.

#![forbid(unsafe_code)]

mod cmd;
mod external;
mod paths_from;
mod term;

use lode_ops::{context, error};

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Parser, Subcommand};
use serde_json::{json, Value};

use crate::context::{Ctx, Globals};
use crate::error::{OpError, OpResult};

/// Lode version control client.
#[derive(Parser, Debug)]
#[command(name = "lode", about, disable_version_flag = true)]
struct Cli {
    /// Print exactly one JSON document to stdout.
    #[arg(long, global = true)]
    json: bool,
    /// Server URL, overriding the workspace's and LODE_SERVER.
    #[arg(long, global = true, value_name = "URL")]
    server: Option<String>,
    /// Run as if started in this directory.
    #[arg(short = 'C', global = true, value_name = "DIR")]
    chdir: Option<PathBuf>,
    /// Allow plain HTTP to hosts other than this machine.
    #[arg(long, global = true)]
    insecure: bool,
    /// Read more path arguments from FILE, one per line (`-` for standard input). For
    /// commands that take a list of paths.
    #[arg(long, global = true, value_name = "FILE")]
    paths_from: Option<PathBuf>,
    /// Print the version.
    #[arg(long, short = 'V')]
    version: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Sign in to a server and remember the token.
    Login(cmd::login::LoginArgs),
    /// Forget (and revoke) the stored token.
    Logout,
    /// Show who you are signed in as.
    Whoami,
    /// Check the way to a server: DNS, TLS and its certificate, /info, versions and your
    /// sign-in. Exits with 0 when all is well, 2 on warnings only, 1 on a failure.
    Doctor {
        #[command(flatten)]
        checks: cmd::doctor::DoctorArgs,
        /// Check a local PSina installation profile offline, without checking access.
        #[arg(long, value_name = "FILE")]
        profile: Option<PathBuf>,
    },
    /// Change your own password.
    Passwd(cmd::login::PasswdArgs),
    /// Download file content through a caching proxy in your office.
    #[command(subcommand)]
    Proxy(cmd::proxy::ProxyCmd),
    /// Create a workspace from a depot.
    Checkout(cmd::checkout::CheckoutArgs),
    /// Turn the current folder into a new depot and its workspace, and commit its files.
    Init(cmd::init::InitArgs),
    /// Import history from another version control system into a depot.
    #[command(subcommand)]
    Import(cmd::import::ImportCmd),
    /// Replace this lode with the newest release for this platform.
    SelfUpdate(cmd::self_update::SelfUpdateArgs),
    /// Show or change which paths are checked out.
    #[command(subcommand)]
    View(cmd::view::ViewCmd),
    /// Show changed files.
    Status(cmd::status::StatusArgs),
    /// Start tracking files.
    Add(cmd::files::AddArgs),
    /// Delete files (or stop tracking them with --keep).
    Rm(cmd::files::RmArgs),
    /// Move or rename files, keeping their history.
    Mv(cmd::files::MoveArgs),
    /// Copy files, recording where the copy came from.
    Cp(cmd::files::MoveArgs),
    /// Discard local changes.
    Revert(cmd::revert::RevertArgs),
    /// Show local changes as a unified diff.
    Diff(cmd::diff::DiffArgs),
    /// Delete untracked files.
    Clean(cmd::revert::CleanArgs),
    /// Send local changes to the server as a new revision.
    Commit(cmd::commit::CommitArgs),
    /// Bring the workspace to a newer (or older) revision, merging local changes.
    Update(cmd::update::UpdateArgs),
    /// List, create or archive branches.
    Branch(cmd::branch::BranchArgs),
    /// Move the workspace to another branch.
    Switch(cmd::branch::SwitchArgs),
    /// Merge another branch into the workspace.
    Merge(cmd::merge::MergeArgs),
    /// Settle a conflict left by an update.
    Resolve(cmd::update::ResolveArgs),
    /// Show the merge tools `lode resolve --tool` can start.
    MergeTool(cmd::mergetool::MergeToolArgs),
    /// Take exclusive locks on files.
    Lock(cmd::locks::LockArgs),
    /// Release locks.
    Unlock(cmd::locks::UnlockArgs),
    /// List the locks of this branch.
    Locks(cmd::locks::LocksArgs),
    /// Group pending changes into named changelists.
    Changelist(cmd::changelist::ChangelistArgs),
    /// Put pending changes on a shelf on the server.
    Shelve(cmd::shelve::ShelveArgs),
    /// Run the depot's validation scripts on your changes.
    Validate(cmd::validate::ValidateArgs),
    /// List the shelves of this depot.
    Shelves {
        /// Depot to inspect, including from outside a workspace.
        #[arg(long)]
        depot: Option<String>,
        #[command(flatten)]
        args: cmd::shelve::ShelvesArgs,
    },
    /// Show, diff or delete a shelf.
    Shelf {
        /// Depot to inspect with show or diff, including from outside a workspace.
        #[arg(long, global = true)]
        depot: Option<String>,
        #[command(flatten)]
        args: cmd::shelve::ShelfArgs,
    },
    /// Apply a shelf's changes to the workspace.
    Unshelve(cmd::shelve::UnshelveArgs),
    /// Show revision history.
    Log(cmd::history::LogArgs),
    /// Print a file as of a revision.
    Cat(cmd::history::CatArgs),
    /// Show the revision that last changed each line of a file.
    Blame(cmd::history::BlameArgs),
    /// List a directory as of a revision.
    Ls(cmd::history::LsArgs),
    /// Print the lode:// link of a file, a revision or a shelf.
    Link(cmd::link::LinkArgs),
    /// List the checks reported on a revision or a shelf version.
    Checks(cmd::checks::ChecksArgs),
    /// List what happened in a depot since a cursor, optionally waiting for it.
    Events(cmd::events::EventsArgs),
    /// Serve this workspace to a coding agent over MCP (stdio).
    Mcp(cmd::mcp::McpArgs),
    /// Print a shell completion script: bash, zsh, fish, powershell or elvish.
    Completions {
        /// The shell.
        shell: clap_complete::Shell,
    },
    /// Administer the server: depots, users, agents, groups, tokens, access rules.
    Admin(cmd::admin::AdminArgs),
    /// Any other command runs `lode-<command>` from PATH.
    #[command(external_subcommand)]
    External(Vec<OsString>),
}

async fn run(cli: Cli) -> OpResult<Value> {
    // The local check must not resolve a server, workspace or stored credentials.
    if let Some(Command::Doctor {
        checks,
        profile: Some(file),
    }) = &cli.command
    {
        if checks.url.is_some() || cli.server.is_some() || cli.insecure || cli.version {
            return Err(OpError::usage("Use doctor --profile FILE by itself"));
        }
        let report = cmd::profile::check(cli.chdir.as_deref(), file)?;
        if !cli.json {
            println!("Compatible PSina profile. Sign-in, installed adapter and resource access were not checked.");
        }
        return Ok(report);
    }
    // Already turned into path arguments by `paths_from::expand`.
    let _ = cli.paths_from;
    if let Some(Command::Completions { shell }) = &cli.command {
        // The script alone on stdout, also with --json (it is meant for a file or `source`).
        use clap::CommandFactory;
        clap_complete::generate(*shell, &mut Cli::command(), "lode", &mut std::io::stdout());
        std::process::exit(0);
    }
    let ctx = Ctx::new(
        Globals {
            json: cli.json,
            server: cli.server,
            dir: cli.chdir,
            insecure: cli.insecure,
            agent: None,
        },
        Arc::new(term::Terminal::new(cli.json)),
    )?;
    if cli.version {
        ctx.out.line(format!("lode {}", lode_build::VERSION));
        return Ok(json!({
            "version": env!("CARGO_PKG_VERSION"),
            "build": lode_build::VERSION,
            "api": lode_proto::consts::API_VERSION,
        }));
    }
    match cli.command {
        None => Err(OpError::usage("no command given; see `lode --help`")),
        Some(Command::Login(a)) => cmd::login::login(&ctx, a).await,
        Some(Command::Logout) => cmd::login::logout(&ctx).await,
        Some(Command::Whoami) => cmd::login::whoami(&ctx).await,
        Some(Command::Doctor { checks, .. }) => {
            let v = cmd::doctor::doctor(&ctx, checks).await?;
            let code = cmd::doctor::exit_code(&v);
            if cli.json {
                let mut doc = json!({ "ok": code != 1 });
                if let (Some(d), Value::Object(m)) = (doc.as_object_mut(), v) {
                    d.extend(m);
                }
                println!("{doc}");
            } else {
                for line in cmd::doctor::lines(&v) {
                    ctx.out.line(line);
                }
            }
            std::process::exit(i32::from(code));
        }
        Some(Command::Passwd(a)) => cmd::login::passwd(&ctx, a).await,
        Some(Command::Proxy(c)) => cmd::proxy::proxy(&ctx, c).await,
        Some(Command::Admin(a)) => cmd::admin::admin(&ctx, a).await,
        Some(Command::Checkout(a)) => cmd::checkout::checkout(&ctx, a).await,
        Some(Command::Init(a)) => cmd::init::init(&ctx, a).await,
        Some(Command::Import(c)) => cmd::import::import(&ctx, c).await,
        Some(Command::SelfUpdate(a)) => cmd::self_update::self_update(&ctx, a).await,
        Some(Command::View(c)) => cmd::view::view(&ctx, c).await,
        Some(Command::Status(a)) => cmd::status::status(&ctx, a).await,
        Some(Command::Add(a)) => cmd::files::add(&ctx, a).await,
        Some(Command::Rm(a)) => cmd::files::rm(&ctx, a).await,
        Some(Command::Mv(a)) => cmd::files::mv(&ctx, a).await,
        Some(Command::Cp(a)) => cmd::files::cp(&ctx, a).await,
        Some(Command::Revert(a)) => cmd::revert::revert(&ctx, a).await,
        Some(Command::Diff(a)) => cmd::diff::diff(&ctx, a).await,
        Some(Command::Clean(a)) => cmd::revert::clean(&ctx, a).await,
        Some(Command::Commit(a)) => cmd::commit::commit(&ctx, a).await,
        Some(Command::Update(a)) => cmd::update::update(&ctx, a).await,
        Some(Command::Branch(a)) => cmd::branch::branch(&ctx, a).await,
        Some(Command::Switch(a)) => cmd::branch::switch(&ctx, a).await,
        Some(Command::Merge(a)) => cmd::merge::merge(&ctx, a).await,
        Some(Command::Resolve(a)) => cmd::update::resolve(&ctx, a).await,
        Some(Command::MergeTool(a)) => cmd::mergetool::merge_tool(&ctx, a).await,
        Some(Command::Lock(a)) => cmd::locks::lock(&ctx, a).await,
        Some(Command::Unlock(a)) => cmd::locks::unlock(&ctx, a).await,
        Some(Command::Locks(a)) => cmd::locks::locks(&ctx, a).await,
        Some(Command::Changelist(a)) => cmd::changelist::changelist(&ctx, a).await,
        Some(Command::Shelve(a)) => cmd::shelve::shelve(&ctx, a).await,
        Some(Command::Validate(a)) => cmd::validate::validate(&ctx, a).await,
        Some(Command::Shelves { args, depot }) => {
            cmd::shelve::shelves_in(&ctx, args, depot.as_deref()).await
        }
        Some(Command::Shelf { args, depot }) => {
            cmd::shelve::shelf_in(&ctx, args, depot.as_deref()).await
        }
        Some(Command::Unshelve(a)) => cmd::shelve::unshelve(&ctx, a).await,
        Some(Command::Log(a)) => cmd::history::log(&ctx, a).await,
        Some(Command::Cat(a)) => cmd::history::cat(&ctx, a).await,
        Some(Command::Blame(a)) => cmd::history::blame(&ctx, a).await,
        Some(Command::Ls(a)) => cmd::history::ls(&ctx, a).await,
        Some(Command::Checks(a)) => cmd::checks::checks(&ctx, a).await,
        Some(Command::Link(a)) => cmd::link::link(&ctx, a).await,
        Some(Command::Completions { .. }) => Ok(Value::Null),
        Some(Command::Events(a)) => cmd::events::events(&ctx, a).await,
        Some(Command::Mcp(a)) => cmd::mcp::serve(&ctx, a).await,
        Some(Command::External(args)) => {
            // The child owns stdout; `lode` adds nothing to it and passes its exit code on.
            let code = external::run(&ctx, &args)?;
            std::process::exit(code);
        }
    }
}

fn wants_json() -> bool {
    std::env::args_os().any(|a| a == "--json")
}

fn finish(json: bool, result: OpResult<Value>) -> ExitCode {
    match result {
        Ok(v) => {
            if json {
                let mut doc = json!({ "ok": true });
                if let (Some(d), Value::Object(m)) = (doc.as_object_mut(), v) {
                    d.extend(m);
                }
                println!("{doc}");
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            if json {
                println!("{}", e.to_json());
            } else {
                eprintln!("error: {e}");
            }
            ExitCode::from(e.exit as u8)
        }
    }
}

/// Stack for the thread that runs the command. Building clap's command tree for every
/// subcommand needs more than the 1 MiB main thread Windows gives a debug build.
const MAIN_STACK: usize = 8 * 1024 * 1024;

fn main() -> ExitCode {
    match std::thread::Builder::new()
        .name("lode".into())
        .stack_size(MAIN_STACK)
        .spawn(main_thread)
    {
        Ok(handle) => handle.join().unwrap_or(ExitCode::FAILURE),
        Err(_) => main_thread(),
    }
}

fn main_thread() -> ExitCode {
    let json = wants_json();
    // `--paths-from` is applied to the arguments before they are parsed.
    let argv = match paths_from::expand(std::env::args_os().collect()) {
        Ok(a) => a,
        Err(e) => return finish(json, Err(e)),
    };
    let cli = match Cli::try_parse_from(&argv) {
        Ok(c) => c,
        Err(e) => {
            use clap::error::ErrorKind;
            if !matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion) {
                // Clap can include rejected arguments in its diagnostics.
                if argv.iter().any(|a| a == "doctor")
                    && argv.iter().any(|a| {
                        a == "--profile" || a.as_encoded_bytes().starts_with(b"--profile=")
                    })
                {
                    return finish(
                        json,
                        Err(OpError::usage("Use doctor --profile FILE by itself")),
                    );
                }
                if json {
                    return finish(true, Err(OpError::usage(e.to_string())));
                }
            }
            e.exit();
        }
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(e) => return finish(json, Err(e.into())),
    };
    let result = runtime.block_on(run(cli));
    finish(json, result)
}
