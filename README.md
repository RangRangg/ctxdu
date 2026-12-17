# ctxdu

`ctxdu` is a Rust CLI that measures how many tokens your AI coding agent setup consumes before you type a single prompt. It works like `du` for agent instructions, skills, rules, and Model Context Protocol (MCP) server tool schemas.

Coding agents read more than a single `AGENTS.md` file. Repositories accumulate duplicated `CLAUDE.md` and `GEMINI.md` files, editor-specific rule folders, slash commands, skills, and MCP servers across `.mcp.json`, `.vscode/mcp.json`, and user-level configs. `ctxdu` scans those files locally, separates always-loaded startup context from on-demand files, and reports bloat, duplicates, and exposed credential literals.

## Example output

Running the release binary against the included `examples/demo-repo` fixture with cached schemas in `examples/demo-schemas`:

```sh
ctxdu examples/demo-repo --mcp-schemas examples/demo-schemas --budget 1000
```

```text
ctxdu 0.1.0  examples/demo-repo  (tokenizer: o200k_base, window: 200,000)
────────────────────────────────────────────────────────────────────────────
Startup overhead          400 tok     0.2%  (always-loaded: 114, mcp schemas: 286)
On-demand files           131 tok     0.1%
Total counted             531 tok     0.3%  of 200,000 reference window
Budget             PASS  531 / 1,000 tok  ███████████░░░░░░░░░  (469 left)

Context files
   TOKENS   SHARE  PROPORTION      MODE       KIND      PATH
       78   14.7%  ██████████████  on-demand  skills    .claude/skills/release/SKILL.md
       57   10.7%  ██████████░░░░  always     rules     AGENTS.md
       57   10.7%  ██████████░░░░  always     rules     CLAUDE.md
       53   10.0%  ██████████░░░░  on-demand  rules     .cursor/rules/rust-errors.mdc

MCP servers
   TOKENS  TOOLS  STATUS     TRANSPORT  SERVER              CONFIG
      103      2  cached     stdio      filesystem          .mcp.json
      103      2  cached     stdio      filesystem          .vscode/mcp.json
       80      1  cached     stdio      github              .mcp.json
        -      -  unprobed   remote     docs                .vscode/mcp.json

Heaviest MCP tools
   TOKENS  PROPORTION      TOOL
       80  ██████████████  github/search_issues
       56  ██████████░░░░  filesystem/read_file
       47  ████████░░░░░░  filesystem/list_directory

Findings
[warn]  Identical content across AGENTS.md, CLAUDE.md (57 tokens repeated).
        hint: Keep one canonical file and reference it from the others, or sync only what each client needs.
[warn]  MCP server 'filesystem' is defined 2 times (.mcp.json, .vscode/mcp.json).
        hint: Remove duplicate entries if one client reads both configs; note that overlapping rows are both summed above.
[warn]  MCP server 'github' in .mcp.json has literal values for: GITHUB_TOKEN.
        hint: Replace literal credentials with environment variable placeholders such as ${VAR_NAME}.
[info]  1 MCP server(s) (1 remote/other) were not probed; their tool schema tokens are not included in the total.
        hint: Run with --probe-mcp to query stdio tools/list, or pass --mcp-schemas <DIR> for cached schema JSON.

Scanned 4 file(s) and 4 MCP server(s) in 203 ms.
```

## How token accounting works

`ctxdu` splits prompt context into three buckets instead of dumping every file into one total:

- `always-loaded`: root instruction files (`AGENTS.md`, `CLAUDE.md`, `GEMINI.md`, `.cursorrules`, `.github/copilot-instructions.md`) and scoped rule files whose frontmatter marks them active everywhere (for example `alwaysApply: true` in `.cursor/rules/*.mdc`).
- `mcp schemas`: compact JSON representations of tool definitions returned by `--probe-mcp` or loaded from `--mcp-schemas`. Raw `.mcp.json` launcher files are parsed for server definitions and are not counted as prompt tokens. Unprobed servers show `-` and add 0 tokens until probed or matched to cached schemas.
- `on-demand`: `SKILL.md` files, slash commands, workflows, subagent definitions, `llms.txt` / `llms-full.txt`, subtree `AGENTS.md` / `CLAUDE.md` files, and frontmatter-scoped rules (such as `.cursor/rules/*.mdc` with `alwaysApply: false` or `globs`, `.claude/rules/*.md` with `paths`, and `.github/instructions/*.instructions.md` with a non-wildcard `applyTo`).

Token counts default to OpenAI's `o200k_base` BPE vocabulary via `tiktoken-rs` (with `encode_ordinary`, so literal special-token strings inside markdown do not fail). You can switch to `--tokenizer cl100k` or `--tokenizer estimate` (a rough word-and-punctuation heuristic that skips loading the BPE table and tends to count dense JSON higher than BPE). Percentages compare against a configurable reference window (`--window`, default `200000`).

## Install

Requires Rust 1.85 or newer.

```sh
git clone https://github.com/RangRangg/ctxdu.git
cd ctxdu
cargo install --path .
```

Or build a local release binary:

```sh
cargo build --release
./target/release/ctxdu --help
```

## Usage

```sh
# Audit the current repository (static, never spawns MCP servers)
ctxdu

# Audit a specific directory and include user-level global configs
ctxdu path/to/repo --include-global

# Audit only user-level global configs
ctxdu --global-only

# Count only startup overhead (always-loaded files + MCP tool schemas)
ctxdu --only-always-loaded

# Enforce a token budget and fail with exit code 1 when exceeded
ctxdu --budget 12000

# Opt in to live stdio MCP introspection (initialize + paginated tools/list)
ctxdu --probe-mcp --probe-timeout 8000

# Inspect exported or cached MCP tool schema JSON files offline
ctxdu --mcp-schemas ./path/to/schemas

# Export machine-readable JSON or a Markdown table
ctxdu --format json
ctxdu --format markdown

# Plain ASCII output with no ANSI escape codes
ctxdu --ascii --color never
```

### Options

| Flag | Default | Purpose |
| --- | --- | --- |
| `[PATH]` | `.` | Directory to scan |
| `-g`, `--include-global` | off | Include user-level agent files and MCP configs |
| `--global-only` | off | Inspect only user-level files and MCP configs |
| `-b`, `--budget <N>` | none | Exit with code `1` when counted tokens exceed `N` |
| `-w`, `--window <N>` | `200000` | Reference context window for percentages |
| `-n`, `--top <N>` | `20` | Max rows shown per section (`0` shows all) |
| `-t`, `--tokenizer <NAME>` | `o200k` | `o200k`, `cl100k`, or `estimate` |
| `-f`, `--format <FMT>` | `table` | `table`, `json`, or `markdown` |
| `--sort <KEY>` | `tokens` | Sort context files by `tokens`, `name`, or `category` |
| `--category <KIND>` | all | Repeatable filter: `rules`, `skills`, `commands`, `agents`, `docs` |
| `--only-always-loaded` | off | Exclude on-demand files from counts and output |
| `--probe-mcp` | off | Spawn stdio MCP servers to query `tools/list` |
| `--probe-timeout <MS>` | `5000` | Per-server timeout during `--probe-mcp` |
| `--mcp-schemas <DIR>` | none | Load cached `<server>/*.json` or `<server>.json` schemas |
| `--config <FILE>` | `.ctxdu.toml` | Custom configuration file path |
| `--color <WHEN>` | `auto` | `auto`, `always`, or `never` (honors `NO_COLOR`) |
| `--ascii` | off | Draw bars and dividers with `#`, `-` |
| `--no-ignore` | off | Include files excluded by `.gitignore` |
| `--strict` | off | Exit with code `1` on any warning finding |
| `-q`, `--quiet` | off | Print only a single-line summary |

## Configuration

Place an optional `.ctxdu.toml` file in the repository root. CLI flags override values from the file. Unknown keys are rejected so typos fail early.

```toml
budget = 12000
window = 200000
tokenizer = "o200k"
max_file_tokens = 4000
max_tool_tokens = 500
max_server_tools = 25
ignore = ["docs/legacy/**"]
extra_files = ["PROMPTS.md"]
```

## Discovered locations

### Project scope

- Instruction files: `AGENTS.md`, `AGENTS.override.md`, `CLAUDE.md`, `CLAUDE.local.md`, `GEMINI.md`, `GEMINI.local.md`, `COPILOT.md`, `CONVENTIONS.md`, `.cursorrules`, `.windsurfrules`, `.clinerules`, `.roorules`, `.github/copilot-instructions.md`, `.github/instructions/**/*.instructions.md`
- Rule directories: `.cursor/rules/*.{md,mdc}`, `.claude/rules/*.md`, `.windsurf/rules/*.md`, `.clinerules/*.md`, `.roo/rules*/*.md`, `.agent/rules/*.md`
- Skills, commands, and agents: `SKILL.md` under `.claude/skills`, `.agents/skills`, `.agent/skills`, `.gemini/skills`, `.codex/skills`, `.cursor/skills`, or `skills`; markdown files under `.claude/commands`, `.windsurf/workflows`, `.agent/workflows`, `.agents/workflows`, `.github/prompts`, `.claude/agents`, and `.github/agents`
- Docs: `llms.txt`, `llms-full.txt`, plus paths listed in `extra_files`
- MCP configs: `.mcp.json`, `mcp.json`, `.cursor/mcp.json`, `.vscode/mcp.json`, `.claude/settings.json`, `.claude/settings.local.json`, `.gemini/settings.json`, `.codex/config.toml`, `opencode.json` (JSONC comments and trailing commas are supported)

Hidden directories are inspected while common build and dependency folders (`.git`, `node_modules`, `target`, `dist`, `build`, `.venv`, `vendor`) and `.gitignore` entries are skipped by default.

### Global scope (`--include-global` / `--global-only`)

Checks standard user-level locations when present under the home and platform config directories: `.claude/`, `.claude.json` (including a matching entry under `projects` when scanning a project), `.cursor/`, `.codex/`, `.gemini/`, `.agents/skills/`, `.gemini/antigravity/mcp/` (cached tool schemas), Claude Desktop's `claude_desktop_config.json`, VS Code user `mcp.json`, and OpenCode's `opencode.json`.

## Diagnostics

`ctxdu` reports these findings in `table`, `markdown`, and `json` output:

- `budget-exceeded` (`error`): counted tokens exceed `--budget` or `budget` in `.ctxdu.toml`.
- `duplicate-file` (`warn`): identical normalized content (CRLF/LF-insensitive, verified by exact comparison) across two or more files of at least 20 tokens.
- `duplicate-mcp-server` (`warn`): the same MCP server name appears in more than one config file.
- `hardcoded-secret` (`warn`): an MCP `env` or `headers` entry with a credential-like key name holds a literal value instead of a `${VAR}` placeholder. Values are never printed.
- `oversized-file` (`warn`): a context file exceeds `max_file_tokens`.
- `mcp-too-many-tools` (`warn`): a probed or cached server exposes more than `max_server_tools`.
- `mcp-oversized-tool` (`warn`): a single MCP tool schema exceeds `max_tool_tokens`.
- `mcp-probe-failed` (`warn`): a stdio probe failed to spawn, timed out, or returned a JSON-RPC error.
- `parse-error` (`warn`): a config file or `extra_files` entry could not be read or parsed.
- `empty-file` (`info`): a matched context file contains 0 tokens.
- `mcp-unprobed` (`info`): at least one MCP server has no probed or cached schemas.

## Using in GitHub Actions

```yaml
- name: Check AI context budget
  run: |
    ctxdu --only-always-loaded --budget 12000 --format markdown >> "$GITHUB_STEP_SUMMARY"
```

### Exit codes

- `0`: scan succeeded within budget (and with no warnings when `--strict` is set).
- `1`: budget exceeded, or `--strict` was passed and at least one warning or error finding was reported.
- `2`: invalid arguments, missing target directory, or unreadable `.ctxdu.toml`.

## Safety

By default `ctxdu` performs read-only filesystem inspection and makes no network requests or subprocess calls. Live MCP introspection only runs when you explicitly pass `--probe-mcp`, spawns stdio commands directly without a shell, enforces `--probe-timeout`, and terminates each child process before returning. Environment variable values and HTTP header values from MCP configs are never written to stdout, JSON, or Markdown output.

## Companion tools

- [cmdfence](https://github.com/RangRangg/cmdfence): command policy wrapper, streaming secret redactor, and JSONL audit log for AI coding agents.
- [symatlas](https://github.com/RangRangg/symatlas): parallel repository symbol map, dependency graph generator, and stdio MCP server.

## License

MIT. See [LICENSE](LICENSE).
