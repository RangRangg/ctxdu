use std::path::PathBuf;

use clap::{Parser, ValueEnum};

use crate::model::{Category, TokenizerKind};

#[derive(Debug, Parser)]
#[command(
    name = "ctxdu",
    version,
    about = "Inspect token usage across AI coding agent rules, skills, and MCP server schemas",
    long_about = None
)]
pub struct Cli {
    /// Directory to inspect (defaults to the current directory)
    #[arg(default_value = ".")]
    pub path: PathBuf,

    /// Include user-level agent files and MCP configs alongside the project
    #[arg(short = 'g', long, conflicts_with = "global_only")]
    pub include_global: bool,

    /// Inspect only user-level agent files and MCP configs
    #[arg(long)]
    pub global_only: bool,

    /// Fail with exit code 1 when counted prompt tokens exceed this limit
    #[arg(short = 'b', long)]
    pub budget: Option<usize>,

    /// Reference context window size used for percentage calculations
    #[arg(short = 'w', long)]
    pub window: Option<usize>,

    /// Maximum rows to display per section (0 shows all rows)
    #[arg(short = 'n', long, default_value_t = 20)]
    pub top: usize,

    /// Tokenizer used to count tokens
    #[arg(short = 't', long, value_enum)]
    pub tokenizer: Option<TokenizerKind>,

    /// Output format
    #[arg(short = 'f', long, value_enum, default_value_t = OutputFormat::Table)]
    pub format: OutputFormat,

    /// Sort order for context file rows
    #[arg(long, value_enum, default_value_t = SortBy::Tokens)]
    pub sort: SortBy,

    /// Restrict context files to one or more categories
    #[arg(long, value_enum)]
    pub category: Vec<Category>,

    /// Count only always-loaded files and MCP tool schemas
    #[arg(long)]
    pub only_always_loaded: bool,

    /// Spawn stdio MCP servers to query tools/list and measure real tool schema tokens
    #[arg(long)]
    pub probe_mcp: bool,

    /// Timeout in milliseconds for each MCP server probe
    #[arg(long, default_value_t = 5000)]
    pub probe_timeout: u64,

    /// Directory containing cached MCP tool schema JSON files
    #[arg(long)]
    pub mcp_schemas: Option<PathBuf>,

    /// Path to a .ctxdu.toml configuration file
    #[arg(long)]
    pub config: Option<PathBuf>,

    /// Control ANSI color output
    #[arg(long, value_enum, default_value_t = ColorChoice::Auto)]
    pub color: ColorChoice,

    /// Render bars and borders using plain ASCII characters
    #[arg(long)]
    pub ascii: bool,

    /// Include files ignored by .gitignore
    #[arg(long)]
    pub no_ignore: bool,

    /// Exit with code 1 when any warning is reported
    #[arg(long)]
    pub strict: bool,

    /// Print only a one-line summary (or budget/error failures)
    #[arg(short = 'q', long)]
    pub quiet: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum OutputFormat {
    Table,
    Json,
    Markdown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum SortBy {
    Tokens,
    Name,
    Category,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ColorChoice {
    Auto,
    Always,
    Never,
}
