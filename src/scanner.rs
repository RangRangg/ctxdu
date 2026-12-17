use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use globset::{Glob, GlobSet, GlobSetBuilder};
use ignore::WalkBuilder;

use crate::model::{Category, ContextItem, LoadMode, ParseIssue, Scope};
use crate::tokenizer::{Tokenizer, fnv1a_64, normalize_text};

const SKIP_DIRS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    "node_modules",
    "target",
    "dist",
    "build",
    "out",
    ".next",
    ".nuxt",
    ".venv",
    "venv",
    "__pycache__",
    "vendor",
];

const MAX_READ_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct ScanOptions {
    pub include_project: bool,
    pub include_global: bool,
    pub no_ignore: bool,
    pub ignore_globs: Vec<String>,
    pub extra_files: Vec<String>,
}

#[derive(Debug, Default)]
pub struct ScanOutput {
    pub items: Vec<ContextItem>,
    pub mcp_configs: Vec<(PathBuf, Scope)>,
    pub cached_schema_dirs: Vec<(PathBuf, Scope)>,
    pub parse_issues: Vec<ParseIssue>,
}

#[derive(Debug, Clone, Copy)]
struct FileClass {
    category: Category,
    load_mode: LoadMode,
    source_tool: &'static str,
    check_frontmatter: FrontmatterKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FrontmatterKind {
    None,
    CursorRule,
    ClaudeRule,
    CopilotInstruction,
}

pub fn scan(project_root: &Path, opts: &ScanOptions, tokenizer: Tokenizer) -> Result<ScanOutput> {
    let ignore_set = build_glob_set(&opts.ignore_globs)?;
    let mut output = ScanOutput::default();
    let mut seen_files: BTreeSet<PathBuf> = BTreeSet::new();
    let mut seen_mcp: BTreeSet<PathBuf> = BTreeSet::new();

    if opts.include_project {
        scan_project(
            project_root,
            opts,
            &ignore_set,
            tokenizer,
            &mut seen_files,
            &mut seen_mcp,
            &mut output,
        );
    }

    if opts.include_global {
        scan_global(
            &ignore_set,
            tokenizer,
            &mut seen_files,
            &mut seen_mcp,
            &mut output,
        );
    }

    Ok(output)
}

fn build_glob_set(patterns: &[String]) -> Result<GlobSet> {
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        let glob = Glob::new(pattern)
            .with_context(|| format!("invalid ignore glob pattern: {pattern}"))?;
        builder.add(glob);
    }
    Ok(builder.build()?)
}

fn scan_project(
    project_root: &Path,
    opts: &ScanOptions,
    ignore_set: &GlobSet,
    tokenizer: Tokenizer,
    seen_files: &mut BTreeSet<PathBuf>,
    seen_mcp: &mut BTreeSet<PathBuf>,
    output: &mut ScanOutput,
) {
    let mut walker = WalkBuilder::new(project_root);
    // Agent configs live inside hidden directories such as .claude and .cursor.
    walker
        .hidden(false)
        .git_ignore(!opts.no_ignore)
        .git_exclude(!opts.no_ignore)
        .git_global(false)
        .require_git(false)
        .filter_entry(|entry| {
            if entry.depth() == 0 {
                return true;
            }
            if entry.file_type().is_some_and(|ft| ft.is_dir()) {
                let name = entry.file_name().to_string_lossy();
                return !SKIP_DIRS.iter().any(|skip| *skip == name.as_ref());
            }
            true
        });

    for entry in walker.build() {
        let Ok(entry) = entry else {
            continue;
        };
        if !entry.file_type().is_some_and(|ft| ft.is_file()) {
            continue;
        }
        let path = entry.path();
        let Ok(rel) = path.strip_prefix(project_root) else {
            continue;
        };
        let rel_posix = to_posix(rel);
        if ignore_set.is_match(&rel_posix) {
            continue;
        }

        if is_project_mcp_config(&rel_posix) {
            record_mcp_config(path, Scope::Project, seen_mcp, &mut output.mcp_configs);
            continue;
        }

        if let Some(class) = classify_project_file(&rel_posix, entry.depth()) {
            record_context_file(
                path,
                &rel_posix,
                Scope::Project,
                class,
                tokenizer,
                seen_files,
                output,
            );
        }
    }

    for extra in &opts.extra_files {
        let candidate = project_root.join(extra);
        let display = to_posix(Path::new(extra));
        if !candidate.is_file() {
            output.parse_issues.push(ParseIssue {
                path: display,
                message: "extra_files entry not found or is not a regular file".to_string(),
            });
            continue;
        }
        let class = FileClass {
            category: Category::Docs,
            load_mode: LoadMode::Always,
            source_tool: "custom",
            check_frontmatter: FrontmatterKind::None,
        };
        record_context_file(
            &candidate,
            &display,
            Scope::Project,
            class,
            tokenizer,
            seen_files,
            output,
        );
    }
}

fn scan_global(
    ignore_set: &GlobSet,
    tokenizer: Tokenizer,
    seen_files: &mut BTreeSet<PathBuf>,
    seen_mcp: &mut BTreeSet<PathBuf>,
    output: &mut ScanOutput,
) {
    let Some(home) = dirs::home_dir() else {
        return;
    };

    let global_files: &[(&str, Category, LoadMode, &str)] = &[
        (
            ".claude/CLAUDE.md",
            Category::Rules,
            LoadMode::Always,
            "claude",
        ),
        (
            ".codex/AGENTS.md",
            Category::Rules,
            LoadMode::Always,
            "codex",
        ),
        (
            ".gemini/GEMINI.md",
            Category::Rules,
            LoadMode::Always,
            "gemini",
        ),
        (
            ".gemini/AGENTS.md",
            Category::Rules,
            LoadMode::Always,
            "gemini",
        ),
        (".cursorrules", Category::Rules, LoadMode::Always, "cursor"),
    ];

    for &(rel, category, load_mode, source_tool) in global_files {
        let path = home.join(rel);
        if path.is_file() && !ignore_set.is_match(rel) {
            let class = FileClass {
                category,
                load_mode,
                source_tool,
                check_frontmatter: FrontmatterKind::None,
            };
            record_context_file(
                &path,
                &format!("~/{rel}"),
                Scope::Global,
                class,
                tokenizer,
                seen_files,
                output,
            );
        }
    }

    let global_dirs: &[(&str, &str)] = &[
        (".claude/rules", "claude"),
        (".claude/skills", "claude"),
        (".claude/commands", "claude"),
        (".claude/agents", "claude"),
        (".cursor/rules", "cursor"),
        (".codex/skills", "codex"),
        (".gemini/skills", "gemini"),
        (".gemini/config/skills", "gemini"),
        (".gemini/config/rules", "gemini"),
        (".agents/skills", "agents"),
    ];

    for &(rel_dir, source_tool) in global_dirs {
        let dir = home.join(rel_dir);
        if !dir.is_dir() {
            continue;
        }
        walk_global_dir(
            &home,
            &dir,
            rel_dir,
            source_tool,
            ignore_set,
            tokenizer,
            seen_files,
            output,
        );
    }

    let global_mcp_rel: &[&str] = &[
        ".claude.json",
        ".claude/settings.json",
        ".cursor/mcp.json",
        ".codex/config.toml",
        ".gemini/settings.json",
        ".gemini/antigravity/mcp_config.json",
    ];
    for &rel in global_mcp_rel {
        let path = home.join(rel);
        if path.is_file() && !ignore_set.is_match(rel) {
            record_mcp_config(&path, Scope::Global, seen_mcp, &mut output.mcp_configs);
        }
    }

    if let Some(cfg_dir) = dirs::config_dir() {
        let platform_configs = [
            cfg_dir.join("Claude").join("claude_desktop_config.json"),
            cfg_dir.join("Code").join("User").join("mcp.json"),
            cfg_dir.join("opencode").join("opencode.json"),
        ];
        for path in platform_configs {
            if path.is_file() {
                record_mcp_config(&path, Scope::Global, seen_mcp, &mut output.mcp_configs);
            }
        }
    }

    let cached_antigravity_mcp = home.join(".gemini/antigravity/mcp");
    if cached_antigravity_mcp.is_dir() {
        output
            .cached_schema_dirs
            .push((cached_antigravity_mcp, Scope::Global));
    }
}

#[allow(clippy::too_many_arguments)]
fn walk_global_dir(
    home: &Path,
    dir: &Path,
    rel_dir: &str,
    source_tool: &'static str,
    ignore_set: &GlobSet,
    tokenizer: Tokenizer,
    seen_files: &mut BTreeSet<PathBuf>,
    output: &mut ScanOutput,
) {
    let mut walker = WalkBuilder::new(dir);
    walker
        .hidden(false)
        .git_ignore(false)
        .git_exclude(false)
        .git_global(false);

    for entry in walker.build().flatten() {
        if !entry.file_type().is_some_and(|ft| ft.is_file()) {
            continue;
        }
        let path = entry.path();
        let Ok(rel) = path.strip_prefix(home) else {
            continue;
        };
        let rel_posix = to_posix(rel);
        if ignore_set.is_match(&rel_posix) {
            continue;
        }
        let ext = extension_lower(path);
        let name = file_name_lower(path);

        let class = if rel_dir.ends_with("skills") && name == "skill.md" {
            Some(FileClass {
                category: Category::Skills,
                load_mode: LoadMode::OnDemand,
                source_tool,
                check_frontmatter: FrontmatterKind::None,
            })
        } else if rel_dir.ends_with("rules") && matches!(ext.as_str(), "md" | "mdc") {
            let fm = match source_tool {
                "cursor" => FrontmatterKind::CursorRule,
                "claude" => FrontmatterKind::ClaudeRule,
                _ => FrontmatterKind::None,
            };
            Some(FileClass {
                category: Category::Rules,
                load_mode: LoadMode::Always,
                source_tool,
                check_frontmatter: fm,
            })
        } else if rel_dir.ends_with("commands") && ext == "md" {
            Some(FileClass {
                category: Category::Commands,
                load_mode: LoadMode::OnDemand,
                source_tool,
                check_frontmatter: FrontmatterKind::None,
            })
        } else if rel_dir.ends_with("agents") && ext == "md" {
            Some(FileClass {
                category: Category::Agents,
                load_mode: LoadMode::OnDemand,
                source_tool,
                check_frontmatter: FrontmatterKind::None,
            })
        } else {
            None
        };

        if let Some(class) = class {
            record_context_file(
                path,
                &format!("~/{rel_posix}"),
                Scope::Global,
                class,
                tokenizer,
                seen_files,
                output,
            );
        }
    }
}

fn is_project_mcp_config(rel_posix: &str) -> bool {
    matches!(
        rel_posix,
        ".mcp.json"
            | "mcp.json"
            | ".cursor/mcp.json"
            | ".vscode/mcp.json"
            | ".claude/settings.json"
            | ".claude/settings.local.json"
            | ".gemini/settings.json"
            | ".codex/config.toml"
            | "opencode.json"
    )
}

fn classify_project_file(rel_posix: &str, depth: usize) -> Option<FileClass> {
    let lower = rel_posix.to_ascii_lowercase();
    let file_name = lower.rsplit('/').next().unwrap_or(&lower);

    if matches!(
        file_name,
        "agents.md"
            | "agents.override.md"
            | "claude.md"
            | "claude.local.md"
            | "gemini.md"
            | "gemini.local.md"
    ) {
        let source_tool = if file_name.starts_with("claude") {
            "claude"
        } else if file_name.starts_with("gemini") {
            "gemini"
        } else {
            "agents"
        };
        // Subtree instruction files are loaded when agents work inside that directory.
        let load_mode = if depth == 1
            || matches!(
                lower.as_str(),
                ".claude/claude.md" | ".gemini/gemini.md" | ".codex/agents.md"
            ) {
            LoadMode::Always
        } else {
            LoadMode::OnDemand
        };
        return Some(FileClass {
            category: Category::Rules,
            load_mode,
            source_tool,
            check_frontmatter: FrontmatterKind::None,
        });
    }

    if depth == 1 {
        match file_name {
            ".cursorrules" => {
                return Some(rule("cursor", LoadMode::Always, FrontmatterKind::None));
            }
            ".windsurfrules" => {
                return Some(rule("windsurf", LoadMode::Always, FrontmatterKind::None));
            }
            ".clinerules" => return Some(rule("cline", LoadMode::Always, FrontmatterKind::None)),
            ".roorules" => return Some(rule("roo", LoadMode::Always, FrontmatterKind::None)),
            "copilot.md" => return Some(rule("copilot", LoadMode::Always, FrontmatterKind::None)),
            "conventions.md" => {
                return Some(rule("agents", LoadMode::Always, FrontmatterKind::None));
            }
            "llms.txt" | "llms-full.txt" => {
                return Some(FileClass {
                    category: Category::Docs,
                    load_mode: LoadMode::OnDemand,
                    source_tool: "llms-txt",
                    check_frontmatter: FrontmatterKind::None,
                });
            }
            _ => {}
        }
    }

    if lower == ".github/copilot-instructions.md" {
        return Some(rule("copilot", LoadMode::Always, FrontmatterKind::None));
    }
    if lower.starts_with(".github/instructions/") && lower.ends_with(".instructions.md") {
        return Some(rule(
            "copilot",
            LoadMode::Always,
            FrontmatterKind::CopilotInstruction,
        ));
    }
    if lower.starts_with(".cursor/rules/") && (lower.ends_with(".md") || lower.ends_with(".mdc")) {
        return Some(rule(
            "cursor",
            LoadMode::Always,
            FrontmatterKind::CursorRule,
        ));
    }
    if lower.starts_with(".claude/rules/") && lower.ends_with(".md") {
        return Some(rule(
            "claude",
            LoadMode::Always,
            FrontmatterKind::ClaudeRule,
        ));
    }
    if lower.starts_with(".windsurf/rules/") && lower.ends_with(".md") {
        return Some(rule("windsurf", LoadMode::Always, FrontmatterKind::None));
    }
    if lower.starts_with(".clinerules/") && lower.ends_with(".md") {
        return Some(rule("cline", LoadMode::Always, FrontmatterKind::None));
    }
    if lower.starts_with(".roo/rules") && lower.ends_with(".md") {
        return Some(rule("roo", LoadMode::Always, FrontmatterKind::None));
    }
    if lower.starts_with(".agent/rules/") && lower.ends_with(".md") {
        return Some(rule("agent", LoadMode::Always, FrontmatterKind::None));
    }

    if file_name == "skill.md"
        && (lower.starts_with(".claude/skills/")
            || lower.starts_with(".agents/skills/")
            || lower.starts_with(".agent/skills/")
            || lower.starts_with(".gemini/skills/")
            || lower.starts_with(".codex/skills/")
            || lower.starts_with(".cursor/skills/")
            || lower.starts_with("skills/"))
    {
        let source_tool = tool_from_prefix(&lower);
        return Some(FileClass {
            category: Category::Skills,
            load_mode: LoadMode::OnDemand,
            source_tool,
            check_frontmatter: FrontmatterKind::None,
        });
    }

    if (lower.starts_with(".claude/commands/")
        || lower.starts_with(".windsurf/workflows/")
        || lower.starts_with(".agent/workflows/")
        || lower.starts_with(".agents/workflows/")
        || lower.starts_with(".github/prompts/"))
        && lower.ends_with(".md")
    {
        return Some(FileClass {
            category: Category::Commands,
            load_mode: LoadMode::OnDemand,
            source_tool: tool_from_prefix(&lower),
            check_frontmatter: FrontmatterKind::None,
        });
    }

    if (lower.starts_with(".claude/agents/") || lower.starts_with(".github/agents/"))
        && lower.ends_with(".md")
    {
        return Some(FileClass {
            category: Category::Agents,
            load_mode: LoadMode::OnDemand,
            source_tool: tool_from_prefix(&lower),
            check_frontmatter: FrontmatterKind::None,
        });
    }

    None
}

fn rule(source_tool: &'static str, load_mode: LoadMode, fm: FrontmatterKind) -> FileClass {
    FileClass {
        category: Category::Rules,
        load_mode,
        source_tool,
        check_frontmatter: fm,
    }
}

fn tool_from_prefix(lower: &str) -> &'static str {
    if lower.starts_with(".claude/") {
        "claude"
    } else if lower.starts_with(".cursor/") {
        "cursor"
    } else if lower.starts_with(".windsurf/") {
        "windsurf"
    } else if lower.starts_with(".gemini/") {
        "gemini"
    } else if lower.starts_with(".codex/") {
        "codex"
    } else if lower.starts_with(".github/") {
        "copilot"
    } else {
        "agents"
    }
}

fn record_mcp_config(
    path: &Path,
    scope: Scope,
    seen: &mut BTreeSet<PathBuf>,
    out: &mut Vec<(PathBuf, Scope)>,
) {
    let key = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if seen.insert(key) {
        out.push((path.to_path_buf(), scope));
    }
}

fn record_context_file(
    path: &Path,
    display_path: &str,
    scope: Scope,
    class: FileClass,
    tokenizer: Tokenizer,
    seen: &mut BTreeSet<PathBuf>,
    output: &mut ScanOutput,
) {
    let key = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if !seen.insert(key) {
        return;
    }

    let meta = match fs::metadata(path) {
        Ok(m) => m,
        Err(err) => {
            output.parse_issues.push(ParseIssue {
                path: display_path.to_string(),
                message: format!("unable to stat file: {err}"),
            });
            return;
        }
    };

    if meta.len() > MAX_READ_BYTES {
        output.parse_issues.push(ParseIssue {
            path: display_path.to_string(),
            message: format!(
                "skipped file larger than {} MiB",
                MAX_READ_BYTES / (1024 * 1024)
            ),
        });
        return;
    }

    let content = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) => {
            output.parse_issues.push(ParseIssue {
                path: display_path.to_string(),
                message: format!("unable to read UTF-8 text: {err}"),
            });
            return;
        }
    };

    let load_mode = resolve_load_mode(class, &content);
    let tokens = tokenizer.count(&content);
    let lines = if content.is_empty() {
        0
    } else {
        content.lines().count()
    };
    let normalized_content = normalize_text(&content);
    let normalized_hash = fnv1a_64(normalized_content.as_bytes());

    output.items.push(ContextItem {
        path: to_posix(path),
        display_path: display_path.to_string(),
        category: class.category,
        load_mode,
        scope,
        source_tool: class.source_tool.to_string(),
        bytes: meta.len(),
        lines,
        tokens,
        normalized_hash,
        normalized_content,
    });
}

fn resolve_load_mode(class: FileClass, content: &str) -> LoadMode {
    let Some(fm) = extract_frontmatter(content) else {
        return class.load_mode;
    };

    match class.check_frontmatter {
        FrontmatterKind::None => class.load_mode,
        FrontmatterKind::CursorRule => {
            if let Some(val) = frontmatter_value(fm, "alwaysApply") {
                return if val.eq_ignore_ascii_case("true") {
                    LoadMode::Always
                } else {
                    LoadMode::OnDemand
                };
            }
            let has_globs = frontmatter_value(fm, "globs").is_some_and(|v| !v.is_empty());
            let has_desc = frontmatter_value(fm, "description").is_some_and(|v| !v.is_empty());
            if has_globs || has_desc {
                LoadMode::OnDemand
            } else {
                LoadMode::Always
            }
        }
        FrontmatterKind::ClaudeRule => {
            if frontmatter_has_key(fm, "paths") || frontmatter_has_key(fm, "globs") {
                LoadMode::OnDemand
            } else {
                LoadMode::Always
            }
        }
        FrontmatterKind::CopilotInstruction => match frontmatter_value(fm, "applyTo") {
            Some(v) if v != "**" && v != "*" && !v.is_empty() => LoadMode::OnDemand,
            _ => LoadMode::Always,
        },
    }
}

fn extract_frontmatter(content: &str) -> Option<&str> {
    let rest = content
        .strip_prefix("---\r\n")
        .or_else(|| content.strip_prefix("---\n"))?;
    let mut offset = 0usize;
    for line in rest.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed == "---" || trimmed == "..." {
            return Some(&rest[..offset]);
        }
        offset += line.len();
    }
    None
}

fn frontmatter_has_key(fm: &str, key: &str) -> bool {
    fm.lines().any(|line| {
        let trimmed = line.trim_start();
        trimmed
            .strip_prefix(key)
            .is_some_and(|after| after.trim_start().starts_with(':'))
    })
}

fn frontmatter_value<'a>(fm: &'a str, key: &str) -> Option<&'a str> {
    for line in fm.lines() {
        let trimmed = line.trim_start();
        if let Some(after) = trimmed.strip_prefix(key)
            && let Some(val) = after.trim_start().strip_prefix(':')
        {
            let cleaned = val.trim().trim_matches('"').trim_matches('\'');
            return Some(cleaned);
        }
    }
    None
}

pub fn to_posix(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn extension_lower(path: &Path) -> String {
    path.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

fn file_name_lower(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_cursor_frontmatter() {
        let class = rule("cursor", LoadMode::Always, FrontmatterKind::CursorRule);
        assert_eq!(
            resolve_load_mode(
                class,
                "---\nalwaysApply: false\nglobs: \"*.rs\"\n---\nUse Result."
            ),
            LoadMode::OnDemand
        );
        assert_eq!(
            resolve_load_mode(class, "---\nalwaysApply: true\n---\nAlways use Result."),
            LoadMode::Always
        );
        assert_eq!(
            resolve_load_mode(class, "---\nglobs: \"src/**\"\n---\nScoped rule."),
            LoadMode::OnDemand
        );
    }

    #[test]
    fn distinguishes_root_and_nested_agents_md() {
        assert_eq!(
            classify_project_file("AGENTS.md", 1).unwrap().load_mode,
            LoadMode::Always
        );
        assert_eq!(
            classify_project_file("packages/web/AGENTS.md", 3)
                .unwrap()
                .load_mode,
            LoadMode::OnDemand
        );
    }
}
