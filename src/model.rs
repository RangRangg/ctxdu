use std::fmt;

use clap::ValueEnum;
use serde::{Deserialize, Serialize};

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, ValueEnum,
)]
#[serde(rename_all = "kebab-case")]
pub enum TokenizerKind {
    O200k,
    Cl100k,
    Estimate,
}

impl fmt::Display for TokenizerKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::O200k => write!(f, "o200k_base"),
            Self::Cl100k => write!(f, "cl100k_base"),
            Self::Estimate => write!(f, "estimate"),
        }
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, ValueEnum,
)]
#[serde(rename_all = "kebab-case")]
pub enum Category {
    Rules,
    Skills,
    Commands,
    Agents,
    Docs,
}

impl fmt::Display for Category {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Self::Rules => "rules",
            Self::Skills => "skills",
            Self::Commands => "commands",
            Self::Agents => "agents",
            Self::Docs => "docs",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LoadMode {
    Always,
    OnDemand,
}

impl fmt::Display for LoadMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Always => write!(f, "always"),
            Self::OnDemand => write!(f, "on-demand"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Scope {
    Project,
    Global,
}

impl fmt::Display for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Project => write!(f, "project"),
            Self::Global => write!(f, "global"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextItem {
    pub path: String,
    pub display_path: String,
    pub category: Category,
    pub load_mode: LoadMode,
    pub scope: Scope,
    pub source_tool: String,
    pub bytes: u64,
    pub lines: usize,
    pub tokens: usize,
    #[serde(skip)]
    pub normalized_hash: u64,
    #[serde(skip)]
    pub normalized_content: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum McpTransport {
    Stdio,
    Remote,
    Unknown,
}

impl fmt::Display for McpTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Self::Stdio => "stdio",
            Self::Remote => "remote",
            Self::Unknown => "unknown",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SchemaSource {
    Probed,
    Cached,
    Unprobed,
    Failed,
}

impl fmt::Display for SchemaSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Probed => write!(f, "probed"),
            Self::Cached => write!(f, "cached"),
            Self::Unprobed => write!(f, "unprobed"),
            Self::Failed => write!(f, "failed"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpToolReport {
    pub name: String,
    pub tokens: usize,
    pub bytes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpServerReport {
    pub name: String,
    pub source_config: String,
    pub scope: Scope,
    pub transport: McpTransport,
    pub schema_source: SchemaSource,
    pub tool_count: usize,
    pub schema_tokens: usize,
    pub tools: Vec<McpToolReport>,
    pub probe_error: Option<String>,
    pub hardcoded_secret_keys: Vec<String>,
    #[serde(skip)]
    pub command: Option<String>,
    #[serde(skip)]
    pub args: Vec<String>,
    #[serde(skip)]
    pub env: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParseIssue {
    pub path: String,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Severity {
    Error,
    Warning,
    Info,
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Error => write!(f, "error"),
            Self::Warning => write!(f, "warn"),
            Self::Info => write!(f, "info"),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    pub severity: Severity,
    pub code: &'static str,
    pub message: String,
    pub hint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Summary {
    pub file_count: usize,
    pub mcp_server_count: usize,
    pub mcp_probed_or_cached_count: usize,
    pub always_loaded_tokens: usize,
    pub mcp_schema_tokens: usize,
    pub startup_tokens: usize,
    pub on_demand_tokens: usize,
    pub counted_tokens: usize,
    pub window_tokens: usize,
    pub startup_window_pct: f64,
    pub counted_window_pct: f64,
    pub budget: Option<usize>,
    pub budget_exceeded: bool,
    pub only_always_loaded: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct AuditReport {
    pub target: String,
    pub tokenizer: TokenizerKind,
    pub summary: Summary,
    pub items: Vec<ContextItem>,
    pub mcp_servers: Vec<McpServerReport>,
    pub parse_issues: Vec<ParseIssue>,
    pub findings: Vec<Finding>,
    pub elapsed_ms: u128,
}
