use std::fs;
use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use clap::Parser;

use ctxdu::analyzer::{build_report, has_warnings_or_errors};
use ctxdu::cli::Cli;
use ctxdu::config::Settings;
use ctxdu::mcp::{apply_cached_schemas, load_mcp_servers, probe_all_stdio};
use ctxdu::model::Scope;
use ctxdu::render::{RenderOptions, render};
use ctxdu::scanner::{ScanOptions, scan, to_posix};
use ctxdu::tokenizer::Tokenizer;

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(err) => {
            let _ = writeln!(io::stderr(), "ctxdu: error: {err:#}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<ExitCode> {
    let started = Instant::now();
    let cli = Cli::parse();

    let project_root = if cli.global_only {
        std::env::current_dir().context("failed to determine current directory")?
    } else {
        if !cli.path.exists() {
            anyhow::bail!("path does not exist: {}", cli.path.display());
        }
        if !cli.path.is_dir() {
            anyhow::bail!("path is not a directory: {}", cli.path.display());
        }
        fs::canonicalize(&cli.path)
            .with_context(|| format!("failed to resolve path: {}", cli.path.display()))?
    };

    let settings = Settings::load(&cli, &project_root)?;
    let tokenizer = Tokenizer::new(settings.tokenizer);

    let scan_opts = ScanOptions {
        include_project: !cli.global_only,
        include_global: cli.include_global || cli.global_only,
        no_ignore: cli.no_ignore,
        ignore_globs: settings.ignore.clone(),
        extra_files: if cli.global_only {
            Vec::new()
        } else {
            settings.extra_files.clone()
        },
    };

    let scan_output = scan(&project_root, &scan_opts, tokenizer)?;
    let mut parse_issues = scan_output.parse_issues;

    let match_project_claude = if cli.global_only {
        None
    } else {
        Some(project_root.as_path())
    };
    let mcp_loaded = load_mcp_servers(
        &scan_output.mcp_configs,
        &project_root,
        match_project_claude,
    );
    parse_issues.extend(mcp_loaded.issues);
    let mut mcp_servers = mcp_loaded.servers;

    let mut schema_dirs: Vec<_> = scan_output
        .cached_schema_dirs
        .into_iter()
        .map(|(p, s)| (p, s, true))
        .collect();
    if let Some(explicit_dir) = &cli.mcp_schemas {
        let scope = if cli.global_only {
            Scope::Global
        } else {
            Scope::Project
        };
        schema_dirs.push((explicit_dir.clone(), scope, true));
    }
    if !schema_dirs.is_empty() {
        apply_cached_schemas(
            &mut mcp_servers,
            &schema_dirs,
            &project_root,
            tokenizer,
            &mut parse_issues,
        );
    }

    if cli.probe_mcp {
        let show_progress = !cli.quiet && io::stderr().is_terminal();
        let timeout = Duration::from_millis(cli.probe_timeout.max(100));
        let mut max_len = 0usize;
        probe_all_stdio(&mut mcp_servers, timeout, tokenizer, |idx, total, name| {
            if show_progress {
                let msg = format!("Probing MCP server {idx}/{total}: {name}...");
                let pad = max_len.saturating_sub(msg.len());
                max_len = max_len.max(msg.len());
                let _ = write!(io::stderr(), "\r{msg}{}", " ".repeat(pad));
                let _ = io::stderr().flush();
            }
        });
        if show_progress && max_len > 0 {
            let _ = write!(io::stderr(), "\r{}\r", " ".repeat(max_len));
            let _ = io::stderr().flush();
        }
    }

    let target_label = if cli.global_only {
        "global".to_string()
    } else {
        let raw = to_posix(&cli.path);
        raw.strip_prefix("//?/").unwrap_or(&raw).to_string()
    };

    let report = build_report(
        target_label,
        scan_output.items,
        mcp_servers,
        parse_issues,
        &settings,
        &cli.category,
        cli.only_always_loaded,
        cli.sort,
        started.elapsed().as_millis(),
    );

    let rendered = render(
        &report,
        RenderOptions {
            format: cli.format,
            top: cli.top,
            color: cli.color,
            ascii: cli.ascii,
            quiet: cli.quiet,
            filtered: !cli.category.is_empty() || cli.only_always_loaded,
        },
    );

    print!("{rendered}");

    let failed = report.summary.budget_exceeded || (cli.strict && has_warnings_or_errors(&report));
    if failed {
        Ok(ExitCode::from(1))
    } else {
        Ok(ExitCode::SUCCESS)
    }
}
