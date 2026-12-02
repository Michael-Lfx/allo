//! CLI argument definitions for the `nomicore` binary.
//!
//! Kept separate from `main.rs` to isolate the clap surface (struct + enum +
//! attribute soup) from the runtime entry point. Visibility is `pub(crate)`
//! because only `main.rs` consumes it.

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use nomifun_common::storage_paths;

/// The default data directory shared by all hosts built for the same channel
/// (desktop shell, `nomifun-web`, the `nomicore` bin): the per-user
/// application-data dir joined with `Flowy/Nomi<channel-suffix>`. Stable
/// builds use `Nomi`; dev builds use `Nomi-dev`. Extreme fallback when the OS
/// reports no user dir: `<system temp>/nomifun-data/Nomi<channel-suffix>`.
///
/// Sharing within a channel is deliberate, while isolating non-stable channels
/// prevents development loops from touching installed-app state. The
/// `NOMIFUN_DATA_DIR` / `FLOWY_DATA_DIR` env / `--data-dir` flag remain the
/// escape hatch for an explicitly selected directory; the env value is the
/// FINAL data root on every host (the desktop shell no longer appends
/// anything). Concurrent use of one dir is prevented by the exclusive server
/// lock (see `bootstrap::server_lock`).
///
/// Upstream NomiFun installs created before the Flowy layout used
/// `NomiFun/Nomi<channel-suffix>` (see [`legacy_default_data_dir`]);
/// `bootstrap::data_root` migrates them forward on boot when applicable.
///
/// This is only the *unset* default — it does NOT consult env vars.
/// Env semantics are literal on every host (clap `env` binding / desktop
/// `resolve_data_dir_from_env`).
pub fn default_data_dir() -> PathBuf {
    storage_paths::default_data_dir(&crate::channel::dir_suffix())
}

/// The pre-Flowy / pre-0.3.4 default data directory for the active channel:
/// `<app-data>/NomiFun/Nomi<channel-suffix>` (or the historic temp fallback
/// `<system temp>/nomifun-data/Nomi<channel-suffix>`). Used only as the
/// migration *source* by `bootstrap::data_root` and by the inherited-env
/// sanitizer; never used for new datasets.
pub fn legacy_default_data_dir() -> PathBuf {
    let leaf = legacy_nomi_leaf(&crate::channel::dir_suffix());
    dirs::data_local_dir()
        .map(|dir| dir.join("NomiFun"))
        .unwrap_or_else(|| std::env::temp_dir().join("nomifun-data"))
        .join(leaf)
}

/// The data-dir leaf for the active build channel: `Nomi` on stable, `Nomi-dev`
/// (etc.) on non-stable channels. The channel suffix attaches to the `Nomi`
/// leaf — NOT to the `Flowy` vendor segment — so a non-stable build lands in a
/// sibling directory next to the production one (`…/Flowy/Nomi-dev`), keeping
/// dev state fully isolated from the installed app. Pure, for unit testing;
/// only `default_data_dir`'s unset default uses it (explicit env is taken
/// verbatim by clap, channel-agnostic).
#[allow(dead_code)]
fn nomi_leaf(suffix: &str) -> String {
    storage_paths::nomi_leaf(suffix)
}

/// The pre-0.3.4 leaf under the `NomiFun` vendor directory (`Nomi`,
/// `Nomi-dev`, …). Retained only so the migration can find old datasets.
fn legacy_nomi_leaf(suffix: &str) -> String {
    format!("Nomi{suffix}")
}

/// Reject empty `--data-dir` / `NOMIFUN_DATA_DIR` values. clap's env binding
/// takes an empty env var (a common `.env` slip) literally, which would
/// resolve the data dir to `""` — scattering a `./logs` dir into the CWD
/// before failing cryptically. `NOMIFUN_WORK_DIR` already gets the same
/// non-empty filter in `bootstrap::work_dir`.
pub fn parse_non_empty_path(s: &str) -> Result<PathBuf, String> {
    if s.trim().is_empty() {
        return Err(
            "must not be empty (unset NOMIFUN_DATA_DIR / FLOWY_DATA_DIR instead of setting it to an empty string)"
                .into(),
        );
    }
    Ok(PathBuf::from(s))
}

/// Map a raw `NOMIFUN_DATA_DIR` env value onto the validated data-dir path.
/// Split from [`nomifun_data_dir_env`] so tests can feed non-UTF8 values
/// without mutating process env (parallel-harness safe). A present but
/// non-UTF8 value is a hard error — matching clap's `InvalidUtf8` failure
/// for the `FLOWY_DATA_DIR` binding instead of silently falling back.
fn data_dir_env_value(value: Option<std::ffi::OsString>) -> Option<Result<PathBuf, String>> {
    value.map(|raw| match raw.to_str() {
        Some(text) => parse_non_empty_path(text),
        None => Err("must be valid UTF-8".to_owned()),
    })
}

/// The `NOMIFUN_DATA_DIR` alias of clap-bound `FLOWY_DATA_DIR`, validated
/// exactly like the flag/env value (`Some(Err(_))` on the empty-string slip
/// or a non-UTF8 value).
pub fn nomifun_data_dir_env() -> Option<Result<PathBuf, String>> {
    data_dir_env_value(std::env::var_os("NOMIFUN_DATA_DIR"))
}

/// Apply the `NOMIFUN_DATA_DIR` alias to a clap-parsed `data_dir`, but only
/// when the parsed value still comes from the compiled-in default — i.e.
/// neither the `--data-dir` flag nor the clap-bound `FLOWY_DATA_DIR` env
/// supplied it. Final precedence: flag > `FLOWY_DATA_DIR` >
/// `NOMIFUN_DATA_DIR` > channel default, matching the desktop shell's
/// `nomifun_common::storage_paths::resolve_data_dir_from_env`.
pub fn apply_data_dir_env_alias(
    source: Option<clap::parser::ValueSource>,
    data_dir: &mut PathBuf,
    alias: Option<Result<PathBuf, String>>,
) -> Result<(), String> {
    if source != Some(clap::parser::ValueSource::DefaultValue) {
        return Ok(());
    }
    match alias {
        None => Ok(()),
        Some(Ok(dir)) => {
            *data_dir = dir;
            Ok(())
        }
        Some(Err(message)) => Err(format!("NOMIFUN_DATA_DIR {message}")),
    }
}

/// Exit the process with a clap-style usage error for a bad env value.
pub fn exit_with_data_dir_env_error(message: String) -> ! {
    clap::Error::raw(
        clap::error::ErrorKind::InvalidValue,
        format!("{message}\n"),
    )
    .exit()
}

/// Parse a clap-derive args struct from process argv and apply the
/// `NOMIFUN_DATA_DIR` alias to its `data_dir` field — the dual-env contract
/// clap's derive cannot express (see [`apply_data_dir_env_alias`]).
/// `field` selects the struct's data-dir member so every host binary shares
/// one implementation.
pub fn parse_args_with_data_dir_env_alias<T>(field: impl Fn(&mut T) -> &mut PathBuf) -> T
where
    T: clap::CommandFactory + clap::FromArgMatches,
{
    let matches = T::command().get_matches();
    let mut args = T::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    if let Err(message) = apply_data_dir_env_alias(
        matches.value_source("data_dir"),
        field(&mut args),
        nomifun_data_dir_env(),
    ) {
        exit_with_data_dir_env_error(message);
    }
    args
}

impl Cli {
    /// `Cli::parse()` plus the dual data-dir env contract clap's derive
    /// cannot express (see [`apply_data_dir_env_alias`]).
    pub fn parse_with_data_dir_env_alias() -> Cli {
        parse_args_with_data_dir_env_alias(|cli: &mut Cli| &mut cli.data_dir)
    }
}

#[derive(Parser)]
#[command(name = "nomicore", about = "Nomi Backend Server", version)]
pub struct Cli {
    /// Host address to listen on.
    #[arg(long, default_value_t = String::from(nomifun_common::constants::DEFAULT_HOST))]
    pub host: String,

    /// Port number to listen on.
    #[arg(long, default_value_t = nomifun_common::constants::DEFAULT_PORT)]
    pub port: u16,

    /// Data directory for database and file storage.
    /// Env contract: `--data-dir` > `FLOWY_DATA_DIR` > `NOMIFUN_DATA_DIR` >
    /// channel default. clap's derive binds only ONE env var per arg — a
    /// second `#[arg(env = …)]` attribute silently REPLACES the first — so
    /// the `NOMIFUN_DATA_DIR` alias is resolved by
    /// [`Cli::parse_with_data_dir_env_alias`], not declared here.
    #[arg(long, default_value_os_t = default_data_dir(), value_parser = parse_non_empty_path)]
    #[arg(long, env = "FLOWY_DATA_DIR")]
    pub data_dir: PathBuf,

    /// Working directory for conversation workspaces.
    /// Falls back to NOMIFUN_WORK_DIR env, then to data-dir.
    #[arg(long)]
    pub work_dir: Option<PathBuf>,

    /// Host application version used for extension engine compatibility.
    #[arg(long, default_value_t = env!("CARGO_PKG_VERSION").to_string())]
    pub app_version: String,

    /// Run in local embedded mode (skip authentication and use the
    /// database-resolved installation owner).
    #[arg(long)]
    pub local: bool,

    /// Agent-store config file (`~/.agent-store/config.toml` convention).
    /// When set, the host's default marketplaces are registered before the
    /// first store/market call: sources declared under
    /// `[default_marketplaces.*]` are registered and — unless the source says
    /// `download_on_start = false` — downloaded, while the builtin fallback (no
    /// such table) is registered unfetched and waits for an explicit
    /// `market/refresh`. The `nomifun-web` host defaults it to
    /// `~/.agent-store/config.toml` when unset; other hosts keep `None`
    /// (no default-marketplace registration at all).
    ///
    /// Env contract: `--agent-store-config` > `AGENT_STORE_CONFIG` >
    /// per-host default. The environment spelling exists for launchers
    /// (`@flowy-agent-store/sdk`) that spawn the host as a child and cannot pass
    /// backend CLI flags — the same channel `NOMI_LOG_LEVEL` documents. It only
    /// moves the *config file*: the data directory stays the caller's
    /// `--data-dir`.
    #[arg(long, env = "AGENT_STORE_CONFIG")]
    pub agent_store_config: Option<PathBuf>,

    /// Adopt the agent-store config file's `[tools]` table as this host's
    /// global tool policy (`20-tool-injection-policy.zh.md`).
    ///
    /// Deliberately **not** the default, and not a function of the config file
    /// existing: the desktop and web hosts read the same
    /// `~/.agent-store/config.toml` for providers and marketplaces, so adopting
    /// its tool policy there would silently narrow *their* sessions too. Only
    /// `apps/agent-store` (the dedicated Store host) turns this on.
    #[arg(long, hide = true)]
    pub adopt_store_tool_policy: bool,

    /// Adopt `~/.agent-store/mcp.json` as this host's MCP server declaration
    /// file (the user-level `mcpServers` object; `20` §7.9 / `21` D14).
    ///
    /// Same posture as `--adopt-store-tool-policy`: the desktop and web hosts
    /// point at the same agent-store directory, so reading declarations there
    /// would silently add MCP servers to *their* sessions too. Only
    /// `apps/agent-store` (the dedicated Store host) turns this on.
    #[arg(long, hide = true)]
    pub adopt_store_mcp_declarations: bool,

    /// Do **not** install the embedded (synchronous, parallel-only) Agent
    /// execution deployment for this host's Nomi sessions.
    ///
    /// Set only by a host that owns a durable Agent Execution facade of its own
    /// (`apps/agent-store`), which must expose that facade to its sessions
    /// instead (`16` §7 决策 3). Host composition, never user configuration —
    /// the same posture `check-agent-vocabulary.mjs` enforces for the config file.
    /// Default `false`, i.e. every existing host keeps the embedded deployment.
    #[arg(long, hide = true)]
    pub no_embedded_agent_execution: bool,

    /// Directory for log files. Defaults to {data-dir}/logs/.
    #[arg(long)]
    pub log_dir: Option<PathBuf>,

    /// Log level filter (e.g. "info", "debug", "info,nomifun_mcp=trace").
    #[arg(long)]
    pub log_level: Option<String>,

    #[command(subcommand)]
    pub command: Option<Command>,
}

// `Mcp` prefix is load-bearing on Mcp* variants — clap derives kebab-case
// subcommand names (`mcp-requirement-stdio`, etc.) that external callers
// (ACP agent CLI, injected MCP bridge specs) depend on verbatim.
#[derive(Subcommand)]
pub enum Command {
    /// MCP stdio server for AutoWork requirement declaration tools
    /// (`requirement_complete` / `requirement_update_status`; spawned by the ACP agent CLI).
    McpRequirementStdio,
    /// MCP stdio server for the per-session knowledge-search tool
    /// (`knowledge_search`; spawned by the ACP agent CLI when knowledge bases are
    /// mounted into the session).
    McpKnowledgeStdio,
    /// MCP stdio server for the Platform Gateway tools (`nomi_*` — conversations,
    /// cron jobs, global memory, requirements; spawned by agent sessions that
    /// receive a process-issued scoped capability).
    McpGatewayStdio,
    /// MCP stdio server exposing a single reliable `open` tool (URL / file /
    /// folder / application via ShellExecute; spawned by the ACP agent CLI on
    /// Windows so the agent stops launching apps with fragile `cmd /c start`).
    McpOpenStdio,
    /// MCP stdio server exposing the desktop computer-use capability as discrete
    /// tools (snapshot / click / type / launch / …; spawned by the ACP agent CLI
    /// on Windows when the `computer-use` build is present). A thin facade over
    /// the in-tree ComputerTool, so codex/ACP get the same upgraded automation.
    McpComputerStdio,
    /// MCP stdio server exposing the browser-use capability as discrete tools
    /// (navigate / observe / click / type / …; spawned by the ACP agent CLI when
    /// the `browser-use` build is present). It is an authenticated proxy into
    /// the application-owned BrowserSessionHub and never owns Chromium itself.
    McpBrowserStdio,
    /// One-shot terminal lifecycle hook relay (invoked by claude/codex native
    /// hooks; reads the event JSON from stdin and POSTs it to the in-process
    /// TerminalLifecycleServer). NOT an MCP server — fire-and-forget.
    TerminalHook {
        /// Lifecycle kind: turn_end | tool_use | notification | session_start.
        #[arg(long)]
        event: String,
    },
    /// Self-check: hydrate the agent registry, probe every CLI on `$PATH`,
    /// and print a per-agent availability table. Useful when the user
    /// reports "no agent works" — running this from the same shell the
    /// app launched from confirms whether each backend is detectable
    /// before involving server logs.
    Doctor,
    /// 无头真机冒烟：学习结构生成管线（wayfinder 票 s1）。缺省从零临时
    /// SQLite 合龙；`--db` 指开发库（provider 凭据在库里）。观测存档落
    /// `<data-dir>/observation/learning-smoke/`。
    LearningSmoke {
        #[command(subcommand)]
        command: LearningSmokeCommand,
    },
    /// List the capabilities exposed on the Remote surface (name + description),
    /// as JSON. Offline — reads the capability registry directly, no running
    /// instance required.
    Tools,
    /// Invoke a capability on a RUNNING Flowy instance via its REST `/v1` API.
    /// Endpoint/token from `--url`/`--token` or `NOMIFUN_URL` /
    /// `NOMIFUN_COMPANION_TOKEN`.
    Call {
        /// Capability name, e.g. `nomi_cron_list` (see `nomicore tools`).
        name: String,
        /// JSON arguments object (default `{}`).
        args: Option<String>,
        /// Instance base URL (default `$NOMIFUN_URL` or http://127.0.0.1:25808).
        #[arg(long)]
        url: Option<String>,
        /// Per-companion access token (default `$NOMIFUN_COMPANION_TOKEN`).
        #[arg(long)]
        token: Option<String>,
    },
    /// Create a complete offline backup bundle from the current data/work directories.
    ///
    /// The command acquires the same exclusive server lock used by the backend,
    /// so it refuses to race a running instance. It includes the database,
    /// persistent encryption key, companion files, and only backend-managed
    /// `<work-dir>/conversations` workspaces. Custom external workspaces, logs,
    /// and caches are excluded. The output must be outside both source roots.
    /// The bundle contains credentials and must be protected as sensitive data.
    Backup {
        /// Destination directory for the new backup bundle (must not exist).
        #[arg(long)]
        output: PathBuf,
    },
    /// Restore a complete offline backup bundle into a new data directory.
    ///
    /// The destination must be absent or empty; existing data is never
    /// overwritten. Entity IDs, encryption key, companion files, and managed
    /// conversation workspaces are restored below the new data directory while
    /// storage-generation is rotated. Custom external workspaces are not in the
    /// bundle and must be restored separately by their owner.
    Restore {
        /// Source backup bundle directory.
        #[arg(long)]
        bundle: PathBuf,
        /// Destination data directory (must be absent or empty).
        #[arg(long = "destination-data-dir")]
        destination_data_dir: PathBuf,
    },
}

/// `learning-smoke prompt-replay` 的通道（sf24）：`coach` = 教练（起草 / 重裁
/// 同一份 system），`review` = 概念评审——决定未给 `--system-file` 时用哪份
/// 正式提示词、输出上限用哪一个。
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum PromptReplayChannel {
    Coach,
    Review,
}

/// `learning-smoke staged-replay` 的冻结臂（rs10）：`on` = 分轮 + 冻结（机械
/// 核接受的行冻结回灌聚合轮，只重裁被点名块——候选解法）；`off` = 对照臂，
/// 同样分轮编排但不冻结（每轮重发全部块、聚合轮无已核定回灌）——把「分轮」
/// 与「冻结」两个变量分开量。
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum StagedReplayFreeze {
    On,
    Off,
}

/// `learning-smoke staged-replay` 的挂号表块粒度（rs10）：`by-nomination` =
/// 每条提名一轮挂号表调用；`whole` = 挂号表整表一轮。量「块粒度」对守恒率
/// 与成本的影响。
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum StagedReplayTableBlocks {
    ByNomination,
    Whole,
}

/// `learning-smoke` 的子命令（s1 四档：structure / json / grow / loop +
/// j07 的 content 读数面 + q1 的 quiz 触发面）。
#[derive(Debug, Clone, Subcommand)]
pub enum LearningSmokeCommand {
    /// XP 读数面冒烟（j05）：临时库结算几笔（教新 full + 复习线一笔）→
    /// 读数/日历快照打印；读数面非门禁——唯一硬判据是管线真实走通。
    Xp {
        /// SQLite 库路径（缺省从零临时库）。
        #[arg(long)]
        db: Option<PathBuf>,
    },
    /// quiz 触发面冒烟骨架（q1）：种一门 K 节点课程（零 LLM）→ 真实管线
    /// 逐节点结算 → 断言 due 在恰 K 翻转 → 打印 N/K → quiz/start 到期时
    /// 断言 501 占位；完整判据随 q2。
    Quiz {
        /// SQLite 库路径（缺省从零临时库）。
        #[arg(long)]
        db: Option<PathBuf>,
        /// 显式 provider（与 --db 内解出的凭据同效；变式在场判据随凭据启用）。
        #[arg(long)]
        provider: Option<String>,
        /// 模型名（与 --provider 成对）。
        #[arg(long)]
        model: Option<String>,
    },
    /// 内容成色冒烟（j07）：立一门两节点学习图课程（概念挂接 + 别名池 +
    /// 引用名），为汇合节点生成正文落观测面，读数 = 字数/小节数/题目数/
    /// 首现标注——读数面非门禁。
    Content {
        /// SQLite 库路径（缺省从零临时库）。
        #[arg(long)]
        db: Option<PathBuf>,
        /// Provider id（与 --model 成对）。
        #[arg(long)]
        provider: Option<String>,
        /// 模型名（与 --model 成对）。
        #[arg(long)]
        model: Option<String>,
    },
    /// 传统课程冒烟（知识库 → 课程）：把本地 md 目录写成新知识库 → 目标
    /// 感知采样 → 双循环大纲 → 导入课程 →（可选）生成课时正文。机械判据
    /// = 课程落库、课时来源可解析、采样披露可读；章节覆盖/顺序作为负优化
    /// 读数打印，不单独判红。无凭据临时库如实失败。
    ///
    /// t5 变体：`--triage-only` 只跑清点+分诊（EXIT=0 即便有 warning）；
    /// `--plan-only` 跑分诊+结构计划；`--report-json` 把 triage/plan/
    /// coverage 落 JSON 便于对账（full 档落的是库里的快照信封）。
    Course {
        /// 知识库目录（递归读取 *.md；相对路径即库内路径）。
        #[arg(long)]
        dir: PathBuf,
        /// 用户目标（必填）：目标即课程标题与采样主索引。
        #[arg(long)]
        goal: String,
        /// 知识库名称（缺省 = 目录名）。
        #[arg(long)]
        name: Option<String>,
        /// 生成正文的课时数（0 = 只生成大纲；缺省 1）。
        #[arg(long, default_value_t = 1)]
        lessons: usize,
        /// 只跑清点+分诊（打印 counts/排除理由/uncertain；有 warning 也
        /// EXIT=0——读数面非门禁）。
        #[arg(long, conflicts_with = "plan_only")]
        triage_only: bool,
        /// 跑分诊+结构计划（打印 chapters/coverage 台账/gaps）。
        #[arg(long)]
        plan_only: bool,
        /// 把 triage/plan/coverage 落 JSON 报告（可选，便于对账）。
        #[arg(long)]
        report_json: Option<PathBuf>,
        /// SQLite 库路径（缺省从零临时库）。
        #[arg(long)]
        db: Option<PathBuf>,
        /// Provider id（与 --model 成对）。
        #[arg(long)]
        provider: Option<String>,
        /// 模型名（与 --provider 成对）。
        #[arg(long)]
        model: Option<String>,
    },
    /// 结构挂载冒烟（j08）：落位 + hash 锚定 + 条数一致 + **重跑幂等**
    /// （第二次必须 skipped，否则 EXIT=4）；无凭据临时库如实失败。
    Mount {
        /// SQLite 库路径（缺省从零临时库）。
        #[arg(long)]
        db: Option<PathBuf>,
        /// Provider id（与 --model 成对）。
        #[arg(long)]
        provider: Option<String>,
        /// 模型名（与 --model 成对）。
        #[arg(long)]
        model: Option<String>,
    },
    /// 结构修补冒烟（j09）：留痕驱动回合 + **盘面复验**（磁盘重读独立跑
    /// 全量 gd.* validator）+ **级联标记**（结构已改时挂载必须判 stale，
    /// 否则 EXIT=3）；无凭据临时库如实失败。
    Repair {
        /// SQLite 库路径（缺省从零临时库）。
        #[arg(long)]
        db: Option<PathBuf>,
        /// Provider id（与 --model 成对）。
        #[arg(long)]
        provider: Option<String>,
        /// 模型名（与 --model 成对）。
        #[arg(long)]
        model: Option<String>,
    },
    /// 自动维护回合冒烟（k02）：种一门图课程 + 两条 findings + 无挂载行，
    /// 跑两轮 `run_maintenance_tick`——判据 = 纯读 needs 读数、回合 1 消费
    /// 留痕并推进水位、回合 2 零工作零 LLM（skipped）、归档课不在扫描面。
    /// 无凭据时回合 1 如实非零（mount/repair 档先例）。
    Maintenance {
        /// SQLite 库路径（缺省从零临时库）。
        #[arg(long)]
        db: Option<PathBuf>,
        /// Provider id（与 --model 成对）。
        #[arg(long)]
        provider: Option<String>,
        /// 模型名（与 --model 成对）。
        #[arg(long)]
        model: Option<String>,
    },
    /// 结构生成冒烟：立一门最小学习图课程，跑双产物管线（gd.* 契约门 +
    /// 门口对账 + structure_json 落列），机械判据自检（失败非零退出）。
    Structure {
        /// 学习目标（建课三项输入之一，必填）。
        #[arg(long)]
        goal: String,
        /// 程度声明（可选；缺省由生成依据目标扩写）。
        #[arg(long)]
        proficiency: Option<String>,
        /// 学习者基础声明（可选；缺省纯零基础）。
        #[arg(long)]
        basis: Option<String>,
        /// SQLite 库路径（缺省从零临时库；指开发库时可解出已配置的 provider）。
        #[arg(long)]
        db: Option<PathBuf>,
        /// Provider id（与 --model 成对）。
        #[arg(long)]
        provider: Option<String>,
        /// 模型名（与 --provider 成对）。
        #[arg(long)]
        model: Option<String>,
    },
    /// json_object 能力读数：合法 JSON 率 / 空内容 / 怪癖分类；读数面非
    /// 门禁，唯一硬判据 = 全灭 0/n。
    Json {
        /// SQLite 库路径（缺省从零临时库）。
        #[arg(long)]
        db: Option<PathBuf>,
        /// Provider id（与 --model 成对）。
        #[arg(long)]
        provider: Option<String>,
        /// 模型名（与 --provider 成对）。
        #[arg(long)]
        model: Option<String>,
        /// 探测次数。
        #[arg(long, default_value_t = 3)]
        calls: usize,
    },
    /// 开放题评审判分冒烟（n5，ADR-0037 评审制移植）：布景（含判底
    /// explanation 的开放题 + reflection 各一，零 LLM 落库）×真 LLM 判分
    /// 四判据（语义覆盖判对 / 真误区判错+缺失非空 / 离题判错 / 断 LLM
    /// 如实上抛）+ 脱敏回读进 EXIT（判底/作答原文在观测面零命中）。判据
    /// 失败退出码 2；无凭据临时库如实失败。机制面开关臂：缺省走新评审
    /// 链，`NOMI_LEARNING_OPEN_JUDGE=off` 同二进制跑旧路径对照臂。
    Grade {
        /// SQLite 库路径（缺省从零临时库；指开发库时可解出已配置的 provider）。
        #[arg(long)]
        db: Option<PathBuf>,
        /// Provider id（与 --model 成对）。
        #[arg(long)]
        provider: Option<String>,
        /// 模型名（与 --provider 成对）。
        #[arg(long)]
        model: Option<String>,
    },
    /// 生长冒烟：立课 → 生长批 ×N（批间用确定性学习者替身完成节点驱动再
    /// 生长），机械判据 = 首批 assumes 全空（空登记表机械地板）+ 每批就绪即
    /// 发布（既往供给覆盖）+ 铸名不撞；失败非零退出。
    Grow {
        /// 学习目标（必填）。
        #[arg(long)]
        goal: String,
        /// 生长批数（批间自动完成全部节点驱动下一批）。
        #[arg(long, default_value_t = 1)]
        batches: usize,
        /// SQLite 库路径（缺省从零临时库）。
        #[arg(long)]
        db: Option<PathBuf>,
        /// Provider id（与 --model 成对）。
        #[arg(long)]
        provider: Option<String>,
        /// 模型名（与 --provider 成对）。
        #[arg(long)]
        model: Option<String>,
    },
    /// 端到端合龙：结构生成 → 首批生长 → 教练循环 ×N（确定性学习者替身
    /// 程序化完成节点驱动再生长）→ 逐项自检；EXIT=0 判据。
    Loop {
        /// 学习目标（必填）。
        #[arg(long)]
        goal: String,
        /// 教练循环轮数（结构 + 生长批 ×N）。
        #[arg(long, default_value_t = 2)]
        rounds: usize,
        /// SQLite 库路径（缺省从零临时库）。
        #[arg(long)]
        db: Option<PathBuf>,
        /// Provider id（与 --model 成对）。
        #[arg(long)]
        provider: Option<String>,
        /// 模型名（与 --provider 成对）。
        #[arg(long)]
        model: Option<String>,
    },
    /// 已会声明冒烟（m2，ADR-0032 移植）：种一门带地形门口与 door_refs 的
    /// 图课程 → 真实声明（LLM 铸概念）→ 硬判据：登记表增行且**零节点/批次
    /// 写入**（计数守恒）、下游就绪投影翻转、幂等重跑 noop 零 LLM、撤销后
    /// 投影复原（概念留池）、off 臂端点拒绝。无凭据时声明调用如实非零
    /// （mount/repair 档先例）。
    Basis {
        /// SQLite 库路径（缺省从零临时库）。
        #[arg(long)]
        db: Option<PathBuf>,
        /// Provider id（与 --model 成对）。
        #[arg(long)]
        provider: Option<String>,
        /// 模型名（与 --model 成对）。
        #[arg(long)]
        model: Option<String>,
    },
    /// 病历回放臂（rs5 R-b）：两夹具批（reject=三角形折叠 / pass=干净三节点）
    /// 过真实评审 N 跑（N=3，常量可调），断言打回方向不翻转，flaky 率写进
    /// readout（锁方向口径：不达 100% 照记）。读数面非门禁——方向翻转只在
    /// readout 如实留痕（EXIT 保持 0）；唯一硬判据 = 两夹具评审全灭（全部
    /// 降级缺席）。运行必挂 ArchivingCompleter（per-run elapsed/reasoning
    /// 读数取自 calls.jsonl 增量行）。
    ReviewReplay {
        /// SQLite 库路径（缺省从零临时库）。
        #[arg(long)]
        db: Option<PathBuf>,
        /// Provider id（与 --model 成对）。
        #[arg(long)]
        provider: Option<String>,
        /// 模型名（与 --provider 成对）。
        #[arg(long)]
        model: Option<String>,
        /// T1 模式（训练轮逐代重测，票 t1-training-wheels-retest）：夹具换成
        /// 真实批 A（打回锚）/ 真实批 B（放行锚）/ 三角形折叠批（打回锚，对照），
        /// 每夹具 5 跑，读数带臂名。臂由两个表义务开关的进程环境变量判定：
        /// `NOMI_LEARNING_REVIEW_PROVENANCE` / `NOMI_LEARNING_REVIEW_FRAGMENTS`
        /// 都不设 = on 臂，都设 off = off 臂，只关一个 = 报错退出。
        #[arg(long)]
        t1: bool,
        /// 档案重放模式（T1 实验用）：读真机生长留档的调用档案（calls.jsonl），
        /// 把 `--rows` 指定行里**当时评审实际收到的 user 原文**原样重发；system
        /// 不用档案里的，由正式代码按当前进程的开关生成。不装配评审上下文、
        /// 不跑机械校验、不重试——观测的是模型在给定输入下写出来的原始结论。
        /// 每行采样 2 次，读数带臂名（臂判定同 `--t1`）。不传 = 现有行为不变。
        #[arg(long, requires = "rows", conflicts_with = "t1")]
        replay_archive: Option<PathBuf>,
        /// 档案重放取哪些行（0 基行号，逗号分隔）；须与 `--replay-archive` 同用。
        /// 越界或不可解析的行报错退出，不静默跳过。
        #[arg(long, value_delimiter = ',', requires = "replay_archive")]
        rows: Vec<usize>,
    },
    /// 通用探针（sf24）：把调用档案（calls.jsonl）里选中的行原样重发，读模型
    /// 对给定输入的原始回包——候选提示词 / 候选反馈文本 / 候选缺口行在
    /// 正式实现之前先量「LLM 到底怎么回」。每次采样带采样标记（独立样本，
    /// 不被服务端缓存回放）；原始回包照常落观测档案（calls.jsonl）。读数面
    /// 非门禁，唯一硬判据 = 全部采样都没拿到回包才非零退出。
    PromptReplay {
        /// 调用档案路径（calls.jsonl，行形状同 `review-replay --replay-archive`）。
        #[arg(long)]
        replay_archive: PathBuf,
        /// 重放哪些行（0 基行号，逗号分隔）。越界或不可解析的行报错退出。
        #[arg(long, value_delimiter = ',', required = true)]
        rows: Vec<usize>,
        /// 通道：coach | review。缺省按每个档案行的 system 头自动判（含「你是
        /// 一名学习图教练」= coach，含「你是一名概念评审员」= review；判不出
        /// 报错退出）。决定未给 --system-file 时用哪份正式提示词、输出上限。
        #[arg(long)]
        channel: Option<PromptReplayChannel>,
        /// 用此文件的全文替换 system（候选提示词臂；逐字节使用）。缺省 =
        /// 当前进程开关生成的正式提示词。
        #[arg(long)]
        system_file: Option<PathBuf>,
        /// 在 user 的 --insert-before 锚串之前逐字节插入此文件内容（候选缺口
        /// 行臂）。
        #[arg(long, requires = "insert_before")]
        insert_file: Option<PathBuf>,
        /// --insert-file 的锚串：插在 user 里第一个该锚串之前。找不到 = 报错
        /// 退出，不静默跳过。
        #[arg(long, requires = "insert_file")]
        insert_before: Option<String>,
        /// 用此文件内容整体替换 user 里从「【打回问题，逐条修复】」起到
        /// 「【修订纪律】」之前的整段（候选反馈文本臂；替换范围含段头本身——
        /// 要保留段头请把它写进文件）。任一锚串找不到 = 报错退出，不静默跳过。
        #[arg(long)]
        problems_file: Option<PathBuf>,
        /// 每行采样数。
        #[arg(long, default_value_t = 5)]
        runs: usize,
        /// SQLite 库路径（缺省从零临时库，没有 provider 凭据；指开发库的
        /// 快照副本时可解出已配置的 provider）。
        #[arg(long)]
        db: Option<PathBuf>,
        /// Provider id（与 --model 成对）。
        #[arg(long)]
        provider: Option<String>,
        /// 模型名（与 --provider 成对）。
        #[arg(long)]
        model: Option<String>,
    },
    /// 分块冻结探针（rs10）：把调用档案（calls.jsonl）里选中的评审行做**多轮
    /// 分块编排**——单回合基线（现行 system 单发）× 挂号表轮 × 碎片裁决轮 ×
    /// 聚合轮，量守恒率（CONSERVATION）/ 泄漏率（LEAK）/ 成本（TOTAL）。每次
    /// 调用带独立采样标记（防服务端缓存回放）；原始回包照常落观测档案
    /// （ArchivingCompleter）。读数面非门禁，唯一硬判据 = 全部采样的聚合轮都
    /// 没拿到评审结论才非零退出。生产评审路径零改动（rs11 的开工闸门探针）。
    StagedReplay {
        /// 调用档案路径（calls.jsonl，行形状同 `prompt-replay --replay-archive`；
        /// 行内须含【待审批次】JSON 与【机械点名清单】块——评审 user 的渲染形状）。
        #[arg(long)]
        replay_archive: PathBuf,
        /// 重放哪些行（0 基行号，逗号分隔）。越界或不可解析的行报错退出。
        #[arg(long, value_delimiter = ',', required = true)]
        rows: Vec<usize>,
        /// 每行采样数（单回合基线与分块臂各 K 次）。
        #[arg(long, default_value_t = 5)]
        runs: usize,
        /// 冻结臂：on = 机械核接受的行冻结回灌聚合轮（候选解法）；off = 对照
        /// 臂，同样分轮但不冻结（每轮重发全部块、聚合轮无已核定回灌）。
        #[arg(long, default_value = "on")]
        freeze: StagedReplayFreeze,
        /// 挂号表块粒度：by-nomination = 每条提名一轮；whole = 整表一轮
        /// （clap ValueEnum 取 kebab 词形——票面 by_nomination 的命令行拼写）。
        #[arg(long, default_value = "by-nomination")]
        table_blocks: StagedReplayTableBlocks,
        /// SQLite 库路径（缺省从零临时库，没有 provider 凭据；指开发库的
        /// 快照副本时可解出已配置的 provider）。
        #[arg(long)]
        db: Option<PathBuf>,
        /// Provider id（与 --model 成对）。
        #[arg(long)]
        provider: Option<String>,
        /// 模型名（与 --provider 成对）。
        #[arg(long)]
        model: Option<String>,
    },
    /// 同上下文评审循环探针（la1）：把调用档案（calls.jsonl）里选中的评审行
    /// 做**同上下文多轮循环**——单回合基线（现行 system 单发，rs10 口径）×
    /// 循环臂（模型经 draft 工具操作一台内存评审草稿，每轮机械核、finish 门
    /// 整份审计），量守恒率（CONSERVATION）/ 泄漏率（LEAK）/ 成本（TOTAL）。
    /// 每轮带独立采样标记（防缓存回放）；单发与循环的逐轮回包都落观测档案
    /// （calls.jsonl）。读数面非门禁，唯一硬判据 = 全部循环采样都没拿到过门
    /// 结论才非零退出。生产评审路径零改动（la2 的开工闸门探针）。
    LoopReplay {
        /// 调用档案路径（calls.jsonl，行形状同 `staged-replay
        /// --replay-archive`；行内须含【待审批次】JSON 与【机械点名清单】块
        /// ——评审 user 的渲染形状）。
        #[arg(long)]
        replay_archive: PathBuf,
        /// 重放哪些行（0 基行号，逗号分隔）。越界或不可解析的行报错退出。
        #[arg(long, value_delimiter = ',', required = true)]
        rows: Vec<usize>,
        /// 每行采样数（单回合基线与循环臂各 K 次）。
        #[arg(long, default_value_t = 5)]
        runs: usize,
        /// 循环臂的轮次预算（map §四.2 初值 12，常量可调，防无界尾巴）。
        #[arg(long, default_value_t = 12)]
        max_turns: u32,
        /// SQLite 库路径（缺省从零临时库，没有 provider 凭据；指开发库的
        /// 快照副本时可解出已配置的 provider）。
        #[arg(long)]
        db: Option<PathBuf>,
        /// Provider id（与 --model 成对）。
        #[arg(long)]
        provider: Option<String>,
        /// 模型名（与 --provider 成对）。
        #[arg(long)]
        model: Option<String>,
    },
    /// 教练循环探针（la2）：同一教练上下文 × 两臂——单发基线（现行
    /// `coach_draft` 整批产出，ArchivingCompleter 挂载照常）× 循环臂
    /// （draft 工具文本协议逐节点操作批草稿内核 + finish 门整批复核，拒门
    /// 死因回灌、预算耗尽 degraded），量轮次 / token / 墙钟与结构门拒收率
    /// （map §三教练面平移）。读数面非门禁，唯一硬判据 = 全部采样两臂都
    /// 没拿到结论才非零退出。生产教练路径零改动（la1 Resolution 的数据闸
    /// 达标后才跑真模型探针）。
    CoachLoopReplay {
        /// 学习目标（教练上下文块 1；探针用最小上下文，其余块缺省 = 纯零
        /// 基础首批场景）。
        #[arg(long)]
        goal: String,
        /// 每臂采样数。
        #[arg(long, default_value_t = 5)]
        runs: usize,
        /// SQLite 库路径（缺省零临时库 = 空门事实；指快照库时装配登记表 /
        /// 已教账 / 既有标题三面门事实，事实口径与生产 gate_batch 同源 SQL）。
        #[arg(long)]
        db: Option<PathBuf>,
        /// Provider id（与 --model 成对）。
        #[arg(long)]
        provider: Option<String>,
        /// 模型名（与 --provider 成对）。
        #[arg(long)]
        model: Option<String>,
        /// 循环臂轮次预算（la2 初值 16，可调常量）。
        #[arg(long, default_value_t = nomifun_ai_agent::COACH_LOOP_MAX_TURNS)]
        max_turns: u32,
    },
}

#[cfg(test)]
mod tests {
    use clap::{CommandFactory, Parser};
    use clap::error::ErrorKind;
    use std::path::PathBuf;

    use super::{Cli, Command};

    #[test]
    fn default_data_dir_matches_active_channel() {
        // Pure shape check on the unset default — env handling lives in
        // `parse_with_data_dir_env_alias` / `apply_data_dir_env_alias` and is
        // not exercised here to keep the test independent of the ambient
        // environment.
        let dir = super::default_data_dir();
        let leaf = super::nomi_leaf(&crate::channel::dir_suffix());
        assert!(
            dir.is_absolute(),
            "default data dir must be absolute, got {dir:?}"
        );
        assert!(
            dir.ends_with(format!("Flowy/{leaf}"))
                || dir.ends_with(format!("nomifun-data/{leaf}")),
            "default data dir should end with Flowy/{leaf} (or the temp fallback), got {dir:?}"
        );
    }

    #[test]
    fn nomi_leaf_non_stable_attaches_suffix_to_nomi() {
        // The channel suffix must land on the `Nomi` leaf, yielding a sibling of
        // the production dir (`…/Flowy/Nomi-dev`) — never on `Flowy`.
        assert_eq!(super::nomi_leaf("-dev"), "Nomi-dev");
    }

    #[test]
    fn legacy_default_keeps_the_historic_nomi_leaf_for_migration() {
        let legacy = super::legacy_default_data_dir();
        let leaf = super::legacy_nomi_leaf(&crate::channel::dir_suffix());
        assert!(
            legacy.ends_with(std::path::Path::new("NomiFun").join(&leaf))
                || legacy.ends_with(std::path::Path::new("nomifun-data").join(&leaf)),
            "legacy default should end with NomiFun/{leaf}, got {legacy:?}"
        );
        assert_ne!(
            legacy,
            super::default_data_dir(),
            "legacy and current defaults must differ so migration has a direction"
        );
    }

    #[test]
    fn long_version_flag_uses_workspace_package_version() {
        let result = Cli::try_parse_from(["nomicore", "--version"]);
        let err = match result {
            Ok(_) => panic!("expected --version to exit through clap DisplayVersion"),
            Err(err) => err,
        };

        assert_eq!(err.kind(), ErrorKind::DisplayVersion);
        let rendered = err.to_string();
        assert!(
            rendered.contains("nomicore"),
            "version output should contain binary name, got: {rendered:?}"
        );
        assert!(
            rendered.contains(env!("CARGO_PKG_VERSION")),
            "version output should contain package version {}, got: {rendered:?}",
            env!("CARGO_PKG_VERSION")
        );
    }

    #[test]
    fn short_version_flag_uses_workspace_package_version() {
        let result = Cli::try_parse_from(["nomicore", "-V"]);
        let err = match result {
            Ok(_) => panic!("expected -V to exit through clap DisplayVersion"),
            Err(err) => err,
        };

        assert_eq!(err.kind(), ErrorKind::DisplayVersion);
        let rendered = err.to_string();
        assert!(
            rendered.contains("nomicore"),
            "version output should contain binary name, got: {rendered:?}"
        );
        assert!(
            rendered.contains(env!("CARGO_PKG_VERSION")),
            "version output should contain package version {}, got: {rendered:?}",
            env!("CARGO_PKG_VERSION")
        );
    }

    #[test]
    fn learning_smoke_course_parses_triage_plan_and_report_flags() {
        // --triage-only + --report-json:只跑清点+分诊,报告落盘。
        let cli = Cli::try_parse_from([
            "nomicore",
            "learning-smoke",
            "course",
            "--dir",
            "/kb-dirty",
            "--goal",
            "学会排序",
            "--triage-only",
            "--report-json",
            "/tmp/report.json",
        ])
        .unwrap();
        let Command::LearningSmoke { command } = cli.command.expect("subcommand required") else {
            panic!("expected learning-smoke");
        };
        let super::LearningSmokeCommand::Course {
            dir,
            goal,
            triage_only,
            plan_only,
            report_json,
            ..
        } = command
        else {
            panic!("expected course");
        };
        assert_eq!(dir, PathBuf::from("/kb-dirty"));
        assert_eq!(goal, "学会排序");
        assert!(triage_only);
        assert!(!plan_only);
        assert_eq!(report_json, Some(PathBuf::from("/tmp/report.json")));

        // --plan-only 单独成档;两旗同开是用法错误(拒绝歧义)。
        let cli = Cli::try_parse_from([
            "nomicore",
            "learning-smoke",
            "course",
            "--dir",
            "/kb",
            "--goal",
            "g",
            "--plan-only",
        ])
        .unwrap();
        let Command::LearningSmoke { command } = cli.command.expect("subcommand required") else {
            panic!("expected learning-smoke");
        };
        assert!(matches!(
            command,
            super::LearningSmokeCommand::Course { plan_only: true, triage_only: false, .. }
        ));
        assert!(
            Cli::try_parse_from([
                "nomicore",
                "learning-smoke",
                "course",
                "--dir",
                "/kb",
                "--goal",
                "g",
                "--triage-only",
                "--plan-only",
            ])
            .is_err(),
            "--triage-only 与 --plan-only 互斥"
        );
    }

    #[test]
    fn learning_smoke_review_replay_parses_provider_model_pair() {
        // rs5 R-b 臂：--db + --provider/--model 成对形态解析。
        let cli = Cli::try_parse_from([
            "nomicore",
            "learning-smoke",
            "review-replay",
            "--db",
            "/dev/smoke.sqlite",
            "--provider",
            "openai",
            "--model",
            "gpt-5",
        ])
        .unwrap();
        let Command::LearningSmoke { command } = cli.command.expect("subcommand required") else {
            panic!("expected learning-smoke");
        };
        let super::LearningSmokeCommand::ReviewReplay {
            db,
            provider,
            model,
            t1,
            ..
        } = command
        else {
            panic!("expected review-replay");
        };
        assert_eq!(db, Some(PathBuf::from("/dev/smoke.sqlite")));
        assert_eq!(provider.as_deref(), Some("openai"));
        assert_eq!(model.as_deref(), Some("gpt-5"));
        assert!(!t1, "缺省不进 T1 模式");

        // 缺省形态（从零临时库）也合法。
        let cli = Cli::try_parse_from(["nomicore", "learning-smoke", "review-replay"]).unwrap();
        let Command::LearningSmoke { command } = cli.command.expect("subcommand required") else {
            panic!("expected learning-smoke");
        };
        assert!(matches!(command, super::LearningSmokeCommand::ReviewReplay { .. }));
    }

    /// T1 模式是显式 opt-in：`--t1` 才置位，可与 --db/--provider/--model 并用；
    /// 不传 = 默认模式。
    #[test]
    fn learning_smoke_review_replay_t1_flag_is_opt_in() {
        let cli = Cli::try_parse_from([
            "nomicore",
            "learning-smoke",
            "review-replay",
            "--t1",
            "--provider",
            "openai",
            "--model",
            "gpt-5",
        ])
        .unwrap();
        let Command::LearningSmoke { command } = cli.command.expect("subcommand required") else {
            panic!("expected learning-smoke");
        };
        let super::LearningSmokeCommand::ReviewReplay { t1, provider, model, .. } = command else {
            panic!("expected review-replay");
        };
        assert!(t1, "--t1 进 T1 模式");
        assert_eq!(provider.as_deref(), Some("openai"));
        assert_eq!(model.as_deref(), Some("gpt-5"));

        let cli = Cli::try_parse_from(["nomicore", "learning-smoke", "review-replay"]).unwrap();
        let Command::LearningSmoke { command } = cli.command.expect("subcommand required") else {
            panic!("expected learning-smoke");
        };
        let super::LearningSmokeCommand::ReviewReplay { t1, .. } = command else {
            panic!("expected review-replay");
        };
        assert!(!t1, "不传 --t1 = 默认模式");
    }

    /// sf24 探针子命令 `prompt-replay`：全旗标形态解析——档案 + 行号 + 通道 +
    /// 三处文件覆盖 + 采样数 + 库 / provider / model。
    #[test]
    fn learning_smoke_prompt_replay_parses_the_full_probe_shape() {
        let cli = Cli::try_parse_from([
            "nomicore",
            "learning-smoke",
            "prompt-replay",
            "--replay-archive",
            "/obs/learning-live/2026-11-24/calls.jsonl",
            "--rows",
            "2,9,10",
            "--channel",
            "coach",
            "--system-file",
            "/prompts/coach-system.txt",
            "--insert-file",
            "/prompts/gap-block.txt",
            "--insert-before",
            "【概念登记表",
            "--problems-file",
            "/prompts/feedback.txt",
            "--runs",
            "3",
            "--db",
            "/snap/smoke.sqlite",
            "--provider",
            "openai",
            "--model",
            "gpt-5",
        ])
        .unwrap();
        let Command::LearningSmoke { command } = cli.command.expect("subcommand required") else {
            panic!("expected learning-smoke");
        };
        let super::LearningSmokeCommand::PromptReplay {
            replay_archive,
            rows,
            channel,
            system_file,
            insert_file,
            insert_before,
            problems_file,
            runs,
            db,
            provider,
            model,
        } = command
        else {
            panic!("expected prompt-replay");
        };
        assert_eq!(
            replay_archive,
            PathBuf::from("/obs/learning-live/2026-11-24/calls.jsonl")
        );
        assert_eq!(rows, [2, 9, 10], "--rows 逗号分隔");
        assert_eq!(channel, Some(super::PromptReplayChannel::Coach));
        assert_eq!(system_file, Some(PathBuf::from("/prompts/coach-system.txt")));
        assert_eq!(insert_file, Some(PathBuf::from("/prompts/gap-block.txt")));
        assert_eq!(insert_before.as_deref(), Some("【概念登记表"));
        assert_eq!(problems_file, Some(PathBuf::from("/prompts/feedback.txt")));
        assert_eq!(runs, 3);
        assert_eq!(db, Some(PathBuf::from("/snap/smoke.sqlite")));
        assert_eq!(provider.as_deref(), Some("openai"));
        assert_eq!(model.as_deref(), Some("gpt-5"));
    }

    /// 最小形态：只有档案 + 行号也合法——通道、三处覆盖、库与模型都缺省，
    /// 采样数缺省 5；不给 `--channel` = None（按档案行 system 头自动判）。
    #[test]
    fn learning_smoke_prompt_replay_minimal_shape_defaults_everything_optional() {
        let parse = |extra: &[&str]| {
            Cli::try_parse_from(
                [
                    "nomicore",
                    "learning-smoke",
                    "prompt-replay",
                    "--replay-archive",
                    "/obs/calls.jsonl",
                    "--rows",
                    "1",
                ]
                .iter()
                .copied()
                .chain(extra.iter().copied()),
            )
            .unwrap()
        };
        let Command::LearningSmoke { command } =
            parse(&["--channel", "review"]).command.expect("subcommand required")
        else {
            panic!("expected learning-smoke");
        };
        assert!(matches!(
            command,
            super::LearningSmokeCommand::PromptReplay {
                rows,
                channel: Some(super::PromptReplayChannel::Review),
                system_file: None,
                insert_file: None,
                insert_before: None,
                problems_file: None,
                runs: 5,
                db: None,
                provider: None,
                model: None,
                ..
            } if rows == vec![1]
        ));

        let Command::LearningSmoke { command } = parse(&[]).command.expect("subcommand required")
        else {
            panic!("expected learning-smoke");
        };
        assert!(matches!(
            command,
            super::LearningSmokeCommand::PromptReplay { channel: None, .. }
        ));
    }

    /// 用法错误在解析期就拦下（不等到开库、调模型）：`--replay-archive` 与
    /// `--rows` 必填；`--insert-file` 与 `--insert-before` 成对；`--channel`
    /// 只认 coach | review。
    #[test]
    fn learning_smoke_prompt_replay_rejects_usage_errors_at_parse_time() {
        let parse = |args: &[&str]| {
            Cli::try_parse_from(
                ["nomicore", "learning-smoke", "prompt-replay"]
                    .iter()
                    .copied()
                    .chain(args.iter().copied()),
            )
        };
        let kind = |args: &[&str]| match parse(args) {
            Ok(_) => panic!("must be a usage error: {args:?}"),
            Err(error) => error.kind(),
        };

        assert_eq!(
            kind(&["--replay-archive", "/obs/calls.jsonl"]),
            ErrorKind::MissingRequiredArgument,
            "--rows 必填"
        );
        assert_eq!(
            kind(&["--rows", "1"]),
            ErrorKind::MissingRequiredArgument,
            "--replay-archive 必填"
        );
        assert_eq!(
            kind(&[
                "--replay-archive",
                "/obs/calls.jsonl",
                "--rows",
                "1",
                "--insert-file",
                "/g.txt",
            ]),
            ErrorKind::MissingRequiredArgument,
            "--insert-file 须与 --insert-before 同用"
        );
        assert_eq!(
            kind(&[
                "--replay-archive",
                "/obs/calls.jsonl",
                "--rows",
                "1",
                "--insert-before",
                "【概念登记表",
            ]),
            ErrorKind::MissingRequiredArgument,
            "--insert-before 须与 --insert-file 同用"
        );
        assert_eq!(
            kind(&[
                "--replay-archive",
                "/obs/calls.jsonl",
                "--rows",
                "1",
                "--channel",
                "reviewer",
            ]),
            ErrorKind::InvalidValue,
            "--channel 只认 coach | review"
        );
    }

    /// rs10 分块冻结探针子命令 `staged-replay`：全旗标形态解析——档案 + 行号
    /// + 采样数 + 冻结臂 + 块粒度臂 + 库 / provider / model。
    #[test]
    fn learning_smoke_staged_replay_parses_the_full_probe_shape() {
        let cli = Cli::try_parse_from([
            "nomicore",
            "learning-smoke",
            "staged-replay",
            "--replay-archive",
            "/obs/learning-live/2026-12-01/calls.jsonl",
            "--rows",
            "1,7",
            "--runs",
            "3",
            "--freeze",
            "off",
            "--table-blocks",
            "whole",
            "--db",
            "/snap/smoke.sqlite",
            "--provider",
            "openai",
            "--model",
            "gpt-5",
        ])
        .unwrap();
        let Command::LearningSmoke { command } = cli.command.expect("subcommand required") else {
            panic!("expected learning-smoke");
        };
        let super::LearningSmokeCommand::StagedReplay {
            replay_archive,
            rows,
            runs,
            freeze,
            table_blocks,
            db,
            provider,
            model,
        } = command
        else {
            panic!("expected staged-replay");
        };
        assert_eq!(
            replay_archive,
            PathBuf::from("/obs/learning-live/2026-12-01/calls.jsonl")
        );
        assert_eq!(rows, [1, 7], "--rows 逗号分隔");
        assert_eq!(runs, 3);
        assert_eq!(freeze, super::StagedReplayFreeze::Off, "--freeze off 对照臂");
        assert_eq!(
            table_blocks,
            super::StagedReplayTableBlocks::Whole,
            "--table-blocks whole 整表一轮"
        );
        assert_eq!(db, Some(PathBuf::from("/snap/smoke.sqlite")));
        assert_eq!(provider.as_deref(), Some("openai"));
        assert_eq!(model.as_deref(), Some("gpt-5"));
    }

    /// la2 教练循环探针子命令 `coach-loop-replay`：全旗标形态解析——目标 +
    /// 采样数 + 库 / provider / model + 轮次预算；`--goal` 必填、缺省轮次
    /// 16（la2 初值常量）。
    #[test]
    fn learning_smoke_coach_loop_replay_parses_the_probe_shape() {
        let cli = Cli::try_parse_from([
            "nomicore",
            "learning-smoke",
            "coach-loop-replay",
            "--goal",
            "家庭手冲咖啡",
            "--runs",
            "3",
            "--max-turns",
            "10",
            "--db",
            "/snap/smoke.sqlite",
            "--provider",
            "openai",
            "--model",
            "gpt-5",
        ])
        .unwrap();
        let Command::LearningSmoke { command } = cli.command.expect("subcommand required") else {
            panic!("expected learning-smoke");
        };
        let super::LearningSmokeCommand::CoachLoopReplay {
            goal,
            runs,
            db,
            provider,
            model,
            max_turns,
        } = command
        else {
            panic!("expected coach-loop-replay");
        };
        assert_eq!(goal, "家庭手冲咖啡");
        assert_eq!(runs, 3);
        assert_eq!(max_turns, 10, "--max-turns 覆盖缺省");
        assert_eq!(db, Some(PathBuf::from("/snap/smoke.sqlite")));
        assert_eq!(provider.as_deref(), Some("openai"));
        assert_eq!(model.as_deref(), Some("gpt-5"));

        // 缺省形态：runs=5、max_turns=16（la2 初值）、零临时库。
        let cli = Cli::try_parse_from([
            "nomicore",
            "learning-smoke",
            "coach-loop-replay",
            "--goal",
            "学会排序",
        ])
        .unwrap();
        let Command::LearningSmoke { command } = cli.command.expect("subcommand required") else {
            panic!("expected learning-smoke");
        };
        let super::LearningSmokeCommand::CoachLoopReplay {
            goal, runs, max_turns, ..
        } = command
        else {
            panic!("expected coach-loop-replay");
        };
        assert_eq!(goal, "学会排序");
        assert_eq!(runs, 5);
        assert_eq!(max_turns, 16, "缺省轮次 = la2 初值常量");

        // --goal 缺席 = 用法错误。
        assert!(
            Cli::try_parse_from(["nomicore", "learning-smoke", "coach-loop-replay"]).is_err(),
            "--goal 必填"
        );
    }

    /// 最小形态：只有档案 + 行号也合法——冻结臂缺省 on、块粒度缺省
    /// by-nomination、采样数缺省 5、库与模型缺省。
    #[test]
    fn learning_smoke_staged_replay_defaults_to_freeze_on_by_nomination() {
        let cli = Cli::try_parse_from([
            "nomicore",
            "learning-smoke",
            "staged-replay",
            "--replay-archive",
            "/obs/calls.jsonl",
            "--rows",
            "2",
        ])
        .unwrap();
        let Command::LearningSmoke { command } = cli.command.expect("subcommand required") else {
            panic!("expected learning-smoke");
        };
        let super::LearningSmokeCommand::StagedReplay {
            replay_archive,
            rows,
            runs,
            freeze,
            table_blocks,
            db,
            provider,
            model,
        } = command
        else {
            panic!("expected staged-replay");
        };
        assert_eq!(replay_archive, PathBuf::from("/obs/calls.jsonl"));
        assert_eq!(rows, [2]);
        assert_eq!(runs, 5, "采样数缺省 5");
        assert_eq!(freeze, super::StagedReplayFreeze::On, "冻结臂缺省 on");
        assert_eq!(
            table_blocks,
            super::StagedReplayTableBlocks::ByNomination,
            "块粒度缺省 by-nomination"
        );
        assert_eq!(db, None);
        assert_eq!(provider, None);
        assert_eq!(model, None);
    }

    /// 用法错误在解析期就拦下：`--replay-archive` 与 `--rows` 必填；`--freeze`
    /// 只认 on | off；`--table-blocks` 只认 by-nomination | whole。
    #[test]
    fn learning_smoke_staged_replay_rejects_usage_errors_at_parse_time() {
        let parse = |args: &[&str]| {
            Cli::try_parse_from(
                ["nomicore", "learning-smoke", "staged-replay"]
                    .iter()
                    .copied()
                    .chain(args.iter().copied()),
            )
        };
        let kind = |args: &[&str]| match parse(args) {
            Ok(_) => panic!("must be a usage error: {args:?}"),
            Err(error) => error.kind(),
        };

        assert_eq!(
            kind(&["--replay-archive", "/obs/calls.jsonl"]),
            ErrorKind::MissingRequiredArgument,
            "--rows 必填"
        );
        assert_eq!(
            kind(&["--rows", "1"]),
            ErrorKind::MissingRequiredArgument,
            "--replay-archive 必填"
        );
        assert_eq!(
            kind(&["--replay-archive", "/obs/calls.jsonl", "--rows", "1", "--freeze", "maybe"]),
            ErrorKind::InvalidValue,
            "--freeze 只认 on | off"
        );
        assert_eq!(
            kind(&[
                "--replay-archive",
                "/obs/calls.jsonl",
                "--rows",
                "1",
                "--table-blocks",
                "per_word",
            ]),
            ErrorKind::InvalidValue,
            "--table-blocks 只认 by-nomination | whole"
        );
    }

    /// la1 同上下文评审循环探针子命令 `loop-replay`：全旗标形态解析——档案 +
    /// 行号 + 采样数 + 轮预算 + 库 / provider / model。
    #[test]
    fn learning_smoke_loop_replay_parses_the_full_probe_shape() {
        let cli = Cli::try_parse_from([
            "nomicore",
            "learning-smoke",
            "loop-replay",
            "--replay-archive",
            "/obs/learning-live/2026-12-01/calls.jsonl",
            "--rows",
            "1,7",
            "--runs",
            "3",
            "--max-turns",
            "16",
            "--db",
            "/snap/smoke.sqlite",
            "--provider",
            "openai",
            "--model",
            "gpt-5",
        ])
        .unwrap();
        let Command::LearningSmoke { command } = cli.command.expect("subcommand required") else {
            panic!("expected learning-smoke");
        };
        let super::LearningSmokeCommand::LoopReplay {
            replay_archive,
            rows,
            runs,
            max_turns,
            db,
            provider,
            model,
        } = command
        else {
            panic!("expected loop-replay");
        };
        assert_eq!(
            replay_archive,
            PathBuf::from("/obs/learning-live/2026-12-01/calls.jsonl")
        );
        assert_eq!(rows, [1, 7], "--rows 逗号分隔");
        assert_eq!(runs, 3);
        assert_eq!(max_turns, 16, "--max-turns 轮预算");
        assert_eq!(db, Some(PathBuf::from("/snap/smoke.sqlite")));
        assert_eq!(provider.as_deref(), Some("openai"));
        assert_eq!(model.as_deref(), Some("gpt-5"));
    }

    /// 最小形态：只有档案 + 行号也合法——采样数缺省 5、轮预算缺省 12、库与
    /// 模型缺省。
    #[test]
    fn learning_smoke_loop_replay_defaults_to_five_runs_twelve_turns() {
        let cli = Cli::try_parse_from([
            "nomicore",
            "learning-smoke",
            "loop-replay",
            "--replay-archive",
            "/obs/calls.jsonl",
            "--rows",
            "2",
        ])
        .unwrap();
        let Command::LearningSmoke { command } = cli.command.expect("subcommand required") else {
            panic!("expected learning-smoke");
        };
        let super::LearningSmokeCommand::LoopReplay {
            replay_archive,
            rows,
            runs,
            max_turns,
            db,
            provider,
            model,
        } = command
        else {
            panic!("expected loop-replay");
        };
        assert_eq!(replay_archive, PathBuf::from("/obs/calls.jsonl"));
        assert_eq!(rows, [2]);
        assert_eq!(runs, 5, "采样数缺省 5");
        assert_eq!(max_turns, 12, "轮预算缺省 12（map §四.2）");
        assert_eq!(db, None);
        assert_eq!(provider, None);
        assert_eq!(model, None);
    }

    /// 用法错误在解析期就拦下：`--replay-archive` 与 `--rows` 必填。
    #[test]
    fn learning_smoke_loop_replay_rejects_usage_errors_at_parse_time() {
        let parse = |args: &[&str]| {
            Cli::try_parse_from(
                ["nomicore", "learning-smoke", "loop-replay"]
                    .iter()
                    .copied()
                    .chain(args.iter().copied()),
            )
        };
        let kind = |args: &[&str]| match parse(args) {
            Ok(_) => panic!("must be a usage error: {args:?}"),
            Err(error) => error.kind(),
        };

        assert_eq!(
            kind(&["--replay-archive", "/obs/calls.jsonl"]),
            ErrorKind::MissingRequiredArgument,
            "--rows 必填"
        );
        assert_eq!(
            kind(&["--rows", "1"]),
            ErrorKind::MissingRequiredArgument,
            "--replay-archive 必填"
        );
    }

    #[test]
    fn backup_subcommand_parses_output_and_data_dir() {
        let cli = Cli::try_parse_from([
            "nomicore",
            "--data-dir",
            "/source-data",
            "backup",
            "--output",
            "/backups/backup-1",
        ])
        .unwrap();
        assert_eq!(cli.data_dir, PathBuf::from("/source-data"));
        assert!(matches!(
            cli.command,
            Some(Command::Backup { output }) if output == PathBuf::from("/backups/backup-1")
        ));
    }

    #[test]
    fn restore_subcommand_parses_bundle_and_destination() {
        let cli = Cli::try_parse_from([
            "nomicore",
            "restore",
            "--bundle",
            "/backups/backup-1",
            "--destination-data-dir",
            "/restored-data",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Restore {
                bundle,
                destination_data_dir,
            }) if bundle == PathBuf::from("/backups/backup-1")
                && destination_data_dir == PathBuf::from("/restored-data")
        ));
    }

    #[test]
    fn backup_and_restore_require_their_paths() {
        let backup = match Cli::try_parse_from(["nomicore", "backup"]) {
            Ok(_) => panic!("backup without --output must fail"),
            Err(error) => error,
        };
        assert_eq!(backup.kind(), ErrorKind::MissingRequiredArgument);

        let restore =
            match Cli::try_parse_from(["nomicore", "restore", "--bundle", "/bundle"]) {
                Ok(_) => panic!("restore without --destination-data-dir must fail"),
                Err(error) => error,
            };
        assert_eq!(restore.kind(), ErrorKind::MissingRequiredArgument);
    }

    #[test]
    fn backup_and_restore_long_help_state_portable_scope() {
        let command = Cli::command();
        let backup = command
            .find_subcommand("backup")
            .unwrap()
            .clone()
            .render_long_help()
            .to_string();
        assert!(backup.contains("Custom external workspaces"));
        assert!(backup.contains("logs"));
        assert!(backup.contains("caches"));
        assert!(backup.contains("sensitive data"));

        let restore = command
            .find_subcommand("restore")
            .unwrap()
            .clone()
            .render_long_help()
            .to_string();
        assert!(restore.contains("Custom external workspaces"));
        assert!(restore.contains("storage-generation"));
    }

    /// Regression: two stacked `#[arg(env = …)]` attributes on `data_dir`
    /// made clap silently drop `NOMIFUN_DATA_DIR` (the documented primary
    /// name) while only `FLOWY_DATA_DIR` took effect. The alias is now applied
    /// post-parse via `apply_data_dir_env_alias`. These tests pass explicit
    /// value sources/aliases instead of mutating process env, so they stay
    /// safe under the parallel test harness.
    #[test]
    fn data_dir_env_alias_applies_only_over_compiled_default() {
        use clap::parser::ValueSource;

        let alias = || Some(Ok(PathBuf::from("/alias-data")));

        // Neither flag nor FLOWY_DATA_DIR given → the alias fills the default.
        let mut dir = PathBuf::from("/channel-default");
        super::apply_data_dir_env_alias(Some(ValueSource::DefaultValue), &mut dir, alias())
            .unwrap();
        assert_eq!(dir, PathBuf::from("/alias-data"));

        // Explicit --data-dir beats the alias.
        let mut dir = PathBuf::from("/from-flag");
        super::apply_data_dir_env_alias(Some(ValueSource::CommandLine), &mut dir, alias())
            .unwrap();
        assert_eq!(dir, PathBuf::from("/from-flag"));

        // The clap-bound FLOWY_DATA_DIR beats the NOMIFUN_DATA_DIR alias
        // (same precedence as the desktop shell's resolve_data_dir_from_env).
        let mut dir = PathBuf::from("/from-flowy-env");
        super::apply_data_dir_env_alias(Some(ValueSource::EnvVariable), &mut dir, alias())
            .unwrap();
        assert_eq!(dir, PathBuf::from("/from-flowy-env"));

        // Alias unset → the compiled-in default survives.
        let mut dir = PathBuf::from("/channel-default");
        super::apply_data_dir_env_alias(Some(ValueSource::DefaultValue), &mut dir, None)
            .unwrap();
        assert_eq!(dir, PathBuf::from("/channel-default"));
    }

    #[test]
    fn data_dir_env_alias_rejects_empty_value() {
        use clap::parser::ValueSource;

        let mut dir = PathBuf::from("/channel-default");
        let err = super::apply_data_dir_env_alias(
            Some(ValueSource::DefaultValue),
            &mut dir,
            Some(super::parse_non_empty_path("   ")),
        )
        .expect_err("empty NOMIFUN_DATA_DIR must be rejected, not defaulted");
        assert!(
            err.contains("must not be empty"),
            "error should explain the empty-value slip, got: {err}"
        );
        assert_eq!(
            dir,
            PathBuf::from("/channel-default"),
            "a rejected alias must not clobber the parsed value"
        );
    }

    /// A present but non-UTF8 NOMIFUN_DATA_DIR must fail fast like clap's
    /// `InvalidUtf8` on the FLOWY_DATA_DIR binding — never silently fall back
    /// to the default data dir.
    #[cfg(windows)]
    #[test]
    fn data_dir_env_value_rejects_non_utf8_instead_of_ignoring() {
        use std::os::windows::ffi::OsStringExt;

        let lone_surrogate = std::ffi::OsString::from_wide(&[0xD800]);
        let mapped = super::data_dir_env_value(Some(lone_surrogate))
            .expect("a set value must map to a result, not disappear");
        let err = mapped.expect_err("non-UTF8 value must be rejected");
        assert!(
            err.contains("UTF-8"),
            "error should name the encoding problem, got: {err}"
        );

        assert!(super::data_dir_env_value(None).is_none());
        assert_eq!(
            super::data_dir_env_value(Some(std::ffi::OsString::from("/valid-dir")))
                .unwrap()
                .unwrap(),
            PathBuf::from("/valid-dir")
        );
    }

    #[test]
    fn data_dir_flag_overrides_env_and_default() {
        // No env mutation: the flag must win regardless of any ambient
        // FLOWY_DATA_DIR in the dev shell running the tests.
        let with_flag =
            Cli::try_parse_from(["nomicore", "--data-dir", "/explicit-data"]).unwrap();
        assert_eq!(with_flag.data_dir, PathBuf::from("/explicit-data"));
    }

    /// Guard: `parse_args_with_data_dir_env_alias` addresses the data-dir arg
    /// by the string id `"data_dir"`. A field rename makes `value_source`
    /// panic in debug builds but return `None` in release builds — silently
    /// disabling the `NOMIFUN_DATA_DIR` alias again. Fail loudly here instead.
    #[test]
    fn cli_command_exposes_data_dir_arg_id() {
        assert!(
            Cli::command().get_arguments().any(|a| a.get_id() == "data_dir"),
            "the data_dir arg id must exist for Cli::parse_with_data_dir_env_alias"
        );
    }
}
