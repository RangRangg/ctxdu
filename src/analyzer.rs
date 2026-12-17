use std::collections::BTreeMap;

use crate::cli::SortBy;
use crate::config::Settings;
use crate::model::{
    AuditReport, Category, ContextItem, Finding, LoadMode, McpServerReport, McpTransport,
    ParseIssue, SchemaSource, Severity, Summary,
};

const MIN_DUPLICATE_TOKENS: usize = 20;

#[allow(clippy::too_many_arguments)]
pub fn build_report(
    target: String,
    mut items: Vec<ContextItem>,
    mut mcp_servers: Vec<McpServerReport>,
    parse_issues: Vec<ParseIssue>,
    settings: &Settings,
    categories: &[Category],
    only_always_loaded: bool,
    sort_by: SortBy,
    elapsed_ms: u128,
) -> AuditReport {
    if !categories.is_empty() {
        items.retain(|item| categories.contains(&item.category));
    }
    if only_always_loaded {
        items.retain(|item| item.load_mode == LoadMode::Always);
    }

    match sort_by {
        SortBy::Tokens => {
            items.sort_by(|a, b| {
                b.tokens
                    .cmp(&a.tokens)
                    .then_with(|| a.display_path.cmp(&b.display_path))
            });
        }
        SortBy::Name => {
            items.sort_by(|a, b| a.display_path.cmp(&b.display_path));
        }
        SortBy::Category => {
            items.sort_by(|a, b| {
                a.category
                    .cmp(&b.category)
                    .then_with(|| b.tokens.cmp(&a.tokens))
                    .then_with(|| a.display_path.cmp(&b.display_path))
            });
        }
    }

    mcp_servers.sort_by(|a, b| {
        b.schema_tokens
            .cmp(&a.schema_tokens)
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.source_config.cmp(&b.source_config))
    });

    let always_loaded_tokens: usize = items
        .iter()
        .filter(|i| i.load_mode == LoadMode::Always)
        .map(|i| i.tokens)
        .sum();
    let on_demand_tokens: usize = items
        .iter()
        .filter(|i| i.load_mode == LoadMode::OnDemand)
        .map(|i| i.tokens)
        .sum();
    let mcp_schema_tokens: usize = mcp_servers.iter().map(|s| s.schema_tokens).sum();
    let mcp_probed_or_cached_count = mcp_servers
        .iter()
        .filter(|s| matches!(s.schema_source, SchemaSource::Probed | SchemaSource::Cached))
        .count();

    let startup_tokens = always_loaded_tokens + mcp_schema_tokens;
    let counted_tokens = if only_always_loaded {
        startup_tokens
    } else {
        startup_tokens + on_demand_tokens
    };
    let budget_exceeded = settings.budget.is_some_and(|limit| counted_tokens > limit);

    let summary = Summary {
        file_count: items.len(),
        mcp_server_count: mcp_servers.len(),
        mcp_probed_or_cached_count,
        always_loaded_tokens,
        mcp_schema_tokens,
        startup_tokens,
        on_demand_tokens,
        counted_tokens,
        window_tokens: settings.window,
        startup_window_pct: percentage(startup_tokens, settings.window),
        counted_window_pct: percentage(counted_tokens, settings.window),
        budget: settings.budget,
        budget_exceeded,
        only_always_loaded,
    };

    let mut findings = Vec::new();
    collect_findings(
        &items,
        &mcp_servers,
        &parse_issues,
        &summary,
        settings,
        &mut findings,
    );
    findings.sort_by(|a, b| {
        a.severity
            .cmp(&b.severity)
            .then_with(|| a.code.cmp(b.code))
            .then_with(|| a.message.cmp(&b.message))
    });

    AuditReport {
        target,
        tokenizer: settings.tokenizer,
        summary,
        items,
        mcp_servers,
        parse_issues,
        findings,
        elapsed_ms,
    }
}

fn collect_findings(
    items: &[ContextItem],
    mcp_servers: &[McpServerReport],
    parse_issues: &[ParseIssue],
    summary: &Summary,
    settings: &Settings,
    findings: &mut Vec<Finding>,
) {
    if let Some(limit) = settings.budget
        && summary.counted_tokens > limit
    {
        let over = summary.counted_tokens - limit;
        findings.push(Finding {
            severity: Severity::Error,
            code: "budget-exceeded",
            message: format!(
                "Counted prompt tokens ({}) exceed budget ({}) by {}.",
                format_num(summary.counted_tokens),
                format_num(limit),
                format_num(over)
            ),
            hint: "Trim the largest always-loaded files, move scoped guidance into on-demand rules, or disable unused MCP servers.".to_string(),
        });
    }

    for issue in parse_issues {
        findings.push(Finding {
            severity: Severity::Warning,
            code: "parse-error",
            message: format!("{}: {}", issue.path, issue.message),
            hint: "Fix the file or exclude it via ignore in .ctxdu.toml.".to_string(),
        });
    }

    let mut hash_buckets: BTreeMap<u64, Vec<usize>> = BTreeMap::new();
    for (idx, item) in items.iter().enumerate() {
        if item.tokens == 0 {
            findings.push(Finding {
                severity: Severity::Info,
                code: "empty-file",
                message: format!("{} is empty (0 tokens).", item.display_path),
                hint: "Remove the empty file or populate it with concrete instructions."
                    .to_string(),
            });
            continue;
        }

        if item.tokens > settings.max_file_tokens {
            findings.push(Finding {
                severity: Severity::Warning,
                code: "oversized-file",
                message: format!(
                    "{} has {} tokens (threshold: {}).",
                    item.display_path,
                    format_num(item.tokens),
                    format_num(settings.max_file_tokens)
                ),
                hint: "Split topic-specific sections into scoped rules or on-demand skills."
                    .to_string(),
            });
        }

        if item.tokens >= MIN_DUPLICATE_TOKENS {
            hash_buckets
                .entry(item.normalized_hash)
                .or_default()
                .push(idx);
        }
    }

    for indices in hash_buckets.into_values() {
        if indices.len() < 2 {
            continue;
        }
        // Verify exact normalized text to prevent hash-collision false positives.
        let mut exact_groups: Vec<Vec<usize>> = Vec::new();
        for idx in indices {
            let content = &items[idx].normalized_content;
            if let Some(group) = exact_groups
                .iter_mut()
                .find(|g| &items[g[0]].normalized_content == content)
            {
                group.push(idx);
            } else {
                exact_groups.push(vec![idx]);
            }
        }
        for group in exact_groups {
            if group.len() < 2 {
                continue;
            }
            let tokens_each = items[group[0]].tokens;
            let duplicated = tokens_each * (group.len() - 1);
            let mut names: Vec<&str> = group
                .iter()
                .map(|&i| items[i].display_path.as_str())
                .collect();
            names.sort_unstable();
            findings.push(Finding {
                severity: Severity::Warning,
                code: "duplicate-file",
                message: format!(
                    "Identical content across {} ({} tokens repeated).",
                    names.join(", "),
                    format_num(duplicated)
                ),
                hint: "Keep one canonical file and reference it from the others, or sync only what each client needs.".to_string(),
            });
        }
    }

    let mut server_sources: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut unprobed_stdio = 0usize;
    let mut unprobed_other = 0usize;

    for server in mcp_servers {
        server_sources
            .entry(server.name.to_ascii_lowercase())
            .or_default()
            .push(server.source_config.clone());

        if !server.hardcoded_secret_keys.is_empty() {
            findings.push(Finding {
                severity: Severity::Warning,
                code: "hardcoded-secret",
                message: format!(
                    "MCP server '{}' in {} has literal values for: {}.",
                    server.name,
                    server.source_config,
                    server.hardcoded_secret_keys.join(", ")
                ),
                hint: "Replace literal credentials with environment variable placeholders such as ${VAR_NAME}.".to_string(),
            });
        }

        if server.schema_source == SchemaSource::Failed {
            let reason = server
                .probe_error
                .as_deref()
                .unwrap_or("unknown probe error");
            findings.push(Finding {
                severity: Severity::Warning,
                code: "mcp-probe-failed",
                message: format!("Failed to probe MCP server '{}': {}", server.name, reason),
                hint:
                    "Check that the server binary is installed on PATH, or raise --probe-timeout."
                        .to_string(),
            });
        } else if server.schema_source == SchemaSource::Unprobed {
            if server.transport == McpTransport::Stdio {
                unprobed_stdio += 1;
            } else {
                unprobed_other += 1;
            }
        }

        if server.tool_count > settings.max_server_tools {
            findings.push(Finding {
                severity: Severity::Warning,
                code: "mcp-too-many-tools",
                message: format!(
                    "MCP server '{}' exposes {} tools ({} tokens; threshold: {} tools).",
                    server.name,
                    server.tool_count,
                    format_num(server.schema_tokens),
                    settings.max_server_tools
                ),
                hint:
                    "Disable unused tools or split the server into narrower, task-specific servers."
                        .to_string(),
            });
        }

        for tool in &server.tools {
            if tool.name == "(instructions)" {
                continue;
            }
            if tool.tokens > settings.max_tool_tokens {
                findings.push(Finding {
                    severity: Severity::Warning,
                    code: "mcp-oversized-tool",
                    message: format!(
                        "MCP tool '{}/{}' schema is {} tokens (threshold: {}).",
                        server.name,
                        tool.name,
                        format_num(tool.tokens),
                        format_num(settings.max_tool_tokens)
                    ),
                    hint: "Shorten verbose tool descriptions and deeply nested parameter docs."
                        .to_string(),
                });
            }
        }
    }

    for (name, mut sources) in server_sources {
        sources.sort();
        if sources.len() > 1 {
            findings.push(Finding {
                severity: Severity::Warning,
                code: "duplicate-mcp-server",
                message: format!(
                    "MCP server '{}' is defined {} times ({}).",
                    name,
                    sources.len(),
                    sources.join(", ")
                ),
                hint: "Remove duplicate entries if one client reads both configs; note that overlapping rows are both summed above.".to_string(),
            });
        }
    }

    let total_unprobed = unprobed_stdio + unprobed_other;
    if total_unprobed > 0 {
        let mut parts = Vec::new();
        if unprobed_stdio > 0 {
            parts.push(format!("{unprobed_stdio} stdio"));
        }
        if unprobed_other > 0 {
            parts.push(format!("{unprobed_other} remote/other"));
        }
        findings.push(Finding {
            severity: Severity::Info,
            code: "mcp-unprobed",
            message: format!(
                "{} MCP server(s) ({}) were not probed; their tool schema tokens are not included in the total.",
                total_unprobed,
                parts.join(", ")
            ),
            hint: "Run with --probe-mcp to query stdio tools/list, or pass --mcp-schemas <DIR> for cached schema JSON.".to_string(),
        });
    }
}

pub fn has_warnings_or_errors(report: &AuditReport) -> bool {
    report
        .findings
        .iter()
        .any(|f| matches!(f.severity, Severity::Warning | Severity::Error))
}

pub fn percentage(part: usize, whole: usize) -> f64 {
    if whole == 0 {
        0.0
    } else {
        (part as f64 / whole as f64) * 100.0
    }
}

pub fn format_num(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_numbers_with_commas() {
        assert_eq!(format_num(0), "0");
        assert_eq!(format_num(999), "999");
        assert_eq!(format_num(1_000), "1,000");
        assert_eq!(format_num(200_000), "200,000");
    }
}
