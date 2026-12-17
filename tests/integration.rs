use std::fs;
use std::path::Path;
use std::process::Command;

use serde_json::Value;
use tempfile::tempdir;

fn ctxdu_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_ctxdu"))
}

fn write(root: &Path, rel: &str, content: &str) {
    let full = root.join(rel);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(full, content).unwrap();
}

#[test]
fn empty_directory_exits_zero_with_helpful_message() {
    let dir = tempdir().unwrap();
    let out = ctxdu_bin()
        .args([dir.path().to_str().unwrap(), "--color", "never"])
        .output()
        .unwrap();

    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("No AI agent rules, skills, or MCP configs found"));
}

#[test]
fn nonexistent_directory_exits_two() {
    let dir = tempdir().unwrap();
    let missing = dir.path().join("does-not-exist");
    let out = ctxdu_bin().arg(&missing).output().unwrap();

    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("path does not exist"));
}

#[test]
fn detects_duplicates_secrets_frontmatter_and_malformed_json() {
    let dir = tempdir().unwrap();
    let shared = "Always run cargo test before opening a pull request. Keep public APIs small, typed, and free of panics on untrusted input.";
    write(dir.path(), "AGENTS.md", shared);
    write(dir.path(), "CLAUDE.md", &format!("{shared}\r\n"));
    write(
        dir.path(),
        ".cursor/rules/scoped.mdc",
        "---\nalwaysApply: false\nglobs: \"*.rs\"\n---\nUse Result.",
    );
    write(
        dir.path(),
        ".claude/skills/deploy/SKILL.md",
        "Deploy steps go here.",
    );
    write(
        dir.path(),
        ".mcp.json",
        r#"{
            "mcpServers": {
                "svc": {
                    "command": "echo",
                    "env": {
                        "API_KEY": "synthetic_literal_value_98765",
                        "SAFE_TOKEN": "${SAFE_TOKEN}"
                    }
                }
            }
        }"#,
    );
    write(dir.path(), ".cursor/mcp.json", "{ not valid json");
    write(
        dir.path(),
        ".codex/config.toml",
        "[mcp_servers.svc]\ncommand = \"echo\"\n",
    );

    let out = ctxdu_bin()
        .args([
            dir.path().to_str().unwrap(),
            "--format",
            "json",
            "--tokenizer",
            "estimate",
        ])
        .output()
        .unwrap();

    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(!stdout.contains("synthetic_literal_value_98765"));

    let report: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["summary"]["file_count"], 4);
    assert_eq!(report["summary"]["mcp_server_count"], 2);
    assert!(report["summary"]["always_loaded_tokens"].as_u64().unwrap() > 0);
    assert!(report["summary"]["on_demand_tokens"].as_u64().unwrap() > 0);

    let codes: Vec<&str> = report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["code"].as_str())
        .collect();
    assert!(codes.contains(&"duplicate-file"));
    assert!(codes.contains(&"hardcoded-secret"));
    assert!(codes.contains(&"parse-error"));
    assert!(codes.contains(&"duplicate-mcp-server"));
    assert!(codes.contains(&"mcp-unprobed"));
}

#[test]
fn budget_flag_and_config_file_control_exit_code() {
    let dir = tempdir().unwrap();
    write(dir.path(), "AGENTS.md", &"token ".repeat(200));
    write(
        dir.path(),
        ".ctxdu.toml",
        "budget = 500\ntokenizer = \"estimate\"\n",
    );

    let pass = ctxdu_bin()
        .args([dir.path().to_str().unwrap(), "--quiet", "--color", "never"])
        .output()
        .unwrap();
    assert!(pass.status.success());
    assert!(String::from_utf8_lossy(&pass.stdout).contains("[PASS"));

    let fail = ctxdu_bin()
        .args([
            dir.path().to_str().unwrap(),
            "--budget",
            "10",
            "--quiet",
            "--color",
            "never",
        ])
        .output()
        .unwrap();
    assert_eq!(fail.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&fail.stdout).contains("[FAIL"));
}

#[test]
fn respects_gitignore_ignore_globs_and_extra_files() {
    let dir = tempdir().unwrap();
    write(dir.path(), ".gitignore", "ignored/\n");
    write(dir.path(), "ignored/AGENTS.md", "should be skipped");
    write(dir.path(), "AGENTS.md", "root rules");
    write(dir.path(), "PROMPTS.md", "custom prompt file");
    write(
        dir.path(),
        ".ctxdu.toml",
        "extra_files = [\"PROMPTS.md\"]\nignore = [\"AGENTS.md\"]\n",
    );

    let out = ctxdu_bin()
        .args([
            dir.path().to_str().unwrap(),
            "--format",
            "json",
            "--tokenizer",
            "estimate",
        ])
        .output()
        .unwrap();

    assert!(out.status.success());
    let report: Value = serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).unwrap();
    let paths: Vec<&str> = report["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["display_path"].as_str())
        .collect();
    assert_eq!(paths, vec!["PROMPTS.md"]);
}

#[test]
fn loads_cached_mcp_schemas_and_renders_markdown() {
    let dir = tempdir().unwrap();
    let schemas = dir.path().join("schemas");
    write(dir.path(), "AGENTS.md", "Keep functions short.");
    write(
        dir.path(),
        ".mcp.json",
        r#"{"mcpServers":{"db":{"command":"db-mcp"}}}"#,
    );
    write(
        &schemas,
        "db/query.json",
        r#"{"name":"query","description":"Run read-only SQL.","inputSchema":{"type":"object"}}"#,
    );
    write(
        &schemas,
        "db/instructions.md",
        "Prefer parameterized queries.",
    );

    let out = ctxdu_bin()
        .args([
            dir.path().to_str().unwrap(),
            "--mcp-schemas",
            schemas.to_str().unwrap(),
            "--format",
            "markdown",
            "--tokenizer",
            "estimate",
        ])
        .output()
        .unwrap();

    assert!(out.status.success());
    let md = String::from_utf8_lossy(&out.stdout);
    assert!(md.contains("## ctxdu report:"));
    assert!(md.contains("| `db` |"));
    assert!(md.contains("cached"));
}

#[test]
fn only_always_loaded_excludes_skills() {
    let dir = tempdir().unwrap();
    write(dir.path(), "AGENTS.md", "Always loaded rule.");
    write(
        dir.path(),
        ".claude/skills/ops/SKILL.md",
        "On-demand skill.",
    );

    let out = ctxdu_bin()
        .args([
            dir.path().to_str().unwrap(),
            "--only-always-loaded",
            "--format",
            "json",
            "--tokenizer",
            "estimate",
        ])
        .output()
        .unwrap();

    assert!(out.status.success());
    let report: Value = serde_json::from_str(&String::from_utf8_lossy(&out.stdout)).unwrap();
    assert_eq!(report["summary"]["file_count"], 1);
    assert_eq!(report["summary"]["on_demand_tokens"], 0);
}

#[test]
fn filtered_empty_context_shows_notice_and_deduplicates_top_tools() {
    let dir = tempdir().unwrap();
    let schemas = dir.path().join("schemas");
    write(dir.path(), "AGENTS.md", "Always loaded rule.");
    write(
        dir.path(),
        ".mcp.json",
        r#"{"mcpServers":{"fs":{"command":"fs-mcp"}}}"#,
    );
    write(
        dir.path(),
        ".vscode/mcp.json",
        r#"{"servers":{"fs":{"command":"fs-mcp"}}}"#,
    );
    write(
        &schemas,
        "fs.json",
        r#"{"tools":[{"name":"read_file","description":"Read file"}]}"#,
    );

    let out = ctxdu_bin()
        .args([
            dir.path().to_str().unwrap(),
            "--category",
            "agents",
            "--mcp-schemas",
            schemas.to_str().unwrap(),
            "--tokenizer",
            "estimate",
            "--color",
            "never",
        ])
        .output()
        .unwrap();

    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("No context files matched the active filter."));
    assert_eq!(stdout.matches("fs/read_file").count(), 1);
}
