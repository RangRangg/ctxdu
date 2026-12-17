use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::model::{McpServerReport, McpToolReport, McpTransport, ParseIssue, SchemaSource, Scope};
use crate::scanner::to_posix;
use crate::tokenizer::Tokenizer;

const PROTOCOL_VERSION: &str = "2025-03-26";
const MAX_TOOL_PAGES: usize = 20;

#[derive(Debug, Default)]
pub struct McpLoadResult {
    pub servers: Vec<McpServerReport>,
    pub issues: Vec<ParseIssue>,
}

pub fn load_mcp_servers(
    config_paths: &[(PathBuf, Scope)],
    project_root: &Path,
    match_project_claude: Option<&Path>,
) -> McpLoadResult {
    let mut result = McpLoadResult::default();
    let home = dirs::home_dir();

    for (path, scope) in config_paths {
        let display = format_display_path(path, project_root, home.as_deref(), *scope);
        let raw = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) => {
                result.issues.push(ParseIssue {
                    path: display,
                    message: format!("unable to read MCP config: {err}"),
                });
                continue;
            }
        };

        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();

        if ext == "toml" {
            parse_toml_config(&raw, &display, *scope, &mut result);
        } else {
            parse_json_config(
                &raw,
                path,
                &display,
                *scope,
                match_project_claude,
                &mut result,
            );
        }
    }

    result
}

pub fn apply_cached_schemas(
    servers: &mut Vec<McpServerReport>,
    schema_dirs: &[(PathBuf, Scope, bool)],
    project_root: &Path,
    tokenizer: Tokenizer,
    issues: &mut Vec<ParseIssue>,
) {
    let home = dirs::home_dir();

    for (dir, scope, include_unconfigured) in schema_dirs {
        if !dir.is_dir() {
            if *include_unconfigured {
                issues.push(ParseIssue {
                    path: format_display_path(dir, project_root, home.as_deref(), *scope),
                    message: "cached MCP schema directory does not exist".to_string(),
                });
            }
            continue;
        }

        let discovered = read_schema_directory(dir, tokenizer, issues);
        for (server_name, tools, source_label) in discovered {
            let schema_tokens: usize = tools.iter().map(|t| t.tokens).sum();
            let tool_count = tools.iter().filter(|t| t.name != "(instructions)").count();

            let mut matched = false;
            for server in servers.iter_mut() {
                if server.schema_source == SchemaSource::Unprobed
                    && server.name.eq_ignore_ascii_case(&server_name)
                {
                    server.tools = tools.clone();
                    server.tool_count = tool_count;
                    server.schema_tokens = schema_tokens;
                    server.schema_source = SchemaSource::Cached;
                    matched = true;
                }
            }

            if !matched && *include_unconfigured && !tools.is_empty() {
                servers.push(McpServerReport {
                    name: server_name,
                    source_config: format!(
                        "cached: {}",
                        format_display_path(&source_label, project_root, home.as_deref(), *scope)
                    ),
                    scope: *scope,
                    transport: McpTransport::Unknown,
                    schema_source: SchemaSource::Cached,
                    tool_count,
                    schema_tokens,
                    tools,
                    probe_error: None,
                    hardcoded_secret_keys: Vec::new(),
                    command: None,
                    args: Vec::new(),
                    env: Vec::new(),
                });
            }
        }
    }
}

pub fn probe_all_stdio<F>(
    servers: &mut [McpServerReport],
    timeout: Duration,
    tokenizer: Tokenizer,
    mut on_progress: F,
) where
    F: FnMut(usize, usize, &str),
{
    let indices: Vec<usize> = servers
        .iter()
        .enumerate()
        .filter(|(_, s)| s.transport == McpTransport::Stdio && s.command.is_some())
        .map(|(i, _)| i)
        .collect();

    let total = indices.len();
    for (pos, idx) in indices.into_iter().enumerate() {
        let name = servers[idx].name.clone();
        on_progress(pos + 1, total, &name);

        let command = servers[idx].command.clone().unwrap_or_default();
        let args = servers[idx].args.clone();
        let env = servers[idx].env.clone();

        match probe_stdio_command(&command, &args, &env, timeout, tokenizer) {
            Ok(tools) => {
                servers[idx].tool_count = tools.len();
                servers[idx].schema_tokens = tools.iter().map(|t| t.tokens).sum();
                servers[idx].tools = tools;
                servers[idx].schema_source = SchemaSource::Probed;
                servers[idx].probe_error = None;
            }
            Err(err) => {
                servers[idx].schema_source = SchemaSource::Failed;
                servers[idx].probe_error = Some(err);
            }
        }
    }
}

fn probe_stdio_command(
    command: &str,
    args: &[String],
    env: &[(String, String)],
    timeout: Duration,
    tokenizer: Tokenizer,
) -> Result<Vec<McpToolReport>, String> {
    let resolved = resolve_executable(command);
    let mut cmd = Command::new(&resolved);
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    for (k, v) in env {
        cmd.env(k, v);
    }

    let mut child = cmd
        .spawn()
        .map_err(|err| format!("failed to spawn '{command}': {err}"))?;

    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| "child stdin unavailable".to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "child stdout unavailable".to_string())?;

    let child_handle = Arc::new(Mutex::new(child));
    let (tx, rx) = mpsc::channel();

    thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut writer = stdin;
        let res = probe_stdio_io(&mut reader, &mut writer, tokenizer);
        drop(writer);
        let _ = tx.send(res);
    });

    let outcome = match rx.recv_timeout(timeout) {
        Ok(res) => res,
        Err(_) => Err(format!("timed out after {} ms", timeout.as_millis())),
    };

    if let Ok(mut guard) = child_handle.lock() {
        let _ = guard.kill();
        let _ = guard.wait();
    }

    outcome
}

/// Runs MCP stdio initialize and tools/list over arbitrary buffered streams.
pub fn probe_stdio_io<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    tokenizer: Tokenizer,
) -> Result<Vec<McpToolReport>, String> {
    let init_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {
                "name": "ctxdu",
                "version": env!("CARGO_PKG_VERSION")
            }
        }
    });
    write_json_line(writer, &init_req)?;

    let init_resp = read_response_for_id(reader, 1)?;
    if let Some(err) = init_resp.get("error") {
        return Err(format!("initialize rejected: {err}"));
    }

    let initialized = json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    });
    write_json_line(writer, &initialized)?;

    let mut tools = Vec::new();
    let mut cursor: Option<String> = None;

    for req_id in (2u64..).take(MAX_TOOL_PAGES) {
        let params = match &cursor {
            Some(c) => json!({ "cursor": c }),
            None => json!({}),
        };
        let list_req = json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "method": "tools/list",
            "params": params
        });
        write_json_line(writer, &list_req)?;

        let resp = read_response_for_id(reader, req_id)?;

        if let Some(err) = resp.get("error") {
            return Err(format!("tools/list rejected: {err}"));
        }

        let result = resp
            .get("result")
            .ok_or_else(|| "tools/list response missing 'result'".to_string())?;

        if let Some(arr) = result.get("tools").and_then(Value::as_array) {
            for item in arr {
                tools.push(measure_tool_value(item, "unnamed", tokenizer));
            }
        }

        cursor = result
            .get("nextCursor")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        if cursor.is_none() {
            break;
        }
    }

    tools.sort_by(|a, b| b.tokens.cmp(&a.tokens).then_with(|| a.name.cmp(&b.name)));
    Ok(tools)
}

fn write_json_line<W: Write>(writer: &mut W, value: &Value) -> Result<(), String> {
    let encoded = serde_json::to_string(value).map_err(|e| format!("encode error: {e}"))?;
    writer
        .write_all(encoded.as_bytes())
        .and_then(|_| writer.write_all(b"\n"))
        .and_then(|_| writer.flush())
        .map_err(|e| format!("write error: {e}"))
}

fn read_response_for_id<R: BufRead>(reader: &mut R, expected_id: u64) -> Result<Value, String> {
    let mut line = String::new();
    let mut lines_read = 0usize;

    loop {
        line.clear();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| format!("read error: {e}"))?;
        if n == 0 {
            return Err("server closed stdout before responding".to_string());
        }
        lines_read += 1;
        if lines_read > 2000 {
            return Err("exceeded stdout line limit waiting for JSON-RPC response".to_string());
        }

        let trimmed = line.trim();
        if trimmed.is_empty() || !trimmed.starts_with('{') {
            continue;
        }

        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };

        let id_matches = val
            .get("id")
            .and_then(Value::as_u64)
            .is_some_and(|id| id == expected_id);

        if id_matches {
            return Ok(val);
        }
    }
}

fn read_schema_directory(
    dir: &Path,
    tokenizer: Tokenizer,
    issues: &mut Vec<ParseIssue>,
) -> Vec<(String, Vec<McpToolReport>, PathBuf)> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return out;
    };

    let mut sorted: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    sorted.sort();

    for entry in sorted {
        if entry.is_dir() {
            let Some(server_name) = entry.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let mut tools = Vec::new();
            if let Ok(sub_entries) = fs::read_dir(&entry) {
                let mut sub_paths: Vec<PathBuf> = sub_entries.flatten().map(|e| e.path()).collect();
                sub_paths.sort();

                for sub in sub_paths {
                    if !sub.is_file() {
                        continue;
                    }
                    let fname = sub
                        .file_name()
                        .map(|n| n.to_string_lossy().to_ascii_lowercase())
                        .unwrap_or_default();

                    if fname == "instructions.md" {
                        if let Ok(text) = fs::read_to_string(&sub) {
                            let bytes = text.len();
                            let tokens = tokenizer.count(&text);
                            tools.push(McpToolReport {
                                name: "(instructions)".to_string(),
                                tokens,
                                bytes,
                            });
                        }
                    } else if fname.ends_with(".json") {
                        parse_cached_schema_file(&sub, tokenizer, &mut tools, issues);
                    }
                }
            }
            if !tools.is_empty() {
                tools.sort_by(|a, b| b.tokens.cmp(&a.tokens).then_with(|| a.name.cmp(&b.name)));
                out.push((server_name.to_string(), tools, entry));
            }
        } else if entry
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("json"))
        {
            let Some(stem) = entry.file_stem().and_then(|n| n.to_str()) else {
                continue;
            };
            let mut tools = Vec::new();
            parse_cached_schema_file(&entry, tokenizer, &mut tools, issues);
            if !tools.is_empty() {
                tools.sort_by(|a, b| b.tokens.cmp(&a.tokens).then_with(|| a.name.cmp(&b.name)));
                out.push((stem.to_string(), tools, entry));
            }
        }
    }

    out
}

fn parse_cached_schema_file(
    path: &Path,
    tokenizer: Tokenizer,
    out: &mut Vec<McpToolReport>,
    issues: &mut Vec<ParseIssue>,
) {
    let raw = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) => {
            issues.push(ParseIssue {
                path: to_posix(path),
                message: format!("unable to read cached schema: {err}"),
            });
            return;
        }
    };

    let trimmed = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    let val: Value = match serde_json::from_str(trimmed) {
        Ok(v) => v,
        Err(err) => {
            issues.push(ParseIssue {
                path: to_posix(path),
                message: format!("invalid cached schema JSON: {err}"),
            });
            return;
        }
    };

    let fallback_name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unnamed");

    if let Some(arr) = val.as_array() {
        for item in arr {
            out.push(measure_tool_value(item, fallback_name, tokenizer));
        }
    } else if let Some(arr) = val.get("tools").and_then(Value::as_array) {
        for item in arr {
            out.push(measure_tool_value(item, fallback_name, tokenizer));
        }
    } else if let Some(arr) = val
        .get("result")
        .and_then(|r| r.get("tools"))
        .and_then(Value::as_array)
    {
        for item in arr {
            out.push(measure_tool_value(item, fallback_name, tokenizer));
        }
    } else if val.is_object() {
        out.push(measure_tool_value(&val, fallback_name, tokenizer));
    }
}

fn measure_tool_value(val: &Value, fallback_name: &str, tokenizer: Tokenizer) -> McpToolReport {
    let name = val
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_name)
        .to_string();
    // Compact JSON avoids inflating counts with formatting whitespace.
    let compact = serde_json::to_string(val).unwrap_or_default();
    let bytes = compact.len();
    let tokens = tokenizer.count(&compact);
    McpToolReport {
        name,
        tokens,
        bytes,
    }
}

fn parse_json_config(
    raw: &str,
    path: &Path,
    display: &str,
    scope: Scope,
    match_project_claude: Option<&Path>,
    out: &mut McpLoadResult,
) {
    let cleaned = strip_jsonc(raw);
    let root: Value = match serde_json::from_str(&cleaned) {
        Ok(v) => v,
        Err(err) => {
            out.issues.push(ParseIssue {
                path: display.to_string(),
                message: format!("invalid JSON: {err}"),
            });
            return;
        }
    };

    let Some(obj) = root.as_object() else {
        return;
    };

    for key in ["mcpServers", "servers", "mcp"] {
        if let Some(map) = obj.get(key).and_then(Value::as_object) {
            extract_json_servers(map, display, scope, &mut out.servers);
        }
    }

    // Claude Code stores project-scoped MCP servers inside ~/.claude.json under `projects`.
    let is_claude_state = path
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case(".claude.json"));
    if is_claude_state
        && let Some(project_root) = match_project_claude
        && let Some(projects) = obj.get("projects").and_then(Value::as_object)
    {
        let target_norm = normalize_path_key(project_root);
        for (proj_path, proj_val) in projects {
            if normalize_path_key(Path::new(proj_path)) == target_norm
                && let Some(map) = proj_val.get("mcpServers").and_then(Value::as_object)
            {
                let label = format!("{display} ({proj_path})");
                extract_json_servers(map, &label, Scope::Project, &mut out.servers);
            }
        }
    }
}

fn extract_json_servers(
    map: &Map<String, Value>,
    display: &str,
    scope: Scope,
    out: &mut Vec<McpServerReport>,
) {
    let ordered: BTreeMap<&String, &Value> = map.iter().collect();
    for (name, val) in ordered {
        let Some(cfg) = val.as_object() else {
            continue;
        };

        if cfg.get("disabled").and_then(Value::as_bool) == Some(true)
            || cfg.get("enabled").and_then(Value::as_bool) == Some(false)
        {
            continue;
        }

        let (transport, command, args) = parse_json_transport(cfg);
        let mut env = Vec::new();
        let mut secret_keys = Vec::new();

        for env_key in ["env", "environment"] {
            if let Some(env_map) = cfg.get(env_key).and_then(Value::as_object) {
                for (k, v) in env_map {
                    if let Some(s) = v.as_str() {
                        if is_secret_key(k) && looks_hardcoded_secret(s) {
                            secret_keys.push(k.clone());
                        }
                        env.push((k.clone(), s.to_string()));
                    }
                }
            }
        }

        if let Some(headers) = cfg.get("headers").and_then(Value::as_object) {
            for (k, v) in headers {
                if let Some(s) = v.as_str()
                    && is_secret_key(k)
                    && looks_hardcoded_secret(s)
                {
                    secret_keys.push(format!("header:{k}"));
                }
            }
        }

        secret_keys.sort();
        secret_keys.dedup();

        out.push(McpServerReport {
            name: name.clone(),
            source_config: display.to_string(),
            scope,
            transport,
            schema_source: SchemaSource::Unprobed,
            tool_count: 0,
            schema_tokens: 0,
            tools: Vec::new(),
            probe_error: None,
            hardcoded_secret_keys: secret_keys,
            command,
            args,
            env,
        });
    }
}

fn parse_json_transport(cfg: &Map<String, Value>) -> (McpTransport, Option<String>, Vec<String>) {
    if let Some(cmd_val) = cfg.get("command") {
        if let Some(cmd_str) = cmd_val.as_str().filter(|s| !s.trim().is_empty()) {
            let args = cfg
                .get("args")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            return (McpTransport::Stdio, Some(cmd_str.to_string()), args);
        }
        // OpenCode encodes stdio commands as an array: ["npx", "-y", "pkg"].
        if let Some(cmd_arr) = cmd_val.as_array() {
            let parts: Vec<String> = cmd_arr
                .iter()
                .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                .collect();
            if let Some((first, rest)) = parts.split_first() {
                return (McpTransport::Stdio, Some(first.clone()), rest.to_vec());
            }
        }
    }

    let has_url = ["url", "serverUrl", "httpUrl", "sseUrl"].iter().any(|k| {
        cfg.get(*k)
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
    });
    if has_url {
        return (McpTransport::Remote, None, Vec::new());
    }

    (McpTransport::Unknown, None, Vec::new())
}

fn parse_toml_config(raw: &str, display: &str, scope: Scope, out: &mut McpLoadResult) {
    let trimmed = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let root: toml::Value = match toml::from_str(trimmed) {
        Ok(v) => v,
        Err(err) => {
            out.issues.push(ParseIssue {
                path: display.to_string(),
                message: format!("invalid TOML: {err}"),
            });
            return;
        }
    };

    let Some(table) = root.get("mcp_servers").and_then(toml::Value::as_table) else {
        return;
    };

    for (name, val) in table {
        let Some(cfg) = val.as_table() else {
            continue;
        };
        if cfg.get("enabled").and_then(toml::Value::as_bool) == Some(false) {
            continue;
        }

        let command = cfg
            .get("command")
            .and_then(toml::Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(ToOwned::to_owned);
        let args = cfg
            .get("args")
            .and_then(toml::Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let has_url = cfg
            .get("url")
            .and_then(toml::Value::as_str)
            .is_some_and(|s| !s.is_empty());

        let transport = if command.is_some() {
            McpTransport::Stdio
        } else if has_url {
            McpTransport::Remote
        } else {
            McpTransport::Unknown
        };

        let mut env = Vec::new();
        let mut secret_keys = Vec::new();
        if let Some(env_tbl) = cfg.get("env").and_then(toml::Value::as_table) {
            for (k, v) in env_tbl {
                if let Some(s) = v.as_str() {
                    if is_secret_key(k) && looks_hardcoded_secret(s) {
                        secret_keys.push(k.clone());
                    }
                    env.push((k.clone(), s.to_string()));
                }
            }
        }
        secret_keys.sort();

        out.servers.push(McpServerReport {
            name: name.clone(),
            source_config: display.to_string(),
            scope,
            transport,
            schema_source: SchemaSource::Unprobed,
            tool_count: 0,
            schema_tokens: 0,
            tools: Vec::new(),
            probe_error: None,
            hardcoded_secret_keys: secret_keys,
            command,
            args,
            env,
        });
    }
}

/// Strips // and /* */ comments and trailing commas from JSONC editor configs.
pub fn strip_jsonc(input: &str) -> String {
    let input = input.strip_prefix('\u{feff}').unwrap_or(input);
    let bytes = input.as_bytes();
    let mut no_comments = String::with_capacity(input.len());
    let mut i = 0;
    let mut in_string = false;
    let mut escaped = false;

    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            let ch = input[i..].chars().next().unwrap_or('\0');
            no_comments.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            i += ch.len_utf8();
            continue;
        }

        if b == b'"' {
            in_string = true;
            no_comments.push('"');
            i += 1;
        } else if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                if bytes[i] == b'\n' {
                    no_comments.push('\n');
                }
                i += 1;
            }
            i = (i + 2).min(bytes.len());
        } else {
            // Preserve UTF-8 multi-byte characters outside comments verbatim.
            let ch = input[i..].chars().next().unwrap_or('\0');
            no_comments.push(ch);
            i += ch.len_utf8();
        }
    }

    strip_trailing_commas(&no_comments)
}

fn strip_trailing_commas(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    let mut in_string = false;
    let mut escaped = false;

    while i < chars.len() {
        let ch = chars[i];
        if in_string {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            i += 1;
            continue;
        }

        if ch == '"' {
            in_string = true;
            out.push(ch);
        } else if ch == ',' {
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            if j < chars.len() && (chars[j] == '}' || chars[j] == ']') {
                i += 1;
                continue;
            }
            out.push(ch);
        } else {
            out.push(ch);
        }
        i += 1;
    }

    out
}

fn is_secret_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    let non_secret = [
        "PUBLIC_KEY",
        "KEY_PATH",
        "KEY_FILE",
        "TOKEN_LIMIT",
        "MAX_TOKENS",
        "KEYBOARD",
        "AUTH_URL",
        "AUTH_MODE",
        "AUTH_TYPE",
    ];
    if non_secret.iter().any(|p| upper.contains(p)) {
        return false;
    }
    let needles = [
        "SECRET",
        "TOKEN",
        "PASSWORD",
        "PASSWD",
        "API_KEY",
        "APIKEY",
        "ACCESS_KEY",
        "PRIVATE_KEY",
        "CLIENT_KEY",
        "CREDENTIAL",
        "AUTHORIZATION",
    ];
    needles.iter().any(|n| upper.contains(n))
}

fn looks_hardcoded_secret(raw: &str) -> bool {
    let val = raw.trim();
    if val.len() < 8 {
        return false;
    }
    if val.starts_with("${")
        || val.starts_with('$')
        || val.starts_with("{{")
        || (val.starts_with('<') && val.ends_with('>'))
        || val.contains("${")
        || val.starts_with("env:")
    {
        return false;
    }
    true
}

fn resolve_executable(command: &str) -> PathBuf {
    #[cfg(windows)]
    {
        let p = Path::new(command);
        if p.components().count() > 1 || p.extension().is_some() {
            return p.to_path_buf();
        }
        let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".EXE;.CMD;.BAT".to_string());
        let exts: Vec<String> = pathext
            .split(';')
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        if let Some(path_var) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path_var) {
                for ext in &exts {
                    let candidate = dir.join(format!("{command}{ext}"));
                    if candidate.is_file() {
                        return candidate;
                    }
                }
            }
        }
        p.to_path_buf()
    }
    #[cfg(not(windows))]
    {
        PathBuf::from(command)
    }
}

fn format_display_path(
    path: &Path,
    project_root: &Path,
    home: Option<&Path>,
    scope: Scope,
) -> String {
    if scope == Scope::Project
        && let Ok(rel) = path.strip_prefix(project_root)
    {
        return to_posix(rel);
    }
    if let Some(h) = home
        && let Ok(rel) = path.strip_prefix(h)
    {
        return format!("~/{}", to_posix(rel));
    }
    to_posix(path)
}

fn normalize_path_key(path: &Path) -> String {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let posix = to_posix(&resolved);
    let stripped = posix.strip_prefix("//?/").unwrap_or(&posix);
    #[cfg(windows)]
    {
        stripped.trim_end_matches('/').to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        stripped.trim_end_matches('/').to_string()
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use crate::model::TokenizerKind;

    use super::*;

    #[test]
    fn strips_jsonc_comments_and_trailing_commas() {
        let src = "\u{feff}{\n            // comment with \"quote\"\n            \"servers\": {\n                \"demo\": { \"label\": \"café\", \"url\": \"https://example.com/mcp\", /* trailing */ },\n            },\n        }";
        let parsed: Value = serde_json::from_str(&strip_jsonc(src)).unwrap();
        assert_eq!(parsed["servers"]["demo"]["label"], "café");
        assert_eq!(parsed["servers"]["demo"]["url"], "https://example.com/mcp");
    }

    #[test]
    fn detects_hardcoded_secret_values_without_flagging_placeholders() {
        assert!(is_secret_key("GITHUB_TOKEN"));
        assert!(!is_secret_key("MAX_TOKENS"));
        assert!(looks_hardcoded_secret("demo_literal_value_12345"));
        assert!(!looks_hardcoded_secret("${GITHUB_TOKEN}"));
        assert!(!looks_hardcoded_secret("Bearer ${API_TOKEN}"));
        assert!(!looks_hardcoded_secret("$MY_SECRET"));
    }

    #[test]
    fn probes_stdio_protocol_with_pagination() {
        let fake_stdout = concat!(
            "startup banner to ignore\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/message\",\"params\":{\"data\":\"hi\"}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":\"2025-03-26\",\"capabilities\":{}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[{\"name\":\"search\",\"description\":\"Search docs\",\"inputSchema\":{\"type\":\"object\"}}],\"nextCursor\":\"p2\"}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{\"tools\":[{\"name\":\"fetch\",\"description\":\"Fetch item\",\"inputSchema\":{\"type\":\"object\"}}]}}\n"
        );
        let mut reader = Cursor::new(fake_stdout.as_bytes());
        let mut writer = Vec::new();
        let tok = Tokenizer::new(TokenizerKind::Estimate);

        let tools = probe_stdio_io(&mut reader, &mut writer, tok).unwrap();
        assert_eq!(tools.len(), 2);
        assert!(tools.iter().any(|t| t.name == "search"));
        assert!(tools.iter().any(|t| t.name == "fetch"));

        let sent = String::from_utf8(writer).unwrap();
        assert!(sent.contains("\"method\":\"initialize\""));
        assert!(sent.contains("\"method\":\"notifications/initialized\""));
        assert!(sent.contains("\"cursor\":\"p2\""));
    }
}
