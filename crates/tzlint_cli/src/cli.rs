//! Command-line argument definitions (clap derive).
//!
//! The surface mirrors the established `tzlint` UX: a few global options (`--config`,
//! `--verbose`, `--no-cache`) and the `lint` / `fix` / `init` / `rules` / `prh` / `lsp`
//! subcommands. `lint` and `fix` take files, directories (recursed for Markdown), or glob patterns,
//! and `-` for stdin (see the per-argument help); `lint` renders text, JSON, or SARIF. `rules list`
//! / `rules explain` report the built-in rule set under the resolved config; `prh migrate` converts
//! a legacy `.prh.yml` dictionary into the extended terminology format and `prh verify` checks
//! regex compilation and `specs` cases; `lsp` runs the Language Server Protocol server over stdio.
//! Plugin subcommands are intentionally out of scope here and arrive with later milestones.

use std::path::PathBuf;

use clap::{Parser, Subcommand, ValueEnum};

/// TsuzuLint — a high-performance natural-language linter for CJK.
#[derive(Parser, Debug)]
#[command(name = "tzlint", version, about, long_about = None)]
pub struct Cli {
    /// The subcommand to run.
    #[command(subcommand)]
    pub command: Command,

    /// Use this configuration file instead of discovering one by walking up from the
    /// working directory.
    #[arg(short, long, global = true, value_name = "PATH")]
    pub config: Option<PathBuf>,

    /// Print extra notes (which config was used, shadowed candidates) to stderr.
    #[arg(short, long, global = true)]
    pub verbose: bool,

    /// Disable the in-memory document cache (lint each file from scratch).
    #[arg(long, global = true)]
    pub no_cache: bool,

    /// Number of worker threads for parallel file linting (default: available CPU cores; 1 = single-threaded).
    #[arg(short = 'j', long, global = true, value_name = "N")]
    pub jobs: Option<usize>,

    /// Disable automatic provisioning of the built-in default morphology dictionary.
    #[arg(long, global = true)]
    pub no_default_dictionary: bool,
}

/// The available subcommands.
#[derive(Subcommand, Debug)]
pub enum Command {
    /// Lint files and report diagnostics.
    Lint {
        /// Files, directories, or globs to lint; `-` reads stdin (reported as `<stdin>`).
        ///
        /// A directory is searched recursively for `.md`/`.markdown` files (hidden entries and
        /// symlinks are skipped). Globs (`*`, `?`, `[...]`, `**`) match exactly — quote them so the
        /// shell does not expand them first.
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<PathBuf>,

        /// Output format.
        #[arg(short, long, default_value = "text")]
        format: OutputFormat,
    },

    /// Apply autofixes to files (in place, unless `--dry-run`).
    Fix {
        /// Files, directories, or globs to fix; `-` fixes stdin and writes the result to stdout.
        ///
        /// A directory is searched recursively for `.md`/`.markdown` files (hidden entries and
        /// symlinks are skipped); globs match exactly (quote them). With `--dry-run`, changed files
        /// are reported instead of written.
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<PathBuf>,

        /// Report which files would change without writing them.
        #[arg(long)]
        dry_run: bool,
    },

    /// Write a starter `.tzlintrc.json` in the working directory.
    Init {
        /// Overwrite an existing config file.
        #[arg(long)]
        force: bool,

        /// Document language for the starter config (e.g. `ja`, `ko`, `zh`, `en`), or `none`
        /// to omit the `language` field.
        #[arg(long, value_name = "LANG")]
        lang: Option<String>,
    },

    /// Inspect the built-in rule set: which rules run, and at what severity, under the
    /// resolved config (honors `--config` / discovery).
    Rules {
        /// What to inspect (`list` or `explain`).
        #[command(subcommand)]
        command: RulesCommand,
    },

    /// Work with prh / extended terminology dictionaries.
    Prh {
        /// The prh operation (`migrate` or `verify`).
        #[command(subcommand)]
        command: PrhCommand,
    },

    /// Run the Language Server Protocol server over stdio.
    Lsp,

    /// Work with morphology dictionaries.
    Dict {
        /// The dictionary operation (`fetch`).
        #[command(subcommand)]
        command: DictCommand,
    },
}

/// The `dict` subcommands.
#[derive(Subcommand, Debug)]
pub enum DictCommand {
    /// Provision, verify, and cache a morphology dictionary.
    Fetch {
        /// Dictionary language to fetch (defaults to the config's custom language, else `ja`).
        #[arg(long)]
        lang: Option<String>,
    },
}

/// The `prh` subcommands.
#[derive(Subcommand, Debug)]
pub enum PrhCommand {
    /// Convert a legacy prh `.prh.yml` dictionary to the extended TsuzuLint format.
    Migrate {
        /// The prh dictionary to convert.
        #[arg(value_name = "PATH")]
        input: PathBuf,

        /// Write the converted dictionary to this path instead of stdout.
        #[arg(short, long, value_name = "PATH")]
        output: Option<PathBuf>,

        /// Emit JSON (JSONC-compatible) instead of YAML.
        #[arg(long)]
        json: bool,

        /// Overwrite an existing output file.
        #[arg(long)]
        force: bool,
    },

    /// Validate dictionaries: check that every regex compiles and every `specs` case passes.
    Verify {
        /// Dictionary files to verify (.prh.yml/.yaml, extended YAML, or JSON/JSONC).
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<PathBuf>,
    },
}

/// The `rules` subcommands.
#[derive(Subcommand, Debug)]
pub enum RulesCommand {
    /// List every built-in rule and whether it is enabled under the resolved config.
    List {
        /// Output format.
        #[arg(short, long, default_value = "text")]
        format: RuleListFormat,
    },

    /// Show one rule's effective state: status, severity, and config-supplied options.
    Explain {
        /// The rule id to explain (e.g. `max-ten`).
        #[arg(value_name = "RULE")]
        id: String,
    },
}

/// How `lint` renders its diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum OutputFormat {
    /// One grep-friendly `path:line:col: severity: message [rule]` line per diagnostic.
    Text,
    /// A JSON array of `{ path, diagnostics }` objects.
    Json,
    /// A SARIF 2.1.0 log (for CI integrations such as GitHub code scanning).
    Sarif,
}

/// How `rules list` renders the rule table. (No SARIF — it is not a diagnostic stream.)
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum RuleListFormat {
    /// Aligned `id  on|off  severity` columns plus a summary line.
    Text,
    /// A JSON array of `{ id, enabled, severity }` objects.
    Json,
}
