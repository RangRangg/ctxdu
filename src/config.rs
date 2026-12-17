use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::cli::Cli;
use crate::model::TokenizerKind;

pub const DEFAULT_WINDOW: usize = 200_000;
pub const DEFAULT_MAX_FILE_TOKENS: usize = 4_000;
pub const DEFAULT_MAX_TOOL_TOKENS: usize = 500;
pub const DEFAULT_MAX_SERVER_TOOLS: usize = 25;

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileConfig {
    pub budget: Option<usize>,
    pub window: Option<usize>,
    pub tokenizer: Option<TokenizerKind>,
    pub max_file_tokens: Option<usize>,
    pub max_tool_tokens: Option<usize>,
    pub max_server_tools: Option<usize>,
    #[serde(default)]
    pub ignore: Vec<String>,
    #[serde(default)]
    pub extra_files: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub budget: Option<usize>,
    pub window: usize,
    pub tokenizer: TokenizerKind,
    pub max_file_tokens: usize,
    pub max_tool_tokens: usize,
    pub max_server_tools: usize,
    pub ignore: Vec<String>,
    pub extra_files: Vec<String>,
}

impl Settings {
    pub fn load(cli: &Cli, project_root: &Path) -> Result<Self> {
        let file_cfg = if let Some(explicit) = &cli.config {
            read_config_file(explicit)?
        } else {
            let candidate = project_root.join(".ctxdu.toml");
            if candidate.is_file() {
                read_config_file(&candidate)?
            } else {
                FileConfig::default()
            }
        };

        let window = cli.window.or(file_cfg.window).unwrap_or(DEFAULT_WINDOW);
        if window == 0 {
            anyhow::bail!("--window must be greater than 0");
        }

        Ok(Self {
            budget: cli.budget.or(file_cfg.budget),
            window,
            tokenizer: cli
                .tokenizer
                .or(file_cfg.tokenizer)
                .unwrap_or(TokenizerKind::O200k),
            max_file_tokens: file_cfg.max_file_tokens.unwrap_or(DEFAULT_MAX_FILE_TOKENS),
            max_tool_tokens: file_cfg.max_tool_tokens.unwrap_or(DEFAULT_MAX_TOOL_TOKENS),
            max_server_tools: file_cfg
                .max_server_tools
                .unwrap_or(DEFAULT_MAX_SERVER_TOOLS),
            ignore: file_cfg.ignore,
            extra_files: file_cfg.extra_files,
        })
    }
}

fn read_config_file(path: &Path) -> Result<FileConfig> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("failed to read config file {}", path.display()))?;
    toml::from_str(&raw).with_context(|| format!("failed to parse config file {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_toml_config() {
        let cfg: FileConfig = toml::from_str(
            r#"
            budget = 10000
            window = 128000
            tokenizer = "cl100k"
            max_file_tokens = 2500
            ignore = ["docs/archive/**"]
            extra_files = ["PROMPTS.md"]
            "#,
        )
        .unwrap();

        assert_eq!(cfg.budget, Some(10_000));
        assert_eq!(cfg.window, Some(128_000));
        assert_eq!(cfg.tokenizer, Some(TokenizerKind::Cl100k));
        assert_eq!(cfg.max_file_tokens, Some(2_500));
        assert_eq!(cfg.ignore, vec!["docs/archive/**"]);
        assert_eq!(cfg.extra_files, vec!["PROMPTS.md"]);
    }

    #[test]
    fn rejects_unknown_fields() {
        let err = toml::from_str::<FileConfig>("unknown_key = 1").unwrap_err();
        assert!(err.to_string().contains("unknown field"));
    }
}
