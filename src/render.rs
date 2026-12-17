use std::io::IsTerminal;

use crate::analyzer::{format_num, percentage};
use crate::cli::{ColorChoice, OutputFormat};
use crate::model::{AuditReport, LoadMode, SchemaSource, Severity};

#[derive(Debug, Clone, Copy)]
pub struct RenderOptions {
    pub format: OutputFormat,
    pub top: usize,
    pub color: ColorChoice,
    pub ascii: bool,
    pub quiet: bool,
    pub filtered: bool,
}

#[derive(Debug, Clone, Copy)]
struct Palette {
    enabled: bool,
}

impl Palette {
    fn resolve(choice: ColorChoice) -> Self {
        let enabled = match choice {
            ColorChoice::Always => true,
            ColorChoice::Never => false,
            ColorChoice::Auto => {
                if std::env::var_os("NO_COLOR").is_some() {
                    false
                } else if std::env::var("CLICOLOR_FORCE").is_ok_and(|v| v != "0" && !v.is_empty()) {
                    true
                } else {
                    std::io::stdout().is_terminal()
                }
            }
        };
        Self { enabled }
    }

    fn paint(&self, code: &str, text: &str) -> String {
        if self.enabled {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }

    fn bold(&self, text: &str) -> String {
        self.paint("1", text)
    }

    fn dim(&self, text: &str) -> String {
        self.paint("2", text)
    }

    fn accent(&self, text: &str) -> String {
        self.paint("36", text)
    }

    fn green(&self, text: &str) -> String {
        self.paint("32", text)
    }

    fn yellow(&self, text: &str) -> String {
        self.paint("33", text)
    }

    fn red(&self, text: &str) -> String {
        self.paint("31", text)
    }
}

pub fn render(report: &AuditReport, opts: RenderOptions) -> String {
    match opts.format {
        OutputFormat::Json => {
            let body = serde_json::to_string_pretty(report)
                .unwrap_or_else(|e| format!("{{\"error\":\"{e}\"}}"));
            format!("{body}\n")
        }
        OutputFormat::Markdown => render_markdown(report, opts.top, opts.filtered),
        OutputFormat::Table => {
            let palette = Palette::resolve(opts.color);
            if opts.quiet {
                render_quiet(report, palette)
            } else {
                render_table(report, opts, palette)
            }
        }
    }
}

fn render_quiet(report: &AuditReport, palette: Palette) -> String {
    let s = &report.summary;
    let base = format!(
        "ctxdu: {} tok (startup: {}, files: {}, mcp: {})",
        format_num(s.counted_tokens),
        format_num(s.startup_tokens),
        s.file_count,
        s.mcp_server_count
    );
    if let Some(limit) = s.budget {
        let tag = if s.budget_exceeded {
            palette.red("FAIL")
        } else {
            palette.green("PASS")
        };
        format!(
            "{base} [{tag} {}/{}]\n",
            format_num(s.counted_tokens),
            format_num(limit)
        )
    } else {
        format!("{base}\n")
    }
}

fn render_table(report: &AuditReport, opts: RenderOptions, palette: Palette) -> String {
    let mut out = String::new();
    let rule_char = if opts.ascii { "-" } else { "─" };
    let rule = rule_char.repeat(76);
    let s = &report.summary;

    out.push_str(&format!(
        "{} {}  {}\n",
        palette.bold("ctxdu"),
        palette.dim(env!("CARGO_PKG_VERSION")),
        palette.dim(&format!(
            "{}  (tokenizer: {}, window: {})",
            report.target,
            report.tokenizer,
            format_num(s.window_tokens)
        ))
    ));
    out.push_str(&format!("{}\n", palette.dim(&rule)));

    if report.items.is_empty() && report.mcp_servers.is_empty() && report.parse_issues.is_empty() {
        if opts.filtered {
            out.push_str(&format!(
                "No context files matched the active filter in {}.\nRemove --category or --only-always-loaded to inspect all discovered files.\n",
                report.target
            ));
        } else {
            out.push_str(&format!(
                "No AI agent rules, skills, or MCP configs found in {}.\nRun with --include-global to inspect user-level configs, or add extra_files in .ctxdu.toml.\n",
                report.target
            ));
        }
        return out;
    }

    let startup_detail = if s.mcp_server_count > 0 && s.mcp_probed_or_cached_count == 0 {
        format!(
            "always-loaded: {}, mcp schemas: not probed",
            format_num(s.always_loaded_tokens)
        )
    } else {
        format!(
            "always-loaded: {}, mcp schemas: {}",
            format_num(s.always_loaded_tokens),
            format_num(s.mcp_schema_tokens)
        )
    };

    out.push_str(&format!(
        "{:<18} {} tok  {:>6.1}%  {}\n",
        "Startup overhead",
        palette.bold(&format!("{:>10}", format_num(s.startup_tokens))),
        s.startup_window_pct,
        palette.dim(&format!("({startup_detail})"))
    ));

    if !s.only_always_loaded {
        out.push_str(&format!(
            "{:<18} {:>10} tok  {:>6.1}%\n",
            "On-demand files",
            format_num(s.on_demand_tokens),
            percentage(s.on_demand_tokens, s.window_tokens)
        ));
    }

    out.push_str(&format!(
        "{:<18} {} tok  {:>6.1}%  {}\n",
        "Total counted",
        palette.bold(&format!("{:>10}", format_num(s.counted_tokens))),
        s.counted_window_pct,
        palette.dim(&format!(
            "of {} reference window",
            format_num(s.window_tokens)
        ))
    ));

    if let Some(limit) = s.budget {
        let ratio_bar = render_bar(s.counted_tokens, limit, 20, opts.ascii);
        if s.budget_exceeded {
            let over = s.counted_tokens - limit;
            out.push_str(&format!(
                "{:<18} {}  {} / {} tok  {}  (+{} over)\n",
                "Budget",
                palette.red("FAIL"),
                format_num(s.counted_tokens),
                format_num(limit),
                palette.red(&ratio_bar),
                format_num(over)
            ));
        } else {
            let left = limit - s.counted_tokens;
            out.push_str(&format!(
                "{:<18} {}  {} / {} tok  {}  ({} left)\n",
                "Budget",
                palette.green("PASS"),
                format_num(s.counted_tokens),
                format_num(limit),
                palette.accent(&ratio_bar),
                format_num(left)
            ));
        }
    }

    if !report.items.is_empty() {
        out.push('\n');
        out.push_str(&format!("{}\n", palette.bold("Context files")));
        out.push_str(&format!(
            "{}\n",
            palette.dim(&format!(
                "{:>9}  {:>6}  {:<14}  {:<9}  {:<8}  {}",
                "TOKENS", "SHARE", "PROPORTION", "MODE", "KIND", "PATH"
            ))
        ));

        let max_tokens = report
            .items
            .iter()
            .map(|i| i.tokens)
            .max()
            .unwrap_or(1)
            .max(1);
        let limit = row_limit(report.items.len(), opts.top);

        for item in &report.items[..limit] {
            let share = percentage(item.tokens, s.counted_tokens);
            let raw_bar = render_bar(item.tokens, max_tokens, 14, opts.ascii);
            let styled_bar = match item.load_mode {
                LoadMode::Always => palette.accent(&raw_bar),
                LoadMode::OnDemand => palette.dim(&raw_bar),
            };
            let mode_str = format!("{:<9}", item.load_mode.to_string());
            let styled_mode = match item.load_mode {
                LoadMode::Always => mode_str,
                LoadMode::OnDemand => palette.dim(&mode_str),
            };
            let path = truncate_middle(&item.display_path, 48);
            out.push_str(&format!(
                "{:>9}  {:>5.1}%  {}  {}  {:<8}  {}\n",
                format_num(item.tokens),
                share,
                styled_bar,
                styled_mode,
                item.category,
                path
            ));
        }

        if report.items.len() > limit {
            out.push_str(&format!(
                "{}\n",
                palette.dim(&format!(
                    "... and {} more file(s) (pass --top 0 to show all)",
                    report.items.len() - limit
                ))
            ));
        }
    } else if opts.filtered {
        out.push('\n');
        out.push_str(&format!("{}\n", palette.bold("Context files")));
        out.push_str(&format!(
            "{}\n",
            palette.dim("No context files matched the active filter. Remove --category or --only-always-loaded to inspect all files.")
        ));
    }

    if !report.mcp_servers.is_empty() {
        out.push('\n');
        out.push_str(&format!("{}\n", palette.bold("MCP servers")));
        out.push_str(&format!(
            "{}\n",
            palette.dim(&format!(
                "{:>9}  {:>5}  {:<9}  {:<9}  {:<18}  {}",
                "TOKENS", "TOOLS", "STATUS", "TRANSPORT", "SERVER", "CONFIG"
            ))
        ));

        let limit = row_limit(report.mcp_servers.len(), opts.top);
        for server in &report.mcp_servers[..limit] {
            let tok_cell = match server.schema_source {
                SchemaSource::Probed | SchemaSource::Cached => {
                    format!("{:>9}", format_num(server.schema_tokens))
                }
                SchemaSource::Unprobed | SchemaSource::Failed => format!("{:>9}", "-"),
            };
            let tools_cell = match server.schema_source {
                SchemaSource::Probed | SchemaSource::Cached => format!("{:>5}", server.tool_count),
                SchemaSource::Unprobed | SchemaSource::Failed => format!("{:>5}", "-"),
            };
            let status_raw = format!("{:<9}", server.schema_source.to_string());
            let status_cell = match server.schema_source {
                SchemaSource::Probed | SchemaSource::Cached => palette.accent(&status_raw),
                SchemaSource::Unprobed => palette.dim(&status_raw),
                SchemaSource::Failed => palette.red(&status_raw),
            };
            let name = truncate_end(&server.name, 18);
            let cfg = truncate_middle(&server.source_config, 36);
            out.push_str(&format!(
                "{tok_cell}  {tools_cell}  {status_cell}  {:<9}  {:<18}  {}\n",
                server.transport, name, cfg
            ));
        }

        if report.mcp_servers.len() > limit {
            out.push_str(&format!(
                "{}\n",
                palette.dim(&format!(
                    "... and {} more server(s) (pass --top 0 to show all)",
                    report.mcp_servers.len() - limit
                ))
            ));
        }

        let mut seen_tools = std::collections::BTreeSet::new();
        let mut all_tools: Vec<(&str, &str, usize)> = report
            .mcp_servers
            .iter()
            .flat_map(|srv| {
                srv.tools
                    .iter()
                    .map(move |t| (srv.name.as_str(), t.name.as_str(), t.tokens))
            })
            .filter(|(srv, tool, tokens)| {
                seen_tools.insert((srv.to_ascii_lowercase(), (*tool).to_string(), *tokens))
            })
            .collect();
        all_tools.sort_by(|a, b| {
            b.2.cmp(&a.2)
                .then_with(|| a.0.cmp(b.0))
                .then_with(|| a.1.cmp(b.1))
        });

        if !all_tools.is_empty() {
            let tool_limit = if opts.top == 0 {
                all_tools.len()
            } else {
                all_tools.len().min(opts.top.min(10))
            };
            let max_tool = all_tools[0].2.max(1);
            out.push('\n');
            out.push_str(&format!("{}\n", palette.bold("Heaviest MCP tools")));
            out.push_str(&format!(
                "{}\n",
                palette.dim(&format!(
                    "{:>9}  {:<14}  {}",
                    "TOKENS", "PROPORTION", "TOOL"
                ))
            ));
            for (srv, tool, tokens) in &all_tools[..tool_limit] {
                let bar = palette.accent(&render_bar(*tokens, max_tool, 14, opts.ascii));
                out.push_str(&format!(
                    "{:>9}  {}  {srv}/{tool}\n",
                    format_num(*tokens),
                    bar
                ));
            }
            if all_tools.len() > tool_limit {
                out.push_str(&format!(
                    "{}\n",
                    palette.dim(&format!(
                        "... and {} more tool(s) (pass --top 0 to show all)",
                        all_tools.len() - tool_limit
                    ))
                ));
            }
        }
    }

    if !report.findings.is_empty() {
        out.push('\n');
        out.push_str(&format!("{}\n", palette.bold("Findings")));
        for finding in &report.findings {
            let tag = match finding.severity {
                Severity::Error => palette.red("[error]"),
                Severity::Warning => palette.yellow("[warn] "),
                Severity::Info => palette.dim("[info] "),
            };
            out.push_str(&format!("{tag} {}\n", finding.message));
            out.push_str(&format!(
                "        {}\n",
                palette.dim(&format!("hint: {}", finding.hint))
            ));
        }
    }

    out.push('\n');
    out.push_str(&format!(
        "{}\n",
        palette.dim(&format!(
            "Scanned {} file(s) and {} MCP server(s) in {} ms.",
            s.file_count, s.mcp_server_count, report.elapsed_ms
        ))
    ));
    out
}

fn render_markdown(report: &AuditReport, top: usize, filtered: bool) -> String {
    let mut out = String::new();
    let s = &report.summary;

    out.push_str(&format!("## ctxdu report: `{}`\n\n", report.target));
    out.push_str(&format!(
        "Tokenizer: `{}` | Reference window: `{}`\n\n",
        report.tokenizer,
        format_num(s.window_tokens)
    ));

    if report.items.is_empty() && report.mcp_servers.is_empty() && report.parse_issues.is_empty() {
        if filtered {
            out.push_str("No context files matched the active filter.\n");
        } else {
            out.push_str("No AI agent rules, skills, or MCP configs found.\n");
        }
        return out;
    }

    out.push_str("| Metric | Tokens | Window share |\n");
    out.push_str("| --- | ---: | ---: |\n");
    out.push_str(&format!(
        "| Always-loaded files | {} | {:.1}% |\n",
        format_num(s.always_loaded_tokens),
        percentage(s.always_loaded_tokens, s.window_tokens)
    ));
    out.push_str(&format!(
        "| MCP tool schemas | {} | {:.1}% |\n",
        format_num(s.mcp_schema_tokens),
        percentage(s.mcp_schema_tokens, s.window_tokens)
    ));
    out.push_str(&format!(
        "| Startup overhead | **{}** | **{:.1}%** |\n",
        format_num(s.startup_tokens),
        s.startup_window_pct
    ));
    if !s.only_always_loaded {
        out.push_str(&format!(
            "| On-demand files | {} | {:.1}% |\n",
            format_num(s.on_demand_tokens),
            percentage(s.on_demand_tokens, s.window_tokens)
        ));
    }
    out.push_str(&format!(
        "| Total counted | **{}** | **{:.1}%** |\n",
        format_num(s.counted_tokens),
        s.counted_window_pct
    ));

    if let Some(limit) = s.budget {
        let status = if s.budget_exceeded { "FAIL" } else { "PASS" };
        out.push_str(&format!(
            "\nBudget: **{status}** ({} / {} tokens)\n",
            format_num(s.counted_tokens),
            format_num(limit)
        ));
    }

    if !report.items.is_empty() {
        out.push_str("\n### Context files\n\n");
        out.push_str("| Tokens | Share | Mode | Kind | Path |\n");
        out.push_str("| ---: | ---: | --- | --- | --- |\n");
        let limit = row_limit(report.items.len(), top);
        for item in &report.items[..limit] {
            out.push_str(&format!(
                "| {} | {:.1}% | {} | {} | `{}` |\n",
                format_num(item.tokens),
                percentage(item.tokens, s.counted_tokens),
                item.load_mode,
                item.category,
                escape_md(&item.display_path)
            ));
        }
    }

    if !report.mcp_servers.is_empty() {
        out.push_str("\n### MCP servers\n\n");
        out.push_str("| Tokens | Tools | Status | Transport | Server | Config |\n");
        out.push_str("| ---: | ---: | --- | --- | --- | --- |\n");
        let limit = row_limit(report.mcp_servers.len(), top);
        for srv in &report.mcp_servers[..limit] {
            let (tok_cell, tools_cell) = match srv.schema_source {
                SchemaSource::Probed | SchemaSource::Cached => {
                    (format_num(srv.schema_tokens), srv.tool_count.to_string())
                }
                SchemaSource::Unprobed | SchemaSource::Failed => ("-".to_string(), "-".to_string()),
            };
            out.push_str(&format!(
                "| {tok_cell} | {tools_cell} | {} | {} | `{}` | `{}` |\n",
                srv.schema_source,
                srv.transport,
                escape_md(&srv.name),
                escape_md(&srv.source_config)
            ));
        }
    }

    if !report.findings.is_empty() {
        out.push_str("\n### Findings\n\n");
        for f in &report.findings {
            out.push_str(&format!(
                "- `[{}]` {} ({})\n",
                f.severity, f.message, f.hint
            ));
        }
    }

    out
}

fn render_bar(value: usize, max: usize, width: usize, ascii: bool) -> String {
    let fill_ch = if ascii { '#' } else { '█' };
    let empty_ch = if ascii { '-' } else { '░' };
    if max == 0 || value == 0 {
        return std::iter::repeat_n(empty_ch, width).collect();
    }
    let ratio = (value as f64 / max as f64).min(1.0);
    let filled = ((ratio * width as f64).round() as usize).clamp(1, width);
    let mut s = String::with_capacity(width * fill_ch.len_utf8());
    for _ in 0..filled {
        s.push(fill_ch);
    }
    for _ in filled..width {
        s.push(empty_ch);
    }
    s
}

fn row_limit(len: usize, top: usize) -> usize {
    if top == 0 { len } else { len.min(top) }
}

fn truncate_end(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars || max_chars < 4 {
        return text.to_string();
    }
    let keep: String = text.chars().take(max_chars - 3).collect();
    format!("{keep}...")
}

fn truncate_middle(text: &str, max_chars: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars || max_chars < 7 {
        return text.to_string();
    }
    let left_len = (max_chars - 3) / 2;
    let right_len = max_chars - 3 - left_len;
    let left: String = chars[..left_len].iter().collect();
    let right: String = chars[chars.len() - right_len..].iter().collect();
    format!("{left}...{right}")
}

fn escape_md(text: &str) -> String {
    text.replace('|', "\\|").replace('`', "\\`")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_long_paths_keeping_edges() {
        assert_eq!(truncate_middle("AGENTS.md", 20), "AGENTS.md");
        let short = truncate_middle("packages/backend/services/auth/AGENTS.md", 24);
        assert_eq!(short.chars().count(), 24);
        assert!(short.starts_with("packages/b"));
        assert!(short.ends_with("AGENTS.md"));
    }

    #[test]
    fn renders_ascii_bars() {
        assert_eq!(render_bar(0, 100, 10, true), "----------");
        assert_eq!(render_bar(50, 100, 10, true), "#####-----");
        assert_eq!(render_bar(150, 100, 10, true), "##########");
    }
}
