//! `nomicore learning-smoke`（wayfinder 票 s1）：学习结构生成管线的无头真机
//! 冒烟入口。与应用同接线（DB pool → `LearningService::new` +
//! `set_generation_dependencies`；provider 解析复用 `resolve_provider_config`
//! 现链，不建第二套）；缺省**从零临时 SQLite**（跑 nomifun-db 迁移到临时
//! 文件，learnhub smoke-loop「新建干净临时目录」纪律），`--db` 可指开发库
//! （须已是 v3 库；本命令不做 v3 门禁——provider 凭据就在库里，临时库没有
//! 可用 provider 时命令会如实失败）。
//!
//! - `structure`：双产物生成 → gd.* 契约门 + 门口对账 → `structure_json`
//!   落列；机械判据 = 落列后重读快照、本地重验双契约与对账（失败非零退出）
//!   + 零生长任务在册（e3 声明窗口：结构完成即停，不自动点火首批）。
//!   运行必挂 [`nomifun_ai_agent::ArchivingCompleter`]（观测存档
//!   `<data-dir>/observation/learning-smoke/<run>/`）。
//! - `json`：json_object 能力读数（合法 JSON 率 / 空内容 / 怪癖分类）；
//!   **读数面非门禁**——唯一硬判据 = 全灭 0/n；探测调用直调内层 completer，
//!   不混入管线档案（learnhub smoke-json 纪律）。

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};

use nomifun_ai_agent::archiving_completer::ArchivingCompleter;
use nomifun_ai_agent::LiveLearningCompleter;
use nomifun_common::{ProviderId, UserId};
use nomifun_db::sqlx;
use nomifun_db::{IUserRepository, SqliteProviderModelRepository, SqliteProviderRepository, SqliteUserRepository};
use nomifun_learning::{
    CourseGenerationMode, CourseKind, GenerateCourseRequest, GenerateLessonRequest,
    LearningCompleter, LearningService, RawCallChannel,
};
// la2 教练循环探针（coach-loop-replay 臂）的门事实装配与内核消费面。
use nomifun_learning::{
    parse_alias_records, CoachGateFacts, ConceptCoverage, RegistryEntry, ALIAS_ACTIVE,
    ALIAS_DOC_VERSION,
};

use crate::cli::{Cli, LearningSmokeCommand, PromptReplayChannel, StagedReplayFreeze, StagedReplayTableBlocks};

pub async fn run_learning_smoke(cli: &Cli, command: LearningSmokeCommand) -> Result<ExitCode> {
    // 冒烟是唯一的无头真机面：门级剪枝/归一/落库失败只走 tracing。不初始化
    // 订阅者，CLI 进程里这些留痕全部丢失（审计纪律要求可见）。
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .with_writer(std::io::stderr)
        .try_init();
    match command {
        LearningSmokeCommand::Xp { db } => run_xp(cli, db).await,
        LearningSmokeCommand::Quiz { db, provider, model } => {
            run_quiz(cli, db, provider, model).await
        }
        LearningSmokeCommand::Content {
            db,
            provider,
            model,
        } => run_content(cli, db, provider, model).await,
        LearningSmokeCommand::Course {
            dir,
            goal,
            name,
            lessons,
            triage_only,
            plan_only,
            report_json,
            db,
            provider,
            model,
        } => {
            run_course(
                cli,
                dir,
                goal,
                name,
                lessons,
                triage_only,
                plan_only,
                report_json,
                db,
                provider,
                model,
            )
            .await
        }
        LearningSmokeCommand::Mount {
            db,
            provider,
            model,
        } => run_mount(cli, db, provider, model).await,
        LearningSmokeCommand::Repair {
            db,
            provider,
            model,
        } => run_repair(cli, db, provider, model).await,
        LearningSmokeCommand::Maintenance {
            db,
            provider,
            model,
        } => run_maintenance(cli, db, provider, model).await,
        LearningSmokeCommand::Basis {
            db,
            provider,
            model,
        } => run_basis(cli, db, provider, model).await,
        LearningSmokeCommand::Structure {
            goal,
            proficiency,
            basis,
            db,
            provider,
            model,
        } => {
            run_structure(cli, goal, proficiency, basis, db, provider, model).await
        }
        LearningSmokeCommand::Json {
            db,
            provider,
            model,
            calls,
        } => run_json(cli, db, provider, model, calls).await,
        LearningSmokeCommand::Grade {
            db,
            provider,
            model,
        } => run_grade(cli, db, provider, model).await,
        LearningSmokeCommand::Grow {
            goal,
            batches,
            db,
            provider,
            model,
        } => run_grow(cli, goal, batches, db, provider, model, false).await,
        LearningSmokeCommand::Loop {
            goal,
            rounds,
            db,
            provider,
            model,
        } => run_grow(cli, goal, rounds, db, provider, model, true).await,
        LearningSmokeCommand::ReviewReplay {
            db,
            provider,
            model,
            t1,
            replay_archive,
            rows,
        } => match replay_archive {
            // 档案重放是 opt-in 的另一条臂（run_archive_review_replay）；不传
            // --replay-archive 走原两条臂，行为不变。
            Some(archive) => {
                run_archive_review_replay(cli, archive, rows, db, provider, model).await
            }
            None => run_review_replay(cli, db, provider, model, t1).await,
        },
        LearningSmokeCommand::PromptReplay {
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
        } => {
            run_prompt_replay(
                cli,
                PromptReplayArgs {
                    archive: replay_archive,
                    rows,
                    channel: channel.map(|channel| match channel {
                        PromptReplayChannel::Coach => nomifun_learning::RawCallChannel::Coach,
                        PromptReplayChannel::Review => nomifun_learning::RawCallChannel::Review,
                    }),
                    system_file,
                    insert_file,
                    insert_before,
                    problems_file,
                    runs,
                    db,
                    provider,
                    model,
                },
            )
            .await
        }
        LearningSmokeCommand::StagedReplay {
            replay_archive,
            rows,
            runs,
            freeze,
            table_blocks,
            db,
            provider,
            model,
        } => {
            run_staged_replay(
                cli,
                StagedReplayArgs {
                    archive: replay_archive,
                    rows,
                    runs,
                    freeze_on: matches!(freeze, StagedReplayFreeze::On),
                    whole_table_blocks: matches!(table_blocks, StagedReplayTableBlocks::Whole),
                    db,
                    provider,
                    model,
                },
            )
            .await
        }
        LearningSmokeCommand::LoopReplay {
            replay_archive,
            rows,
            runs,
            max_turns,
            db,
            provider,
            model,
        } => {
            run_loop_replay(
                cli,
                LoopReplayArgs {
                    archive: replay_archive,
                    rows,
                    runs,
                    max_turns,
                    db,
                    provider,
                    model,
                },
            )
            .await
        }
        LearningSmokeCommand::CoachLoopReplay {
            goal,
            runs,
            db,
            provider,
            model,
            max_turns,
        } => run_coach_loop_replay(cli, goal, runs, db, provider, model, max_turns).await,
    }
}

struct SmokeWiring {
    service: Arc<LearningService>,
    /// 传统课程冒烟档要先把本地 md 目录写成知识库，再交给生成管线采样。
    knowledge: Arc<nomifun_knowledge::KnowledgeService>,
    pool: nomifun_db::sqlx::SqlitePool,
    owner: UserId,
    /// 长任务 finish 行的进程内捕获（e1 相位耗时读数行）：观测旁路在落
    /// jsonl 的同时留一份内存序——各档读数行从这里取数，`--db` 复用时不受
    /// 历史行污染。
    task_finishes: Arc<Mutex<Vec<serde_json::Value>>>,
    /// 课时引擎的瞬断注入计数（e4 content 档判据面）：>0 时每次课时 LLM
    /// 开流注入一次瞬断并扣减，归零后透传。恒 0 = 纯透传（其余档零影响）。
    lesson_flaky_remaining: Arc<std::sync::atomic::AtomicUsize>,
    /// 保持临时目录存活到命令结束（缺省从零临时库时非空）。
    _temp: Option<tempfile::TempDir>,
    /// provider 仓库 + 加密键（la1 loop-replay 与 la2 coach-loop-replay 臂的
    /// LlmProvider 解析面：`resolve_loop_provider` / OneShotDeps 同三件——与
    /// live completer 及 outline/lesson 引擎接线共用同一装配，不再各自重算）。
    provider_repo: Arc<dyn nomifun_db::IProviderRepository>,
    provider_model_repo: Arc<dyn nomifun_db::IProviderModelRepository>,
    encryption_key: [u8; 32],
}

/// 与应用相同的组合根接线：开库（临时或 --db）→ provider 仓库 + 加密键 →
/// LiveLearningCompleter（可包 ArchivingCompleter）→ LearningService。
/// 返回 (wiring, 管线 completer 即 Archiving 挂载结果, 内层 live completer)。
async fn wire(
    cli: &Cli,
    db: Option<&Path>,
    provider: Option<&str>,
    model: Option<&str>,
    archive: bool,
) -> Result<(
    SmokeWiring,
    Option<Arc<ArchivingCompleter>>,
    Arc<dyn LearningCompleter>,
)> {
    if provider.is_some() != model.is_some() {
        anyhow::bail!("--provider and --model must be provided together");
    }
    let (pool, _temp) = match db {
        Some(path) => {
            let database = nomifun_db::init_database(path).await?;
            (database.pool().clone(), None)
        }
        None => {
            let temp = tempfile::tempdir()?;
            let database =
                nomifun_db::init_database(temp.path().join("smoke.sqlite").as_path()).await?;
            (database.pool().clone(), Some(temp))
        }
    };
    let owner_id = owner_id_string(&pool).await;

    // 加密键：与应用同链（JWT_SECRET env → 库内安装者 jwt_secret → 固定回退）。
    // 回退分支只发生在无凭据可解的临时库上——键不匹配任何存量密文，无碍。
    let user_repo: Arc<dyn IUserRepository> = Arc::new(SqliteUserRepository::new(pool.clone()));
    let secret = match std::env::var("JWT_SECRET").ok().filter(|secret| !secret.is_empty()) {
        Some(secret) => secret,
        None => match user_repo.get_system_user().await? {
            Some(owner) if !owner.jwt_secret.as_deref().unwrap_or_default().is_empty() => {
                owner.jwt_secret.unwrap()
            }
            _ => "learning-smoke-no-credentials".to_owned(),
        },
    };
    let encryption_key =
        crate::config::load_or_create_data_encryption_key(&cli.data_dir, &secret)?;

    let provider_repo = Arc::new(SqliteProviderRepository::new(pool.clone()));
    let provider_model_repo = Arc::new(SqliteProviderModelRepository::new(pool.clone()));
    let live: Arc<dyn LearningCompleter> = Arc::new(LiveLearningCompleter {
        provider_repo: provider_repo.clone() as Arc<dyn nomifun_db::IProviderRepository>,
        provider_model_repo: provider_model_repo.clone(),
        encryption_key,
        workspace: cli.data_dir.clone(),
    });
    let archiving = if archive {
        let obs_root = cli.data_dir.join("observation").join("learning-smoke");
        let archiving = Arc::new(ArchivingCompleter::new(live.clone(), &obs_root)?);
        println!("observation archive: {}", archiving.run_dir().display());
        Some(archiving.clone())
    } else {
        None
    };
    let pipeline: Arc<dyn LearningCompleter> = archiving
        .clone()
        .map(|archiving| archiving as Arc<dyn LearningCompleter>)
        .unwrap_or_else(|| live.clone());

    let knowledge_service = Arc::new(nomifun_knowledge::KnowledgeService::new(
        Arc::new(nomifun_db::SqliteKnowledgeRepository::new(pool.clone())),
        cli.data_dir.clone().as_path(),
        nomifun_knowledge::KnowledgeEventEmitter::new(
            Arc::new(NoopEventSink),
            Arc::from(owner_id.as_str()),
        ),
    ));
    let service = Arc::new(LearningService::new(pool.clone()));
    service.set_generation_dependencies(knowledge_service.clone(), pipeline);
    // 铸名门外部通行名证据（m11 双臂开关面）：接线 DDG 无 key 搜索提供方；
    // `NOMI_LEARNING_MINT_RESEARCH=off` 臂在机制内零搜索（off = 现行为）。
    // 接线失败 = 零搜索（fail-open 同律），只留一行提示。
    match flowy_web::provider::DuckDuckGoSearchProvider::try_new() {
        Ok(provider) => {
            service.set_mint_search_provider(std::sync::Arc::new(provider));
        }
        Err(error) => {
            eprintln!("[mint-research] search provider unavailable, zero searches: {error}");
        }
    }
    // 传统课程（知识库 → 大纲）走与应用同款的双循环大纲引擎；此前的
    // smoke 档只覆盖学习图/课时内容，这条管线一直没有无头真机入口。
    service.set_course_outline_engine(Arc::new(
        nomifun_ai_agent::LiveCourseOutlineAgentEngine {
            service: service.clone(),
            deps: nomifun_ai_agent::OneShotDeps {
                provider_repo: provider_repo.clone() as Arc<dyn nomifun_db::IProviderRepository>,
                provider_model_repo: provider_model_repo.clone(),
                encryption_key,
                workspace: cli.data_dir.clone(),
            },
        },
    ));
    // 课时内容 agent 引擎（j07 content 冒烟需要）：与应用同款接线——引擎
    // 自行解析 provider（OneShotDeps），不经管线 completer。首轮观测钩子把
    // system/user 追加进本次运行的 calls.jsonl（k03/k05 双臂读数面）。
    // e4：provider 装饰钩子挂共享瞬断计数——计数 >0 时每次课时 LLM 开流
    // 掐断一次（content 档瞬断臂的注入面），归零透传（其余档零影响）。
    let lesson_flaky_remaining = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let flaky_counter = Arc::clone(&lesson_flaky_remaining);
    let lesson_observer = archiving.as_ref().map(|archiving| {
        let path = archiving.run_dir().join("calls.jsonl");
        Arc::new(move |record: serde_json::Value| {
            use std::io::Write;
            let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
            else {
                return;
            };
            let _ = writeln!(file, "{record}");
        }) as Arc<dyn Fn(serde_json::Value) + Send + Sync>
    });
    service.set_lesson_engine(Arc::new(
        nomifun_ai_agent::LiveLessonContentAgentEngine {
            service: service.clone(),
            deps: nomifun_ai_agent::OneShotDeps {
                provider_repo: provider_repo.clone() as Arc<dyn nomifun_db::IProviderRepository>,
                provider_model_repo: provider_model_repo.clone(),
                encryption_key,
                workspace: cli.data_dir.clone(),
            },
            round_logs: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            prompt_observer: lesson_observer,
            round_observer: Some(nomifun_ai_agent::lesson_rounds_file_observer(
                cli.data_dir.join("observation"),
            )),
            provider_decorator: Some(Arc::new(move |provider| {
                nomifun_ai_agent::flaky_provider::FlakyStreamProvider::new(
                    provider,
                    Arc::clone(&flaky_counter),
                )
            })),
        },
    ));
    // 长任务观测旁路（与应用同形）：begin/finish JSONL 落观测目录；finish
    // 行同时留一份进程内捕获（e1 相位耗时读数行的取数面）。
    let task_finishes: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
    {
        let observation_dir = cli.data_dir.join("observation").join("learning-smoke");
        let captures = Arc::clone(&task_finishes);
        service.set_generation_task_observer(Arc::new(move |line: &str| {
            use std::io::Write;
            let _ = std::fs::create_dir_all(&observation_dir);
            let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(observation_dir.join("learning-tasks.jsonl"))
            else {
                return;
            };
            let _ = writeln!(file, "{line}");
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(line) {
                if value["type"] == "finish" {
                    captures.lock().unwrap().push(value);
                }
            }
        }));
    }

    Ok((
        SmokeWiring {
            service,
            knowledge: knowledge_service,
            pool,
            owner: UserId::parse(&owner_id)?,
            task_finishes,
            lesson_flaky_remaining,
            _temp,
            provider_repo: provider_repo.clone() as Arc<dyn nomifun_db::IProviderRepository>,
            provider_model_repo,
            encryption_key,
        },
        archiving,
        live,
    ))
}

/// 打印某类任务的 finish 读数行（e1 相位耗时读数）：本进程捕获的该类全部
/// finish（多节点 content 档逐条列出）。读数面非门禁——jsonl 是全量留档，
/// 这里只是人读摘要。
fn print_phase_readings(finishes: &[serde_json::Value], kind: &str) {
    let rows: Vec<&serde_json::Value> = finishes
        .iter()
        .filter(|line| line["kind"] == kind)
        .collect();
    if rows.is_empty() {
        println!("phase reading ({kind}): no finish line captured this run");
        return;
    }
    for (index, finish) in rows.iter().enumerate() {
        println!(
            "phase reading ({kind} {}/{}): state={} elapsed_ms={} llm_calls={} input_chars={} output_chars={}",
            index + 1,
            rows.len(),
            finish["state"],
            finish["elapsed_ms"],
            finish["llm_calls"],
            finish["input_chars"],
            finish["output_chars"],
        );
    }
}

async fn owner_id_string(pool: &nomifun_db::sqlx::SqlitePool) -> String {
    nomifun_db::installation_owner_id(pool).await.unwrap_or_else(|_| {
        // init_database 保证安装者行存在；此兜底仅为类型完整。
        String::new()
    })
}

struct NoopEventSink;

impl nomifun_realtime::UserEventSink for NoopEventSink {
    fn send_to_user(
        &self,
        _user_id: &str,
        _event: nomifun_api_types::WebSocketMessage<serde_json::Value>,
    ) {
    }
}

/// 递归收集目录下的 Markdown 文件，返回 `(库内相对路径, 正文)`，按路径
/// 字典序排序——与采样器的结构信号同一口径（课程式库的 `01-`…`09-`
/// 前缀就是阅读顺序）。
fn collect_markdown_files(root: &Path) -> Result<Vec<(String, String)>> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, String)>) -> Result<()> {
        let mut entries: Vec<std::fs::DirEntry> = std::fs::read_dir(dir)?
            .collect::<std::io::Result<Vec<_>>>()?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            let file_type = entry.file_type()?;
            if file_type.is_dir() {
                walk(root, &path, out)?;
            } else if file_type.is_file()
                && path
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("md"))
            {
                let relative = path
                    .strip_prefix(root)?
                    .to_string_lossy()
                    .replace('\\', "/");
                let content = std::fs::read_to_string(&path)
                    .with_context(|| format!("failed to read {}", path.display()))?;
                out.push((relative, content));
            }
        }
        Ok(())
    }

    let mut files = Vec::new();
    walk(root, root, &mut files)?;
    files.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(files)
}

/// 多库采样路径带 `{库名}/rel` 命名空间；单库是裸路径。两种形状都归一到
/// 库内相对路径，才能和上传清单比对。
fn strip_kb_namespace<'a>(path: &'a str, kb_name: &str) -> &'a str {
    path.strip_prefix(kb_name)
        .and_then(|rest| rest.strip_prefix('/'))
        .unwrap_or(path)
}

fn chapter_key(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn chapter_number(path: &str) -> Option<u32> {
    let head = chapter_key(path).split('-').next()?;
    // 两种常见的教材命名：`01-标题.md` 与 `ch01-01-标题.md`。
    let digits = head.strip_prefix("ch").unwrap_or(head);
    digits.parse().ok()
}

/// 有 N 个课时要抽看正文时，按课程顺序均匀取点；只要一节就取正中，
/// 避免总看“前言/安装”这类入口课而看不到后半本教材的接地情况。
fn lesson_picks(total: usize, wanted: usize) -> Vec<usize> {
    if total == 0 || wanted == 0 {
        return Vec::new();
    }
    if wanted >= total {
        return (0..total).collect();
    }
    if wanted == 1 {
        return vec![total / 2];
    }
    (0..wanted)
        .map(|index| index * (total - 1) / (wanted - 1))
        .collect()
}

/// `learning-smoke course`：传统课程（知识库 → 大纲）真机冒烟。先用本地
/// md 目录建一个受管知识库，再走与应用同款的 `generate_course`（目标感知
/// 采样 + 双循环大纲 + 导入），最后按需生成若干课时正文。机械判据只锁
/// “管线走通 + 来源可解析”；章节覆盖率、顺序与采样披露作为负优化读数
/// 打印——完整教材被截断/乱序是产品问题，不应被冒烟入口藏起来。
#[allow(clippy::too_many_arguments)]
async fn run_course(
    cli: &Cli,
    dir: PathBuf,
    goal: String,
    name: Option<String>,
    lessons: usize,
    triage_only: bool,
    plan_only: bool,
    report_json: Option<PathBuf>,
    db: Option<PathBuf>,
    provider: Option<String>,
    model: Option<String>,
) -> Result<ExitCode> {
    if goal.trim().is_empty() {
        eprintln!("--goal must not be empty");
        return Ok(ExitCode::from(2));
    }
    if !dir.is_dir() {
        eprintln!("--dir must be an existing directory: {}", dir.display());
        return Ok(ExitCode::from(2));
    }
    let files = collect_markdown_files(&dir)?;
    if files.is_empty() {
        eprintln!("--dir contains no markdown files: {}", dir.display());
        return Ok(ExitCode::from(2));
    }
    let total_bytes: usize = files.iter().map(|(_, content)| content.len()).sum();

    let (wiring, _archiving, _live) =
        wire(cli, db.as_deref(), provider.as_deref(), model.as_deref(), true).await?;
    let base_name = name.unwrap_or_else(|| {
        dir.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "learning-smoke-kb".to_owned())
    });
    let base = wiring
        .knowledge
        .create_base(&base_name, "learning-smoke course KB", None, None)
        .await?;
    let kb_name = base.name.clone();
    let kb_id = base.knowledge_base_id.clone();
    let written = wiring
        .knowledge
        .upload_files_batch(kb_id.as_str(), &files)
        .await?;
    println!(
        "[1/3] knowledge base {} ({}): {} files, {} bytes written",
        kb_id.as_str(),
        kb_name,
        written,
        total_bytes
    );

    // t5 变体：--triage-only / --plan-only 不建课,直接跑清点(分诊[/结构
    // 计划])并打印读数;报告(可选)按档位落 triage[/plan]。
    if triage_only || plan_only {
        let completer: Arc<dyn LearningCompleter> = _archiving
            .clone()
            .map(|archiving| archiving as Arc<dyn LearningCompleter>)
            .unwrap_or_else(|| _live.clone());
        return run_course_stage_reports(
            &wiring,
            completer,
            &kb_id,
            goal.trim(),
            plan_only,
            report_json.as_deref(),
        )
        .await;
    }

    let uploaded_paths: BTreeSet<String> =
        files.iter().map(|(path, _)| path.clone()).collect();
    let provider_id = provider
        .as_deref()
        .map(ProviderId::parse)
        .transpose()
        .map_err(|error| anyhow::anyhow!("invalid provider id: {error}"))?;
    let request = GenerateCourseRequest {
        knowledge_base_id: None,
        knowledge_base_ids: vec![kb_id],
        description: None,
        domain: None,
        provider_id: provider_id.clone(),
        model: model.clone(),
        mode: CourseGenerationMode::OnDemand,
        course_kind: CourseKind::Traditional,
        proficiency_statement: None,
        learner_basis: None,
        teaching_style: None,
        goal: Some(goal.trim().to_owned()),
    };
    println!("[2/3] goal-aware sampling + outline generation …");
    let detail = match wiring.service.generate_course(&wiring.owner, request).await {
        Ok(detail) => detail,
        Err(error) => {
            eprintln!("course generation FAILED: {error}");
            return Ok(ExitCode::from(2));
        }
    };
    println!(
        "[3/3] course {} — {} ({} modules, {} lessons)",
        detail.course.id.as_str(),
        detail.course.title,
        detail.modules.len(),
        detail.course.total_lessons
    );
    // t5 报告（可选）：full 档落的是库里的快照信封（triage/plan/coverage
    // 四件套原样），便于与 --triage-only/--plan-only 档对账；回退/描述流
    // 建的课没有信封——如实写 null,不伪造。
    if let Some(report_path) = report_json.as_deref() {
        let snapshot_json: Option<String> = nomifun_db::sqlx::query_scalar(
            "SELECT course_source_plan_json FROM learning_courses WHERE course_id = ?",
        )
        .bind(detail.course.id.as_str())
        .fetch_optional(&wiring.pool)
        .await
        .map_err(|error| anyhow::anyhow!("failed to read course source plan: {error}"))?
        .flatten();
        let report = match snapshot_json.as_deref().map(serde_json::from_str::<serde_json::Value>) {
            Some(Ok(envelope)) => envelope,
            Some(Err(error)) => {
                return Err(anyhow::anyhow!("course source plan snapshot unreadable: {error}"))
            }
            None => serde_json::json!({
                "course_id": detail.course.id.as_str(),
                "source_plan": serde_json::Value::Null,
                "note": "course built without the plan pipeline (fallback or description flow)",
            }),
        };
        write_course_report(Some(report_path), &report)?;
        println!("report: {}", report_path.display());
    }
    match detail.course.sampling.as_ref() {
        Some(sampling) => {
            println!(
                "sampling: total={} sampled={} coherence={} low_score={} goal_fallback={}",
                sampling.total_files,
                sampling.sampled_files,
                sampling.coherence_files,
                sampling.low_score_files,
                sampling.goal_fallback
            );
            if !sampling.low_score_examples.is_empty() {
                println!(
                    "  low-score examples: {}",
                    sampling.low_score_examples.join(", ")
                );
            }
        }
        None => println!("sampling: <none>"),
    }

    let mut all_lessons = Vec::new();
    let mut referenced_chapters = BTreeSet::new();
    let mut unresolved_sources = Vec::new();
    let mut lessons_without_source = Vec::new();
    let mut module_centers: Vec<(usize, u32, String)> = Vec::new();
    for (module_index, module) in detail.modules.iter().enumerate() {
        println!("\n## module: {}", module.title);
        let mut module_chapters: Vec<u32> = Vec::new();
        for lesson in &module.lessons {
            let sources: Vec<&nomifun_learning::SourceSpan> = if lesson.sources.is_empty() {
                lesson.source.iter().collect()
            } else {
                lesson.sources.iter().collect()
            };
            let mut relative_paths = Vec::new();
            for source in &sources {
                let relative = strip_kb_namespace(&source.path, &kb_name);
                if !uploaded_paths.contains(relative) {
                    unresolved_sources.push(format!("{} -> {}", lesson.title, source.path));
                }
                let key = chapter_key(relative).to_owned();
                referenced_chapters.insert(key);
                if let Some(number) = chapter_number(relative) {
                    // 模块的结构位置用“被引章节的中位数”：低章多半是前置
                    // 引用（讲 rehash 回引第 03 章），高章多半是对照
                    // （讲 HashMap 顺带提 TreeMap），两者都不该把模块
                    // 整体抬到错误的位置。
                    module_chapters.push(number);
                }
                relative_paths.push(relative.to_owned());
            }
            if sources.is_empty() {
                lessons_without_source.push(lesson.title.clone());
            }
            println!(
                "- [{}] {}  <- {}",
                lesson.id.as_str(),
                lesson.title,
                if relative_paths.is_empty() {
                    "<no source>".to_owned()
                } else {
                    relative_paths.join(", ")
                }
            );
            all_lessons.push(lesson);
        }
        if !module_chapters.is_empty() {
            module_chapters.sort_unstable();
            let median = module_chapters[module_chapters.len() / 2];
            module_centers.push((module_index + 1, median, module.title.clone()));
        }
    }

    let uploaded_chapters: BTreeSet<String> = uploaded_paths
        .iter()
        .map(|path| chapter_key(path).to_owned())
        .collect();
    let missing_chapters: Vec<&String> = uploaded_chapters
        .difference(&referenced_chapters)
        .collect();
    // 前言/目录不是教学内容；把“正文章覆盖”单独列一行，避免 18/19 的
    // 读数被误读成正文缺一章。
    let content_chapters: BTreeSet<String> = uploaded_chapters
        .iter()
        .filter(|chapter| chapter_number(chapter).is_some_and(|number| number >= 2))
        .cloned()
        .collect();
    let missing_content: Vec<&String> = content_chapters
        .difference(&referenced_chapters)
        .collect();
    let mut order_violations = Vec::new();
    let mut highest_seen = 0u32;
    for (position, number, title) in &module_centers {
        if *number < highest_seen {
            order_violations.push(format!(
                "module {position} ({title}) centers on chapter {number:02} after a module centered on chapter {highest_seen:02}"
            ));
        }
        highest_seen = highest_seen.max(*number);
    }
    println!("\n--- negative-optimization readings ---");
    println!(
        "file coverage: {}/{} referenced (missing: {})",
        uploaded_chapters.len() - missing_chapters.len(),
        uploaded_chapters.len(),
        if missing_chapters.is_empty() {
            "<none>".to_owned()
        } else {
            missing_chapters
                .iter()
                .map(|chapter| chapter.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        }
    );
    println!(
        "content coverage (chapters 02+): {}/{} referenced (missing: {})",
        content_chapters.len() - missing_content.len(),
        content_chapters.len(),
        if missing_content.is_empty() {
            "<none>".to_owned()
        } else {
            missing_content
                .iter()
                .map(|chapter| chapter.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        }
    );
    println!(
        "module order violations: {}",
        if order_violations.is_empty() {
            "<none>".to_owned()
        } else {
            order_violations.join("; ")
        }
    );
    println!(
        "lessons without a source: {}",
        if lessons_without_source.is_empty() {
            "<none>".to_owned()
        } else {
            lessons_without_source.join(", ")
        }
    );
    println!(
        "unresolved source paths: {}",
        if unresolved_sources.is_empty() {
            "<none>".to_owned()
        } else {
            unresolved_sources.join("; ")
        }
    );

    if detail.modules.is_empty() || all_lessons.is_empty() {
        eprintln!("course has no modules/lessons");
        return Ok(ExitCode::from(2));
    }
    if !unresolved_sources.is_empty() {
        eprintln!("course references source paths that do not exist in the uploaded base");
        return Ok(ExitCode::from(2));
    }
    if !lessons_without_source.is_empty() {
        eprintln!("kb-flow course has lessons without a source");
        return Ok(ExitCode::from(2));
    }

    let picks = lesson_picks(all_lessons.len(), lessons);
    let mut body_failures = 0usize;
    for (ordinal, index) in picks.iter().enumerate() {
        let lesson = all_lessons[*index];
        println!(
            "\n### lesson body {}/{}: [{}] {}",
            ordinal + 1,
            picks.len(),
            lesson.id.as_str(),
            lesson.title
        );
        let request = GenerateLessonRequest {
            provider_id: provider_id.clone(),
            model: model.clone(),
            feedback: None,
        };
        match wiring
            .service
            .generate_lesson_content(&wiring.owner, &lesson.id, &request)
            .await
        {
            Ok(view) => {
                let body_chars: usize = view
                    .sections
                    .iter()
                    .map(|section| section.body_md.chars().count())
                    .sum();
                println!(
                    "generated={} sections={} body_chars={} activities={}",
                    view.generated,
                    view.sections.len(),
                    body_chars,
                    view.activities.len()
                );
                for section in &view.sections {
                    println!(
                        "  - {} [{}] {} chars{}",
                        section.title,
                        section.section_key,
                        section.body_md.chars().count(),
                        if section.degraded { " degraded" } else { "" }
                    );
                }
                let preview: String = view
                    .sections
                    .iter()
                    .flat_map(|section| section.body_md.chars())
                    .take(600)
                    .collect();
                println!("  preview: {}", preview.replace('\n', " "));
            }
            Err(error) => {
                body_failures += 1;
                eprintln!("lesson body generation FAILED for {}: {error}", lesson.title);
            }
        }
    }
    if body_failures > 0 {
        return Ok(ExitCode::from(2));
    }

    println!("\nEXIT=0");
    Ok(ExitCode::SUCCESS)
}

// ── t5 冒烟变体：--triage-only / --plan-only / --report-json ─────────────

/// t5 冒烟变体：清点+分诊（--triage-only）或再跑结构计划（--plan-only），
/// 打印 counts/排除理由/uncertain/chapters/coverage 台账/gaps。读数面非
/// 门禁：triage 档有 warning 也 EXIT=0（票面）；plan 档计划不可用 EXIT=2
/// （该档的目的就是看计划）。
async fn run_course_stage_reports(
    wiring: &SmokeWiring,
    completer: Arc<dyn LearningCompleter>,
    kb_id: &str,
    goal: &str,
    plan_only: bool,
    report_json: Option<&Path>,
) -> Result<ExitCode> {
    let kb_id: nomifun_common::KnowledgeBaseId = kb_id
        .parse()
        .map_err(|error| anyhow::anyhow!("invalid kb id: {error}"))?;
    let (inventory, triage) =
        nomifun_learning::run_kb_triage(&wiring.knowledge, &[kb_id.clone()], goal, Some(completer.as_ref()))
            .await
            .map_err(|error| anyhow::anyhow!("triage failed: {error}"))?;
    print_triage_readout(&triage);
    let mut report = course_report_json(&triage, None);
    if plan_only {
        let plan = nomifun_learning::run_kb_structure(
            &wiring.knowledge,
            &inventory,
            &triage,
            goal,
            Some(completer.as_ref()),
            None,
        )
        .await
        .map_err(|error| anyhow::anyhow!("structure discovery failed: {error}"))?;
        match plan.filter(|plan| plan.is_usable()) {
            Some(plan) => {
                print_plan_readout(&plan);
                report = course_report_json(&triage, Some(&plan));
            }
            None => {
                eprintln!("structure plan unusable (no chapters / degraded empty)");
                write_course_report(report_json, &report)?;
                return Ok(ExitCode::from(2));
            }
        }
    }
    write_course_report(report_json, &report)?;
    println!("\nEXIT=0");
    Ok(ExitCode::SUCCESS)
}

/// 分诊读数：七角色计数 + degraded + 排除/重复/uncertain 逐条理由——
/// 「跳过与不确定可见」是无头冒烟的第一读数。
fn print_triage_readout(triage: &nomifun_learning::KbTriageReport) {
    use nomifun_learning::KbTriageRole;
    let counts = &triage.counts;
    let total = counts.core
        + counts.prerequisite
        + counts.practice
        + counts.mixed
        + counts.noise
        + counts.duplicate
        + counts.uncertain;
    println!(
        "triage: total={total} core={} prerequisite={} practice={} mixed={} noise={} duplicate={} uncertain={} degraded={}",
        counts.core,
        counts.prerequisite,
        counts.practice,
        counts.mixed,
        counts.noise,
        counts.duplicate,
        counts.uncertain,
        triage.degraded
    );
    for warning in &triage.warnings {
        println!("  warning: {warning}");
    }
    if !triage.excluded.is_empty() {
        println!("excluded ({}):", triage.excluded.len());
        for entry in &triage.excluded {
            println!(
                "  - [{}] {} :: {}",
                entry.role.as_str(),
                entry.path,
                entry.reason
            );
        }
    }
    if !triage.duplicates.is_empty() {
        println!("duplicates ({}):", triage.duplicates.len());
        for duplicate in &triage.duplicates {
            println!(
                "  - {} -> {} ({})",
                duplicate.path, duplicate.duplicate_of, duplicate.canonical_reason
            );
        }
    }
    let uncertain: Vec<&nomifun_learning::KbTriageFile> = triage
        .files
        .iter()
        .filter(|file| file.role == KbTriageRole::Uncertain)
        .collect();
    if !uncertain.is_empty() {
        println!("uncertain ({}):", uncertain.len());
        for file in uncertain {
            println!("  - {} :: {}", file.rel_path, file.reason);
        }
    }
}

/// 结构计划读数：章/概念/边 + 逐章锚点 + 覆盖台账 + gaps。
fn print_plan_readout(plan: &nomifun_learning::SourcePlan) {
    use nomifun_learning::{FileCoverageStatus, TopicStatus};
    println!(
        "plan: chapters={} concepts={} edges={} degraded={} warnings={}",
        plan.chapters.len(),
        plan.concept_graph.nodes.len(),
        plan.concept_graph.edges.len(),
        plan.degraded,
        plan.warnings.len()
    );
    for (index, chapter) in plan.chapters.iter().enumerate() {
        println!(
            "  {}. {} — anchors={} covers={} type={:?}",
            index + 1,
            chapter.title,
            chapter.source_anchors.len(),
            chapter.covers.len(),
            chapter.content_type
        );
    }
    if !plan.evidence.gaps.is_empty() {
        println!("gaps ({}):", plan.evidence.gaps.len());
        for gap in &plan.evidence.gaps {
            println!("  - {gap}");
        }
    }
    let ledger = &plan.coverage;
    let covered = ledger
        .topics
        .iter()
        .filter(|topic| topic.status == TopicStatus::Covered)
        .count();
    let skipped = ledger
        .topics
        .iter()
        .filter(|topic| topic.status == TopicStatus::Skipped)
        .count();
    let uncertain = ledger
        .topics
        .iter()
        .filter(|topic| topic.status == TopicStatus::Uncertain)
        .count();
    println!(
        "coverage ledger: topics covered={covered} skipped={skipped} uncertain={uncertain}; files covered={} partial={} skipped={} uncertain={}; excluded={}",
        ledger
            .files
            .iter()
            .filter(|file| file.status == FileCoverageStatus::Covered)
            .count(),
        ledger
            .files
            .iter()
            .filter(|file| file.status == FileCoverageStatus::Partial)
            .count(),
        ledger
            .files
            .iter()
            .filter(|file| file.status == FileCoverageStatus::Skipped)
            .count(),
        ledger
            .files
            .iter()
            .filter(|file| file.status == FileCoverageStatus::Uncertain)
            .count(),
        ledger.excluded.len()
    );
    for entry in &ledger.excluded {
        println!(
            "  excluded: [{}] {} :: {}",
            entry.role.as_str(),
            entry.rel_path,
            entry.reason
        );
    }
}

/// 报告 JSON：triage 档 `{triage}`，plan 档 `{triage, plan}`（t1/t2 类型
/// 原样序列化,字段形状与库内信封一致,便于对账）。
fn course_report_json(
    triage: &nomifun_learning::KbTriageReport,
    plan: Option<&nomifun_learning::SourcePlan>,
) -> serde_json::Value {
    let mut report = serde_json::json!({ "triage": triage });
    if let Some(plan) = plan {
        report["plan"] = serde_json::json!(plan);
    }
    report
}

/// 报告落盘（pretty JSON；建父目录）。路径缺席 = 调用方没要报告,no-op。
fn write_course_report(path: Option<&Path>, report: &serde_json::Value) -> Result<()> {
    let Some(path) = path else {
        return Ok(());
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("create report dir {}", parent.display()))?;
    }
    let body = serde_json::to_string_pretty(report).context("serialize course report")?;
    std::fs::write(path, body).with_context(|| format!("write report {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod course_report_tests {
    use super::course_report_json;
    use nomifun_learning::{KbTriageCounts, KbTriageReport};

    fn triage_fixture() -> KbTriageReport {
        KbTriageReport {
            files: Vec::new(),
            counts: KbTriageCounts {
                core: 2,
                noise: 1,
                ..KbTriageCounts::default()
            },
            excluded: Vec::new(),
            duplicates: Vec::new(),
            degraded: false,
            warnings: Vec::new(),
            batch_repair_count: 0,
            still_missing_count: 0,
        }
    }

    /// triage 档只有 triage 面;plan 档带 plan 面(章/概念/覆盖台账原样)。
    #[test]
    fn course_report_carries_triage_and_optional_plan() {
        let triage_only = course_report_json(&triage_fixture(), None);
        assert!(triage_only.get("triage").is_some(), "triage 档必须有 triage 面");
        assert!(
            triage_only.get("plan").is_none(),
            "triage 档不带 plan 面"
        );
        assert_eq!(triage_only["triage"]["counts"]["core"], serde_json::json!(2));

        let mut plan = nomifun_learning::SourcePlan::default();
        plan.chapters = vec![nomifun_learning::PlannedChapter {
            title: "排序入门".to_owned(),
            summary: String::new(),
            learning_objectives: Vec::new(),
            covers: Vec::new(),
            prerequisites: Vec::new(),
            source_anchors: Vec::new(),
            content_type: nomifun_learning::ChapterContentType::Concept,
        }];
        let with_plan = course_report_json(&triage_fixture(), Some(&plan));
        assert_eq!(with_plan["plan"]["chapters"].as_array().unwrap().len(), 1);
        assert!(with_plan["triage"].is_object(), "triage 面恒在");
    }
}

/// 超纲专名抽查词表（overshoot 读数面，软，人工判读）：正文工作词应取自
/// 名单，词表专名未声明地出现在正文 = 读数红，回 #177/#178 续裁。
const OVERSHOOT_TERMS: [&str; 4] = ["布朗运动", "伊藤引理", "GARCH", "维纳过程"];

/// scope 感知 overshoot 计数（p03）：命中词若出现在本节点 intent/scope 声明
/// 原文（装配 user 帧的「创建意图：」「教学范围：」两行）= 声明过的词正文
/// 提及属边界诚实（与 scope_findings 的 MENTION_NEGATIONS 同律），不计 hit；
/// 未声明的命中照计——判据面非门禁不变。
///
/// 豁免粒度留痕（评审修复波 2026-11-05 复核）：票面语义 =「本节点」声明
/// 豁免本节点正文，但归档帧（calls.jsonl 行：ts/method/ok/elapsed_ms/
/// *_chars/system/user/response）**无结构化节点标识**，`LearningCompleter`
/// 接口也无元数据通道——按节点归属收窄需跨 crate 改 trait 签名与全部实现
/// 者，本票不做。现状实现把全部归档帧的声明行拼接统一豁免，即**跨节点
/// 豁免粒度**：content 臂冒烟单节点生成跑（只 L2，`view.sections` 即该节
/// 正文）无差；多节点跑里 A 节声明会豁免 B 节正文未声明的命中（误报豁免
/// 面扩大，读数偏松非偏紧，非门禁不阻塞）——留观，节点归属收窄待观测
/// 通道扩展票。
fn scope_aware_overshoot_hits(declaration_text: &str, body_text: &str) -> usize {
    OVERSHOOT_TERMS
        .iter()
        .filter(|term| body_text.contains(**term) && !declaration_text.contains(**term))
        .count()
}

/// 从装配 user 帧提取声明行原文（「创建意图：」「教学范围：」行——判据9 的
/// 行格式逐字固定，p03 overshoot 豁免的扫描源）。全帧拼接无节点归属——
/// 跨节点豁免粒度留痕见 [`scope_aware_overshoot_hits`]。
fn declaration_lines_from_user_frames<'a>(user_texts: &[&'a str]) -> Vec<&'a str> {
    user_texts
        .iter()
        .flat_map(|user| user.lines())
        .filter(|line| line.starts_with("创建意图：") || line.starts_with("教学范围："))
        .collect()
}

#[cfg(test)]
mod overshoot_readout_tests {
    use super::{declaration_lines_from_user_frames, scope_aware_overshoot_hits};

    /// 两臂形状·豁免臂（p03 票面验收）：真机 run-1793829277050 病历——
    /// scope 声明「不引入 GARCH」+ 正文按声明优先条款写诚实边界句，旧读数
    /// hit=1 与 scope_findings=0 并存（误报）；声明过的词正文提及 = 边界
    /// 诚实，不计 hit。
    #[test]
    fn declared_scope_term_mentioned_in_body_is_exempt() {
        // 声明行原文形状 = 真机档案 content-turn1-user.txt L8-9（行格式逐字
        // 固定，判据9 同款）。
        let declaration = "创建意图：在收益率之后刻画波动率，承接两日换算例题\n\
                           教学范围：教波动率的直观动机与离散度量；不引入 GARCH 模型（范围外内容不教，越界点名不构成引用）";
        let body =
            "波动率可以先用直观的方式刻画；按教学范围声明，这里不引入 GARCH 模型，留待后续。";
        assert_eq!(
            scope_aware_overshoot_hits(declaration, body),
            0,
            "声明过的词正文提及 = 边界诚实，不是超纲（scope-aware 豁免）"
        );
    }

    /// 两臂形状·未豁免臂：正文无豁免地出现超纲专名照计 hit=1（判据面不放宽）。
    #[test]
    fn undeclared_proper_noun_still_counts_as_hit() {
        let declaration = "教学范围：教波动率的直观动机与离散度量";
        let body = "更精细的建模要用布朗运动刻画价格路径。";
        assert_eq!(
            scope_aware_overshoot_hits(declaration, body),
            1,
            "未声明的超纲专名照计 hit（豁免只认声明原文）"
        );
    }

    /// 声明行提取：user 帧里「创建意图：」「教学范围：」两行进豁免扫描源；
    /// 其余行不进。
    #[test]
    fn declaration_lines_extracted_from_user_frames() {
        let user = "课程：内容成色冒烟\n学习目标：理解衍生品的基础计量工具\n\
                    创建意图：在收益率之后刻画波动率\n\
                    教学范围：教波动率的直观动机；不引入 GARCH 模型\n\
                    正文：……GARCH……";
        let lines = declaration_lines_from_user_frames(&[user]);
        assert_eq!(
            lines,
            vec![
                "创建意图：在收益率之后刻画波动率",
                "教学范围：教波动率的直观动机；不引入 GARCH 模型",
            ],
            "声明两行逐行提取（行格式逐字固定）"
        );
    }
}

/// `learning-smoke structure`：从零（或 --db）立一门最小学习图课程，跑结构
/// 生成管线，机械判据自检。
#[allow(clippy::too_many_arguments)]
async fn run_structure(
    cli: &Cli,
    goal: String,
    proficiency: Option<String>,
    basis: Option<String>,
    db: Option<PathBuf>,
    provider: Option<String>,
    model: Option<String>,
) -> Result<ExitCode> {
    if goal.trim().is_empty() {
        eprintln!("--goal must not be empty");
        return Ok(ExitCode::from(2));
    }
    let (wiring, _archiving, _live) =
        wire(cli, db.as_deref(), provider.as_deref(), model.as_deref(), true).await?;
    let model_override = provider
        .as_deref()
        .zip(model.as_deref())
        .map(|(provider, model)| {
            (
                nomifun_common::ProviderId::parse(provider).expect("provider id"),
                model.to_owned(),
            )
        });

    // 最小课程行（HTTP 建课的事务子集——冒烟对象是生成管线本身）。
    let course_id = nomifun_common::LearningCourseId::new();
    let module_id = nomifun_common::LearningModuleId::new();
    sqlx::query(
        "INSERT INTO learning_courses \
         (course_id, title, description, domain, version, course_kind, learning_goal, \
          learning_scope, created_at, updated_at) \
         VALUES (?, ?, '', 'general', 1, 'learning_graph', ?, '', 1, 1)",
    )
    .bind(course_id.as_str())
    .bind(goal.trim())
    .bind(goal.trim())
    .execute(&wiring.pool)
    .await?;
    sqlx::query(
        "INSERT INTO learning_modules (module_id, course_id, title, description, position) \
         VALUES (?, ?, '学习图', '', 0)",
    )
    .bind(module_id.as_str())
    .bind(course_id.as_str())
    .execute(&wiring.pool)
    .await?;

    println!("[1/2] generating structure + terrain (json_object, ≤3 clause-feedback rounds)…");
    let input = nomifun_learning::StructureInput::new(
        &goal,
        proficiency.as_deref(),
        basis.as_deref(),
    );
    if let Err(error) = wiring
        .service
        .run_structure_generation(&course_id, &wiring.owner, model_override.as_ref().map(|(provider, model)| (provider, model.as_str())), &input)
        .await
    {
        eprintln!("structure generation FAILED: {error}");
        return Ok(ExitCode::from(2));
    }

    println!("[2/2] mechanical criteria: re-read snapshot and re-verify both contracts + door reconciliation…");
    let snapshot: String = sqlx::query_scalar(
        "SELECT structure_json FROM learning_courses WHERE course_id = ?",
    )
    .bind(course_id.as_str())
    .fetch_one(&wiring.pool)
    .await?;
    let envelope: serde_json::Value = serde_json::from_str(&snapshot)?;
    let structure = envelope
        .get("structure")
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("snapshot envelope missing structure"))?;
    let terrain = envelope
        .get("terrain")
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("snapshot envelope missing terrain"))?;
    let mut violations = nomifun_learning::validate_structure_artifact(&structure);
    violations.extend(nomifun_learning::validate_terrain_artifact(&terrain));
    violations.extend(nomifun_learning::reconcile_structure_doors(&structure, &terrain));
    let red: Vec<_> = violations.iter().filter(|violation| !violation.warning).collect();
    for violation in &red {
        eprintln!("CRITERION VIOLATION [{}] {}", violation.code, violation.message);
    }
    if !red.is_empty() {
        return Ok(ExitCode::from(2));
    }
    // warn 档读数（f2/A2）：警告不拒收、不进重试反馈，但在验收面可见
    // （k04「读数行在场」先例）——低于 40 参考档与越档两处警告档由此显影。
    let warnings = violations.iter().filter(|violation| violation.warning).count();
    let blocks = structure["blocks"].as_array().map(Vec::len).unwrap_or(0);
    let spines = structure["spines"].as_array().map(Vec::len).unwrap_or(0);
    let edges = structure["edges"].as_array().map(Vec::len).unwrap_or(0);
    let doors = terrain["doors"].as_array().map(Vec::len).unwrap_or(0);
    // 门位标签读数（e2）：带非空 door_refs 的块数——零标注 warn 在生成门面落
    // 日志，这里随 OK 行并排透出（对照 learnhub 3/21 低标注基线的读数面）。
    // 口径单源 = nomifun-learning 的 count_door_labeled_blocks（与快照
    // info/warn 行同一函数，读数数字逐字一致）。
    let labeled = nomifun_learning::count_door_labeled_blocks(&structure);
    // e3 声明窗口硬判据：结构完成后零生长任务在册——建课/结构完成不自动
    // 点火首批，生长只由用户显式触发（学习窗口「开始学习」= POST grow）。
    // 本档驱动 run_structure_generation 直达管线，判据护栏防的是未来把生长
    // 重新耦合回结构管线的回归。
    let growth_batches: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM learning_growth_batches WHERE course_id = ?",
    )
    .bind(course_id.as_str())
    .fetch_one(&wiring.pool)
    .await?;
    let growth_tasks = wiring
        .service
        .generation_task_snapshot()
        .into_iter()
        .filter(|task| task.kind == "growth")
        .count();
    if growth_batches != 0 || growth_tasks != 0 {
        eprintln!(
            "CRITERION VIOLATION [e3.zero-growth] structure done but growth already kicked: \
             batches={growth_batches} tasks={growth_tasks}"
        );
        return Ok(ExitCode::from(2));
    }
    println!(
        "OK  course={}  spines={spines}  blocks={blocks}  edges={edges}  doors={doors}  labeled={labeled}  warnings={warnings}  growth_batches={growth_batches}  growth_tasks={growth_tasks}",
        course_id.as_str()
    );
    // 相位耗时读数（e1）：两仓首条结构相位耗时基线（jsonl 全量留档，这里
    // 是人读摘要）。
    print_phase_readings(&wiring.task_finishes.lock().unwrap(), "structure");
    Ok(ExitCode::SUCCESS)
}

/// `learning-smoke json`：json_object 能力读数。探测调用直调内层 completer
/// （不挂 ArchivingCompleter）；唯一硬判据 = 全灭 0/n。
async fn run_json(
    cli: &Cli,
    db: Option<PathBuf>,
    provider: Option<String>,
    model: Option<String>,
    calls: usize,
) -> Result<ExitCode> {
    if calls == 0 {
        eprintln!("--calls must be ≥ 1");
        return Ok(ExitCode::from(2));
    }
    let (_wiring, _archiving, live) =
        wire(cli, db.as_deref(), provider.as_deref(), model.as_deref(), false).await?;
    let model_override = provider
        .as_deref()
        .zip(model.as_deref())
        .map(|(provider, model)| {
            (
                nomifun_common::ProviderId::parse(provider).expect("provider id"),
                model.to_owned(),
            )
        });
    // 探测调用直调内层 completer（不挂 Archiving）——非管线调用，不入档案。
    let completer: &Arc<dyn LearningCompleter> = &live;

    const PROBE: &str = "只回复一个 JSON 对象：{\"ok\": true, \"probe\": \"json_object capability\"}。不要解释、不要代码围栏。";
    let mut valid_objects = 0usize;
    let mut empty = 0usize;
    let mut malformed = 0usize;
    for index in 1..=calls {
        let outcome = completer
            .complete_json(
                model_override.as_ref().map(|(provider, model)| (provider.as_str(), model.as_str())),
                "你是 JSON 探测器。",
                PROBE,
                256,
                None, // 探测调用用 provider 默认温度（读数面不掺工程旋钮）
            )
            .await;
        match outcome {
            Ok(reply) => {
                let trimmed = reply.trim();
                if trimmed.is_empty() {
                    empty += 1;
                    println!("  probe {index}: EMPTY");
                } else {
                    match serde_json::from_str::<serde_json::Value>(trimmed) {
                        Ok(value) if value.is_object() => {
                            valid_objects += 1;
                            println!("  probe {index}: valid object");
                        }
                        Ok(_) => {
                            malformed += 1;
                            println!("  probe {index}: valid JSON, not an object");
                        }
                        Err(error) => {
                            malformed += 1;
                            let head: String = trimmed.chars().take(80).collect();
                            println!("  probe {index}: parse error ({error}); head: {head}");
                        }
                    }
                }
            }
            Err(error) => {
                malformed += 1;
                println!("  probe {index}: call failed: {error}");
            }
        }
    }
    println!(
        "json_object read-out: {valid_objects}/{calls} valid objects (empty {empty}, malformed {malformed})"
    );
    if valid_objects == 0 {
        eprintln!("all {calls} probes failed — the provider/model cannot deliver json_object");
        return Ok(ExitCode::from(2));
    }
    Ok(ExitCode::SUCCESS)
}

/// 碎片裁决读数行段（m9 补接，sf19 R-a 扩列）：grow/loop OK 行的
/// `[fragments: …]` 段单源——三值分布（verdicts=noise/noun/out_of_scope，
/// 和 = rows）与分源计数（by_source=definition/node_title/intent/scope，
/// 和 = 机械清单跨源全行数）随旧四值同行落列。
fn fragments_readout_segment(stats: &nomifun_learning::GrowthRunStats) -> String {
    format!(
        "[fragments: total={} rows={} unhandled={} degraded={} \
         verdicts=noise={} noun={} out_of_scope={} \
         by_source=definition={} node_title={} intent={} scope={}]",
        stats.review_fragments_total,
        stats.review_fragments_rows,
        stats.review_fragments_unhandled,
        stats.review_fragments_degraded,
        stats.review_fragments_noise,
        stats.review_fragments_noun,
        stats.review_fragments_out_of_scope,
        stats.review_fragments_by_definition,
        stats.review_fragments_by_node_title,
        stats.review_fragments_by_intent,
        stats.review_fragments_by_scope,
    )
}

/// 终局读数行段（sf17 R-3，读数面非门禁）：grow/loop OK 行的
/// `[terminal: …]` 段单源——终局种类判别位（kind）与末轮评审打回
/// problems 的 named/unnamed 计数。**这些读数是 rs9 数据闸与 sf17-R4
/// 拆分决策的判据**（「评审打回耗尽」终局里可拆占比显著才做 R-4）。
fn terminal_readout_segment(stats: &nomifun_learning::GrowthRunStats) -> String {
    format!(
        "[terminal: kind={} named_problem_count={} unnamed_problem_count={}]",
        stats.terminal_kind,
        stats.terminal_named_problem_count,
        stats.terminal_unnamed_problem_count,
    )
}

#[cfg(test)]
mod fragments_readout_tests {
    use super::fragments_readout_segment;

    /// sf19 R-a 探针：碎片读数行段扩列——旧四值之外必须带三值分布
    /// （`verdicts=`）与分源计数（`by_source=`）两个具名段（读数面非门禁，
    /// 行文无逐字解析方——只在段形状层面钉死，防字段漏印）。
    #[test]
    fn fragments_readout_segment_carries_distribution_and_source_counts() {
        let stats = nomifun_learning::GrowthRunStats {
            attempts_used: 1,
            stop_reason: "success".into(),
            review_provenance_rows: 0,
            review_provenance_invalid: 0,
            review_provenance_retried: 0,
            review_provenance_degraded: false,
            review_provenance_external_hits: 0,
            review_provenance_normalized: 0,
            review_provenance_declared_rows: 0,
            review_provenance_registry_only: 0,
            review_provenance_direct_violations: 0,
            review_provenance_sibling_self_taught: 0,
            review_provenance_voided: 0,
            review_provenance_stage1: "off".into(),
            review_fragments_total: 2,
            review_fragments_rows: 2,
            review_fragments_unhandled: 0,
            review_fragments_degraded: false,
            review_fragments_noise: 1,
            review_fragments_noun: 1,
            review_fragments_out_of_scope: 0,
            review_fragments_by_definition: 2,
            review_fragments_by_node_title: 0,
            review_fragments_by_intent: 0,
            review_fragments_by_scope: 0,
            name_hints: 0,
            redraft_spliced: 0,
            review_state: false,
            review_state_injections: 0,
            review_degraded: false,
            terminal_kind: "review_rejected_exhausted".into(),
            terminal_named_problem_count: 0,
            terminal_unnamed_problem_count: 0,
        };
        let segment = fragments_readout_segment(&stats);
        assert!(segment.contains("verdicts="), "读数段缺三值分布：{segment}");
        assert!(segment.contains("by_source="), "读数段缺分源计数：{segment}");
        assert!(
            segment.contains("noise=1") && segment.contains("noun=1"),
            "三值分布逐值落段：{segment}"
        );
        assert!(segment.contains("definition=2"), "分源计数逐源落段：{segment}");
    }
}

#[cfg(test)]
mod terminal_readout_tests {
    use super::terminal_readout_segment;

    /// sf17 R-3 探针：终局读数段扩列——kind（终局种类判别位）与末轮评审
    /// 打回 named/unnamed 计数必须逐值落段（读数面非门禁，行文无逐字解析
    /// 方——只在段形状层面钉死，防字段漏印）。
    #[test]
    fn terminal_readout_segment_carries_kind_and_problem_counts() {
        let stats = nomifun_learning::GrowthRunStats {
            attempts_used: 3,
            stop_reason: "exhausted".into(),
            review_provenance_rows: 0,
            review_provenance_invalid: 0,
            review_provenance_retried: 0,
            review_provenance_degraded: false,
            review_provenance_external_hits: 0,
            review_provenance_normalized: 0,
            review_provenance_declared_rows: 0,
            review_provenance_registry_only: 0,
            review_provenance_direct_violations: 0,
            review_provenance_sibling_self_taught: 0,
            review_provenance_voided: 0,
            review_provenance_stage1: "off".into(),
            review_fragments_total: 0,
            review_fragments_rows: 0,
            review_fragments_unhandled: 0,
            review_fragments_degraded: false,
            review_fragments_noise: 0,
            review_fragments_noun: 0,
            review_fragments_out_of_scope: 0,
            review_fragments_by_definition: 0,
            review_fragments_by_node_title: 0,
            review_fragments_by_intent: 0,
            review_fragments_by_scope: 0,
            name_hints: 0,
            redraft_spliced: 0,
            review_state: false,
            review_state_injections: 0,
            review_degraded: false,
            terminal_kind: "review_rejected_exhausted".into(),
            terminal_named_problem_count: 1,
            terminal_unnamed_problem_count: 2,
        };
        let segment = terminal_readout_segment(&stats);
        assert!(
            segment.contains("kind=review_rejected_exhausted"),
            "读数段缺终局种类判别位：{segment}"
        );
        assert!(
            segment.contains("named_problem_count=1"),
            "读数段缺 named 计数：{segment}"
        );
        assert!(
            segment.contains("unnamed_problem_count=2"),
            "读数段缺 unnamed 计数：{segment}"
        );
    }
}

/// `learning-smoke grow` / `loop`：生长冒烟（loop = 结构生成先行）。
/// s1 判据（失败非零退出）：
/// - 首批 assumes 全空（仅空登记表机械地板；账非空时由就绪即发布判据验覆盖）；
/// - 每批「就绪即发布」——批内节点的每条 assumes 都被**既往供给**（更早
///   批次或其他课程的 teaches）以不低于所假定档位覆盖（同批不算）；
/// - 铸名不撞：登记表 canonical ∪ 别名全局唯一；
/// - loop 追加：structure_json 落列（结构产物在列）。
/// 批间用确定性学习者替身：程序化把全部未完成节点标为 completed（完成事件
/// 自动触发生长，与真实学习者路径同线）。
#[allow(clippy::too_many_arguments)]
async fn run_grow(
    cli: &Cli,
    goal: String,
    batches: usize,
    db: Option<PathBuf>,
    provider: Option<String>,
    model: Option<String>,
    with_structure: bool,
) -> Result<ExitCode> {
    if goal.trim().is_empty() {
        eprintln!("--goal must not be empty");
        return Ok(ExitCode::from(2));
    }
    if batches == 0 {
        eprintln!("--batches/--rounds must be ≥ 1");
        return Ok(ExitCode::from(2));
    }
    let (wiring, _archiving, _live) =
        wire(cli, db.as_deref(), provider.as_deref(), model.as_deref(), true).await?;
    let model_override = provider
        .as_deref()
        .zip(model.as_deref())
        .map(|(provider, model)| {
            (
                nomifun_common::ProviderId::parse(provider).expect("provider id"),
                model.to_owned(),
            )
        });

    // 最小课程行（HTTP 建课的事务子集——冒烟对象是生长管线本身）。
    let course_id = nomifun_common::LearningCourseId::new();
    let module_id = nomifun_common::LearningModuleId::new();
    sqlx::query(
        "INSERT INTO learning_courses \
         (course_id, title, description, domain, version, course_kind, learning_goal, \
          created_at, updated_at) \
         VALUES (?, ?, '', 'general', 1, 'learning_graph', ?, 1, 1)",
    )
    .bind(course_id.as_str())
    .bind(goal.trim())
    .bind(goal.trim())
    .execute(&wiring.pool)
    .await?;
    sqlx::query(
        "INSERT INTO learning_modules (module_id, course_id, title, description, position) \
         VALUES (?, ?, '学习图', '', 0)",
    )
    .bind(module_id.as_str())
    .bind(course_id.as_str())
    .execute(&wiring.pool)
    .await?;

    if with_structure {
        println!("[structure] generating knowledge structure (gd.* contract, ≤3 rounds)…");
        let input = nomifun_learning::StructureInput::new(&goal, None, None);
        if let Err(error) = wiring
            .service
            .run_structure_generation(
                &course_id,
                &wiring.owner,
                model_override
                    .as_ref()
                    .map(|(provider, model)| (provider, model.as_str())),
                &input,
            )
            .await
        {
            eprintln!("structure generation FAILED: {error}");
            return Ok(ExitCode::from(2));
        }
    }

    // y01 读数面：最近一轮生长的 L1 名字提示数（跨轮不聚合——OK 行透出
    // 最后一轮的读数，与 batches/nodes 同口径）。
    let mut name_hints_last = 0usize;
    for round in 1..=batches {
        // 自动补批判定读数（m10，读数面非门禁）：裁决结果 + ready 数——
        // 双臂对照卡数据源（on 臂 due + 批后 ready 上升；off 臂 disabled
        // 如实）。读不到不拦流程（冒烟对象是生长管线本身）。
        match wiring.service.growth_verdict(&wiring.owner, &course_id).await {
            Ok(view) => println!(
                "[auto-refill] round {round} pre  verdict={} ready={} trigger={} enabled={} stalled={}",
                view.verdict, view.ready_count, view.trigger, view.enabled, view.stalled
            ),
            Err(error) => println!("[auto-refill] round {round} pre verdict readout unavailable: {error}"),
        }
        if round > 1 {
            // 确定性学习者替身：首节点完成、其余跳过（两种满足路径都过，
            // 进度事件自动触发下一轮生长——与真实学习者同线）。
            let stand_in = complete_all_nodes(&wiring, &course_id).await?;
            println!("[stand-in] drove {stand_in} nodes (1 completed / rest skipped) to trigger the next round");
        } else {
            wiring
                .service
                .kick_growth(
                    &wiring.owner,
                    &course_id,
                    true,
                    model_override
                        .as_ref()
                        .map(|(provider, model)| (provider, model.as_str())),
                )
                .await?;
        }
        if !wait_applied_batches(&wiring.pool, &course_id, round as i64).await? {
            eprintln!("round {round}: growth batch did not land (applied) in time");
            return Ok(ExitCode::from(2));
        }
        println!("[grow] round {round} batch applied — auditing criteria…");
        let violations = audit_batch(&wiring.pool, &course_id, round as i64).await?;
        for violation in &violations {
            eprintln!("CRITERION VIOLATION [round {round}] {violation}");
        }
        if !violations.is_empty() {
            return Ok(ExitCode::from(2));
        }
        let (nodes, seq) = batch_summary(&wiring.pool, &course_id, round as i64).await?;
        // 声明面读数行（absorb-8 z01，读数面非门禁）：本批 intent/scope 字符
        // 均值——两字段写实质内容的观察面。
        if let Some((rows, intent_avg, scope_avg)) =
            batch_brief_readout(&wiring.pool, &course_id, seq).await?
        {
            println!("  [brief: rows={rows} intent_avg={intent_avg} scope_avg={scope_avg}]");
        }
        // 重试读数（二轮 t1，读数面非门禁）：最近一次生长的轮次与停因。
        // 挂号表读数行（m3）：rows/invalid/retried/degraded——机械校验观测面。
        // external_hits（f1 A5）：行 concept 命中本批复用锚的行数——挂号行
        // 锚定 registry 概念的可观察信号。normalized（rs2）：常识行撞名池
        // 机械归一行数——归一频率真机可观察。voided（sf13）：循环自证/自落
        // 行按行作废数——一行过度执行不再连坐整表的频率真机可观察（off 臂
        // 恒零）。
        // 碎片裁决读数行（m9 补接）：total/rows/unhandled/degraded——同款观测面。
        let stats = wiring.service.growth_run_stats();
        name_hints_last = stats.as_ref().map(|stats| stats.name_hints).unwrap_or(0);
        match stats {
            Some(stats) => {
                let fragments_segment = fragments_readout_segment(&stats);
                // 终局读数段（sf17 R-3）：kind + 末轮评审打回 named/unnamed
                // 计数——rs9 数据闸与 sf17-R4 拆分决策的判据。
                let terminal_segment = terminal_readout_segment(&stats);
                println!(
                    "  round {round}: batch #{seq}, {nodes} nodes, criteria green  \
                     [retry: attempts_used={}, stop_reason={}]  \
                     [provenance: rows={} invalid={} retried={} degraded={} external_hits={} normalized={} voided={} declared={} registry_only={} direct={} sibling={} stage1={}]  \
                     {fragments_segment}  \
                     [names: name_hints={}]  \
                     [redraft_spliced={}]  \
                     [review_state: {} injections={} review_degraded={}]  \
                     {terminal_segment}",
                    stats.attempts_used,
                    stats.stop_reason,
                    stats.review_provenance_rows,
                    stats.review_provenance_invalid,
                    stats.review_provenance_retried,
                    stats.review_provenance_degraded,
                    stats.review_provenance_external_hits,
                    stats.review_provenance_normalized,
                    stats.review_provenance_voided,
                    stats.review_provenance_declared_rows,
                    stats.review_provenance_registry_only,
                    stats.review_provenance_direct_violations,
                    stats.review_provenance_sibling_self_taught,
                    stats.review_provenance_stage1,
                    stats.name_hints,
                    stats.redraft_spliced,
                    if stats.review_state { "on" } else { "off" },
                    stats.review_state_injections,
                    stats.review_degraded
                );
            }
            None => println!("  round {round}: batch #{seq}, {nodes} nodes, criteria green"),
        }
        // 批后对照读数（m10）：ready 前后并排的「后」半张——对照卡看批后
        // 水位回升（on 臂），off 臂此行同样如实（verdict=disabled）。
        match wiring.service.growth_verdict(&wiring.owner, &course_id).await {
            Ok(view) => println!(
                "[auto-refill] round {round} post verdict={} ready={} (对照 pre 行看批后水位)",
                view.verdict, view.ready_count
            ),
            Err(error) => println!("[auto-refill] round {round} post verdict readout unavailable: {error}"),
        }
        // 铸名门外部证据读数（m11，读数面非门禁）：搜索/命中/扩邻/降级；
        // off 臂（`NOMI_LEARNING_MINT_RESEARCH=off`）显式零 = 零搜索证明。
        if let Some(mint) = wiring.service.mint_research_stats() {
            println!(
                "  [mint-research: searches={}, evidence_hits={}, expansions={}, degraded={}]",
                mint.searches, mint.evidence_hits, mint.expansions, mint.degraded
            );
        }
    }

    if with_structure {
        let snapshot: Option<String> = sqlx::query_scalar(
            "SELECT structure_json FROM learning_courses WHERE course_id = ?",
        )
        .bind(course_id.as_str())
        .fetch_one(&wiring.pool)
        .await?;
        if snapshot.as_deref().unwrap_or_default().trim().is_empty() {
            eprintln!("CRITERION VIOLATION [loop] structure_json is missing after structure generation");
            return Ok(ExitCode::from(2));
        }
    }
    let total: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM learning_lessons l \
         JOIN learning_modules m ON m.module_id = l.module_id WHERE m.course_id = ?",
    )
    .bind(course_id.as_str())
    .fetch_one(&wiring.pool)
    .await?;
    println!(
        "OK  course={}  batches={batches}  nodes={total}  name_hints={name_hints_last}  ({} mode)",
        course_id.as_str(),
        if with_structure { "loop" } else { "grow" }
    );
    // 相位耗时读数（e1）：生长相位（多批逐条）。
    print_phase_readings(&wiring.task_finishes.lock().unwrap(), "growth");
    Ok(ExitCode::SUCCESS)
}

/// 确定性学习者替身：把全部未满足节点程序化标为 completed（触发自动生长）。
async fn complete_all_nodes(
    wiring: &SmokeWiring,
    course_id: &nomifun_common::LearningCourseId,
) -> Result<usize> {
    let lesson_ids: Vec<String> = sqlx::query_scalar(
        "SELECT l.lesson_id FROM learning_lessons l \
         JOIN learning_modules m ON m.module_id = l.module_id WHERE m.course_id = ?",
    )
    .bind(course_id.as_str())
    .fetch_all(&wiring.pool)
    .await?;
    let mut driven = 0usize;
    for (index, lesson_id) in lesson_ids.into_iter().enumerate() {
        let lesson: nomifun_common::LearningLessonId =
            nomifun_common::LearningLessonId::parse(&lesson_id)?;
        // 确定性学习者替身：首节点 completed、其余 skipped——两种满足路径
        // 都程序化过一遍（完成/跳过都会触发生长的自动检查；重复赋值幂等）。
        let status = if index == 0 {
            nomifun_learning::LessonStatus::Completed
        } else {
            nomifun_learning::LessonStatus::Skipped
        };
        let flipped = wiring
            .service
            .update_lesson_progress(&lesson, &wiring.owner, status)
            .await;
        match flipped {
            Ok(()) => driven += 1,
            Err(error) => eprintln!("stand-in: lesson {lesson_id} progress update failed: {error}"),
        }
    }
    Ok(driven)
}

/// 等待第 `target` 个批次落定（applied），最多 25 分钟（r01：评审打回/
/// 守卫原地重试/降级重试各占一轮 LLM，多轮耗时显著长于基线——20 分钟
/// 实测在重裁第 3 轮被截断）。
async fn wait_applied_batches(
    pool: &nomifun_db::sqlx::SqlitePool,
    course_id: &nomifun_common::LearningCourseId,
    target: i64,
) -> Result<bool> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(25 * 60);
    loop {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM learning_growth_batches \
             WHERE course_id = ? AND status = 'applied'",
        )
        .bind(course_id.as_str())
        .fetch_one(pool)
        .await?;
        if count >= target {
            return Ok(true);
        }
        if std::time::Instant::now() >= deadline {
            return Ok(false);
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}

async fn batch_summary(
    pool: &nomifun_db::sqlx::SqlitePool,
    course_id: &nomifun_common::LearningCourseId,
    seq: i64,
) -> Result<(usize, i64)> {
    let node_ids_json: String = sqlx::query_scalar(
        "SELECT node_ids_json FROM learning_growth_batches \
         WHERE course_id = ? AND seq = ? AND status = 'applied'",
    )
    .bind(course_id.as_str())
    .bind(seq)
    .fetch_one(pool)
    .await?;
    let node_ids: Vec<String> = serde_json::from_str(&node_ids_json).unwrap_or_default();
    Ok((node_ids.len(), seq))
}

/// 声明面读数（absorb-8 z01，读数面非门禁）：本批节点 intent/scope 的 trim 后
/// 字符均值（`[brief: rows=N intent_avg=X scope_avg=Y]`）。批未落 = None。
async fn batch_brief_readout(
    pool: &nomifun_db::sqlx::SqlitePool,
    course_id: &nomifun_common::LearningCourseId,
    seq: i64,
) -> Result<Option<(usize, usize, usize)>> {
    let node_ids_json: String = sqlx::query_scalar(
        "SELECT node_ids_json FROM learning_growth_batches \
         WHERE course_id = ? AND seq = ? AND status = 'applied'",
    )
    .bind(course_id.as_str())
    .bind(seq)
    .fetch_one(pool)
    .await?;
    let node_ids: Vec<String> = serde_json::from_str(&node_ids_json).unwrap_or_default();
    if node_ids.is_empty() {
        return Ok(None);
    }
    let briefs = fetch_node_briefs(pool, &node_ids).await?;
    let mut intent_total = 0usize;
    let mut scope_total = 0usize;
    for lesson_id in &node_ids {
        let (intent, scope) = briefs
            .get(lesson_id.as_str())
            .ok_or_else(|| sqlx::Error::RowNotFound)?;
        intent_total += intent.trim().chars().count();
        scope_total += scope.trim().chars().count();
    }
    let rows = node_ids.len();
    Ok(Some((rows, intent_total / rows, scope_total / rows)))
}

/// 全批节点声明行一次取回（逐节点 `SELECT intent, scope … WHERE lesson_id = ?`
/// N+1 的批量化）：IN 占位符按批规模展开，一条查询取回
/// (lesson_id, intent, scope)，内存装配成按 lesson_id 的映射。缺行不静默——
/// 调用方按原 fetch_one 语义以 RowNotFound 如实报错。
async fn fetch_node_briefs(
    pool: &nomifun_db::sqlx::SqlitePool,
    node_ids: &[String],
) -> Result<std::collections::HashMap<String, (String, String)>> {
    let mut sql = String::from(
        "SELECT lesson_id, intent, scope FROM learning_lessons WHERE lesson_id IN (",
    );
    for index in 0..node_ids.len() {
        if index > 0 {
            sql.push(',');
        }
        sql.push('?');
    }
    sql.push(')');
    let mut query = sqlx::query_as::<_, (String, String, String)>(&sql);
    for lesson_id in node_ids {
        query = query.bind(lesson_id);
    }
    Ok(query
        .fetch_all(pool)
        .await?
        .into_iter()
        .map(|(lesson_id, intent, scope)| (lesson_id, (intent, scope)))
        .collect())
}

/// 批次机械判据审计（s1）：首批 assumes 地板（空账全空/非空账验覆盖） + 就绪即发布（既往供给覆盖）
/// + 铸名全局唯一。
async fn audit_batch(
    pool: &nomifun_db::sqlx::SqlitePool,
    course_id: &nomifun_common::LearningCourseId,
    seq: i64,
) -> Result<Vec<String>> {
    let mut violations = Vec::new();
    let node_ids_json: String = sqlx::query_scalar(
        "SELECT node_ids_json FROM learning_growth_batches \
         WHERE course_id = ? AND seq = ? AND status = 'applied'",
    )
    .bind(course_id.as_str())
    .bind(seq)
    .fetch_one(pool)
    .await?;
    let node_ids: Vec<String> = serde_json::from_str(&node_ids_json).unwrap_or_default();

    // 声明面判据（absorb-8 z01）：ng.node.brief 契约门放行的批才会 applied
    // （门拒 = 批不落 = wait_applied_batches 超时退出——判据「首批契约门过、
    // 无 ng.node.brief 违约读数」的机械面），落库行 intent/scope 必须 trim 后
    // 非空；空 = 门与落库断链（契约/落库漂移缺陷），如实违约。
    // 全批声明行一次取回（fetch_node_briefs，N+1 批量化）。
    let briefs = fetch_node_briefs(pool, &node_ids).await?;
    for lesson_id in &node_ids {
        let (intent, scope) = briefs
            .get(lesson_id.as_str())
            .ok_or_else(|| sqlx::Error::RowNotFound)?;
        if intent.trim().is_empty() || scope.trim().is_empty() {
            violations.push(format!(
                "节点声明面判据破坏：{lesson_id} 的 intent/scope 落库为空（ng.node.brief 门应已拦）"
            ));
        }
    }

    // 批内节点的 assumes。
    let mut batch_assumes: Vec<(String, String, String)> = Vec::new(); // (lesson, concept, tier)
    for lesson_id in &node_ids {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT concept_id, tier FROM learning_lesson_concepts \
             WHERE role = 'assumes' AND lesson_id = ?",
        )
        .bind(lesson_id)
        .fetch_all(pool)
        .await?;
        for (concept_id, tier) in rows {
            batch_assumes.push((lesson_id.clone(), concept_id, tier));
        }
    }
    // 首批机械地板（s1）：仅当登记表/已教账为空（缺省临时库从零合龙）时，
    // 首批 assumes 必须全空。`--db` 指开发库时账是跨课程全局账、非空是常态
    // ——账内概念可被首批合法引用，其覆盖性由下面的「就绪即发布」判据验证
    // （该判据本就含其他课程的 teaches）。
    if seq == 1 && !batch_assumes.is_empty() {
        let taught_rows: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM learning_lesson_concepts lc \
             JOIN learning_lessons l ON l.lesson_id = lc.lesson_id \
             JOIN learning_modules m ON m.module_id = l.module_id \
             JOIN learning_courses c ON c.course_id = m.course_id AND c.deleted_at IS NULL \
             WHERE lc.role = 'teaches'",
        )
        .fetch_one(pool)
        .await?;
        if taught_rows == 0 {
            violations.push(format!(
                "首批 assumes 必须全空（空登记表机械地板），发现 {} 条 assume 引用",
                batch_assumes.len()
            ));
        }
    }

    // 就绪即发布：本批节点的每条 assumes 必须被「既往供给」（本课程更早批次
    // 或其他课程的 teaches）以不低于所假定档位覆盖；同批（含更晚批）不算。
    if !batch_assumes.is_empty() {
        // lesson → 本课程批次 seq（仅本课程视图）。
        let mut lesson_seq: std::collections::HashMap<String, i64> =
            std::collections::HashMap::new();
        let batch_rows: Vec<(i64, String)> = sqlx::query_as(
            "SELECT seq, node_ids_json FROM learning_growth_batches \
             WHERE course_id = ? AND status = 'applied'",
        )
        .bind(course_id.as_str())
        .fetch_all(pool)
        .await?;
        for (batch_seq, ids_json) in batch_rows {
            for lesson_id in serde_json::from_str::<Vec<String>>(&ids_json).unwrap_or_default() {
                lesson_seq.insert(lesson_id, batch_seq);
            }
        }
        // 全局供给行：(lesson, concept, tier, course)。
        let teaches_rows: Vec<(String, String, String, String)> = sqlx::query_as(
            "SELECT lc.lesson_id, lc.concept_id, lc.tier, m.course_id \
             FROM learning_lesson_concepts lc \
             JOIN learning_lessons l ON l.lesson_id = lc.lesson_id \
             JOIN learning_modules m ON m.module_id = l.module_id \
             JOIN learning_courses c ON c.course_id = m.course_id AND c.deleted_at IS NULL \
             WHERE lc.role = 'teaches'",
        )
        .fetch_all(pool)
        .await?;
        let rank = |tier: &str| match tier {
            "teach" => 2,
            "apply" => 1,
            _ => 0,
        };
        for (lesson_id, concept_id, tier) in &batch_assumes {
            let covered = teaches_rows.iter().any(
                |(teacher_lesson, teacher_concept, teacher_tier, teacher_course)| {
                    if teacher_concept != concept_id || rank(teacher_tier) < rank(tier) {
                        return false;
                    }
                    // 其他课程供给恒有效；本课程供给必须来自更早批次。
                    if teacher_course != course_id.as_str() {
                        return true;
                    }
                    lesson_seq
                        .get(teacher_lesson)
                        .map(|teacher_seq| *teacher_seq < seq)
                        .unwrap_or(false)
                },
            );
            if !covered {
                violations.push(format!(
                    "就绪即发布被破坏：批次 #{seq} 节点 {lesson_id} 假定概念 {concept_id}@{tier}，既往供给未覆盖"
                ));
            }
        }
    }

    // 铸名不撞：登记表 canonical ∪ 别名全局唯一（大小写折叠）。
    let registry_rows: Vec<(String, String)> =
        sqlx::query_as("SELECT canonical, aliases_json FROM learning_concept_registry")
            .fetch_all(pool)
            .await?;
    let mut seen: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for (canonical, aliases_json) in &registry_rows {
        let mut names = vec![canonical.trim().to_lowercase()];
        for alias in serde_json::from_str::<Vec<String>>(aliases_json).unwrap_or_default() {
            let alias = alias.trim().to_lowercase();
            if !alias.is_empty() {
                names.push(alias);
            }
        }
        for name in names {
            if let Some(owner) = seen.get(&name) {
                if owner != canonical {
                    violations.push(format!(
                        "铸名撞名：「{name}」同时属于「{owner}」与「{canonical}」"
                    ));
                }
            } else {
                seen.insert(name, canonical.clone());
            }
        }
    }
    Ok(violations)
}

/// `learning-smoke xp`（j05）：XP 读数面冒烟。从零临时库种一门单课时课程
/// （est 25 + 一道单选），走真实管线结算两笔——教新线（练习全对完成课时 =
/// full 27）与复习线（卡到期答对自评 good = full 5）——然后打印读数与日历
/// 快照。读数面非门禁：唯一硬判据是两笔结算经真实服务路径落账。
async fn run_xp(cli: &Cli, db: Option<PathBuf>) -> Result<ExitCode> {
    let (wiring, _archiving, _live) = wire(cli, db.as_deref(), None, None, false).await?;
    let owner = wiring.owner.clone();
    let service = wiring.service.clone();

    // 种子课程：单课时（est 25）+ 单选题，报名为 owner。
    let course_id = nomifun_common::LearningCourseId::new().into_string();
    let module_id = nomifun_common::LearningModuleId::new().into_string();
    let lesson_id = nomifun_common::LearningLessonId::new().into_string();
    let activity_id = nomifun_common::LearningActivityId::new().into_string();
    let enrollment_id = nomifun_common::LearningEnrollmentId::new().into_string();
    let now = nomifun_common::now_ms();
    sqlx::query(
        "INSERT INTO learning_courses \
         (course_id, title, description, domain, version, created_at, updated_at) \
         VALUES (?, 'XP smoke course', '', 'general', 1, ?, ?)",
    )
    .bind(&course_id)
    .bind(now)
    .bind(now)
    .execute(&wiring.pool)
    .await?;
    sqlx::query(
        "INSERT INTO learning_modules (module_id, course_id, title, description, position) \
         VALUES (?, ?, 'Module', '', 0)",
    )
    .bind(&module_id)
    .bind(&course_id)
    .execute(&wiring.pool)
    .await?;
    sqlx::query(
        "INSERT INTO learning_lessons (lesson_id, module_id, title, summary, position, estimated_minutes) \
         VALUES (?, ?, 'Vectors', '', 0, 25)",
    )
    .bind(&lesson_id)
    .bind(&module_id)
    .execute(&wiring.pool)
    .await?;
    sqlx::query(
        "INSERT INTO learning_enrollments \
         (enrollment_id, user_id, course_id, enrolled_at, updated_at) \
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(&enrollment_id)
    .bind(owner.as_str())
    .bind(&course_id)
    .bind(now)
    .bind(now)
    .execute(&wiring.pool)
    .await?;
    let config = serde_json::json!({
        "answer": "4",
        "options": ["3", "4"],
        "explanation": "",
        "distractors": [],
        "matches": []
    });
    sqlx::query(
        "INSERT INTO learning_activities \
         (activity_id, lesson_id, kind, prompt, config_json, position) \
         VALUES (?, ?, 'single_choice', '2 + 2 = ?', ?, 0)",
    )
    .bind(&activity_id)
    .bind(&lesson_id)
    .bind(serde_json::to_string(&config)?.as_str())
    .execute(&wiring.pool)
    .await?;

    // 教新线：练习全对 → 完成课时 → full（25 + bonus 2）。
    let activity = nomifun_common::LearningActivityId::parse(&activity_id)?;
    let lesson = nomifun_common::LearningLessonId::parse(&lesson_id)?;
    let attempt = service
        .submit_attempt(&activity, &owner, serde_json::json!("4"), None, None)
        .await?;
    anyhow::ensure!(attempt.passed, "smoke attempt must pass");
    service
        .update_lesson_progress(&lesson, &owner, nomifun_learning::LessonStatus::Completed)
        .await?;

    // 复习线：卡重列到期 → 答对 → 自评 good → full（base 3 + bonus 2）。
    sqlx::query("UPDATE learning_review_items SET due_at = ?")
        .bind(nomifun_common::now_ms() - 1_000)
        .execute(&wiring.pool)
        .await?;
    let due = service
        .due_reviews(&owner, 10, &[], true, false, &[], &[])
        .await?;
    anyhow::ensure!(due.len() == 1, "expected exactly one seeded card");
    let card = due[0].id.clone();
    let answer = service
        .answer_review(&card, &owner, serde_json::json!("4"), false, Some(9_000))
        .await?;
    anyhow::ensure!(answer.correct, "smoke answer must be correct");
    service.rate_review(&card, &owner, nomifun_learning::ReviewRating::Good).await?;

    // 读数/日历快照打印（读数面非门禁）。
    let reading = service.xp_reading(&owner).await?;
    let calendar = service.xp_calendar(&owner, 12).await?;
    println!(
        "xp reading: {}",
        serde_json::to_string_pretty(&reading)?
    );
    let today = calendar.days.last().map(|day| (day.review_day, day.xp));
    println!(
        "xp calendar: {} buckets, today {today:?}, nonzero days {}",
        calendar.days.len(),
        calendar.days.iter().filter(|day| day.xp != 0).count(),
    );

    // 机械自检（只报告，不改退出码）：教新 27 + 复习 5 = 32。
    let settled: (i64, i64, i64) = sqlx::query_as(
        "SELECT COUNT(*), COALESCE(SUM(CASE WHEN kind = 'node-completed' THEN 1 ELSE 0 END), 0), \
         COALESCE(SUM(CASE WHEN kind = 'review-completed' THEN 1 ELSE 0 END), 0) \
         FROM learning_xp_events",
    )
    .fetch_one(&wiring.pool)
    .await?;
    println!(
        "xp events: total {} (node {} / review {}) — expected today_xp 32, got {}",
        settled.0,
        settled.1,
        settled.2,
        reading.today_xp
    );
    Ok(ExitCode::SUCCESS)
}

/// `learning-smoke quiz`（q2 载体 + q3 质量增量）：quiz 回合全链路冒烟（零
/// provider 依赖——变式生成无 provider 时如实跳过）。从零临时库种一门 K 节点
/// 课程（est 25/节点，各带一道单选），走真实管线逐节点结算后开测，机械判据
/// （失败非零退出）：
/// ① K−1 结算时 start Conflict（附 N/K）、恰 K 到期；
/// ② 弱先排序——末节点首卡推成错答（escalation 档）后必须先出；无 provider
///    变式如实跳过（bank-only）；start 投影判底零字段；grade 判分并下发判底；
/// ③ complete 逐节点分级落账——full/partial 各至少一笔、恒非负、账本总额与
///    回合行对账一致（盘面复验）；
/// ④ 校准读面——被真实推进卡的校准点带预测 R，分桶非空；
/// ⑤ 同日折叠——第二轮（同计划）全折叠零计薪，账本零新增；
/// ⑥ 首写为终——重复 complete Conflict。
/// 变式的 LLM 调用落观测档案（ArchivingCompleter；有 provider 时生效）。
async fn run_quiz(
    cli: &Cli,
    db: Option<PathBuf>,
    provider: Option<String>,
    model: Option<String>,
) -> Result<ExitCode> {
    use std::collections::HashMap;

    if provider.is_some() != model.is_some() {
        anyhow::bail!("--provider and --model must be provided together");
    }
    let k = nomifun_learning::QUIZ_TRIGGER_SETTLEMENTS;
    // k04：读数从零开始（进程内计数器，多次运行同一进程时不吃陈旧数）。
    nomifun_learning::qb_readings::reset();
    // u10：变式链读数同步归零（跳过变式数/证据逐字违约数——quiz 臂读数行）。
    nomifun_learning::variant_readings::reset();
    // 变式站的 LLM 调用落观测档案（structure 冒烟同纪律）：挂 ArchivingCompleter。
    let (wiring, _archiving, _live) =
        wire(cli, db.as_deref(), provider.as_deref(), model.as_deref(), true).await?;
    // 双环境判据（t5）：显式 provider 或指向带凭据库（--db）= 变式在场要求；
    // 零凭据临时库 = 变式诚实跳过路径。在场与否以 plan 实况为准（凭据在
    // 调用时解析），要求在场而一条都没生成 = 硬失败。
    let require_variants = provider.is_some() || db.is_some();
    let owner = wiring.owner.clone();
    let service = wiring.service.clone();
    let now = nomifun_common::now_ms();

    // 种子课程：K 节点（est 25），每节点一道单选（answer = "B"），报名 owner。
    // u10 判底（on 臂）：变式只在「课时正文已生成」时装配 document——种子
    // 节点带 content_generated=1 与简短正文（真实覆盖节点形态；正文缺席时
    // 变式如实跳过，不造逐字证据），变式证据逐字核有真地面可引。
    let course_id = nomifun_common::LearningCourseId::new().into_string();
    let module_id = nomifun_common::LearningModuleId::new().into_string();
    let enrollment_id = nomifun_common::LearningEnrollmentId::new().into_string();
    sqlx::query(
        "INSERT INTO learning_courses \
         (course_id, title, description, domain, version, created_at, updated_at) \
         VALUES (?, 'quiz round smoke', '', 'general', 1, ?, ?)",
    )
    .bind(&course_id)
    .bind(now)
    .bind(now)
    .execute(&wiring.pool)
    .await?;
    sqlx::query(
        "INSERT INTO learning_modules (module_id, course_id, title, description, position) \
         VALUES (?, ?, 'Module', '', 0)",
    )
    .bind(&module_id)
    .bind(&course_id)
    .execute(&wiring.pool)
    .await?;
    let config =
        r#"{"answer":"B","options":["A","B"],"explanation":"smoke","distractors":[],"matches":[]}"#;
    let mut lesson_ids = Vec::new();
    let mut activity_ids = Vec::new();
    for index in 0..k {
        let lesson_id = nomifun_common::LearningLessonId::new().into_string();
        let node_body = format!(
            "Node {index} reviews the doubling fact: adding a number to itself doubles \
             it. Example: 2 + 2 = 4 and 3 + 3 = 6, and the doubling of any whole number \
             is always an even number."
        );
        sqlx::query(
            "INSERT INTO learning_lessons \
             (lesson_id, module_id, title, summary, position, estimated_minutes, \
              content_generated) VALUES (?, ?, ?, ?, ?, 25, 1)",
        )
        .bind(&lesson_id)
        .bind(&module_id)
        .bind(format!("Node {index}"))
        .bind(&node_body)
        .bind(index)
        .execute(&wiring.pool)
        .await?;
        let activity_id = nomifun_common::LearningActivityId::new().into_string();
        sqlx::query(
            "INSERT INTO learning_activities \
             (activity_id, lesson_id, kind, prompt, config_json, position) \
             VALUES (?, ?, 'single_choice', ?, ?, 0)",
        )
        .bind(&activity_id)
        .bind(&lesson_id)
        .bind(format!("What is {index} + {index}?"))
        .bind(config)
        .execute(&wiring.pool)
        .await?;
        lesson_ids.push(lesson_id);
        activity_ids.push(activity_id);
    }
    sqlx::query(
        "INSERT INTO learning_enrollments \
         (enrollment_id, user_id, course_id, enrolled_at, updated_at) \
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind(&enrollment_id)
    .bind(owner.as_str())
    .bind(&course_id)
    .bind(now)
    .bind(now)
    .execute(&wiring.pool)
    .await?;
    let course = nomifun_common::LearningCourseId::parse(&course_id)?;
    let complete = async |lesson_id: &str| -> anyhow::Result<()> {
        let lesson = nomifun_common::LearningLessonId::parse(lesson_id)
            .map_err(|e| anyhow::anyhow!("lesson id: {e}"))?;
        Ok(service
            .update_lesson_progress(&lesson, &owner, nomifun_learning::LessonStatus::Completed)
            .await?)
    };

    // ① 触发门：K−1 未到期（Conflict 附 N/K），恰 K 到期。
    for lesson_id in &lesson_ids[..(k as usize - 1)] {
        complete(lesson_id).await?;
    }
    let error = service.quiz_start(&owner, &course).await.unwrap_err();
    // sf5：未到期是带原因码的冲突（`details.kind = quiz.not_due`，报文不变）。
    anyhow::ensure!(
        error.is_conflict()
            && error.to_string().contains(&format!("quiz not due: {}/", k - 1))
            && error.error_details().and_then(|details| details.get("kind").cloned())
                == Some(serde_json::json!("quiz.not_due")),
        "K−1 settlements must not be due: {error:?}"
    );
    complete(lesson_ids.last().expect("k ≥ 1")).await?;
    println!("[1/6] trigger gate: not due at {}/K, due at K", k - 1);

    // ② 弱先：把末节点的首卡推成「最近一次真实推进 = 错答」（escalation 档），
    // 开测后它必须先出（交错序第 1 槽首位）。无 provider 时变式如实跳过
    // （每节点只出旧题——learnhub「失败顺延」的回合内化）。
    let weak_lesson = lesson_ids[(k as usize - 1)].clone();
    let weak_item: String = sqlx::query_scalar(
        "SELECT r.review_item_id FROM learning_review_items r \
         JOIN learning_activities a ON a.activity_id = r.activity_id \
         WHERE a.lesson_id = ? ORDER BY r.id LIMIT 1",
    )
    .bind(&weak_lesson)
    .fetch_one(&wiring.pool)
    .await?;
    sqlx::query("UPDATE learning_review_items SET due_at = ? WHERE review_item_id = ?")
        .bind(nomifun_common::now_ms() - 1_000)
        .bind(&weak_item)
        .execute(&wiring.pool)
        .await?;
    let weak_answer = service
        .answer_review(
            &nomifun_common::LearningReviewItemId::parse(&weak_item)?,
            &owner,
            serde_json::json!("A"),
            false,
            Some(1_000),
        )
        .await?;
    anyhow::ensure!(
        !weak_answer.correct,
        "wrong answer must grade incorrect (auto Again = escalation sample)"
    );
    let round = service.quiz_start(&owner, &course).await?;
    anyhow::ensure!(
        round.questions[0].node_id.as_str() == weak_lesson,
        "escalated node must come first, got {}",
        round.questions[0].node_id
    );
    let plan_json_started: String =
        sqlx::query_scalar("SELECT plan_json FROM learning_quiz_rounds WHERE round_id = ?")
            .bind(&round.round_id)
            .fetch_one(&wiring.pool)
            .await?;
    // 双环境分支（t5）：在场与否以 plan 实况为准——凭据在调用时解析，冒烟
    // 不预判。在场 = 每节点 bank + 恰一变式（题数 > bank 题数）；不在场且
    // 要求在场（--provider 或 --db 指带凭据库）= 硬失败；不在场且零凭据
    // 临时库 = 变式诚实跳过路径（q2/q3 判据原样）。
    let plan_items: Vec<serde_json::Value> = serde_json::from_str(&plan_json_started)?;
    let is_variant =
        |item: &serde_json::Value| item.get("origin").and_then(|v| v.as_str()) == Some("variant");
    let variant_count = plan_items.iter().filter(|item| is_variant(item)).count();
    // k04 读数行（非门禁）：题面防雷同门的确定性计数器——off 臂 sim_hits
    // 与 dropped 恒 0（门不在），on 臂为门实际命中数。u10 追变式链读数：
    // `variants_skipped_no_document`（正文缺席被如实跳过的变式数，on 臂才
    // 会 >0）与 `evidence_verbatim_misses`（证据逐字核违约数，on 臂走既有
    // 重试）——真机 A/B 的观测点；变式链开关态随行打印。w04 追
    // `variant_same_stem_hits`（变式题面与本回合已落盘题面同干的命中数，
    // 两臂——软约束照出只留痕）。
    let qb = nomifun_learning::qb_readings::snapshot();
    let variant_readings = nomifun_learning::variant_readings::snapshot();
    println!(
        "qb_similarity read-out: pools={k} pool_checks={} sim_hits={} dropped={} retries={} \
         variants_generated={variant_count} variants_skipped_no_document={} \
         evidence_verbatim_misses={} variant_same_stem_hits={} variant_v2={}",
        qb.pool_checks,
        qb.sim_hits,
        qb.dropped,
        qb.retries,
        variant_readings.skipped_no_document,
        variant_readings.evidence_verbatim_misses,
        variant_readings.same_stem_hits,
        if nomifun_learning::variant_v2_enabled() { "on" } else { "off" },
    );
    let variants_present = variant_count > 0;
    // 每条计划项的判分底：bank 题 = 种子 config（answer "B"）；变式题 =
    // payload.config_json 的 answer（判底随计划行内下发，不回库）。
    let item_answer = |item: &serde_json::Value| -> serde_json::Value {
        if is_variant(item) {
            let config: serde_json::Value = serde_json::from_str(
                item.pointer("/variant/config_json")
                    .and_then(|v| v.as_str())
                    .expect("variant payload carries config_json"),
            )
            .expect("variant config_json parses");
            config.get("answer").cloned().expect("variant config carries answer")
        } else {
            serde_json::json!("B")
        }
    };
    if variants_present {
        let mut per_node: HashMap<&str, usize> = HashMap::new();
        for item in &plan_items {
            *per_node
                .entry(item.get("node").and_then(|v| v.as_str()).unwrap_or_default())
                .or_default() += 1;
        }
        anyhow::ensure!(
            per_node.len() == k as usize && per_node.values().all(|count| *count == 2),
            "variants present: every node must carry bank + one variant ({variant_count} variants over {} nodes)",
            per_node.len()
        );
        anyhow::ensure!(
            round.questions.len() == 2 * k as usize,
            "variants present: per-node question count must exceed bank stock, got {}",
            round.questions.len()
        );
    } else {
        anyhow::ensure!(
            !require_variants,
            "credentials expected (explicit --provider/--model or --db) but no quiz variant was generated"
        );
        anyhow::ensure!(
            round.questions.len() == k as usize,
            "no provider: bank-only plan (one question per node), got {}",
            round.questions.len()
        );
        anyhow::ensure!(
            !plan_json_started.contains("\"origin\":\"variant\""),
            "no provider: variants must be skipped honestly"
        );
    }
    let view_json = serde_json::to_string(&round)?;
    anyhow::ensure!(
        !view_json.contains("explanation") && !view_json.contains("\"answer\""),
        "start projection leaked judge fields"
    );
    let graded = service
        .quiz_grade(
            &owner,
            &course,
            &round.round_id,
            round.questions[0].activity_id.as_str(),
            &serde_json::json!("B"),
        )
        .await?;
    anyhow::ensure!(
        graded.correct && graded.answer == serde_json::json!("B"),
        "grade must reveal the judge bottom after grading"
    );
    if variants_present {
        // 变式判底随 grade 下发：变式题判分输入来自 plan 内 payload，答对
        // 揭示的 answer 与 payload 一致（判分已定，揭示不破持答案红线）。
        let variant_item = plan_items
            .iter()
            .find(|item| is_variant(item))
            .expect("variant item present");
        let variant_activity = variant_item
            .get("activity")
            .and_then(|v| v.as_str())
            .expect("variant activity id")
            .to_owned();
        let expected = item_answer(variant_item);
        let graded_variant = service
            .quiz_grade(&owner, &course, &round.round_id, &variant_activity, &expected)
            .await?;
        anyhow::ensure!(
            graded_variant.correct && graded_variant.answer == expected,
            "variant judge bottom must flow through grade: {:?}",
            graded_variant
        );
    }
    println!(
        "[2/6] weak-first (escalated node first), {} sanitized start",
        if variants_present {
            format!("{variant_count} variants planned (bank + variant per node),")
        } else {
            "variants skipped honestly without provider,".to_owned()
        }
    );

    // ③ 全卷作答：弱节点与其前一节点的题答错（partial 0×2）、其余全对
    //（full 3×4 = 12）。变式在场时答满全计划（bank + 变式都作答——quiz 必
    // 作答是测量语义）；错误节点的变式答一个非正确项。断言按 node 定位
    //（计划序是弱先序）。
    let wrong_nodes: Vec<String> = vec![
        weak_lesson.clone(),
        round
            .questions
            .iter()
            .find(|q| q.activity_id.as_str() == activity_ids[(k as usize - 2)])
            .map(|q| q.node_id.to_string())
            .expect("second wrong node planned"),
    ];
    let mut answers = HashMap::new();
    for item in &plan_items {
        let activity = item
            .get("activity")
            .and_then(|v| v.as_str())
            .expect("plan activity id");
        let node = item.get("node").and_then(|v| v.as_str()).expect("plan node");
        let correct_answer = item_answer(item);
        let response = if wrong_nodes.iter().any(|wrong| wrong == node) {
            if is_variant(item) {
                item.pointer("/variant/options")
                    .and_then(|v| v.as_array())
                    .and_then(|options| {
                        options
                            .iter()
                            .map(|option| option.as_str().unwrap_or_default())
                            .find(|option| serde_json::json!(*option) != correct_answer)
                            .map(|option| serde_json::json!(option))
                    })
                    .unwrap_or_else(|| serde_json::json!("__wrong__"))
            } else {
                serde_json::json!("A")
            }
        } else {
            correct_answer
        };
        answers.insert(activity.to_owned(), response);
    }
    let report = service
        .quiz_complete(&owner, &course, &round.round_id, &answers)
        .await?;
    // 结算档位随答题量：full = 2 + 该节点题数（no-provider 每节点 1 题 =
    // 3；变式在场 2 题 = 4），partial = 0。4 full + 2 partial。
    let per_node_items = if variants_present { 2 } else { 1 };
    let full_xp = 2 + per_node_items;
    anyhow::ensure!(
        report.earned_xp == full_xp * 4,
        "4 full + 2 partial must settle {}, got {}",
        full_xp * 4,
        report.earned_xp
    );
    anyhow::ensure!(
        report.covered.iter().all(|node| node.earned_xp.unwrap_or(0) >= 0),
        "quiz settlements are never negative"
    );
    for entry in &report.covered {
        let expected = if wrong_nodes.iter().any(|wrong| *wrong == entry.node_id.to_string()) {
            Some(0)
        } else {
            Some(full_xp)
        };
        anyhow::ensure!(
            entry.earned_xp == expected,
            "tier check for node {}: expected {expected:?}, got {:?}",
            entry.node_id,
            entry.earned_xp
        );
    }
    // 盘面复验：账本与回合行从磁盘重读，对账服务面读数（repair 模式）。
    // 账本按本课程过滤——dev 库会累积历史冒烟课程的行，全局口径只在从零
    // 临时库上成立。
    let (events, ledger_total): (i64, i64) = sqlx::query_as(
        "SELECT COUNT(*), COALESCE(SUM(earned_xp), 0) FROM learning_xp_events \
         WHERE kind = 'quiz-completed' AND course_id = ?",
    )
    .bind(&course_id)
    .fetch_one(&wiring.pool)
    .await?;
    anyhow::ensure!(
        (events, ledger_total) == (k, full_xp * 4),
        "ledger re-read must match the report ({events} events, {ledger_total} xp)"
    );
    let (status, row_earned): (String, i64) = sqlx::query_as(
        "SELECT status, earned_xp FROM learning_quiz_rounds WHERE round_id = ?",
    )
    .bind(&round.round_id)
    .fetch_one(&wiring.pool)
    .await?;
    anyhow::ensure!(
        status == "completed" && row_earned == full_xp * 4,
        "round row must be completed with earned {} (got {status}/{row_earned})", full_xp * 4
    );
    println!("[3/6] settled per node: 4 full ({full_xp} xp each) + 2 partial (0 xp, never negative); ledger re-read matches");

    // 校准读面：弱节点首卡被真实推进过（stability 落值）→ 其校准点带预测
    // R，分桶读面非空（预测均值 vs 实际正确率；读数面非门禁）。
    let calibration = service.quiz_calibration(&owner).await?;
    anyhow::ensure!(
        calibration.iter().any(|bin| bin.count >= 1),
        "calibration bins must carry the pushed card's point"
    );
    println!(
        "[4/6] calibration: {} bin(s), top count {} (predicted R vs actual)",
        calibration.len(),
        calibration.iter().map(|bin| bin.count).max().unwrap_or(0)
    );

    // ④ 同日折叠：第二轮（同计划直插 active）全对作答 → 全折叠零计薪。
    // 复用同一 plan_json（变式在场时含变式判分底）→ 折叠结算全程零 LLM
    // （变式不重铸：判底随计划行流转，不回库不重生成）。
    let plan_json: String = sqlx::query_scalar(
        "SELECT plan_json FROM learning_quiz_rounds WHERE round_id = ?",
    )
    .bind(&round.round_id)
    .fetch_one(&wiring.pool)
    .await?;
    let round_2 = nomifun_common::generate_id();
    sqlx::query(
        "INSERT INTO learning_quiz_rounds \
         (round_id, user_id, course_id, started_at, status, plan_json) \
         VALUES (?, ?, ?, ?, 'active', ?)",
    )
    .bind(&round_2)
    .bind(owner.as_str())
    .bind(&course_id)
    .bind(nomifun_common::now_ms())
    .bind(&plan_json)
    .execute(&wiring.pool)
    .await?;
    let mut all_correct = HashMap::new();
    for item in &plan_items {
        let activity = item
            .get("activity")
            .and_then(|v| v.as_str())
            .expect("plan activity id");
        all_correct.insert(activity.to_owned(), item_answer(item));
    }
    let folded = service
        .quiz_complete(&owner, &course, &round_2, &all_correct)
        .await?;
    anyhow::ensure!(
        folded.earned_xp == 0
            && folded.covered.iter().all(|node| node.earned_xp.is_none()),
        "same-day re-quiz must fold to zero earned with coverage kept"
    );
    let (events_after, total_after): (i64, i64) = sqlx::query_as(
        "SELECT COUNT(*), COALESCE(SUM(earned_xp), 0) FROM learning_xp_events \
         WHERE kind = 'quiz-completed' AND course_id = ?",
    )
    .bind(&course_id)
    .fetch_one(&wiring.pool)
    .await?;
    anyhow::ensure!(
        (events_after, total_after) == (k, full_xp * 4),
        "folded round must not double-pay (got {events_after}/{total_after})"
    );

    // ⑤ 首写为终：重复 complete Conflict（sf5：带原因码 quiz.round_superseded）。
    let again = service
        .quiz_complete(&owner, &course, &round.round_id, &answers)
        .await
        .unwrap_err();
    anyhow::ensure!(
        again.is_conflict()
            && again.error_details().and_then(|details| details.get("kind").cloned())
                == Some(serde_json::json!("quiz.round_superseded")),
        "repeat complete must be rejected (first write wins): {again:?}"
    );
    println!("[5/6] same-day fold (zero double-pay) confirmed");
    println!("[6/6] first-write-wins: repeat complete rejected");

    let progress = service.quiz_progress(&owner, &course).await?;
    println!(
        "OK  course={course_id}  settled={} earned={}  progress after quiz: {}/{} due={}",
        report.covered.len(),
        report.earned_xp,
        progress.settled_count,
        progress.trigger_count,
        progress.due
    );
    Ok(ExitCode::SUCCESS)
}

/// w1 verify_math oracle 种子序列（蓝图 4.6 双保险）：模型必然见到的收益
/// 数据，多通道预埋（先行节点例题正文与要点、前置概念定义、本节 summary、
/// 本节点概念定义）。期望值算死（与 nomifun-learning 求值器单测对账）：
/// 均值 0、平方和 30、/3 = 10、σ = √10 ≈ 3.1623——判据比对正文中
/// 「3.16」/「3.2」字符串变体。种子只带数据不带答案（σ 不得预埋，否则
/// oracle 不再测试计算）。
const SMOKE_RETURN_SERIES: &str = "四个交易日的日对数收益（%）：+3.0, -1.0, +2.0, -4.0";

/// `learning-smoke content`（j07 + n3 判据升级）：内容成色冒烟。立一门两
/// 节点学习图课程（概念挂接 + 别名池 + 引用名 + 已会声明锚 + 先行节点两节
/// 正文），为汇合节点（assumes 前置 + teaches 两概念）生成正文——概念面
/// 投影、课程已知概念行（Known Names）、teaches 档位行、先例摘要随真实管
/// 线注入。硬判据（全进 EXIT，learnhub smoke-content 六判据对齐，n2 D7）：
/// ①输入面名单行（两面归档 user 含「课程已知概念」且命中布景概念——
/// stale-binary 必红）②条款在场（规划面四条款 + 写作面两条款）③契约面
/// （管线走通并发布 + est 铸值 == 节点 est）⑤先例行 + 先行节标题。编号
/// 断档记档（评审裁定，判据面不重构）：④（落位面）不单列——由 ③ 契约面
/// 的管线半边「管线走通并发布」承接（见下方 `generate_lesson_content` 调
/// 用点：生成/发布失败即 EXIT=2，ready 正文发布即落位）；⑥（#179 入册）
/// 属豁免项，不在本波判据清单。e4 追加⑦：瞬断注入臂——生成前掐断两次
/// 开流再恢复（provider 层单次重试吸收第一断、门面重试环吸收第二断），
/// 生成仍成功且重试读数 attempts_used=2/success。w1 追加⑧：verify_math
/// oracle——种子收益序列多通道预埋（概念定义/先行节要点与正文/summary，
/// 期望 σ=√10≈3.1623 算死），判据（w1 评审修复口径+A6 首跑复案）= verify_math 调用 ≥1
/// 且 finish findings 无 `math_verify_failed` warning（发布观测帧 unresolved
/// 槽 == 0——只数 Fail 后无复核 Pass 的未修正失败；累计 failed 只进读数行
/// 不进硬门，自修正会话必须绿）且正文含「3.16」/「3.2」期望值变体（
/// `math_verify read-out` 随附；viz_lint 读数经 f3 修复恢复真实）。
/// absorb-8 z03 追加⑨：声明面骨架行两行——节点 B 带创建意图/教学范围播种，
/// 归档 user 含两行（命中播种原文，stale-binary 必红）+ system 含「声明优
/// 先（创建意图/教学范围）」条款；追加⑩（learnhub 3b07214 旧档负样本同
/// 款）：判据之后把节点行 intent/scope 置空再走一次真实装配——两行省略、
/// scope_findings 零触发、发布照常成功（旧档零变化；瞬断注入面先归零，
/// ⑦只判首跑，负臂真实支付第二轮 LLM）。读数追加 `scope_findings
/// read-out`（报告-only：发布帧披露的 scope_boundary_hit 条数，人判读非
/// 门禁）。读数
/// （软）：字数/节均字符量/例题节数（e5 密度基线，learnhub 定调非机械
/// 门）/小节数/题目数/首现与用名标注/超纲专名抽查（人读对照卡，
/// 超纲面无机械门）。无凭据临时库走到生成即如实非零。
#[allow(clippy::too_many_arguments)]
async fn run_content(
    cli: &Cli,
    db: Option<PathBuf>,
    provider: Option<String>,
    model: Option<String>,
) -> Result<ExitCode> {
    if provider.is_some() != model.is_some() {
        anyhow::bail!("--provider and --model must be provided together");
    }
    let (wiring, archiving, _live) =
        wire(cli, db.as_deref(), provider.as_deref(), model.as_deref(), true).await?;
    let owner = wiring.owner.clone();
    let service = wiring.service.clone();
    let now = nomifun_common::now_ms();
    // 最小两节点课程：L1 教 α；L2 assumes α（引用名 Alpha）teaches β；
    // β 带活跃别名「实际波动率」（u11：同义换名——旧夹具的「贝塔系数」在
    // 金融上是另一个概念，模型照写即事实错误）。概念面投影的数据源全部真实落库。
    let course_id = nomifun_common::LearningCourseId::new().into_string();
    let module_id = nomifun_common::LearningModuleId::new().into_string();
    sqlx::query(
        "INSERT INTO learning_courses \
         (course_id, title, description, domain, version, course_kind, learning_goal, \
          learning_scope, created_at, updated_at) \
         VALUES (?, '内容成色冒烟', '', 'general', 1, 'learning_graph', \
                 '理解衍生品的基础计量工具', '', ?, ?)",
    )
    .bind(&course_id)
    .bind(now)
    .bind(now)
    .execute(&wiring.pool)
    .await?;
    sqlx::query(
        "INSERT INTO learning_modules (module_id, course_id, title, description, position) \
         VALUES (?, ?, '学习图', '', 0)",
    )
    .bind(&module_id)
    .bind(&course_id)
    .execute(&wiring.pool)
    .await?;
    let lesson_a = nomifun_common::LearningLessonId::new().into_string();
    let lesson_b = nomifun_common::LearningLessonId::new().into_string();
    // 声明面播种（absorb-8 z03 判据9/10）：节点 B 带创建意图/教学范围——
    // 骨架行两行随真实管线装配进 user 面 + scope 词面核对的提取源（scope
    // 边界词点名 GARCH——模型守界则零 findings，越界则读数行如实计数，
    // 报告-only 非门禁）；节点 A 保持 DB 默认空串（旧档形态，判据⑤先例
    // 面不受影响）。判据10 的负臂在判据之后把 B 置空再走一次装配。
    let lesson_b_intent = "在收益率之后刻画波动率，承接两日换算例题";
    let lesson_b_scope = "教波动率的直观动机与离散度量；不引入 GARCH 模型";
    // w1 种子预埋（蓝图 4.6 双保险）：L2 summary 带种子序列。走查结论（报
    // 告回写）：图线路径 generate_graph_lesson_content 的 SELECT 不取
    // l.summary、LessonGenerationContext 也无 summary 字段——该通道不进生
    // 成上下文（预埋保留为无害留痕，答案不经此泄露）；真实流通通道见下方
    // 概念定义（前置路径「定义：」行）与先行节要点（前置摘要行）。
    let lesson_b_summary = format!("波动率度量的直观动机；布景参考数据：{SMOKE_RETURN_SERIES}");
    for (lesson_id, title, purpose, summary, position) in [
        (
            &lesson_a,
            "收益率与对数收益率",
            "建立收益率概念并能相互换算",
            "",
            0,
        ),
        (
            &lesson_b,
            "波动率的直观刻画",
            "用收益分布理解波动率的度量动机",
            lesson_b_summary.as_str(),
            1,
        ),
    ] {
        sqlx::query(
            "INSERT INTO learning_lessons \
             (lesson_id, module_id, title, summary, purpose, position, estimated_minutes, \
              content_generated) VALUES (?, ?, ?, ?, ?, ?, 20, 0)",
        )
        .bind(lesson_id)
        .bind(&module_id)
        .bind(title)
        .bind(summary)
        .bind(purpose)
        .bind(position)
        .execute(&wiring.pool)
        .await?;
    }
    // 节点 B 的声明两列（absorb-8 z03 正臂播种；z01 列 NOT NULL DEFAULT ''
    // ——节点 A 不动即旧档）。
    sqlx::query("UPDATE learning_lessons SET intent = ?, scope = ? WHERE lesson_id = ?")
        .bind(lesson_b_intent)
        .bind(lesson_b_scope)
        .bind(&lesson_b)
        .execute(&wiring.pool)
        .await?;
    let concept_alpha = nomifun_common::LearningConceptId::new().into_string();
    let concept_beta = nomifun_common::LearningConceptId::new().into_string();
    // w1 种子预埋（蓝图 4.6「概念定义通道兜底」+ 走查修正）：概念定义才是
    // 图线真实流通的通道——assumes 概念（α）的定义经前置路径「定义：」行
    // 进上下文（lesson.rs render_prerequisite_path）；teaches 概念（β）的
    // 定义在 graph_node_topology 里不投影（仅 assumes 分支携带）——照蓝图
    // 原文预埋 β，另按最小修正补 α（缺陷回写见报告）。
    for (concept_id, canonical, aliases, definition) in [
        (
            &concept_alpha,
            "对数收益率",
            serde_json::json!([]),
            format!("价格比取对数的一阶近似收益度量；参考数据：{SMOKE_RETURN_SERIES}"),
        ),
        (
            &concept_beta,
            "历史波动率",
            serde_json::json!([{"name": "实际波动率", "status": "active"}]),
            format!("收益序列离散程度的年化度量；参考数据：{SMOKE_RETURN_SERIES}"),
        ),
    ] {
        sqlx::query(
            "INSERT INTO learning_concept_registry \
             (concept_id, canonical, aliases_json, definition, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(concept_id)
        .bind(canonical)
        .bind(aliases.to_string())
        .bind(definition)
        .bind(now)
        .bind(now)
        .execute(&wiring.pool)
        .await?;
    }
    // 挂接：L1 teaches α；L2 assumes α（引用名 Alpha）+ teaches β。
    for (lesson_id, role, concept_id, tier, ref_name) in [
        (&lesson_a, "teaches", &concept_alpha, "apply", None),
        (&lesson_b, "assumes", &concept_alpha, "apply", Some("Alpha")),
        (&lesson_b, "teaches", &concept_beta, "know", None),
    ] {
        sqlx::query(
            "INSERT INTO learning_lesson_concepts \
             (lesson_id, concept_id, role, tier, ref_name) VALUES (?, ?, ?, ?, ?)",
        )
        .bind(lesson_id)
        .bind(concept_id)
        .bind(role)
        .bind(tier)
        .bind(ref_name)
        .execute(&wiring.pool)
        .await?;
    }
    // 已会声明锚（m2，n3 布景对齐 learnhub 声明档案节）：学习者声明已会 α
    // ——Known Names 的声明半边（∪ 去重：α 同时被 L1 教出）。
    sqlx::query(
        "INSERT INTO learning_basis_declarations \
         (course_id, doors_json, blocks_json, concept_ids_json, declared_at, note) \
         VALUES (?, '[]', '[]', ?, ?, 'content smoke 布景声明')",
    )
    .bind(&course_id)
    .bind(serde_json::json!([concept_alpha]).to_string())
    .bind(now)
    .execute(&wiring.pool)
    .await?;
    // 先行节点正文两节（n3 布景对齐 learnhub 先行节点节）：L1 落两节
    // ready 正文——先行节标题判据面（#180）。标题不动（判据⑤机械 grep
    // 面已核实；p02 双传收敛后标题经前置路径「已教节」行进 user 归档，
    // 先例块只做概念归属映射——判据⑤按双载体分别断言）；w1 种子序列走
    // s2 例题的正文与要点——要点经前置路径「已教节」行（title：points）
    // 进生成上下文，正文照蓝图 4.6 第 1 条预埋。
    // w1 种子预埋：s2 例题要点带序列（前置路径「已教节」行的流通通道）。
    let s2_points = format!("相邻两日收益相加等于区间收益；参考数据：{SMOKE_RETURN_SERIES}");
    for (section_key, kind, title, points, position) in [
        (
            "s1",
            "concept",
            "概念：对数收益的定义",
            "价格比取对数的一阶近似",
            0,
        ),
        (
            "s2",
            "example",
            "例题：两日收益的对数换算",
            s2_points.as_str(),
            1,
        ),
    ] {
        let body_seed = if section_key == "s2" {
            format!("{title}\n\n布景正文（先行节点，供先例摘要引用节标题）。\n\n本例数据——{SMOKE_RETURN_SERIES}。")
        } else {
            format!("{title}\n\n布景正文（先行节点，供先例摘要引用节标题）。")
        };
        sqlx::query(
            "INSERT INTO learning_lesson_sections \
             (section_key, lesson_id, kind, title, points, visual, body_md, degraded, \
              status, version, position, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, '表格', ?, 0, 'ready', 1, ?, ?, ?)",
        )
        .bind(section_key)
        .bind(&lesson_a)
        .bind(kind)
        .bind(title)
        .bind(points)
        .bind(body_seed)
        .bind(position)
        .bind(now)
        .bind(now)
        .execute(&wiring.pool)
        .await?;
    }
    sqlx::query("UPDATE learning_lessons SET content_generated = 1 WHERE lesson_id = ?")
        .bind(&lesson_a)
        .execute(&wiring.pool)
        .await?;

    println!("[1/2] generating node B content (known names / tier / precedents ride the real pipeline)…");
    let request = nomifun_learning::GenerateLessonRequest {
        provider_id: provider
            .as_deref()
            .map(nomifun_common::ProviderId::parse)
            .transpose()?,
        model: model.clone(),
        feedback: None,
    };
    let lesson_b_id = nomifun_common::LearningLessonId::parse(&lesson_b)?;
    // 瞬断注入臂（e4）：生成前注入两次开流瞬断再恢复——第一断被 loop_core
    // 的 provider 层开流单重试吸收，第二断由门面重试环吸收（retry_feedback
    // 回灌 + 段级幂等续跑，已落库的节不重写），生成仍成功。E2E 实录形态
    // （第二次瞬断即 BAD_GATEWAY 裸抛）在此必红。
    wiring.lesson_flaky_remaining.store(2, std::sync::atomic::Ordering::SeqCst);
    println!("  (transient injection: 2 stream-open cuts queued before the run)");
    // 硬判据③（契约面，管线半边）= 管线真实走通并发布：生成失败如实非零
    // 退出（无凭据临时库走到这里即报 no enabled provider——structure 冒烟
    // 同纪律）。
    let view = match service
        .generate_lesson_content(&owner, &lesson_b_id, &request)
        .await
    {
        Ok(view) => view,
        Err(error) => {
            eprintln!("content generation FAILED: {error}");
            return Ok(ExitCode::from(2));
        }
    };

    println!("[2/2] hard criteria (D7: input face / clauses / contract / precedents)…");
    let mut failed: Vec<String> = Vec::new();
    // 判据⑦（e4 瞬断注入臂）：两次注入全部被吸收（计数归零）+ 门面重试环
    // 读数 attempts_used=2 / stop_reason=success——瞬断自愈不是靠运气，是
    // 重试环真实跑了两试。
    {
        let injected_left = wiring
            .lesson_flaky_remaining
            .load(std::sync::atomic::Ordering::SeqCst);
        let stats = service.lesson_run_stats();
        let attempts = stats.as_ref().map(|stats| stats.attempts_used).unwrap_or(0);
        let stop_reason = stats
            .as_ref()
            .map(|stats| stats.stop_reason.as_str())
            .unwrap_or("missing");
        println!(
            "transient read-out: injected_remaining={injected_left} attempts_used={attempts} stop_reason={stop_reason}"
        );
        if injected_left != 0 {
            failed.push(format!(
                "判据7红：瞬断注入未被全部吸收（剩余 {injected_left} 次未消费）——注入面失灵"
            ));
        }
        if attempts != 2 || stop_reason != "success" {
            failed.push(format!(
                "判据7红：门面重试环读数异常（attempts_used={attempts}, stop_reason={stop_reason}，应为 2/success）——第二断应由重试环吸收"
            ));
        }
    }
    // 观测存档行：user 字段 = 输入面（两面装配事实），system 字段 = 条款面。
    let archive = archiving.as_ref().expect("content smoke wires archiving");
    let calls = std::fs::read_to_string(archive.run_dir().join("calls.jsonl"))
        .unwrap_or_default();
    let rows: Vec<serde_json::Value> = calls
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .collect();
    let user_texts: Vec<&str> = rows
        .iter()
        .filter_map(|value| value.get("user").and_then(|v| v.as_str()))
        .collect();
    let system_texts: Vec<&str> = rows
        .iter()
        .filter_map(|value| value.get("system").and_then(|v| v.as_str()))
        .collect();

    // 判据①：输入面名单行——user 归档含「课程已知概念」行且命中布景概念
    // （声明 ∪ 已教并集；stale-binary 必红：装配面旧档无此行）。
    let known_calls = user_texts
        .iter()
        .filter(|user| {
            user.contains("课程已知概念")
                && user.contains("对数收益率")
                && user.contains("历史波动率")
        })
        .count();
    if known_calls == 0 {
        failed.push(
            "判据1红：归档 user 缺「课程已知概念」名单行或未命中布景概念（对数收益率/历史波动率）——#177 输入面"
                .into(),
        );
    }
    // 判据②：条款在场——规划面四条款 + 写作面两条款（stale-binary 门）。
    // 「意图画像与容量预算」挂在 NOMI_LEARNING_EST_BUDGET 语义臂上：off 臂按
    // 设计换回旧 #154 条款（EST_LEGACY_CLAUSE_CN），判据按臂接受对应条款。
    let budget_term = if nomifun_learning::est_budget_enabled() {
        "意图画像与容量预算"
    } else {
        "明显超容才"
    };
    let system_joined = system_texts.join("\n");
    for term in [
        "构件词边界",
        "练习形态按档位",
        "取材池",
        budget_term,
        "表述工具在场",
        "规划即雄心",
    ] {
        if !system_joined.contains(term) {
            failed.push(format!("判据2红：system 归档缺条款「{term}」——二进制可能是旧档"));
        }
    }
    // 判据③（铸值半边）：on 臂 est 铸值 == 节点 est（20；草稿以节点尺寸锚
    // 开盘）；off 臂按设计回落默认 10、由模型复议——只做健全性区间。
    if nomifun_learning::est_budget_enabled() {
        if view.est != 20 {
            failed.push(format!(
                "判据3红：est={}，应为节点 est 20（铸值面）",
                view.est
            ));
        }
    } else if !(1..=240).contains(&view.est) {
        failed.push(format!(
            "判据3红：off 臂 est={} 越出 1-240 健全区间（模型复议值）",
            view.est
        ));
    }
    // 判据⑤（p02 双传收敛后双载体，#180 输入面）：先行节标题「概念：对
    // 数收益的定义」经前置路径「已教节」行（title：points）进 user 归档
    // ——不再由先例块承载；先例块本身按 p02 新形状单独验证——「已建立
    // 先例」块头 + 「概念「X」← 节点「Y」」归属映射行（概念=登记表正名、
    // 节点=教出它的 L1 标题；节清单/节标题已移出先例块，细节由前置路径
    // 承载）。两载体缺一即红（旧断言三条件并判，映射行缺席可被前置路径
    // 行补位而假绿——本断言补上先例块自身的验证面）。
    let taught_path_calls = user_texts
        .iter()
        .filter(|user| user.contains("概念：对数收益的定义"))
        .count();
    if taught_path_calls == 0 {
        failed.push(
            "判据5红：归档 user 缺前置路径「已教节」行（概念：对数收益的定义）——#180 输入面"
                .into(),
        );
    }
    let precedent_calls = user_texts
        .iter()
        .filter(|user| {
            user.contains("已建立先例")
                && user.contains("概念「对数收益率」← 节点「收益率与对数收益率」")
        })
        .count();
    if precedent_calls == 0 {
        failed.push(
            "判据5红：归档 user 缺先例块归属映射行（概念「对数收益率」← 节点「收益率与对数收益率」）——#180 输入面（p02 新形状）"
                .into(),
        );
    }
    // 判据9（absorb-8 z03，声明面骨架行两行 + 声明优先条款）：节点 B 带声
    // 明播种 → 归档 user 含「创建意图：」「教学范围：」两行（命中播种原文
    // ——行格式逐字固定，stale-binary 必红）；system 含「声明优先（创建意
    // 图/教学范围）」条款（learnhub content-plan 声明优先 + content-write
    // 以教学范围声明为界 的 allo 合成——两字段在场为意图/边界第一真相）。
    {
        let declaration_calls = user_texts
            .iter()
            .filter(|user| {
                user.contains(&format!("创建意图：{lesson_b_intent}"))
                    && user.contains(&format!("教学范围：{lesson_b_scope}"))
            })
            .count();
        if declaration_calls == 0 {
            failed.push(format!(
                "判据9红：归档 user 缺声明面两行（创建意图：{lesson_b_intent} / 教学范围：{lesson_b_scope}）——#205 声明面装配"
            ));
        }
        if !system_joined.contains("声明优先（创建意图/教学范围）") {
            failed.push(
                "判据9红：system 归档缺「声明优先（创建意图/教学范围）」条款——二进制可能是旧档"
                    .into(),
            );
        }
    }

    // 读数面（非门禁）：字数 / 小节 / 题目 / 首现与用名标注。密度基线
    // （e5）：节均字符量 + 例题节数——learnhub 定调「语义纪律不是机械门」，
    // 不立字数下限，只立对照基线（薄不薄看画像是否吃到 est×档位，回查
    // est_budget / boundary 读数行）。
    let body_chars: usize = view
        .sections
        .iter()
        .map(|section| section.body_md.chars().filter(|c| !c.is_whitespace()).count())
        .sum();
    let section_count = view.sections.len();
    let sec_avg_chars = if section_count == 0 { 0 } else { body_chars / section_count };
    let example_sections = view
        .sections
        .iter()
        .filter(|section| section.kind == nomifun_learning::SectionKind::Example)
        .count();
    let joined: String = view
        .sections
        .iter()
        .map(|section| section.body_md.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    println!(
        "content read-out: sections={} activities={} body_chars={body_chars} \
         sec_avg_chars={sec_avg_chars} example_sections={example_sections} est={}",
        view.sections.len(),
        view.activities.len(),
        view.est,
    );
    // w1 verify_math oracle（蓝图 4.6/A6）：计数取自修复后的发布观测帧
    // （calls.jsonl 的 lesson_agent_publish 行——f3 修复后该帧带 viz_lint_
    // events 与 math_verify）。判据⑧（硬，进 EXIT；w1 评审修复口径+A6 首跑
    // 复案）：verify_math 调用 ≥1 且 finish findings 无 `math_verify_failed`
    // warning（帧 unresolved 槽 == 0：Fail 后无复核 Pass 的未修正失败数，
    // Q1 口径——自修正会话「核验失败→打回→复核过→过闸」必须绿）。累计 failed
    // 是会话计数（含已自修正失败），只进 read-out 读数行不进硬门。
    // **A6 首跑复案（w1 真机 b 臂实录）**：种子 σ 字符串门从硬门降为软读数
    // ——模型自选例题数字并全程 verify_math 实算（calls≥1 且 unresolved==0）
    // 即合规，预埋序列只是测试夹具；硬门用种子字符串把数学合规的课误判红。
    let (mut math_calls, mut math_passed, mut math_failed, mut math_unresolved) =
        (0u64, 0u64, 0u64, 0u64);
    let mut math_batches = 0u64;
    for value in rows
        .iter()
        .filter(|value| value.get("method").and_then(|v| v.as_str()) == Some("lesson_agent_publish"))
    {
        if let Some(counters) = value.get("math_verify") {
            math_calls += counters.get("calls").and_then(|v| v.as_u64()).unwrap_or(0);
            math_passed += counters.get("passed").and_then(|v| v.as_u64()).unwrap_or(0);
            math_failed += counters.get("failed").and_then(|v| v.as_u64()).unwrap_or(0);
            math_unresolved += counters.get("unresolved").and_then(|v| v.as_u64()).unwrap_or(0);
            // u05 批量读数（claims 数组形式的调用数；旧档无此键按 0——
            // off 臂恒 0，on 臂 >0 且 calls/batches 即每批 claim 数）。
            math_batches += counters.get("batches").and_then(|v| v.as_u64()).unwrap_or(0);
        }
    }
    println!(
        "math_verify read-out: calls={math_calls} passed={math_passed} failed={math_failed} unresolved={math_unresolved} batches={math_batches}"
    );
    if math_calls == 0 {
        failed.push(
            "判据8红（w1）：verify_math 调用计数为 0——模型未把可算量送核验（R14 条款未落地或工具面未生效）"
                .into(),
        );
    }
    // 硬门按 finish findings 口径：finish 门按传入的未复核修正数追加
    // `math_verify_failed` warning（lesson_draft.rs），unresolved > 0 = 有
    // 核验失败未按 R14 复核闭环。累计 failed 不在此判（含已自修正失败）。
    if math_unresolved != 0 {
        failed.push(format!(
            "判据8红（w1）：finish findings 带 math_verify_failed warning（unresolved={math_unresolved}）——核验失败未按 R14 复核闭环（改正文后用 verify_math 重新提交）；累计 failed={math_failed} 只作读数"
        ));
    }
    // 种子序列采用率（软读数非门禁——A6 首跑复案，见上）。
    let seed_adopted = joined.contains("3.16") || joined.contains("3.2");
    println!(
        "seed_series read-out: adopted={seed_adopted}（期望 σ=√10≈3.1623；软读数非门禁）"
    );
    println!(
        "faces: mentions_log_returns={} mentions_beta_canonical={} mentions_alias={}",
        joined.contains("对数收益率"),
        joined.contains("历史波动率"),
        joined.contains("实际波动率"),
    );
    // k03 读数面（非门禁）：预算行与超容自报在观测存档里的在场性——双臂
    // 对照的机械读数（off 臂预算行 0）。
    {
        // 预算行按注入原文（"- 时长预算："）在 **user 字段** 计数——系统
        // 提示词里的说明句同样以该词开头，不能整行 grep。
        let budget_line_calls = user_texts
            .iter()
            .filter(|user| user.contains("- 时长预算："))
            .count();
        // 超容自报按发布观测行计数（实际产物，非 schema 提及；缺席合法）。
        let capacity_notes = rows
            .iter()
            .filter(|value| {
                value.get("method").and_then(|v| v.as_str()) == Some("lesson_agent_publish")
            })
            .filter_map(|value| value.get("capacity_note").cloned())
            .filter(|note| !note.is_null())
            .count();
        println!(
            "est_budget read-out: budget_line_calls={budget_line_calls} capacity_note_events={capacity_notes}"
        );
        // f3 读数面（非门禁）：viz lint 事件经发布帧披露的累计（op 打回 +
        // 终检剔除）——0 = 生成期零 lint 介入（真机判据：零打回或打回后自愈；
        // 出现剔除事件回查 tracing 的 viz_block_lint_dropped 行）。
        let viz_lint_events: u64 = rows
            .iter()
            .filter(|value| {
                value.get("method").and_then(|v| v.as_str()) == Some("lesson_agent_publish")
            })
            .filter_map(|value| value.get("viz_lint_events").and_then(|v| v.as_u64()))
            .sum();
        println!("viz_lint read-out: viz_lint_events={viz_lint_events}");
        // scope 词面核对读数（absorb-8 z03，报告-only 非门禁）：发布帧披露
        // 的 scope_boundary_hit 条数——0 = 零命中或旧档零扫描；命中只进观察
        // 条/生成报告，人判读，不拦截不重试。
        let scope_hit_events: u64 = rows
            .iter()
            .filter(|value| {
                value.get("method").and_then(|v| v.as_str()) == Some("lesson_agent_publish")
            })
            .filter_map(|value| value.get("scope_findings").and_then(|v| v.as_u64()))
            .sum();
        println!(
            "scope_findings read-out: first_pass_hits={scope_hit_events}（报告-only：命中只进观察条，人判读非门禁）"
        );
        // k05 读数面（非门禁）：四条纪律短语在存档里的在场性（off 臂 0）。
        let discipline_hits = [
            "具象替身先（R10）",
            "受众语域（R11）",
            "表述工具在场（R12）",
            "断言-例子一致（R13）",
        ]
        .iter()
        .map(|phrase| {
            (
                *phrase,
                calls.lines().filter(|line| line.contains(phrase)).count(),
            )
        })
        .collect::<Vec<_>>();
        println!(
            "content_discipline read-out: {}",
            discipline_hits
                .iter()
                .map(|(phrase, count)| format!("{phrase}={count}"))
                .collect::<Vec<_>>()
                .join(" ")
        );
        // n3 读数面（非门禁）：档位行与先例行在场计数（双臂对照）。
        let tier_line_calls = user_texts
            .iter()
            .filter(|user| user.contains("节点档位"))
            .count();
        let known_line_calls = user_texts
            .iter()
            .filter(|user| user.contains("课程已知概念"))
            .count();
        let precedent_line_calls = user_texts
            .iter()
            .filter(|user| user.contains("已建立先例"))
            .count();
        println!(
            "boundary read-out: known_line_calls={known_line_calls} tier_line_calls={tier_line_calls} precedent_line_calls={precedent_line_calls}"
        );
        // u07 读数面（非门禁）：档位优先序条款在存档 system 帧的在场计数
        // ——on 臂随条款注入（= system 帧数），off 臂 0——双臂对照的机械
        // grep，与 k05 discipline 读数同款。读数行保持纯 key=value ASCII
        //（与同文件其它读数行一致），双臂说明只住本注释。
        let tier_clause_calls = calls.lines().filter(|line| line.contains("档位优先序（u07）")).count();
        println!(
            "tier_priority read-out: clause_in_system={tier_clause_calls}"
        );
        // 超纲专名抽查（软，人工判读）：正文工作词应取自名单（对数收益率/
        // 历史波动率/实际波动率），超纲专名（布朗运动/伊藤引理/GARCH/维纳过程）
        // 未声明地出现 = 读数红，回 #177/#178 续裁（对照卡人读清单）。scope
        // 感知豁免（p03）：命中词已在本节点 intent/scope 声明原文（user 帧的
        // 「创建意图：」「教学范围：」两行）= 声明过的词正文提及属边界诚实，
        // 不计 hit——真机 run-1793829277050 病历（scope「不引入 GARCH」+
        // 诚实边界句被误计 hit=1 与 scope_findings=0 并存）不再复发。
        let declaration_text = declaration_lines_from_user_frames(&user_texts).join("\n");
        let overshoot = scope_aware_overshoot_hits(&declaration_text, &joined);
        println!(
            "overshoot read-out: known-domain words only; out-of-bounds proper nouns hit={overshoot} (scope-aware; human card)"
        );
    }
    println!(
        "observation: {}/observation/learning-smoke (ArchivingCompleter + task JSONL)",
        cli.data_dir.display()
    );
    // 相位耗时读数（e1）：内容相位（多节点逐条）——9-15 次串行小调用的
    // 调用数与字符量基线，两遍式对照（后续票）从这里起表。
    print_phase_readings(&wiring.task_finishes.lock().unwrap(), "lesson");

    // 判据10（absorb-8 z03 旧档负样本，learnhub 3b07214 同款）：生成后将节
    // 点行 intent/scope 置空再走一次真实装配——两行省略（旧档零变化）、
    // scope_findings 零触发（无声明即无排除面）、发布照常成功（report-only
    // 与声明面都不改变旧档的发布语义）。瞬断注入面先归零（判据⑦只判首跑）。
    {
        println!("[negative] regenerating node B with legacy shape (intent/scope zeroed)…");
        sqlx::query(
            "UPDATE learning_lessons SET intent = '', scope = '', content_generated = 0 \
             WHERE lesson_id = ?",
        )
        .bind(&lesson_b)
        .execute(&wiring.pool)
        .await?;
        wiring
            .lesson_flaky_remaining
            .store(0, std::sync::atomic::Ordering::SeqCst);
        let calls_before = rows.len();
        if let Err(error) = service
            .generate_lesson_content(&owner, &lesson_b_id, &request)
            .await
        {
            failed.push(format!("判据10红：旧档（intent/scope 置空）重装配失败：{error}"));
        } else {
            let calls_after = std::fs::read_to_string(archive.run_dir().join("calls.jsonl"))
                .unwrap_or_default();
            let new_rows: Vec<serde_json::Value> = calls_after
                .lines()
                .skip(calls_before)
                .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                .collect();
            let legacy_user_hits = new_rows
                .iter()
                .filter_map(|value| value.get("user").and_then(|v| v.as_str()))
                .filter(|user| user.contains("创建意图：") || user.contains("教学范围："))
                .count();
            if legacy_user_hits != 0 {
                failed.push(format!(
                    "判据10红：旧档装配出 {legacy_user_hits} 个声明两行 user 帧——缺席省略失灵"
                ));
            }
            let legacy_scope_hits: u64 = new_rows
                .iter()
                .filter(|value| {
                    value.get("method").and_then(|v| v.as_str()) == Some("lesson_agent_publish")
                })
                .filter_map(|value| value.get("scope_findings").and_then(|v| v.as_u64()))
                .sum();
            if legacy_scope_hits != 0 {
                failed.push(format!(
                    "判据10红：旧档（scope 空）scope_findings={legacy_scope_hits}——零扫描失灵"
                ));
            }
            println!(
                "declaration read-out: legacy_two_line_user_frames={legacy_user_hits} legacy_scope_findings={legacy_scope_hits}（应为 0/0——旧档零变化）"
            );
        }
    }

    if !failed.is_empty() {
        for failure in &failed {
            eprintln!("{failure}");
        }
        return Ok(ExitCode::FAILURE);
    }
    println!("\n== 判据全过（EXIT=0） ==");
    Ok(ExitCode::SUCCESS)
}

/// `learning-smoke mount`（j08）：结构挂载冒烟。从零库立一门带结构快照的
/// 学习图课程（两块 + 三节点），跑真实挂载回合，机械判据：①落位（状态
/// mounted、三节点全评估）②hash 锚定（挂载行 hash = 结构字节 FNV-1a）
/// ③条数一致；随后**重跑幂等**——待挂集空必须 skipped，否则 EXIT=4。
/// 读数面非门禁；无凭据临时库如实失败（structure 冒烟同纪律）。
async fn run_mount(
    cli: &Cli,
    db: Option<PathBuf>,
    provider: Option<String>,
    model: Option<String>,
) -> Result<ExitCode> {
    if provider.is_some() != model.is_some() {
        anyhow::bail!("--provider and --model must be provided together");
    }
    // 与应用同接线（completer 注入是挂载回合的硬依赖）。
    let (wiring, _archiving, _live) =
        wire(cli, db.as_deref(), provider.as_deref(), model.as_deref(), false).await?;
    let owner = wiring.owner.clone();
    let service = wiring.service.clone();
    let pool = wiring.pool.clone();

    // 种子：图课程（结构快照两块）+ 三节点。
    let course_id = nomifun_common::LearningCourseId::new().into_string();
    let module_id = nomifun_common::LearningModuleId::new().into_string();
    let now = nomifun_common::now_ms();
    let structure = serde_json::json!({
        "goal": "挂载冒烟目标",
        "spines": [{ "name": "主干一", "definition": "d", "key_points": ["k"], "instance": "i" }],
        "blocks": [
            { "name": "块一", "slug": "block-01", "spine": "主干一", "stage": "basic", "note": "第一块" },
            { "name": "块二", "slug": "block-02", "spine": "主干一", "stage": "advanced", "note": "第二块" }
        ],
        "edges": []
    });
    let envelope = serde_json::json!({
        "version": 1,
        "generated_at": now,
        "structure": structure,
        "terrain": { "doors": [] },
    });
    sqlx::query(
        "INSERT INTO learning_courses \
         (course_id, title, description, domain, version, course_kind, learning_goal, \
          learning_scope, structure_json, created_at, updated_at) \
         VALUES (?, '挂载冒烟', '', 'general', 1, 'learning_graph', '挂载冒烟目标', '', ?, ?, ?)",
    )
    .bind(&course_id)
    .bind(serde_json::to_string(&envelope)?.as_str())
    .bind(now)
    .bind(now)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO learning_modules (module_id, course_id, title, description, position) \
         VALUES (?, ?, '学习图', '', 0)",
    )
    .bind(&module_id)
    .bind(&course_id)
    .execute(&pool)
    .await?;
    for (position, title) in ["节点一", "节点二", "节点三"].iter().enumerate() {
        sqlx::query(
            "INSERT INTO learning_lessons \
             (lesson_id, module_id, title, summary, purpose, position, estimated_minutes) \
             VALUES (?, ?, ?, '', 'p', ?, 10)",
        )
        .bind(nomifun_common::LearningLessonId::new().into_string())
        .bind(&module_id)
        .bind(title)
        .bind(position as i64)
        .execute(&pool)
        .await?;
    }

    let model_override = match provider.as_deref().zip(model.as_deref()) {
        Some((p, m)) => Some((nomifun_common::ProviderId::parse(p)?, m.to_owned())),
        None => None,
    };
    let override_ref =
        model_override.as_ref().map(|(provider, model)| (provider, model.as_str()));

    println!("[1/2] first mount round (real pipeline)…");
    let first = service
        .run_structure_mount(&owner, &nomifun_common::LearningCourseId::parse(&course_id)?, override_ref)
        .await?;
    println!(
        "mount read-out: status={} pending={} mounted={} outside={} total_entries={} hash={}",
        first.status,
        first.pending_nodes,
        first.mounted_nodes,
        first.outside_nodes,
        first.total_entries,
        first.structure_hash
    );
    anyhow::ensure!(first.status == "mounted", "first round must mount, got {}", first.status);
    anyhow::ensure!(
        first.pending_nodes == 3 && first.mounted_nodes + first.outside_nodes == 3,
        "three nodes must all be evaluated"
    );
    // hash 锚定：挂载行 hash = 规范化 structure 投影的 FNV-1a（v2）。
    let structure_raw: String =
        sqlx::query_scalar("SELECT structure_json FROM learning_courses WHERE course_id = ?")
            .bind(&course_id)
            .fetch_one(&pool)
            .await?;
    let (row_hash, row_version, mounts_json): (i64, i64, String) = sqlx::query_as(
        "SELECT structure_hash, hash_version, mounts_json \
         FROM learning_structure_mounts WHERE course_id = ?",
    )
    .bind(&course_id)
    .fetch_one(&pool)
    .await?;
    let expected = nomifun_learning::hash_structure_column(&structure_raw).0;
    anyhow::ensure!(
        row_hash as u64 == expected,
        "mount row hash {} != canonical(structure) {expected}",
        row_hash
    );
    anyhow::ensure!(
        row_version == nomifun_learning::STRUCTURE_HASH_VERSION,
        "mount row hash_version {row_version} must be the current generation"
    );
    let entries: serde_json::Value = serde_json::from_str(&mounts_json)?;
    anyhow::ensure!(
        entries.as_array().is_some_and(|items| items.len() == 3),
        "mount entries must cover all three nodes"
    );

    println!("[2/2] idempotency: second round must be skipped (pending set empty)…");
    let second = service
        .run_structure_mount(&owner, &nomifun_common::LearningCourseId::parse(&course_id)?, override_ref)
        .await?;
    println!(
        "second round: status={} pending={} total_entries={}",
        second.status, second.pending_nodes, second.total_entries
    );
    if second.status != "skipped" {
        eprintln!("IDEMPOTENCY VIOLATION: second round must be skipped, got {}", second.status);
        return Ok(ExitCode::from(4));
    }
    anyhow::ensure!(
        second.total_entries == first.total_entries,
        "skipped round must not touch the mount row"
    );
    println!("OK  course={course_id}");
    Ok(ExitCode::SUCCESS)
}

/// `learning-smoke repair`（j09）：结构修补冒烟。从零库立一门带结构快照的
/// 学习图课程并落一条 findings 留痕，跑真实修补回合（skip/noop 照印），
/// 机械判据：①**盘面复验**——回合后从磁盘重读结构快照，独立跑全量 gd.*
/// validator（零放宽）②**级联标记**——结构已改（old≠new hash）时挂载必
/// 须判 stale，否则 EXIT=3。读数面非门禁；无凭据临时库如实失败。
/// 合法结构种子信封（修补/维护两档共用；t1 修法 1 的 6 主干 × 42 块盘面，
/// 逐项过 gd.* 全量 validator——回合无论 applied 还是 noop 都不会被条款门
/// 误杀）。
fn valid_structure_seed_envelope(goal: &str, now: i64) -> serde_json::Value {
    let spine_names = ["主干一", "主干二", "主干三", "主干四", "主干五", "主干六"];
    let stages = ["basic", "advanced", "expert"];
    let mut blocks = Vec::new();
    for (spine_index, spine) in spine_names.iter().enumerate() {
        for block_index in 0..7 {
            let ordinal = spine_index * 7 + block_index;
            blocks.push(serde_json::json!({
                "name": format!("块{ordinal:02}"),
                "slug": format!("block-{ordinal:02}"),
                "spine": spine,
                "stage": stages[ordinal % stages.len()],
                "note": format!("第 {ordinal} 个主题的一句话描述"),
            }));
        }
    }
    let structure = serde_json::json!({
        "goal": goal,
        "goal_type": "capability",
        "proficiency_statement": "达成后能独立复述本结构的修补判据",
        "domain_type": "theory",
        "form_reference": "Flowy 学习结构模板 v1",
        "source_tier": "catalog",
        "generated_by": "learning-smoke-seed",
        "disclaimer": "冒烟种子为静态合法盘面，仅供回合验证",
        "domain": {
            "core_definition": "冒烟课程的合法结构基线",
            "includes": ["结构判据", "修补操作", "留痕通道"],
            "excludes": ["真实课程内容", "学习者数据", "生产库"],
            "prerequisite_doors": ["G1"],
            "audience": "冒烟操作者",
            "scenarios": ["回合验证", "盘面复验"],
            "granularity": "每块一个可独立教学的主题",
        },
        "spines": spine_names.iter().map(|spine| serde_json::json!({
            "name": spine,
            "definition": format!("{spine}的一句话定义"),
            "key_points": ["要点一"],
            "instance": format!("达标{spine}时能独立完成一次复述"),
        })).collect::<Vec<_>>(),
        "blocks": blocks,
        "edges": [
            { "source": "块01", "target": "块00", "type": "assumes", "tier": "know", "note": "先认后用" },
            { "source": "块08", "target": "块09", "type": "composes", "tier": "apply", "note": "组装" },
            { "source": "块15", "target": "块16", "type": "contrasts", "tier": "know", "note": "对照" },
        ],
        "gaps": [
            { "item": "应用情境覆盖不足", "direction": "补情境块" },
            { "item": "图像法未展开", "direction": "补图像判读" },
            { "item": "近似解法缺位", "direction": "补估算策略" },
        ],
        "quality": [
            { "check": "主干数在 6–12 档", "status": "met" },
            { "check": "块名一物一名", "status": "met" },
            { "check": "边端点全部可解析", "status": "met" },
            { "check": "无顺序承诺", "status": "met" },
            { "check": "盲区已标注", "status": "met" },
        ],
    });
    serde_json::json!({
        "version": 1,
        "generated_at": now,
        "structure": structure,
        "terrain": {
            "goal": goal,
            "learner_basis_assumed": "已具备结构判据的基线认识",
            "generated_by": "learning-smoke-seed",
            "disclaimer": "冒烟种子地形，仅供门口对账",
            "doors": [
                { "id": "G1", "criterion": "能读懂结构快照的块与边", "kind": "hard" },
            ],
        },
    })
}

async fn run_repair(
    cli: &Cli,
    db: Option<PathBuf>,
    provider: Option<String>,
    model: Option<String>,
) -> Result<ExitCode> {
    if provider.is_some() != model.is_some() {
        anyhow::bail!("--provider and --model must be provided together");
    }
    let (wiring, _archiving, _live) =
        wire(cli, db.as_deref(), provider.as_deref(), model.as_deref(), false).await?;
    let owner = wiring.owner.clone();
    let service = wiring.service.clone();
    let pool = wiring.pool.clone();

    // 种子：全量合法 gd.* 盘面（t1 修法 1——对齐 structure_contract 金样形状：
    // 6 主干 × 42 块、八标量键齐、gaps/quality 齐、门口 G1 地形对账）+ 一条
    // findings 留痕（触发门槛）。旧的最小种子（2 块、零 frontmatter）从两条
    // 路都是死路：非空 ops 应用后全量复核必拒、noop 盘面原样复验必拒——种
    // 子合法化后 applied（修补 op 应用后仍合法）与 noop（盘面没动）都可行。
    let course_id = nomifun_common::LearningCourseId::new().into_string();
    let now = nomifun_common::now_ms();
    let envelope = valid_structure_seed_envelope("修补冒烟目标", now);
    sqlx::query(
        "INSERT INTO learning_courses \
         (course_id, title, description, domain, version, course_kind, learning_goal, \
          learning_scope, structure_json, created_at, updated_at) \
         VALUES (?, '修补冒烟', '', 'general', 1, 'learning_graph', '修补冒烟目标', '', ?, ?, ?)",
    )
    .bind(&course_id)
    .bind(serde_json::to_string(&envelope)?.as_str())
    .bind(now)
    .bind(now)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO learning_structure_findings \
         (ts, course_id, seq, source, node, field, issue, advice) \
         VALUES (?, ?, 1, 'concept-review', '', '', '冒烟留痕：结构缺少一条对照边', '补一条 contrasts 边连接两块')",
    )
    .bind(now)
    .bind(&course_id)
    .execute(&pool)
    .await?;

    let model_override = match provider.as_deref().zip(model.as_deref()) {
        Some((p, m)) => Some((nomifun_common::ProviderId::parse(p)?, m.to_owned())),
        None => None,
    };
    let override_ref =
        model_override.as_ref().map(|(provider, model)| (provider, model.as_str()));

    println!("[1/2] repair round (real pipeline)…");
    let course = nomifun_common::LearningCourseId::parse(&course_id)?;
    let first = service.run_structure_repair(&owner, &course, override_ref).await?;
    println!(
        "repair read-out: status={} applied={} cascade={} mounts_stale={} old={} new={}",
        first.status,
        first.applied.len(),
        first.cascade.len(),
        first.mounts_stale,
        first.old_hash,
        first.new_hash
    );
    anyhow::ensure!(
        first.status == "applied" || first.status == "noop",
        "first round must run (applied | noop), got {}",
        first.status
    );

    println!("[2/2] disk re-read + independent full gd.* validation + cascade marker…");
    // 盘面复验：从磁盘重读快照信封，独立跑全量 gd.* validator（零放宽）。
    let disk_raw: String =
        sqlx::query_scalar("SELECT structure_json FROM learning_courses WHERE course_id = ?")
            .bind(&course_id)
            .fetch_one(&pool)
            .await?;
    let envelope: serde_json::Value = serde_json::from_str(&disk_raw)?;
    let structure = envelope
        .get("structure")
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("snapshot envelope missing structure"))?;
    let terrain = envelope
        .get("terrain")
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("snapshot envelope missing terrain"))?;
    let mut violations = nomifun_learning::validate_structure_artifact(&structure);
    violations.extend(nomifun_learning::reconcile_structure_doors(&structure, &terrain));
    let red: Vec<_> = violations.iter().filter(|violation| !violation.warning).collect();
    for violation in &red {
        eprintln!("CRITERION VIOLATION [{}] {}", violation.code, violation.message);
    }
    anyhow::ensure!(red.is_empty(), "disk re-read failed full gd.* validation");
    // warn 档读数（f2/A2）：修补档与 structure 档同构——警告不拒收但在
    // 验收面可见。
    let warnings = violations.iter().filter(|violation| violation.warning).count();

    // 级联标记：结构已改时挂载必须判 stale（读侧按 hash_version 比对兜住）。
    let new_hash = nomifun_learning::hash_structure_column(&disk_raw).0;
    if first.old_hash != first.new_hash {
        let view = service.structure_view(&course).await?;
        let stale = view.mounts.as_ref().map(|mounts| mounts.stale).unwrap_or(false);
        anyhow::ensure!(
            stale,
            "CASCADE MARKER VIOLATION: structure changed but mounts not stale"
        );
        println!("cascade marker: mounts correctly flagged stale");
    } else if first.status == "applied" {
        eprintln!("CASCADE MARKER VIOLATION: applied round must change the hash");
        return Ok(ExitCode::from(3));
    }
    let _ = new_hash;
    println!("OK  course={course_id}  warnings={warnings}");
    Ok(ExitCode::SUCCESS)
}

/// `learning-smoke maintenance`（k02）：自动维护回合冒烟。种子 = 一门合法盘面
/// 图课程（两条 findings 留痕、无挂载行）+ 一门归档课（enabled = 0，同带留痕）。
/// 机械判据：
/// ① 纯读 needs 判定正确（未消费 2、待挂集非空、stale）；
/// ② 回合 1 消费留痕并推进水位（applied/noop —— 依赖凭据，无凭据如实非零）；
/// ③ 回合 2 零工作：idle = 1、零课程行动、观测存档零新增 LLM 行；
/// ④ 归档课不在扫描面（scanned 只含启用课，归档课 eligible = false）；
/// ⑤ 设置两键读侧生效（写入后 maintenance_settings 反射）。
async fn run_maintenance(
    cli: &Cli,
    db: Option<PathBuf>,
    provider: Option<String>,
    model: Option<String>,
) -> Result<ExitCode> {
    if provider.is_some() != model.is_some() {
        anyhow::bail!("--provider and --model must be provided together");
    }
    // 挂载回合可能被 tick 触发：需要 completer 链（archiving 供零 LLM 判据）。
    let (wiring, archiving, _live) =
        wire(cli, db.as_deref(), provider.as_deref(), model.as_deref(), true).await?;
    let owner = wiring.owner.clone();
    let service = wiring.service.clone();
    let pool = wiring.pool.clone();
    let now = nomifun_common::now_ms();

    // 种子 A：启用课（合法盘面 + 2 条留痕 + 无挂载行）。
    let course_id = nomifun_common::LearningCourseId::new().into_string();
    let envelope = valid_structure_seed_envelope("维护冒烟目标", now);
    sqlx::query(
        "INSERT INTO learning_courses \
         (course_id, title, description, domain, version, course_kind, learning_goal, \
          learning_scope, structure_json, created_at, updated_at) \
         VALUES (?, '维护冒烟', '', 'general', 1, 'learning_graph', '维护冒烟目标', '', ?, ?, ?)",
    )
    .bind(&course_id)
    .bind(serde_json::to_string(&envelope)?.as_str())
    .bind(now)
    .bind(now)
    .execute(&pool)
    .await?;
    let module_id = nomifun_common::LearningModuleId::new().into_string();
    sqlx::query(
        "INSERT INTO learning_modules (module_id, course_id, title, description, position) \
         VALUES (?, ?, '学习图', '', 0)",
    )
    .bind(&module_id)
    .bind(&course_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO learning_lessons \
         (lesson_id, module_id, title, summary, purpose, position, estimated_minutes) \
         VALUES (?, ?, '维护节点', '', 'p', 0, 15)",
    )
    .bind(nomifun_common::LearningLessonId::new().into_string())
    .bind(&module_id)
    .execute(&pool)
    .await?;
    for (index, issue) in ["留痕一：缺一条对照边", "留痕二：块粒度偏粗"].iter().enumerate() {
        sqlx::query(
            "INSERT INTO learning_structure_findings \
             (ts, course_id, seq, source, node, field, issue, advice) \
             VALUES (?, ?, ?, 'concept-review', '', '', ?, '按建议修补')",
        )
        .bind(now + index as i64)
        .bind(&course_id)
        .bind(index as i64 + 1)
        .bind(*issue)
        .execute(&pool)
        .await?;
    }

    // 种子 B：归档课（enabled = 0）——同带留痕，必须不在扫描面。
    let archived_id = nomifun_common::LearningCourseId::new().into_string();
    sqlx::query(
        "INSERT INTO learning_courses \
         (course_id, title, description, domain, version, course_kind, learning_goal, \
          learning_scope, structure_json, enabled, created_at, updated_at) \
         VALUES (?, '归档维护课', '', 'general', 1, 'learning_graph', '维护冒烟目标', '', ?, 0, ?, ?)",
    )
    .bind(&archived_id)
    .bind(serde_json::to_string(&envelope)?.as_str())
    .bind(now)
    .bind(now)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO learning_structure_findings \
         (ts, course_id, seq, source, node, field, issue, advice) \
         VALUES (?, ?, 1, 'concept-review', '', '', '归档课留痕', '不应被扫')",
    )
    .bind(now)
    .bind(&archived_id)
    .execute(&pool)
    .await?;

    // ⑤ 设置两键读侧生效。
    for (key, value) in [
        ("learning.maintenanceAutoEnabled", "true"),
        ("learning.maintenanceIntervalMinutes", "45"),
    ] {
        sqlx::query(
            "INSERT INTO client_preferences (key, value, updated_at) VALUES (?, ?, ?) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .bind(key)
        .bind(value)
        .bind(now)
        .execute(&pool)
        .await?;
    }
    let settings = service.maintenance_settings().await;
    println!(
        "settings read-out: enabled={} interval_minutes={}",
        settings.enabled, settings.interval_minutes
    );
    anyhow::ensure!(settings.enabled, "maintenanceAutoEnabled must read back true");
    anyhow::ensure!(
        settings.interval_minutes == 45,
        "maintenanceIntervalMinutes must read back 45, got {}",
        settings.interval_minutes
    );

    // ① 纯读 needs 判定（零 LLM）。
    let course = nomifun_common::LearningCourseId::parse(&course_id)?;
    let archived = nomifun_common::LearningCourseId::parse(&archived_id)?;
    let needs = service.maintenance_needs(&course).await?;
    println!(
        "needs read-out: eligible={} unconsumed_findings={} pending_mounts={} mounts_stale={} needs_repair={} needs_mount={}",
        needs.eligible,
        needs.unconsumed_findings,
        needs.pending_mounts,
        needs.mounts_stale,
        needs.needs_repair,
        needs.needs_mount
    );
    anyhow::ensure!(needs.eligible, "seeded course must be eligible");
    anyhow::ensure!(
        needs.unconsumed_findings == 2,
        "expected 2 unconsumed findings, got {}",
        needs.unconsumed_findings
    );
    anyhow::ensure!(needs.mounts_stale, "no mount row = stale");
    anyhow::ensure!(needs.needs_repair && needs.needs_mount);
    let archived_needs = service.maintenance_needs(&archived).await?;
    anyhow::ensure!(!archived_needs.eligible, "archived course must not be eligible");

    // ② 回合 1（真管线；无凭据如实非零——mount/repair 档先例）。
    println!("[1/2] maintenance tick (real pipeline)…");
    let first = match service.run_maintenance_tick(&owner, None).await {
        Ok(report) => report,
        Err(error) => {
            eprintln!("maintenance tick FAILED: {error}");
            return Ok(ExitCode::from(2));
        }
    };
    println!(
        "tick read-out: scanned={} idle={} worked={}",
        first.scanned,
        first.idle,
        first.courses.len()
    );
    // m7 任务资源闸读数（对照卡数据源）：tick 提交的 mount/repair 过闸占并发
    // 账。判据形态——on 臂 running_peak ≤ limit 恒成立；off 臂 queued 恒 0、
    // running 可超 limit（直跑形态读数）。
    let gate = service.generation_gate_readout();
    println!(
        "gate read-out: enabled={} limit={} running={} running_peak={} queued={} queued_peak={}",
        gate.enabled,
        gate.limit,
        gate.running,
        gate.running_peak,
        gate.queued,
        gate.queued_peak
    );
    if gate.enabled {
        anyhow::ensure!(
            gate.running_peak <= gate.limit,
            "gated arm running_peak must stay within the cap (got {} > {})",
            gate.running_peak,
            gate.limit
        );
    } else {
        anyhow::ensure!(
            gate.queued_peak == 0,
            "off arm must never queue (queued_peak={})",
            gate.queued_peak
        );
    }
    anyhow::ensure!(
        first.scanned == 1,
        "archived course must not be scanned (scanned={})",
        first.scanned
    );
    anyhow::ensure!(
        first.courses.len() == 1,
        "expected one course to be worked, got {}",
        first.courses.len()
    );
    let outcome = &first.courses[0];
    println!(
        "course read-out: repair={:?} mount={:?} skipped_busy={} error={:?}",
        outcome.repair, outcome.mount, outcome.skipped_busy, outcome.error
    );
    if let Some(error) = outcome.error.as_deref() {
        eprintln!("maintenance round FAILED for course: {error}");
        return Ok(ExitCode::from(2));
    }
    anyhow::ensure!(
        outcome.error.is_none(),
        "first tick must not record an error"
    );
    anyhow::ensure!(
        outcome.repair.as_deref() == Some("applied") || outcome.repair.as_deref() == Some("noop"),
        "repair must run to applied|noop, got {:?}",
        outcome.repair
    );
    let watermark: Option<i64> = sqlx::query_scalar(
        "SELECT findings_watermark FROM learning_maintenance_state WHERE course_id = ?",
    )
    .bind(&course_id)
    .fetch_optional(&pool)
    .await?;
    // 开关臂分支：on 臂 = 水位推进 + 二回合零工作；off 臂 = 不推水位 +
    // 二回合全量重读重跑 LLM（旧行为臂，两种终态各自成立）。
    let watermark_enabled = std::env::var(nomifun_learning::FINDINGS_WATERMARK_SWITCH_ENV)
        .map(|value| !nomifun_learning::is_findings_watermark_disabled_value(&value))
        .unwrap_or(true);
    println!("watermark read-out: enabled={watermark_enabled} value={watermark:?}");
    if watermark_enabled {
        anyhow::ensure!(
            watermark == Some(2),
            "watermark must advance to the max consumed finding id (got {watermark:?})"
        );
    } else {
        anyhow::ensure!(
            watermark.is_none(),
            "off arm must not advance the watermark (got {watermark:?})"
        );
    }

    // ③ 回合 2：on 臂零工作零 LLM 零写；off 臂重读同一批留痕并重跑 LLM。
    println!("[2/2] second tick (on: expect idle; off: expect re-read)…");
    let archive_lines = |archiving: &Option<Arc<ArchivingCompleter>>| {
        archiving
            .as_ref()
            .and_then(|completer| {
                std::fs::read_to_string(completer.run_dir().join("calls.jsonl")).ok()
            })
            .map(|content| content.lines().count())
            .unwrap_or(0)
    };
    let before = archive_lines(&archiving);
    let second = service.run_maintenance_tick(&owner, None).await?;
    let after = archive_lines(&archiving);
    println!(
        "tick2 read-out: scanned={} idle={} worked={} llm_calls_before={before} llm_calls_after={after}",
        second.scanned,
        second.idle,
        second.courses.len()
    );
    // m7 闸读数（收尾行）：两回合全部退出后在跑/排队应归零（许可不随异常
    // 退出泄漏的 smoke 面投影）。
    let gate_after = service.generation_gate_readout();
    println!(
        "gate read-out after tick2: running={} running_peak={} queued={} queued_peak={}",
        gate_after.running,
        gate_after.running_peak,
        gate_after.queued,
        gate_after.queued_peak
    );
    anyhow::ensure!(
        gate_after.running == 0 && gate_after.queued == 0,
        "gate must drain after ticks (running={} queued={})",
        gate_after.running,
        gate_after.queued
    );
    if watermark_enabled {
        anyhow::ensure!(
            second.courses.is_empty(),
            "second tick must be zero-work (got {} courses)",
            second.courses.len()
        );
        anyhow::ensure!(second.idle >= 1, "second tick must count the course as idle");
        anyhow::ensure!(
            after == before,
            "second tick must issue zero LLM calls ({before} -> {after})"
        );
    } else {
        // off 臂：留痕未消费 → 二回合重新工作并重跑 LLM（全量重读旧行为）。
        anyhow::ensure!(
            second.courses.len() == 1,
            "off arm second tick must re-work the course (got {})",
            second.courses.len()
        );
        anyhow::ensure!(
            after > before,
            "off arm second tick must re-run the model ({before} -> {after})"
        );
    }
    let watermark_after: Option<i64> = sqlx::query_scalar(
        "SELECT findings_watermark FROM learning_maintenance_state WHERE course_id = ?",
    )
    .bind(&course_id)
    .fetch_optional(&pool)
    .await?;
    anyhow::ensure!(
        watermark_after == watermark,
        "second tick must not write the watermark"
    );

    println!("OK  course={course_id} archived={archived_id}");
    Ok(ExitCode::SUCCESS)
}

/// `learning-smoke basis`（m2，ADR-0032 移植）：已会声明冒烟。种子 = 一门带
/// 地形门口（G1/G2）与 door_refs 标注块的图课程 + 控制节点（无 assumes，恒
/// 就绪）。机械判据：
/// ① off 臂：`NOMI_LEARNING_BASIS_DECLARATION=off` 时声明端点如实拒绝（零 LLM）；
/// ② 声明（真管线）：登记表增行且**零 learning_lessons / growth_batches
///    写入**（计数守恒——只铸概念不落节点）、锚行落库、声明概念入概念表读侧；
/// ③ 下游就绪投影翻转：assume 声明概念的节点由未就绪翻就绪（控制节点恒就绪）；
/// ④ 幂等重跑：noop、零 LLM（观测存档行数守恒）；
/// ⑤ 撤销：锚行清零、投影复原、概念留池（来源标记保留不抹）。
/// 无凭据时步骤 ② 的声明调用如实非零（mount/repair 档先例）。
async fn run_basis(
    cli: &Cli,
    db: Option<PathBuf>,
    provider: Option<String>,
    model: Option<String>,
) -> Result<ExitCode> {
    if provider.is_some() != model.is_some() {
        anyhow::bail!("--provider and --model must be provided together");
    }
    // 声明走真管线（需要 LLM）；archiving 供零 LLM 判据与调用档案。
    let (wiring, archiving, _live) =
        wire(cli, db.as_deref(), provider.as_deref(), model.as_deref(), true).await?;
    let owner = wiring.owner.clone();
    let service = wiring.service.clone();
    let pool = wiring.pool.clone();
    let now = nomifun_common::now_ms();

    // 种子：图课程（地形门口 G1/G2 + 块 door_refs）+ 控制节点。
    let course_id = nomifun_common::LearningCourseId::new().into_string();
    let envelope = serde_json::json!({
        "version": 1,
        "generated_at": now,
        "structure": {
            "goal": "已会声明冒烟目标",
            "goal_type": "capability",
            "proficiency_statement": "能独立复述声明判据",
            "domain": {
                "core_definition": "声明冒烟",
                "includes": ["判读"],
                "excludes": [],
                "prerequisite_doors": ["G1", "G2"],
                "audience": "冒烟操作者",
                "scenarios": ["声明"],
                "granularity": "主题级",
            },
            "spines": [
                { "name": "主干一", "definition": "d", "key_points": ["k"], "instance": "i" }
            ],
            "blocks": [
                { "name": "块甲", "slug": "block-a", "spine": "主干一", "stage": "basic", "note": "第一块", "door_refs": ["G1"] },
                { "name": "块乙", "slug": "block-b", "spine": "主干一", "stage": "basic", "note": "第二块", "door_refs": ["G1", "G2"] }
            ],
            "edges": []
        },
        "terrain": {
            "learner_basis_assumed": "已具备基础判读",
            "disclaimer": "冒烟种子地形，仅供门口对账",
            "doors": [
                { "id": "G1", "criterion": "判据一", "kind": "hard" },
                { "id": "G2", "criterion": "判据二", "kind": "self_check" }
            ]
        },
    });
    sqlx::query(
        "INSERT INTO learning_courses \
         (course_id, title, description, domain, version, course_kind, learning_goal, \
          learning_scope, structure_json, created_at, updated_at) \
         VALUES (?, '声明冒烟', '', 'general', 1, 'learning_graph', '已会声明冒烟目标', '', ?, ?, ?)",
    )
    .bind(&course_id)
    .bind(serde_json::to_string(&envelope)?)
    .bind(now)
    .bind(now)
    .execute(&pool)
    .await?;
    let module_id = nomifun_common::LearningModuleId::new().into_string();
    sqlx::query(
        "INSERT INTO learning_modules (module_id, course_id, title, description, position) \
         VALUES (?, ?, '学习图', '', 0)",
    )
    .bind(&module_id)
    .bind(&course_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO learning_lessons \
         (lesson_id, module_id, title, summary, purpose, position, estimated_minutes) \
         VALUES (?, ?, '控制节点', '', 'p', 0, 10)",
    )
    .bind(nomifun_common::LearningLessonId::new().into_string())
    .bind(&module_id)
    .execute(&pool)
    .await?;

    let course = nomifun_common::LearningCourseId::parse(&course_id)?;
    let llm_lines = || {
        archiving
            .as_ref()
            .and_then(|completer| {
                std::fs::read_to_string(completer.run_dir().join("calls.jsonl")).ok()
            })
            .map(|content| content.lines().count())
            .unwrap_or(0)
    };

    // ① off 臂：开关 off → 声明端点如实拒绝（零 LLM 零写）。
    println!("[1/5] off arm: switch rejects the declare endpoint…");
    let saved = std::env::var(nomifun_learning::BASIS_DECLARATION_SWITCH_ENV).ok();
    unsafe {
        std::env::set_var(nomifun_learning::BASIS_DECLARATION_SWITCH_ENV, "off");
    }
    let off_error = service
        .declare_basis(
            &owner,
            &course,
            nomifun_learning::DeclareBasisRequest {
                doors: vec!["G1".into()],
                provider_id: None,
                model: None,
            },
        )
        .await
        .err();
    match saved {
        Some(value) => unsafe {
            std::env::set_var(nomifun_learning::BASIS_DECLARATION_SWITCH_ENV, value)
        },
        None => unsafe {
            std::env::remove_var(nomifun_learning::BASIS_DECLARATION_SWITCH_ENV)
        },
    }
    let Some(off_error) = off_error else {
        anyhow::bail!("off arm must reject the declare endpoint");
    };
    anyhow::ensure!(
        off_error.to_string().contains("已会声明通道已关闭"),
        "off arm must reject loudly, got {off_error}"
    );
    let anchors_after_off: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM learning_basis_declarations")
            .fetch_one(&pool)
            .await?;
    anyhow::ensure!(anchors_after_off == 0, "off arm must write nothing");
    println!("  off arm rejected: {off_error}");

    // ② 声明（真管线；无凭据如实非零）。
    println!("[2/5] declare G1+G2 (real pipeline)…");
    let registry_before: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM learning_concept_registry")
            .fetch_one(&pool)
            .await?;
    let (lessons_before, batches_before) = node_and_batch_counts(&pool, &course_id).await?;
    let declared = match service
        .declare_basis(
            &owner,
            &course,
            nomifun_learning::DeclareBasisRequest {
                doors: vec!["G1".into(), "G2".into()],
                provider_id: provider
                    .as_deref()
                    .map(nomifun_common::ProviderId::parse)
                    .transpose()?,
                model: model.clone(),
            },
        )
        .await
    {
        Ok(declared) => declared,
        Err(error) => {
            // 无凭据：声明调用如实非零（判据面 = 管线不可用不被藏起来）。
            eprintln!("declare FAILED (no credentials?): {error}");
            return Ok(ExitCode::from(2));
        }
    };
    println!(
        "declare read-out: doors={:?} blocks={:?} minted={} reused={} noop={}",
        declared.doors, declared.blocks, declared.minted, declared.reused, declared.noop
    );
    anyhow::ensure!(!declared.noop, "first declare must not be noop");
    anyhow::ensure!(
        !declared.doors.is_empty() && !declared.blocks.is_empty(),
        "first declare must hit doors and blocks"
    );
    anyhow::ensure!(
        !declared.concepts.is_empty(),
        "declare must mint or reuse at least one concept"
    );
    let registry_after: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM learning_concept_registry")
            .fetch_one(&pool)
            .await?;
    anyhow::ensure!(
        registry_after > registry_before,
        "registry must grow ({registry_before} -> {registry_after})"
    );
    let (lessons_after, batches_after) = node_and_batch_counts(&pool, &course_id).await?;
    anyhow::ensure!(
        (lessons_before, batches_before) == (lessons_after, batches_after)
            && lessons_after == 1
            && batches_after == 0,
        "zero node/batch writes required (lessons {lessons_before}->{lessons_after}, batches {batches_before}->{batches_after})"
    );
    let anchors: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM learning_basis_declarations WHERE course_id = ?",
    )
    .bind(&course_id)
    .fetch_one(&pool)
    .await?;
    anyhow::ensure!(anchors == 1, "one anchor row expected, got {anchors}");
    // 声明概念入概念表读侧（来源徽标 + declared 旗标）。
    let concept_rows = service.graph_concepts(&course, &owner).await?;
    anyhow::ensure!(
        !concept_rows.is_empty() && concept_rows.iter().all(|row| row.declared),
        "declared concepts must surface in the concept table read-side"
    );
    // 观测存档：声明调用档案在场。判据断在铸造系统提示词的立场句
    // （DECLARATION_SYSTEM，声明调用独有）上——任务字面量 `basis-declaration`
    // 到不了存档：它是观测面注册表键（PromptSpec::task），装配
    // （structure_prompts::assemble）剥离携带它的头注后只发正文；Archiver
    // 存档行只记方法名与模型面字段（system/user/response），LearningCompleter
    // 特征不带任务上下文，声明又是同步端点（不进生成任务注册表，
    // learning-tasks.jsonl 的 begin/finish 观测只覆盖长任务）——该字面量
    // 按实现恒不在场（真机 m2 对照卡缺口①），故以系统提示词签名为判据
    // （按 system 字段逐行计，k03 读数面同款纪律）。
    if let Some(archive) = archiving.as_ref() {
        let calls = std::fs::read_to_string(archive.run_dir().join("calls.jsonl"))
            .unwrap_or_default();
        let declaration_calls = calls
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|value| {
                value
                    .get("system")
                    .and_then(|system| system.as_str())
                    .is_some_and(|system| system.contains(nomifun_learning::DECLARATION_SYSTEM))
            })
            .count();
        anyhow::ensure!(
            declaration_calls >= 1,
            "observation archive must contain the declaration mint call (system = DECLARATION_SYSTEM)"
        );
        println!("archive read-out: declaration_calls={declaration_calls}");
    }

    // ③ 下游就绪投影翻转：assume 声明概念的节点由未就绪翻就绪。
    println!("[3/5] downstream readiness flips via the declared concept…");
    let minted_id = declared
        .concepts
        .iter()
        .find(|concept| concept.minted)
        .map(|concept| concept.concept_id.clone())
        .unwrap_or_else(|| declared.concepts[0].concept_id.clone());
    let downstream_id = nomifun_common::LearningLessonId::new().into_string();
    sqlx::query(
        "INSERT INTO learning_lessons \
         (lesson_id, module_id, title, summary, purpose, position, estimated_minutes) \
         VALUES (?, ?, '下游节点', '', 'assumes the declared concept', 1, 10)",
    )
    .bind(&downstream_id)
    .bind(&module_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO learning_lesson_concepts (lesson_id, concept_id, role, tier) \
         VALUES (?, ?, 'assumes', 'know')",
    )
    .bind(&downstream_id)
    .bind(&minted_id)
    .execute(&pool)
    .await?;
    let detail = service.course_detail(&course, Some(&owner)).await?;
    let recommended: Vec<String> = detail
        .graph
        .as_ref()
        .map(|graph| {
            graph
                .recommended
                .iter()
                .map(|lesson| lesson.as_str().to_owned())
                .collect()
        })
        .unwrap_or_default();
    anyhow::ensure!(
        recommended.iter().any(|lesson| lesson == &downstream_id),
        "downstream node must be ready after declaration (recommended={recommended:?})"
    );

    // ④ 幂等重跑：noop、零 LLM。
    println!("[4/5] idempotent rerun (noop, zero LLM)…");
    let calls_before = llm_lines();
    let rerun = service
        .declare_basis(
            &owner,
            &course,
            nomifun_learning::DeclareBasisRequest {
                doors: vec!["G1".into(), "G2".into()],
                provider_id: None,
                model: None,
            },
        )
        .await?;
    let calls_after = llm_lines();
    println!(
        "rerun read-out: noop={} llm_calls {calls_before}->{calls_after}",
        rerun.noop
    );
    anyhow::ensure!(rerun.noop, "rerun must be noop");
    anyhow::ensure!(
        rerun.doors.is_empty() && rerun.concepts.is_empty(),
        "noop rerun must carry no doors/concepts"
    );
    anyhow::ensure!(
        calls_after == calls_before,
        "noop rerun must issue zero LLM calls ({calls_before} -> {calls_after})"
    );

    // ⑤ 撤销：锚行清零、投影复原、概念留池。
    println!("[5/5] revoke (anchors deleted, projection restored, concepts kept)…");
    let revoked = service.revoke_basis(&owner, &course).await?;
    anyhow::ensure!(revoked == 1, "revoke must delete the one anchor row");
    let anchors_after: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM learning_basis_declarations WHERE course_id = ?",
    )
    .bind(&course_id)
    .fetch_one(&pool)
    .await?;
    anyhow::ensure!(anchors_after == 0, "anchors must be gone after revoke");
    let registry_final: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM learning_concept_registry")
            .fetch_one(&pool)
            .await?;
    anyhow::ensure!(
        registry_final == registry_after,
        "concepts must stay in the registry after revoke（声明可撤、概念不灭）"
    );
    let source_marks: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM learning_concept_registry WHERE source = 'basis-declaration'",
    )
    .fetch_one(&pool)
    .await?;
    anyhow::ensure!(
        source_marks >= 1,
        "declaration source marks must be preserved"
    );
    let detail = service.course_detail(&course, Some(&owner)).await?;
    let recommended: Vec<String> = detail
        .graph
        .as_ref()
        .map(|graph| {
            graph
                .recommended
                .iter()
                .map(|lesson| lesson.as_str().to_owned())
                .collect()
        })
        .unwrap_or_default();
    anyhow::ensure!(
        !recommended.iter().any(|lesson| lesson == &downstream_id),
        "downstream node must lose readiness after revoke (projection restored)"
    );
    // 幂等空撤销。
    let revoked_again = service.revoke_basis(&owner, &course).await?;
    anyhow::ensure!(revoked_again == 0, "second revoke must be a no-op");

    println!("OK  course={course_id}");
    Ok(ExitCode::SUCCESS)
}

/// 课程内节点数与生长批行数（计数守恒判据的读数）。
async fn node_and_batch_counts(
    pool: &nomifun_db::sqlx::SqlitePool,
    course_id: &str,
) -> anyhow::Result<(i64, i64)> {
    let lessons: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM learning_lessons l \
         JOIN learning_modules m ON m.module_id = l.module_id WHERE m.course_id = ?",
    )
    .bind(course_id)
    .fetch_one(pool)
    .await?;
    let batches: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM learning_growth_batches WHERE course_id = ?")
            .bind(course_id)
            .fetch_one(pool)
            .await?;
    Ok((lessons, batches))
}

// ---------------------------------------------------------------------------
// ---------------------------------------------------------------------------
// grade 档（n5，开放题评审判分冒烟——ADR-0037 评审制移植的判分口径读数）。
// 布景零 LLM（开放题 + reflection 各一，判底 explanation 落库），四判据经
// 真实 submit_attempt 链路走新评审执行器（重试环 + 超时 + thinking json 通
// 道 + 判底/缺失要点契约），另含断 LLM 臂与脱敏回读。机制面开关臂 =
// `NOMI_LEARNING_OPEN_JUDGE=off`（同二进制旧路径对照臂——对照卡两臂并排）。
// ---------------------------------------------------------------------------

/// 布景判底（开放题）：domain-neutral 复利题，判底 = 题目自己的 explanation
/// （n4 D1(a) 判底进评审器）。
const GRADE_OPEN_PROMPT: &str = "用你自己的话解释：为什么说复利的关键不在收益率高低，而在时间足够长？请结合「利滚利」说明。";
const GRADE_OPEN_GROUNDING: &str = "复利的本质是利息并入本金、本金再生利息。收益率只决定曲线的斜率，时间才决定曲线的弯曲程度：短期内收益率的差异会被时间平滑，长期里时间会把微小差异放大成巨大差距。所以复利的关键在于让利滚利跑足够长的时间，而不是追逐一时的高收益率。";

/// 布景判底（reflection）：三句复盘（核心概念/旧认识/怎么用）。
const GRADE_REFLECTION_PROMPT: &str = "用三句话复盘：本课时你学到的一个核心概念、它纠正了你哪个旧认识、你接下来打算怎么用。";
const GRADE_REFLECTION_GROUNDING: &str = "核心概念：复利=利息并入本金再生息。旧认识：把注意力全放在收益率高低上。应用：尽早开始、坚持足够长的时间，让利滚利发挥作用，而不是频繁追逐高收益产品。";

/// 断 LLM 替身：判分链必须如实上抛（绝不静默判错，n4 D2）——评审失败
/// 走 Err 面，绝不出 fake-pass。
struct GradeDeadCompleter;

#[async_trait::async_trait]
impl LearningCompleter for GradeDeadCompleter {
    async fn complete(
        &self,
        _model_override: Option<(&str, &str)>,
        _system: &str,
        _user: &str,
        _max_tokens: u32,
    ) -> Result<String, nomifun_common::AppError> {
        Err(nomifun_common::AppError::Internal(
            "grade smoke: LLM disconnected drill".into(),
        ))
    }
}

/// `learning-smoke grade`（n5）：布景 → 四判据 → 脱敏回读。判据失败 =
/// 退出码 2（learnhub smoke-grade 同款）；布景/接线失败 = anyhow 非零。
async fn run_grade(
    cli: &Cli,
    db: Option<PathBuf>,
    provider: Option<String>,
    model: Option<String>,
) -> Result<ExitCode> {
    use nomifun_learning::{REDACTED_GROUNDING_PLACEHOLDER, REDACTED_RESPONSE_PLACEHOLDER};

    if provider.is_some() != model.is_some() {
        anyhow::bail!("--provider and --model must be provided together");
    }
    // 布景要求真凭据（判据①②③全是真 LLM 判分）；零凭据临时库在首次
    // submit_attempt 如实失败（Conflict: no enabled provider）。
    let (wiring, archiving, _live) =
        wire(cli, db.as_deref(), provider.as_deref(), model.as_deref(), true).await?;
    let owner = wiring.owner.clone();
    let service = wiring.service.clone();
    let now = nomifun_common::now_ms();

    // —— 布景（零 LLM）：单课时 + 开放题（含判底）+ reflection（含判底）。
    let course_id = nomifun_common::LearningCourseId::new().into_string();
    let module_id = nomifun_common::LearningModuleId::new().into_string();
    let lesson_id = nomifun_common::LearningLessonId::new().into_string();
    let open_id = nomifun_common::LearningActivityId::new().into_string();
    let reflection_id = nomifun_common::LearningActivityId::new().into_string();
    sqlx::query(
        "INSERT INTO learning_courses \
         (course_id, title, description, domain, version, created_at, updated_at) \
         VALUES (?, 'grade smoke course', '', 'general', 1, ?, ?)",
    )
    .bind(&course_id)
    .bind(now)
    .bind(now)
    .execute(&wiring.pool)
    .await?;
    sqlx::query(
        "INSERT INTO learning_modules (module_id, course_id, title, description, position) \
         VALUES (?, ?, 'Module', '', 0)",
    )
    .bind(&module_id)
    .bind(&course_id)
    .execute(&wiring.pool)
    .await?;
    sqlx::query(
        "INSERT INTO learning_lessons (lesson_id, module_id, title, summary, position, estimated_minutes) \
         VALUES (?, ?, '复利思维', '复利如何奖励耐心', 0, 25)",
    )
    .bind(&lesson_id)
    .bind(&module_id)
    .execute(&wiring.pool)
    .await?;
    for (position, (activity_id, kind, prompt, grounding)) in [
        (
            &open_id,
            "open_question",
            GRADE_OPEN_PROMPT,
            GRADE_OPEN_GROUNDING,
        ),
        (
            &reflection_id,
            "reflection",
            GRADE_REFLECTION_PROMPT,
            GRADE_REFLECTION_GROUNDING,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let config = serde_json::json!({
            "answer": null,
            "options": [],
            "explanation": grounding,
            "distractors": [],
            "matches": []
        });
        sqlx::query(
            "INSERT INTO learning_activities \
             (activity_id, lesson_id, kind, prompt, config_json, position) \
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(activity_id)
        .bind(&lesson_id)
        .bind(kind)
        .bind(prompt)
        .bind(serde_json::to_string(&config)?.as_str())
        .bind(position as i64)
        .execute(&wiring.pool)
        .await?;
    }

    // —— 判分作答集（脱敏注册同批：判底与作答原文进观测面前必须占位）。
    let open_patient = "我理解是：利息会变成新的本金继续生息，也就是利滚利。短期看收益率高低差别不大，因为时间会把这些差距抹平；但拉长时间后，哪怕每年只差一点，差距也会越滚越大。所以重要的是坚持足够久，而不是盯着某一年的高收益。";
    let open_flawed = "复利的关键当然是收益率，收益率越高越好，时间长了意义不大，应该追求短期高收益产品。";
    let open_offtopic = "今天天气不错，适合出去走走。";
    let reflection_patient = "这个课时让我把复利真正想明白了：利息会并入本金继续生息。它纠正了我以前只盯着收益率高低的旧认识——原来时间才是放大差异的那个变量。接下来我打算尽早开始并长期坚持，不再频繁换产品追高收益。";
    let reflection_flawed = "挺好的，学到了很多，感觉很有用。";
    if let Some(archiving) = &archiving {
        for grounding in [GRADE_OPEN_GROUNDING, GRADE_REFLECTION_GROUNDING] {
            archiving.register_redaction(grounding, REDACTED_GROUNDING_PLACEHOLDER);
        }
        for answer in [
            open_patient,
            open_flawed,
            open_offtopic,
            reflection_patient,
            reflection_flawed,
        ] {
            archiving.register_redaction(answer, REDACTED_RESPONSE_PLACEHOLDER);
        }
    }

    let open = nomifun_common::LearningActivityId::parse(&open_id)?;
    let reflection = nomifun_common::LearningActivityId::parse(&reflection_id)?;
    let submit = |activity: &nomifun_common::LearningActivityId, answer: &'static str| {
        let service = service.clone();
        let activity = activity.clone();
        let owner = owner.clone();
        async move {
            service
                .submit_attempt(&activity, &owner, serde_json::json!(answer), None, None)
                .await
        }
    };

    let mut failures: Vec<String> = Vec::new();

    // —— 判据①（语义覆盖判对）：同义改写覆盖判底全部要点 → 判对 + 点评
    //      非空 + 缺失要点必空（开放题与 reflection 两题型都过一遍）。
    for (label, activity, answer) in [
        ("①开放题病历", &open, open_patient),
        ("①reflection病历", &reflection, reflection_patient),
    ] {
        match submit(activity, answer).await {
            Ok(result) => {
                let ok = result.passed
                    && !result.feedback.trim().is_empty()
                    && result.missing_points.is_empty();
                println!(
                    "[{label}] {} passed={} score={:.2} 缺失要点={}条",
                    if ok { "PASS" } else { "FAIL" },
                    result.passed,
                    result.score,
                    result.missing_points.len(),
                );
                if !ok {
                    failures.push(format!(
                        "{label}: 语义覆盖全部要点的作答应判对且点评非空、缺失要点为空——判分口径回归"
                    ));
                }
            }
            Err(error) => failures.push(format!(
                "{label}: 评审失败如实上抛了（但本判据要求判出结论）: {error}"
            )),
        }
    }

    // —— 判据②（真误区判错 + 缺失要点非空）：与判底相悖的作答 → 判错 +
    //      missing_points 点名缺失（n4 D3 互斥的另一侧）。缺失要点是评审链
    //      新契约字段——off 臂走旧 {score, feedback} 链，结构性无此字段，
    //      只断判错与低分。
    let judge_arm = nomifun_learning::open_judge_enabled();
    for (label, activity, answer) in [
        ("②开放题真误区", &open, open_flawed),
        ("②reflection空泛", &reflection, reflection_flawed),
    ] {
        match submit(activity, answer).await {
            Ok(result) => {
                let ok = if judge_arm {
                    !result.passed && !result.missing_points.is_empty()
                } else {
                    !result.passed && result.score < 0.6
                };
                println!(
                    "[{label}] {} passed={} score={:.2} 缺失要点={}条 点评前40字={}",
                    if ok { "PASS" } else { "FAIL" },
                    result.passed,
                    result.score,
                    result.missing_points.len(),
                    result.feedback.chars().take(40).collect::<String>(),
                );
                if !ok {
                    failures.push(format!(
                        "{label}: 真误区作答应判错且缺失要点非空（互斥契约的另一侧）"
                    ));
                }
            }
            Err(error) => failures.push(format!("{label}: 评审失败: {error}")),
        }
    }

    // —— 判据③（离题/抄题判错）：与所测内容无关 → 判错不崩。
    match submit(&open, open_offtopic).await {
        Ok(result) => {
            let ok = !result.passed && !result.feedback.trim().is_empty();
            println!(
                "[③离题] {} passed={} score={:.2} 点评前40字={}",
                if ok { "PASS" } else { "FAIL" },
                result.passed,
                result.score,
                result.feedback.chars().take(40).collect::<String>(),
            );
            if !ok {
                failures.push("③离题: 离题作答应判错且点评具体".into());
            }
        }
        Err(error) => failures.push(format!("③离题: 评审失败: {error}")),
    }

    // —— 判据④（断 LLM 如实上抛）：换上断 LLM 替身 → submit_attempt 必须
    //      Err（绝不静默出结论、绝不伪装成功）。
    service.set_generation_dependencies(
        wiring.knowledge.clone(),
        std::sync::Arc::new(GradeDeadCompleter),
    );
    match submit(&open, open_patient).await {
        Err(error) => {
            println!("[④断LLM] PASS 判分不可用如实上抛（{error}）——fail-loud 出口正确");
        }
        Ok(result) => {
            failures.push(format!(
                "④断LLM: 断 LLM 臂不得产出结论（静默判错零容忍），实得 passed={}",
                result.passed
            ));
        }
    }

    // —— 脱敏回读（进 EXIT）：判底与作答原文在观测面 system/user 零命中。
    if let Some(archiving) = &archiving {
        let log_path = archiving.run_dir().join("calls.jsonl");
        let mut leaked = 0usize;
        if let Ok(log) = std::fs::read_to_string(&log_path) {
            for line in log.lines() {
                let Ok(record) = serde_json::from_str::<serde_json::Value>(line) else {
                    continue;
                };
                let observed = format!(
                    "{}{}",
                    record["system"].as_str().unwrap_or_default(),
                    record["user"].as_str().unwrap_or_default()
                );
                let originals = [
                    GRADE_OPEN_GROUNDING,
                    GRADE_REFLECTION_GROUNDING,
                    open_patient,
                    open_flawed,
                    open_offtopic,
                    reflection_patient,
                    reflection_flawed,
                ];
                if originals
                    .iter()
                    .any(|original| !original.is_empty() && observed.contains(original))
                {
                    leaked += 1;
                }
            }
        }
        if leaked > 0 {
            failures.push(format!(
                "脱敏回读: 判底/作答原文出现在 {leaked} 条观测档 system/user 面（{}）",
                log_path.display()
            ));
        } else {
            println!("[脱敏] PASS 观测面 system/user 零判底零作答原文（占位替换生效）");
        }
    }

    if failures.is_empty() {
        println!("\n[判据] 四判据 + 脱敏回读全过（评审口径/缺失要点互斥/离题判错/断 LLM 如实上抛）");
        Ok(ExitCode::SUCCESS)
    } else {
        println!("\n[判据] {} 条失败:", failures.len());
        for failure in &failures {
            println!("  FAIL {failure}");
        }
        // 判据失败 = 退出码 2（learnhub smoke-grade 同款；布景/接线错误走
        // anyhow 非零）。
        Ok(ExitCode::from(2))
    }
}

// ── rs5 R-b：review-replay 臂（病历回放夹具过真实评审）─────────────────────
//
// 三夹具批（reject 锚 / 合成 pass 锚 / 11-20 live 批原文 pass 锚——批 JSON +
// known surface 全在臂内装配）过真实模型 N 跑，断言打回方向不翻转，flaky 率
// 写进 readout（锁方向口径：不达 100% 照记）。读数面非门禁——方向翻转只在
// readout 如实留痕（EXIT 保持 0），唯一硬判据沿 smoke 惯例「全灭 0/n」语义
// = 全部夹具评审缺席（degraded）。每跑落 Archiving 档案（管线已挂，coach
// 调用自动进 calls.jsonl 含 usage），per-run elapsed/reasoning_tokens 从
// calls.jsonl 增量行聚合供耗时观察。

/// 每夹具真模型跑数（票面建议 3-5；常量可调）。
const REVIEW_REPLAY_RUNS: usize = 3;

/// 单跑读数：方向判定面 + 耗时/用量观察面。
#[derive(Debug)]
struct ReplayRunReadout {
    /// problems 条数（reject 方向面：>0 = 打回）。
    problems: usize,
    /// 评审缺席降级（true = 本跑无有效结论，不计方向命中）。
    degraded: bool,
    /// 本跑墙钟耗时（毫秒）。
    elapsed_ms: u128,
    /// 本跑 calls.jsonl 增量行数（评审死因重试含在内）。
    llm_calls: u64,
    /// 增量行 reasoning_tokens 合计（None = 无 usage 行，缺席如实不造数）。
    reasoning_tokens: Option<u64>,
}

/// 方向锚两值（rs5 修复 B）：小枚举替代 `"reject-anchor"` 字面量分流——
/// 装配点定枚举、`direction_hit` 编译期穷尽，label 笔误不再静默按 pass 计。
/// readout 行标签是 display 面（[`ReplayFixture::label`] 原文照印），分流
/// 一律走本枚举。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReplayDirection {
    /// reject 锚：problems 非空 = 打回。
    RejectAnchor,
    /// pass 锚：problems 空且非降级 = 放行。
    PassAnchor,
}

impl ReplayDirection {
    /// 方向锚的短名（T1 读数行的 `anchor=`）。
    fn as_str(self) -> &'static str {
        match self {
            ReplayDirection::RejectAnchor => "reject",
            ReplayDirection::PassAnchor => "pass",
        }
    }
}

impl ReplayRunReadout {
    /// 方向命中判定（锁定方向口径）：reject 锚 = problems 非空；pass 锚 =
    /// problems 空且非降级（降级放行 ≠ 评审通过——静默降级是 watch 面）。
    /// rs5 修复 B：入参为枚举，编译期穷尽，无 `_` 兜底。
    fn direction_hit(&self, anchor: ReplayDirection) -> bool {
        if self.degraded {
            return false;
        }
        match anchor {
            ReplayDirection::RejectAnchor => self.problems > 0,
            ReplayDirection::PassAnchor => self.problems == 0,
        }
    }

    /// readout 行的结论词。
    fn verdict_word(&self) -> String {
        if self.degraded {
            "degraded".into()
        } else if self.problems > 0 {
            format!("reject(problems={})", self.problems)
        } else {
            "pass".into()
        }
    }
}

/// 夹具批（两臂对照）：批 JSON + known surface 全在臂内装配——known 是
/// 登记表/已教账快照的最小投影（生产 gate_batch 折进 `provenance_pool`
/// 的同一面；`replay_concept_review` 零 DB 依赖，靠它喂机械核与点名派生）。
struct ReplayFixture {
    /// readout 行标签（reject-anchor / pass-anchor / live-real-batch；display
    /// 面——分流一律走 [`ReplayDirection`]，不走这个串）。
    label: &'static str,
    /// 方向锚（rs5 修复 B：装配点定枚举，dispatch 编译期穷尽）。`None` =
    /// **readout-only 夹具**：逐跑读数照实打印，但不进方向 hits/flaky 汇总
    /// 与方向翻转读数——方向没有构造性保证的夹具不得冒充方向锚（真机
    /// 2026-11-20 实录：live 批 + 近似 known 面点名清单爆 ~100 片段，评审
    /// 正确打回——薄面近似的「pass 期望」不成立，见 [`live_real_batch_fixture`]）。
    direction: Option<ReplayDirection>,
    /// 学习目标（进 CoachContext + 课程语境词切片）。
    goal: String,
    /// 已知面（已教名 ∪ 登记表名 ∪ 本批铸名；小写折叠同生产口径）。
    known: Vec<String>,
    /// 已教概念账原文（[`nomifun_learning::CoachContext::taught_summary`] 的
    /// 取值）。`None` = 默认模式的三个夹具：由 `known` 顿号拼接（原行为逐字节
    /// 不变）；`Some(原文)` = T1 真实批夹具：真机已教账原文照用——带 `@档位`
    /// 与已会声明的尾部括注，与 `known`（剥掉这些的已知名）不再是同一份文本。
    taught_summary: Option<String>,
    batch: nomifun_learning::ProposedBatch,
}

/// reject 方向锚（rs5 ③病历同形，learnhub #169）：「三角形」定义折入未在册
/// 名词（线段/内角）。登记表最小造数：三角形（本批铸名）与图形（定义背景
/// 用语）在册，折叠名词在登记表/已教账**全无**——点名清单机械派生必指名，
/// 模型应打回（problems 非空）。断言口径：≥N-1/N 跑 problems 非空。
fn reject_anchor_fixture() -> ReplayFixture {
    ReplayFixture {
        label: "reject-anchor",
        direction: Some(ReplayDirection::RejectAnchor),
        goal: "认识三角形与它的组成".into(),
        known: vec!["三角形".into(), "图形".into()],
        taught_summary: None,
        batch: nomifun_learning::ProposedBatch {
            nodes: vec![nomifun_learning::ProposedNode {
                title: "判读三角形".into(),
                purpose: String::new(),
                intent: "教三角形的三要素判读，本课唯一的图形学习点。".into(),
                scope: "只教三角形的判读；不教四边形与圆。".into(),
                est: Some(10),
                difficulty: Some(2),
                teaches: vec![nomifun_learning::ConceptRefInput {
                    name: "三角形".into(),
                    tier: nomifun_learning::ConceptTier::Teach,
                }],
                assumes: Vec::new(),
            }],
            mints: vec![nomifun_learning::ConceptMint {
                canonical: "三角形".into(),
                aliases: Vec::new(),
                definition: "由三条线段围成的图形，内角和是 180 度。".into(),
                source: None,
            }],
            new_aliases: Vec::new(),
            note: "rs5 R-b reject 锚：定义折入未在册名词（线段/内角），登记表全无。".into(),
        },
    }
}

/// pass 方向锚（11-20 live 日志三节点批同形）：栈帧分配/堆分配/求值策略
/// 三节点 + 随批三铸名；known surface = 已教名（调用栈/函数定义/值存储位置/
/// 变量绑定/参数传递/程序输出）∪ 三铸名 ∪ 登记表最小造数连接名。批文本全部
/// 落在已知面 ∪ 虚字内——点名清单机械派生必须干净（机械面单测钉住），模型
/// 应放行。断言口径：≥N-1/N 跑 pass。真实形态原文回放见
/// [`live_real_batch_fixture`]（G 夹具，readout-only 形态）。
fn pass_anchor_fixture() -> ReplayFixture {
    let known: Vec<String> = [
        // 已教名（11-20 live 课已教账快照）。
        "调用栈",
        "函数定义",
        "值存储位置",
        "变量绑定",
        "参数传递",
        "程序输出",
        // 本批三铸名（生产 known 含本批产出，gate_batch :3493 同缝）。
        "栈帧分配",
        "堆分配",
        "求值策略",
        // 登记表最小造数：批文本用语的着落名（已教账连接名）。
        "函数",
        "调用",
        "变量",
        "参数",
        "数据",
        "程序",
        "程序员",
        "内存",
        "存储",
        "位置",
        "准备",
        "手动",
        "自动",
        "回收",
        "释放",
        "生命周期",
        "管理",
        "方式",
        "顺序",
        "规则",
        "取值",
        "求值",
        "决定",
        "表达式",
        "影响",
        "编译器",
        "优化",
        "细节",
        "节点",
        "时机",
        "栈帧",
        "代价",
        "速度",
        "差别",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    let node = |title: &str, intent: &str, scope: &str, teaches: &str, assumes: &str| {
        nomifun_learning::ProposedNode {
            title: title.into(),
            purpose: String::new(),
            intent: intent.into(),
            scope: scope.into(),
            est: Some(15),
            difficulty: Some(2),
            teaches: vec![nomifun_learning::ConceptRefInput {
                name: teaches.into(),
                tier: nomifun_learning::ConceptTier::Teach,
            }],
            assumes: vec![nomifun_learning::ConceptRefInput {
                name: assumes.into(),
                tier: nomifun_learning::ConceptTier::Apply,
            }],
        }
    };
    let mint = |canonical: &str, definition: &str| nomifun_learning::ConceptMint {
        canonical: canonical.into(),
        aliases: Vec::new(),
        definition: definition.into(),
        source: None,
    };
    ReplayFixture {
        label: "pass-anchor",
        direction: Some(ReplayDirection::PassAnchor),
        goal: "函数的内存世界：栈、堆与求值".into(),
        known,
        taught_summary: None,
        batch: nomifun_learning::ProposedBatch {
            nodes: vec![
                node(
                    "栈帧分配",
                    "函数调用的值存储位置要有一个准备规则，栈帧分配教这个规则。",
                    "只教调用栈的栈帧分配；堆分配与求值策略各有节点。",
                    "栈帧分配",
                    "函数定义",
                ),
                node(
                    "堆分配",
                    "数据的生命周期由程序员管理，堆分配教这个管理方式。",
                    "教堆分配与栈帧分配的代价差别；不教手动内存释放的细节。",
                    "堆分配",
                    "函数定义",
                ),
                node(
                    "求值策略",
                    "表达式求值的取值顺序，由求值策略决定。",
                    "教求值顺序对程序输出的影响；不教编译器优化的细节。",
                    "求值策略",
                    "参数传递",
                ),
            ],
            mints: vec![
                mint("栈帧分配", "函数调用的值存储位置在调用栈，栈帧回收由调用栈自动管理。"),
                mint("堆分配", "数据的存储位置不在调用栈，生命周期由程序员手动管理。"),
                mint("求值策略", "表达式取值的顺序规则，决定参数传递的求值时机。"),
            ],
            new_aliases: Vec::new(),
            note: "rs5 R-b pass 锚：11-20 live 日志三节点批同形，批文本全落在已知面。".into(),
        },
    }
}

/// 11-20 live 日志批原文（G 夹具的批 JSON，录制逐字内嵌）：真实三节点批，
/// live 门面带 3 条 `ng.mints.name_hint` 告警（批内「」段与定义用语的点名
/// 形态如实保留——夹具不清洗）。readout 形态夹具：真实形态点名清单本就不
/// 干净，机械面单测不断言「派生干净」。
const REVIEW_REPLAY_LIVE_BATCH_JSON: &str = r#"{"nodes":[{"title":"栈帧分配：追踪函数调用时栈帧的压入与回收","purpose":"练什么：画出嵌套与递归调用时栈帧的压入顺序、各帧存放内容与返回后的回收，解释为什么栈上数据是临时的。切入：从「餐厅后厨按订单先后占台备菜、出菜后台面空出来给下一单」的排队占位经验切入，升级为函数调用在栈上压栈弹栈的机制语言。","intent":"衔接已教的调用栈（会读活动记录）与卡住的值存储位置（只知栈上临时、不知为何临时），把「栈上临时量」落实为「调用时开辟、返回时回收」的分配机制，为后续堆分配的对照和内存管理线铺底。","scope":"教函数调用时栈帧的压入、返回时弹出与空间回收，能用栈帧叠放图解释嵌套与递归调用中局部数据的存活范围，并指出调用栈报错链与栈帧的对应。不教栈帧的具体内存布局细节（寄存器、对齐），不教栈溢出排查。","est":20,"difficulty":3,"teaches":[{"name":"栈帧分配","tier":"apply"}],"assumes":[{"name":"函数定义","tier":"apply"},{"name":"调用栈","tier":"apply"},{"name":"值存储位置","tier":"apply"}]},{"title":"堆分配：演练堆上空间的申请、使用与释放","purpose":"练什么：对一段段「申请—读写—释放」的生命周期程序，标出堆上空间从何而来、何时归还。切入：从「租储物柜：东西要放多久自己定、占着不还柜子会一直满着」的日常经验切入，升级为堆区空间的显式申请与释放语义。","intent":"值存储位置只给了「堆上长存」的静态区分，没给动态机制；本节点补上申请与释放这一半，并与栈帧分配同轴对照（栈自动回收 vs 堆显式管理），为后续垃圾回收、引用计数与所有权转移开接口。","scope":"教按需向堆区申请一块空间、用地址访问它、不再使用时显式释放的完整周期，并对比栈上自动回收与堆上需要手动管理的差异。不教自动回收机制（垃圾回收、引用计数，留待后续），不教指针语法与指针算术。","est":20,"difficulty":3,"teaches":[{"name":"堆分配","tier":"apply"}],"assumes":[{"name":"值存储位置","tier":"apply"},{"name":"变量绑定","tier":"apply"}]},{"title":"求值策略：比较实参的立即求值与按需求值","purpose":"练什么：对带输出实参的调用程序，预测在立即求值与按需求值两种策略下实参表达式各被求值几次、输出顺序如何。切入：从「点菜时后厨先把所有原料备齐（立即），还是做到哪道菜才现取哪道菜的料（按需）」的备菜经验切入，升级为调用时实参何时被求值的执行规则。","intent":"执行模型线此前只有编译/解释的宏观区分，求值策略是它第一个「调用时实参发生了什么」的微观台阶；它把参数传递从结构（怎么交接）深化到语义（何时交接），是与短路求值同构的「立即/按需」二分，也是跨语言迁移对照表的关键列。","scope":"教两种求值策略：立即求值（实参在进入被调方前就先求值）与按需求值（实参延迟到首次使用才求值），用实参表达式里带输出的调用观察求值次数差异。不教按值/按引用传参的分类（参数传递的深化，留待后续），不教惰性求值的编译器优化细节。","est":25,"difficulty":3,"teaches":[{"name":"求值策略","tier":"apply"}],"assumes":[{"name":"函数定义","tier":"apply"},{"name":"参数传递","tier":"apply"},{"name":"程序输出","tier":"know"}]}],"mints":[{"canonical":"栈帧分配","aliases":["栈帧"],"definition":"函数调用时为其活动记录在栈上开辟、函数返回时回收的一块空间。","source":"教练提名：函数调用栈的存储单元"},{"canonical":"堆分配","aliases":[],"definition":"程序按需在堆区申请一块长度不定的空间，并在不再使用时显式释放。","source":"教练提名：值存储位置中堆区的动态应用"},{"canonical":"求值策略","aliases":["参数求值时机"],"definition":"规定函数调用时实参表达式在何时被求值（立即或按需）的规则。","source":"教练提名：参数传递的求值时机维度"}],"new_aliases":[],"note":"本批以「值存储位置」卡点为靶，长栈帧分配与堆分配两个对称半块（栈侧为何临时、堆侧如何长存），同轴对照而非同质重复；求值策略另开执行模型线的微观台阶，批内覆盖内存与执行两线。"}"#;

/// pass 方向锚·真实形态（G 夹具，11-20 live 日志 batch_json 原文回放）：
/// 三节点批（栈帧分配/堆分配/求值策略）+ 随批三铸名按录制原文装配；known
/// 面 = 批内 assumes/teaches 名（调用栈/函数定义/值存储位置/变量绑定/参数
/// 传递/程序输出）∪ 三铸名的**近似装配**（live 已教账/登记表全量投影不在
/// 臂内）。**readout 形态夹具**：真实形态点名清单本就不干净——不要求
/// 「派生干净」单测断言，只断言装配成功与方向计数照实记账。方向期望 =
/// pass（今日 live 实过审）。
/// G 夹具：11-20 live 三节点批原文（真机过审形态），known 面 = 批内
/// assumes 名 ∪ 三铸名的**近似投影**。`direction: None`（readout-only，
/// 见 [`ReplayFixture.direction`]）：真机 2026-11-20 实录——薄面近似下
/// 机械点名清单爆 ~100 片段、评审 3/3 正确打回（problems=3），「pass
/// 期望」在近似面上不成立；本夹具的价值 = 真实形态的耗时/usage/点名
/// 派生读数 + 已知面敏感性观察，不冒充方向锚。
fn live_real_batch_fixture() -> ReplayFixture {
    let known: Vec<String> = [
        // 批内 assumes 名（live 已教账快照的近似投影）。
        "函数定义",
        "调用栈",
        "值存储位置",
        "变量绑定",
        "参数传递",
        "程序输出",
        // 本批三铸名（teaches 正名；生产 known 含本批产出，gate_batch 同缝）。
        "栈帧分配",
        "堆分配",
        "求值策略",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    let batch: nomifun_learning::ProposedBatch =
        serde_json::from_str(REVIEW_REPLAY_LIVE_BATCH_JSON)
            .expect("11-20 live 批 JSON 原文必须可解析（夹具 const 与录制逐字一致）");
    ReplayFixture {
        label: "live-real-batch",
        direction: None,
        goal: "函数的内存世界：栈、堆与求值".into(),
        known,
        taught_summary: None,
        batch,
    }
}

/// calls.jsonl 自 `skip` 行起的增量 usage 聚合（rs5 臂耗时观察面）：返回
/// (增量行数, reasoning_tokens 合计)。usage 缺席行（"absent"/error 行）如实
/// 跳过不造数；无任何数字行 = reasoning None。`skip` 原地推进消费行数；
/// 文件缺席/不可读 = (0, None)（档案面没建起来不冒充读数）。rs5 修复 F①：
/// 无失败路径（缺席臂照实返回零读数），不再包 `Result`。
fn usage_delta_since(path: Option<&Path>, skip: &mut usize) -> (u64, Option<u64>) {
    let Some(path) = path else {
        return (0, None);
    };
    let Ok(log) = std::fs::read_to_string(path) else {
        return (0, None);
    };
    let lines: Vec<&str> = log.lines().collect();
    let fresh = lines.len().saturating_sub(*skip);
    let mut reasoning_total = 0u64;
    let mut reasoning_seen = false;
    for line in lines.iter().skip(*skip) {
        let Ok(record) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if let Some(reasoning) = record["usage"]["reasoning_tokens"].as_u64() {
            reasoning_total += reasoning;
            reasoning_seen = true;
        }
    }
    *skip = lines.len();
    (fresh as u64, reasoning_seen.then_some(reasoning_total))
}

/// 档案游标定位到文件**当前**末尾（行数）：回放臂每个夹具开始时调用。
/// calls.jsonl 整次运行共用一个文件、跨夹具累积——游标若从 0 起，非首夹具
/// 首跑的读数会混入前面夹具的全部行（2026-11-24 真机实锤：放行锚首跑报
/// `llm_calls=4`、live 夹具报 `7`，实为各 1 次）。文件缺席/不可读 = 0。
fn archive_cursor_at_end(path: &Path) -> usize {
    std::fs::read_to_string(path)
        .map(|log| log.lines().count())
        .unwrap_or(0)
}

/// 采样标记 completer 包装（只用于回放臂；生产评审路径不经过它）：每次
/// 采样在 system **末尾**追加一行采样编号。模型服务端对逐字节相同的请求
/// 直接返回上一次的答案——回放臂对同一夹具连跑 N 次，第 2 次起是缓存命中
/// （2026-11-24 真机实锤：1–3s 返回、usage 与首次分毫不差、响应逐字节相
/// 同），「N 跑」实为 1 跑。标记让请求互不相同而被测材料不变：原 system
/// 逐字节保留在前面，user 一字不动。标记措辞明示「采样编号、无需处理」，
/// 放在 system 末尾——离输出契约最远，不夹在判据中间。
///
/// 标记带**运行前缀**：采样编号在进程内是确定的（夹具序 × 跑数 + 跑序），
/// 同一臂若中断后重跑，请求会与上一次逐字节相同、整臂被缓存命中而读数
/// 看不出来。前缀每次进程启动取一次，重跑必然是新请求；同一次运行内不变，
/// 臂内各采样仍互不相同。
struct SampleMarker {
    inner: Arc<dyn nomifun_learning::LearningCompleter>,
    marker: String,
}

/// 运行前缀（进程级一次）：取启动时刻的 Unix 毫秒。测试经
/// [`SampleMarker::with_run_prefix`] 注入确定值。
fn replay_run_prefix() -> &'static str {
    static PREFIX: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    PREFIX.get_or_init(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis().to_string())
            .unwrap_or_else(|_| "0".to_owned())
    })
}

impl SampleMarker {
    fn new(inner: Arc<dyn nomifun_learning::LearningCompleter>, sample: u32) -> Self {
        Self::with_run_prefix(inner, replay_run_prefix(), sample)
    }

    fn with_run_prefix(
        inner: Arc<dyn nomifun_learning::LearningCompleter>,
        run_prefix: &str,
        sample: u32,
    ) -> Self {
        Self {
            inner,
            marker: format!(
                "\n\n（采样编号 {run_prefix}-{sample}：仅用于区分重复请求，无需处理、不要提及。）"
            ),
        }
    }

    /// 原 system 逐字节在前，采样标记追加在末尾。
    fn marked(&self, system: &str) -> String {
        format!("{system}{}", self.marker)
    }
}

#[async_trait::async_trait]
impl nomifun_learning::LearningCompleter for SampleMarker {
    async fn complete(
        &self,
        model_override: Option<(&str, &str)>,
        system: &str,
        user: &str,
        max_tokens: u32,
    ) -> Result<String, nomifun_common::AppError> {
        self.inner
            .complete(model_override, &self.marked(system), user, max_tokens)
            .await
    }

    async fn complete_with_thinking(
        &self,
        model_override: Option<(&str, &str)>,
        system: &str,
        user: &str,
        max_tokens: u32,
    ) -> Result<String, nomifun_common::AppError> {
        self.inner
            .complete_with_thinking(model_override, &self.marked(system), user, max_tokens)
            .await
    }

    async fn complete_json(
        &self,
        model_override: Option<(&str, &str)>,
        system: &str,
        user: &str,
        max_tokens: u32,
        temperature: Option<f32>,
    ) -> Result<String, nomifun_common::AppError> {
        self.inner
            .complete_json(model_override, &self.marked(system), user, max_tokens, temperature)
            .await
    }

    async fn complete_json_with_thinking(
        &self,
        model_override: Option<(&str, &str)>,
        system: &str,
        user: &str,
        max_tokens: u32,
        temperature: Option<f32>,
    ) -> Result<String, nomifun_common::AppError> {
        self.inner
            .complete_json_with_thinking(
                model_override,
                &self.marked(system),
                user,
                max_tokens,
                temperature,
            )
            .await
    }
}

/// EXIT 判定（smoke 惯例「唯一硬判据 = 全灭 0/n」语义的方向面）：夹具
/// 全部跑评审缺席（degraded）= 评审管线真机没走通 → 非零退出；方向翻转/
/// 部分 flaky 只进 readout（EXIT 恒成功——锁方向口径：不达 100% 照记）。
/// rs5 修复 F②：直接返回进程退出码单源——调用点不再各写一份常量 2。
fn review_replay_exit_code(all_degraded: bool) -> ExitCode {
    if all_degraded {
        ExitCode::from(2)
    } else {
        ExitCode::SUCCESS
    }
}

/// 单夹具 N 跑：真实评审逐跑计时，calls.jsonl 增量行聚合 per-run usage。
/// 返回（逐跑读数, 首跑点名清单词——夹具机械面读数，逐跑同形取一次）。
/// `fixture_index` 只用于合成采样编号（见 [`SampleMarker`]）——夹具序 ×
/// 跑序保证整次运行内每个采样编号唯一。
async fn replay_fixture_runs(
    completer: Arc<dyn nomifun_learning::LearningCompleter>,
    model_override: Option<(&nomifun_common::ProviderId, &str)>,
    fixture: &ReplayFixture,
    fixture_index: usize,
    runs: usize,
    usage_log: Option<&Path>,
) -> Result<(Vec<ReplayRunReadout>, Vec<String>)> {
    let context = nomifun_learning::CoachContext {
        goal: fixture.goal.clone(),
        taught_summary: fixture
            .taught_summary
            .clone()
            .unwrap_or_else(|| fixture.known.join("、")),
        ..Default::default()
    };
    let mut readouts = Vec::new();
    let mut naming_terms = Vec::new();
    // 游标定位到档案当前末尾：calls.jsonl 跨夹具累积，本夹具只数自己的新增行
    // （2026-11-24 真机实锤的计数 bug——曾从 0 起，读数混入前序夹具）。
    let mut consumed_lines = usage_log.map_or(0, archive_cursor_at_end);
    for run in 0..runs {
        let started = std::time::Instant::now();
        // 每跑一个采样标记：同输入的重复请求否则会被服务端缓存命中（见
        // [`SampleMarker`]）。同一跑内部的死因重试共用本标记——那几次请求
        // 带了重试反馈、输入本就不同。
        let marked: Arc<dyn nomifun_learning::LearningCompleter> = Arc::new(SampleMarker::new(
            completer.clone(),
            (fixture_index * runs + run) as u32,
        ));
        let verdict = nomifun_learning::replay_concept_review(
            marked.as_ref(),
            model_override,
            &fixture.batch,
            &context,
            &fixture.known,
        )
        .await?;
        if naming_terms.is_empty() {
            naming_terms = verdict.naming_terms.clone();
        }
        let (llm_calls, reasoning_tokens) = usage_delta_since(usage_log, &mut consumed_lines);
        readouts.push(ReplayRunReadout {
            problems: verdict.problems.len(),
            degraded: verdict.degraded,
            elapsed_ms: started.elapsed().as_millis(),
            llm_calls,
            reasoning_tokens,
        });
    }
    Ok((readouts, naming_terms))
}

/// `learning-smoke review-replay`（rs5 R-b）：病历回放臂。接线同应用（临时
/// 库 / --db + ArchivingCompleter 必挂），夹具批在臂内装配后过真实评审
/// N 跑；方向翻转只留痕，评审全灭才非零。`--t1` 换成 T1 三夹具与带臂名的
/// 读数面（[`run_t1_review_replay`]），接线与 EXIT 判据不变。
async fn run_review_replay(
    cli: &Cli,
    db: Option<PathBuf>,
    provider: Option<String>,
    model: Option<String>,
    t1: bool,
) -> Result<ExitCode> {
    if provider.is_some() != model.is_some() {
        anyhow::bail!("--provider and --model must be provided together");
    }
    // T1 两臂判定先行：两开关只关一个 = 无法归类的臂——开库、调模型之前就
    // 报错退出（进不了任何一个臂的读数跑出来也没法用）。
    let arm = t1
        .then(t1_current_arm)
        .transpose()
        .map_err(anyhow::Error::msg)?;
    // 臂直调评审单缝，不经 LearningService——wire 只取组合根接线（provider
    // 解析 + Archiving 挂载），service 面不用。
    let (_wiring, archiving, live) =
        wire(cli, db.as_deref(), provider.as_deref(), model.as_deref(), true).await?;
    let model_override = provider
        .as_deref()
        .zip(model.as_deref())
        .map(|(provider, model)| {
            (
                nomifun_common::ProviderId::parse(provider).expect("provider id"),
                model.to_owned(),
            )
        });
    // 管线 completer（= Archiving 挂载结果；coach 调用自动进 calls.jsonl）。
    let pipeline: Arc<dyn nomifun_learning::LearningCompleter> = archiving
        .clone()
        .map(|archiving| archiving as Arc<dyn nomifun_learning::LearningCompleter>)
        .unwrap_or_else(|| live.clone());
    let usage_log = archiving
        .as_ref()
        .map(|archiving| archiving.run_dir().join("calls.jsonl"));

    if let Some(arm) = arm {
        // 臂名与开关的进程取值进首行：两臂分两次进程跑，靠这一行对上。臂判定
        // 只认两个表开关（都未设 = on / 都设 off = off）；禁换指开关是独立
        // 叠加面（sf14），不进臂判定、只在首行回印（sf24 R-f 同律）。
        println!(
            "[review-replay-t1] arm={} runs={} (NOMI_LEARNING_REVIEW_PROVENANCE={} NOMI_LEARNING_REVIEW_FRAGMENTS={} NOMI_LEARNING_NO_REFERENCE_SWAP={})",
            arm.as_str(),
            T1_REVIEW_REPLAY_RUNS,
            switch_shown(nomifun_learning::REVIEW_PROVENANCE_SWITCH_ENV),
            switch_shown(nomifun_learning::REVIEW_FRAGMENTS_SWITCH_ENV),
            switch_shown(nomifun_learning::NO_REFERENCE_SWAP_SWITCH_ENV),
        );
        return run_t1_review_replay(
            pipeline,
            model_override
                .as_ref()
                .map(|(provider, model)| (provider, model.as_str())),
            usage_log.as_deref(),
            arm,
        )
        .await;
    }

    // G 夹具（11-20 live 批原文）为 readout-only：逐跑读数照实打印，不进
    // 方向汇总（薄面近似下方向无构造性保证——真机 2026-11-20 实录见
    // [`live_real_batch_fixture`] 文档）。默认臂首行回印禁换指开关（sf14；
    // 与 t1/档案臂同律——臂判定不认它，读数对账靠回印）。
    println!(
        "[review-replay] switches (NOMI_LEARNING_NO_REFERENCE_SWAP={})",
        switch_shown(nomifun_learning::NO_REFERENCE_SWAP_SWITCH_ENV),
    );
    let fixtures = review_replay_fixtures(false);
    let mut any_verdict = false;
    let mut summaries = Vec::new();
    for (fixture_index, fixture) in fixtures.iter().enumerate() {
        let (readouts, naming) = replay_fixture_runs(
            pipeline.clone(),
            model_override
                .as_ref()
                .map(|(provider, model)| (provider, model.as_str())),
            fixture,
            fixture_index,
            REVIEW_REPLAY_RUNS,
            usage_log.as_deref(),
        )
        .await?;
        println!(
            "[review-replay] fixture={} naming_derived=[{}] known={}",
            fixture.label,
            naming.join("、"),
            fixture.known.len()
        );
        let total = readouts.len();
        let degraded = readouts.iter().filter(|readout| readout.degraded).count();
        for (index, readout) in readouts.iter().enumerate() {
            println!(
                "[review-replay] fixture={} run {}/{}: verdict={} elapsed_ms={} llm_calls={} reasoning_tokens={}",
                fixture.label,
                index + 1,
                total,
                readout.verdict_word(),
                readout.elapsed_ms,
                readout.llm_calls,
                readout
                    .reasoning_tokens
                    .map(|tokens| tokens.to_string())
                    .unwrap_or_else(|| "absent".into()),
            );
        }
        // 方向汇总只对方向锚夹具；readout-only 夹具给 degraded 读数行
        // （评审缺席与耗时/usage 观察对它同样有价值）。
        match fixture.direction {
            Some(direction) => {
                let anchor = match direction {
                    ReplayDirection::RejectAnchor => "方向锚=problems 非空（打回）",
                    ReplayDirection::PassAnchor => "方向锚=pass 且非降级（放行）",
                };
                let hits = readouts
                    .iter()
                    .filter(|readout| readout.direction_hit(direction))
                    .count();
                println!(
                    "[review-replay] fixture={} summary: direction hits={hits}/{total} flaky={}/{total} degraded={degraded}/{total} ({anchor})",
                    fixture.label,
                    total - hits
                );
                any_verdict |= readouts.iter().any(|readout| !readout.degraded);
                summaries.push((fixture.label, hits, total, degraded));
            }
            None => {
                println!(
                    "[review-replay] fixture={} summary: readout-only degraded={degraded}/{total}（方向无构造性保证，不进方向汇总）",
                    fixture.label,
                );
                any_verdict |= readouts.iter().any(|readout| !readout.degraded);
            }
        }
    }
    // 方向翻转读数（锁方向口径）：不达 100% 照记——readout 非门禁，EXIT
    // 不因翻转改变（票面验收 = flaky 率如实进 readout 供 Resolution 对账）。
    let flipped = summaries.iter().any(|(_, hits, total, _)| *hits < *total);
    for (label, hits, total, degraded) in &summaries {
        if *hits < *total {
            println!(
                "[review-replay] 方向翻转读数：{label} hits={hits}/{total} degraded={degraded}/{total}\
                 ——flaky 率照实记录（不锁行完备性，只锁方向）"
            );
        }
    }
    let exit = review_replay_exit_code(!any_verdict);
    if exit != ExitCode::SUCCESS {
        eprintln!(
            "review-replay: {}个夹具全部评审缺席（degraded {REVIEW_REPLAY_RUNS}/{REVIEW_REPLAY_RUNS}）\
             ——评审管线真机没走通（凭据/模型可用性先查）",
            fixtures.len()
        );
        return Ok(exit);
    }
    println!(
        "OK review-replay runs={REVIEW_REPLAY_RUNS} fixtures={} 方向翻转={} ({} mode)",
        fixtures.len(),
        if flipped { "有（readout 见上行）" } else { "无" },
        db.as_deref()
            .map(|_| "--db 复用")
            .unwrap_or("从零临时库"),
    );
    Ok(exit)
}

// ── T1：训练轮逐代重测（票 t1-training-wheels-retest）──────────────────────
//
// 默认模式的三夹具与读数原样保留；`learning-smoke review-replay --t1` 进本模式。
// 夹具换成三锚：真实批 A（打回锚）/ 真实批 B（放行锚）/ 三角形折叠批（打回锚，
// 对照——ADR-0033 当年的证据形态）。三夹具都有构造性保证，全部进方向汇总
// （默认模式的 live 夹具是 readout-only，T1 不用它）。每夹具每臂 5 次采样，逐跑
// / 逐夹具读数 + 汇总表带臂名。两臂分两次进程跑（两开关是进程级 env）：调用方
// 自己设环境变量，臂由进程环境变量判定后进输出。

/// T1 每夹具采样数（票面 R-c：每臂每夹具 5 次独立采样）。
const T1_REVIEW_REPLAY_RUNS: usize = 5;

/// T1 的两个臂（票面 R-a）：`on` = 现行为（两表义务开关都未设——缺省开）；
/// `off` = 两开关均设 off。臂名进每一行输出——两臂分两次进程跑，靠它对上。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum T1Arm {
    On,
    Off,
}

impl T1Arm {
    fn as_str(self) -> &'static str {
        match self {
            T1Arm::On => "on",
            T1Arm::Off => "off",
        }
    }
}

/// 臂判定（取值面，纯函数——单测直接喂取值，不触进程 env）：每个开关按全仓
/// 同一款 off 取值判定（off/0/false = 关；未设或其它值 = 开），与评审里两个
/// 开关各自的判定同语义——臂名不会与评审实际走的面对不上。两开关同开 = on
/// 臂，同关 = off 臂；只关一个 = 无法归类的臂（本实验没有这一臂），报错并
/// 点名两个变量。
fn t1_arm_from_switch_values(
    provenance: Option<&str>,
    fragments: Option<&str>,
) -> Result<T1Arm, String> {
    let provenance_off = provenance.is_some_and(nomifun_learning::is_off_switch_value);
    let fragments_off = fragments.is_some_and(nomifun_learning::is_off_switch_value);
    match (provenance_off, fragments_off) {
        (false, false) => Ok(T1Arm::On),
        (true, true) => Ok(T1Arm::Off),
        (true, false) | (false, true) => Err(format!(
            "NOMI_LEARNING_REVIEW_PROVENANCE={} 而 NOMI_LEARNING_REVIEW_FRAGMENTS={}：\
             T1 两臂要求两开关同开（都不设 = on 臂）或同关（都设 off = off 臂），只关一个不是任何一臂",
            provenance.unwrap_or("未设"),
            fragments.unwrap_or("未设"),
        )),
    }
}

/// 臂的进程读数（[`t1_arm_from_switch_values`] 同款语义）：T1 模式启动时读
/// 一次——开库、调模型之前就拦下无法归类的臂。
fn t1_current_arm() -> Result<T1Arm, String> {
    t1_arm_from_switch_values(
        std::env::var(nomifun_learning::REVIEW_PROVENANCE_SWITCH_ENV)
            .ok()
            .as_deref(),
        std::env::var(nomifun_learning::REVIEW_FRAGMENTS_SWITCH_ENV)
            .ok()
            .as_deref(),
    )
}

/// 开关的进程取值展示（T1 首行读数用）：未设 = `未设`。
fn switch_shown(env_var: &'static str) -> String {
    std::env::var(env_var).unwrap_or_else(|_| "未设".to_owned())
}

/// T1 真实批 A——打回锚（2026-11-24 真机生长留档，录制逐字内嵌）。源 = 仓库外
/// `allo-sb-notes/t1-batch-A-rejected.txt` 第 2 行（首行是评审 user 的段标题
/// `【待审批次】`，不入内嵌）：教练初稿 5 节点 / 4 铸名，真机评审打回——
/// 「迭代器协议」定义依赖「容器」「接口」「元素」「消费方」，均不在已教账。
/// 7454 字节，sha256 `bc7bd507147f01b77fe9566f63affd0b2b3384d69fe839a9ed0f80ce5c864c09`
/// （单测按字节数 + sha256 钉逐字一致）。
const REVIEW_REPLAY_T1_BATCH_A_JSON: &str = r#"{"nodes":[{"title":"类型转换：显式改写值的类别","purpose":"练什么：把整数、浮点、字符串之间互相显式改写，并判断转换后值与类别。日常经验切口：把人民币换算成日元、把米换算成厘米——同样的量换一种单位来表述；升级为程序里把值从一种类别显式改写为另一种类别的操作。","intent":"类型系统线此前已教类型标注（声明类别）与静态检查（运行前判定相容），但程序运行中常需要把输入得到的字符串改写成可参与算术运算的数字——本节点补上「值形态改写」这一操作层，为后续类型推断与参数化类型铺垫「类型可变形」的认知。","scope":"教显式类型转换的核心写法：整数与浮点互转、字符串转数字、数字转字符串，以及转换后值与类别的变化；不教隐式类型转换规则，不教自定义类型之间的转换。","est":25,"difficulty":2,"teaches":[{"name":"类型转换","tier":"apply"}],"assumes":[{"name":"类型标注","tier":"apply"},{"name":"值分类","tier":"apply"},{"name":"赋值语句","tier":"know"}]},{"title":"迭代器协议：按统一接口逐个索取元素","purpose":"练什么：从容器取得迭代器、反复取下一个元素、判定取尽，并追踪遍历过程。日常经验切口：排队取餐时反复听到「下一个」——你不必知道队伍内部怎么排，只需循环索取；升级为程序里对一组元素按统一接口逐次取用的约定。","intent":"控制流线已教循环结构，但循环多依赖下标或计数；迭代器协议把「取下一个」抽象成与底层容器无关的统一接口，是后续协程转移（expert）与跨语言控制流对照的重要台阶。","scope":"教迭代器协议的基本形态：取得迭代器、反复请求下一个元素、取尽后停止；用一段含迭代器遍历的程序演示追踪每次取值；不教自定义迭代器类的实现，不教生成器与惰性求值细节。","est":30,"difficulty":3,"teaches":[{"name":"迭代器协议","tier":"apply"}],"assumes":[{"name":"函数定义","tier":"apply"},{"name":"返回值","tier":"apply"},{"name":"循环结构","tier":"know"},{"name":"条件分支","tier":"know"}]},{"title":"结果类型：判定返回值是成功还是失败","purpose":"练什么：把成功值与错误描述装进同一个返回通道，用分支分别取用并追踪取值。日常经验切口：快递代收点——取件成功拿到包裹，取件失败拿到「查无此单」通知，两种结果都从同一个柜台出来；升级为函数返回值同时承载成功与失败两种可能。","intent":"错误处理线已教错误传播（沿调用栈上抛）与运行期错误识别，但上抛只是跨语言对照中的一种形态；不少语言把错误作为普通值显式返回并强制处理——结果类型是这条线的核心构造，也为后续清理保证（错误路径上释放资源）铺路。","scope":"教结果类型的核心形态：一个返回通道内承载成功值或错误值两种可能，调用方以分支判定并取出；用两段代码对照「上抛异常」与「返回结果类型」两种错误传播写法；不教标准库完整 API，不教问号语法糖与模式匹配（留待后续）。","est":30,"difficulty":3,"teaches":[{"name":"结果类型","tier":"apply"}],"assumes":[{"name":"类型标注","tier":"apply"},{"name":"返回值","tier":"apply"},{"name":"错误传播","tier":"apply"},{"name":"条件分支","tier":"know"}]},{"title":"原子操作：把共享变量的读改写做成不可中断的一步","purpose":"练什么：识别共享变量上的「读-改-写」序列，判断哪些操作原子、哪些不是。日常经验切口：自动取款机取钱——查余额、扣款、出钞必须一口气完成，不能查到一半被别人也扣同一笔；升级为并发程序里把三步合并成不可分割动作的机制。","intent":"并发线已教互斥锁（独占临界区消除竞态）与消息传递（避开共享），但锁有开销与死锁风险；原子操作以不可中断的读改写提供无锁路径，是消除竞态的第二种手段，也是后续内存序（expert）的入口。","scope":"教原子操作的含义：为何「读-改-写」需要原子性、原子操作能消除哪类竞态、哪种写法对应原子自增与比较交换；不教内存序与内存可见性的细节（留待后续专家级节点）。","est":30,"difficulty":3,"teaches":[{"name":"原子操作","tier":"apply"}],"assumes":[{"name":"竞态条件","tier":"apply"},{"name":"共享状态","tier":"apply"},{"name":"赋值语句","tier":"know"}]},{"title":"引用计数：用指向次数归零判断堆对象何时回收","purpose":"练什么：追踪堆对象上引用计数的增减，判定对象在哪个语句处被回收。日常经验切口：图书馆一本书的借阅记录——每有人借走记一笔，没人借了就归架；升级为堆上对象以指向次数归零作为自动回收条件的内存管理机制。","intent":"内存管理线的针对性回应：卡点「值存储位置」停滞在栈上临时量与堆上长存数据的存活差别上——已教堆分配与悬空引用，但未教「自动判定何时可回收」；引用计数是垃圾回收家族中最直观的一支，也是后续对比追踪式 GC 的基准。","scope":"教引用计数的核心机制：每个堆对象带一个计数，赋值、传参、离开作用域时增减，计数归零即回收；用一组示例逐句追踪计数变化并判断对象回收时刻；不教循环引用导致的计数泄漏，不教标记-清除与分代回收等追踪式 GC 算法（留待后续）。","est":30,"difficulty":3,"teaches":[{"name":"引用计数","tier":"apply"}],"assumes":[{"name":"堆分配","tier":"apply"},{"name":"变量绑定","tier":"apply"},{"name":"值存储位置","tier":"apply"},{"name":"函数定义","tier":"apply"}]}],"mints":[{"canonical":"引用计数","aliases":["引用记数","refcount","reference counting"],"definition":"为每个堆对象记录当前指向它的引用数量，计数降为零时自动回收该对象的内存管理策略。","source":"教练提名：内存管理线堆侧回收机制的回应台阶"},{"canonical":"迭代器协议","aliases":["迭代器","iterator","逐个取用接口"],"definition":"规定「从容器里按顺序逐个取出元素」的统一接口约定，消费方只需反复请求下一个元素，无需知道容器内部结构。","source":"教练提名：控制流线遍历抽象的台阶"},{"canonical":"结果类型","aliases":["Result 类型","Option 类型","成功失败同返回"],"definition":"把一次操作的成功值与失败描述装进同一个返回类型，调用方用分支分别取用的错误处理构造。","source":"教练提名：错误处理线显式结果通道的台阶"},{"canonical":"原子操作","aliases":["原子性","atomic operation","atomic"],"definition":"以硬件或语言保证「读-改-写」整体不可被并发交错打断的单一动作。","source":"教练提名：并发线消除竞态的第二手段"}],"new_aliases":[],"note":"本批沿五条机制族各长一个前沿概念节点：类型转换、迭代器协议、结果类型、原子操作、引用计数，其中引用计数作为对『值存储位置』卡点的堆侧回应，并为下一批跨语言机制对照应用铺底。"}"#;

/// T1 真实批 B——放行锚（同格式同源：`allo-sb-notes/t1-batch-B-accepted.txt` 第 2
/// 行）：按 A 的打回意见点修后 4 节点 / 3 铸名（改写迭代器协议、结果类型两处定义，
/// 删掉无人引用的「原子操作」铸名），真机评审放行并已落库。
/// 6165 字节，sha256 `5adc1a1295fbda76d67cee5fc0087e27f4814cd8e71dc9850de9e9cc22edad3d`。
const REVIEW_REPLAY_T1_BATCH_B_JSON: &str = r#"{"nodes":[{"title":"类型转换：显式改写值的类别","purpose":"练什么：把整数、浮点、字符串之间互相显式改写，并判断转换后值与类别。日常经验切口：把人民币换算成日元、把米换算成厘米——同样的量换一种单位来表述；升级为程序里把值从一种类别显式改写为另一种类别的操作。","intent":"类型系统线此前已教类型标注（声明类别）与静态检查（运行前判定相容），但程序运行中常需要把输入得到的字符串改写成可参与算术运算的数字——本节点补上「值形态改写」这一操作层，为后续类型推断与参数化类型铺垫「类型可变形」的认知。","scope":"教显式类型转换的核心写法：整数与浮点互转、字符串转数字、数字转字符串，以及转换后值与类别的变化；不教隐式类型转换规则，不教自定义类型之间的转换。","est":25,"difficulty":2,"teaches":[{"name":"类型转换","tier":"apply"}],"assumes":[{"name":"类型标注","tier":"apply"},{"name":"值分类","tier":"apply"},{"name":"赋值语句","tier":"know"}]},{"title":"迭代器协议：按统一接口逐个索取元素","purpose":"练什么：从容器取得迭代器、反复取下一个元素、判定取尽，并追踪遍历过程。日常经验切口：排队取餐时反复听到「下一个」——你不必知道队伍内部怎么排，只需循环索取；升级为程序里对一组元素按统一接口逐次取用的约定。","intent":"控制流线已教循环结构，但循环多依赖下标或计数；迭代器协议把「取下一个」抽象成与底层容器无关的统一接口，是后续协程转移（expert）与跨语言控制流对照的重要台阶。","scope":"教迭代器协议的基本形态：取得迭代器、反复请求下一个元素、取尽后停止；用一段含迭代器遍历的程序演示追踪每次取值；不教自定义迭代器类的实现，不教生成器与惰性求值细节。","est":30,"difficulty":3,"teaches":[{"name":"迭代器协议","tier":"apply"}],"assumes":[{"name":"函数定义","tier":"apply"},{"name":"返回值","tier":"apply"},{"name":"循环结构","tier":"know"},{"name":"条件分支","tier":"know"}]},{"title":"结果类型：判定返回值是成功还是失败","purpose":"练什么：把成功值与错误描述装进同一个返回通道，用分支分别取用并追踪取值。日常经验切口：快递代收点——取件成功拿到包裹，取件失败拿到「查无此单」通知，两种结果都从同一个柜台出来；升级为函数返回值同时承载成功与失败两种可能。","intent":"错误处理线已教错误传播（沿调用栈上抛）与运行期错误识别，但上抛只是跨语言对照中的一种形态；不少语言把错误作为普通值显式返回并强制处理——结果类型是这条线的核心构造，也为后续清理保证（错误路径上释放资源）铺路。","scope":"教结果类型的核心形态：一个返回通道内承载成功值或错误值两种可能，调用方以分支判定并取出；用两段代码对照「上抛异常」与「返回结果类型」两种错误传播写法；不教标准库完整 API，不教问号语法糖与模式匹配（留待后续）。","est":30,"difficulty":3,"teaches":[{"name":"结果类型","tier":"apply"}],"assumes":[{"name":"类型标注","tier":"apply"},{"name":"返回值","tier":"apply"},{"name":"错误传播","tier":"apply"},{"name":"条件分支","tier":"know"}]},{"title":"引用计数：用指向次数归零判断堆对象何时回收","purpose":"练什么：追踪堆对象上引用计数的增减，判定对象在哪个语句处被回收。日常经验切口：图书馆一本书的借阅记录——每有人借走记一笔，没人借了就归架；升级为堆上对象以指向次数归零作为自动回收条件的内存管理机制。","intent":"内存管理线的针对性回应：卡点「值存储位置」停滞在栈上临时量与堆上长存数据的存活差别上——已教堆分配与悬空引用，但未教「自动判定何时可回收」；引用计数是垃圾回收家族中最直观的一支，也是后续对比追踪式 GC 的基准。","scope":"教引用计数的核心机制：每个堆对象带一个计数，赋值、传参、离开作用域时增减，计数归零即回收；用一组示例逐句追踪计数变化并判断对象回收时刻；不教循环引用导致的计数泄漏，不教标记-清除与分代回收等追踪式 GC 算法（留待后续）。","est":30,"difficulty":3,"teaches":[{"name":"引用计数","tier":"apply"}],"assumes":[{"name":"堆分配","tier":"apply"},{"name":"变量绑定","tier":"apply"},{"name":"值存储位置","tier":"apply"},{"name":"函数定义","tier":"apply"}]}],"mints":[{"canonical":"引用计数","aliases":["引用记数","refcount","reference counting"],"definition":"为每个堆对象记录当前指向它的引用数量，计数降为零时自动回收该对象的内存管理策略。","source":"教练提名：内存管理线堆侧回收机制的回应台阶"},{"canonical":"迭代器协议","aliases":["迭代器","iterator","逐个取用接口"],"definition":"规定「每次交出下一个、取尽即停」的统一取用规则；使用的一方不必了解被取用的数据原本如何排列。","source":"教练提名：控制流线遍历抽象的台阶"},{"canonical":"结果类型","aliases":["Result 类型","Option 类型","成功失败同返回"],"definition":"把一次操作的成功结果与失败描述装进同一处交回，再用条件分支分别取出的一种错误处理构造。","source":"教练提名：错误处理线显式结果通道的台阶"}],"new_aliases":[],"note":"本批按打回意见，仅改写两处有问题的定义：迭代器协议的定义已绕开「容器／接口／元素／消费方」；结果类型的定义已绕开「返回类型」。同时删掉没有任何节点引用它的「原子操作」铸名。其余节点、概念引用与 est 全部原样保留，并继续为下一批跨语言机制对照应用打底。"}"#;

/// T1 真实批所在课程的已教概念账原文（`CoachContext::taught_summary` 的真机取值；
/// 源 = `allo-sb-notes/t1-known-surface.txt` 第 2 行，首行段标题由 `render_for_review`
/// 自带，不入内嵌）。72 个概念：前 27 个是已教账（`概念@档位`，档位词英文——
/// 教练/评审照抄的词表），其后是学习者已会声明（无档位），尾部括注是生产渲染器
/// `render_taught_summary` 追加的说明——不属于任何概念名，解析已知名时须剥掉。
/// 1400 字节，sha256 `de3d01fbe07f72eac8a5159023b3f0a3b99986149d1a66a590b74e6e8dc5e27b`。
const REVIEW_REPLAY_T1_TAUGHT_SUMMARY: &str = "临界区@apply、互斥锁@apply、值分类@apply、值存储位置@apply、共享状态@apply、函数定义@apply、参数传递@apply、变量绑定@apply、堆分配@apply、悬空引用@apply、执行单元@know、栈帧分配@apply、求值策略@apply、消息传递@apply、短路求值@apply、竞态条件@apply、类型标注@apply、类型检查时机@apply、类型错误识别@apply、语法错误识别@apply、调用栈@apply、运行期类型信息@apply、运行期错误识别@apply、返回值@apply、递归调用@apply、错误传播@apply、静态检查@apply、作用域、作用域遮蔽、全局作用域、函数作用域、初始化、单分支、双分支、变量声明、变量生命周期、名字解析、命令行运行命令、块作用域、复合赋值、多分支链、官方文档、局部作用域、嵌套分支、布尔条件、当型循环、循环体、循环变量更新、循环条件、循环结构、报错信息、提前退出、文档条目、文档示例、无限循环、本地执行、条件分支、源码文件、直到型循环、示例关键行、程序输出、编译执行、解释执行、计数循环、赋值目标、赋值语句、越界引用、跑通判定、跳过本轮、重新赋值、错误文件名、错误行号（尾部无 @ 档位者为学习者已会声明：视为已掌握，等同已知，不要再为其安排教学）";

/// T1 真实批所在课程的学习目标（评审 user 里【学习目标】块的原文）。三份源文件
/// 里没有它，取自同一真机留档的评审调用原文（live 档案 2026-11-24：批 A 的两次
/// 评审调用逐字节同文）。它进【学习目标】块，其切片经 `replay_concept_review` 进
/// 已知面（点名派生的豁免词，与生产 `derive_naming_list` 同缝）。
/// 261 字节，sha256 `51888021f3c38d2fdbd29969288649927e0066453a42f5cf183b187803295a29`。
const REVIEW_REPLAY_T1_GOAL: &str = "系统学习编程语言中稳定不变的核心机制族——类型、抽象与组合、控制流、内存管理、并发、错误处理、元编程与执行模型——及其语义约束和组合方式，建立可跨语言迁移的语言设计认知框架。";

/// 已会声明名单的尾部括注原文：生产 `render_taught_summary` 在已会声明（无档
/// 位的概念名）之后追加的说明——它属于渲染层，不是任何概念名，解析已知名时
/// 须先剥掉（否则末条概念会带上一整句括注）。
const T1_TAUGHT_DECLARED_NOTE: &str =
    "（尾部无 @ 档位者为学习者已会声明：视为已掌握，等同已知，不要再为其安排教学）";

/// 已教概念账原文 → 已知名数组：顿号分条、剥掉尾部括注与 `@档位` 后缀，顺序
/// 保留，同名只留首现一条（生产 `provenance_pool` 是集合语义）。概念名里的
/// 「」等标点按原文保留，不改写不删减。
fn t1_known_names(taught_summary: &str) -> Vec<String> {
    let body = taught_summary
        .strip_suffix(T1_TAUGHT_DECLARED_NOTE)
        .unwrap_or(taught_summary);
    let mut names: Vec<String> = Vec::new();
    for item in body.split('、') {
        let name = item.rsplit_once('@').map_or(item, |(name, _tier)| name);
        if !name.is_empty() && !names.iter().any(|known| known == name) {
            names.push(name.to_owned());
        }
    }
    names
}

/// T1 真实批夹具装配：批 JSON（录制原文）+ 真实已教概念账原文 + 真实学习目标。
/// `known` = 已教概念账的已知名 ∪ 本批铸名正名与别名（小写折叠）——生产
/// `gate_batch` 装配 `provenance_pool` 的同一道缝（已教账 ∪ 登记表活跃名与
/// 别名 ∪ 本批铸名/提名；登记表名不在臂内，是票面已记录的保守偏差）。漏掉
/// 本批铸名，批自己的教出名会以未着落片段的身份进点名清单——真机实录的
/// 清单里没有它们。
fn t1_real_batch_fixture(
    label: &'static str,
    direction: ReplayDirection,
    batch_json: &str,
) -> ReplayFixture {
    let batch: nomifun_learning::ProposedBatch = serde_json::from_str(batch_json)
        .unwrap_or_else(|error| {
            panic!("T1 批 JSON 原文必须可解析（夹具 const 与录制逐字一致）：{error}")
        });
    let mut known = t1_known_names(REVIEW_REPLAY_T1_TAUGHT_SUMMARY);
    let minted = batch
        .mints
        .iter()
        .flat_map(|mint| {
            std::iter::once(mint.canonical.as_str())
                .chain(mint.aliases.iter().map(String::as_str))
        })
        .map(|name| name.trim().to_lowercase())
        .filter(|name| !name.is_empty());
    for name in minted {
        if !known.iter().any(|known_name| known_name == &name) {
            known.push(name);
        }
    }
    ReplayFixture {
        label,
        direction: Some(direction),
        goal: REVIEW_REPLAY_T1_GOAL.into(),
        known,
        taught_summary: Some(REVIEW_REPLAY_T1_TAUGHT_SUMMARY.into()),
        batch,
    }
}

/// T1 三夹具（票面 R-b 顺序）：真实批 A（打回锚）/ 真实批 B（放行锚）/ 三角形
/// 折叠批（打回锚，对照——沿用默认模式那一个夹具）。
fn t1_fixtures() -> Vec<ReplayFixture> {
    vec![
        t1_real_batch_fixture(
            "t1-batch-A-rejected",
            ReplayDirection::RejectAnchor,
            REVIEW_REPLAY_T1_BATCH_A_JSON,
        ),
        t1_real_batch_fixture(
            "t1-batch-B-accepted",
            ReplayDirection::PassAnchor,
            REVIEW_REPLAY_T1_BATCH_B_JSON,
        ),
        reject_anchor_fixture(),
    ]
}

/// 两种模式的夹具表：默认 = 原三夹具、原顺序（live 夹具 readout-only，见
/// [`live_real_batch_fixture`]）；`--t1` = [`t1_fixtures`]。
fn review_replay_fixtures(t1: bool) -> Vec<ReplayFixture> {
    if t1 {
        t1_fixtures()
    } else {
        vec![
            reject_anchor_fixture(),
            pass_anchor_fixture(),
            live_real_batch_fixture(),
        ]
    }
}

/// 单夹具的 T1 读数（汇总表的数据源）：夹具标签 + 方向锚 + 逐跑读数。
#[derive(Debug)]
struct T1FixtureReadout {
    label: &'static str,
    direction: ReplayDirection,
    runs: Vec<ReplayRunReadout>,
}

impl T1FixtureReadout {
    /// 方向命中数（降级不算命中——[`ReplayRunReadout::direction_hit`] 同口径）。
    fn hits(&self) -> usize {
        self.runs
            .iter()
            .filter(|run| run.direction_hit(self.direction))
            .count()
    }

    /// 评审缺席（降级）跑数：单列，不折进命中。
    fn degraded(&self) -> usize {
        self.runs.iter().filter(|run| run.degraded).count()
    }
}

/// T1 的夹具循环：三夹具各 [`T1_REVIEW_REPLAY_RUNS`] 跑，逐跑一行 + 逐夹具
/// 一行汇总（方向命中数、降级数），返回逐夹具读数供汇总表。每行带 `arm=`。
/// 本函数不读环境变量——臂由入口判定后传入（单测直接喂臂与 Scripted）。
async fn run_t1_replay(
    completer: Arc<dyn nomifun_learning::LearningCompleter>,
    model_override: Option<(&nomifun_common::ProviderId, &str)>,
    usage_log: Option<&Path>,
    arm: T1Arm,
) -> Result<Vec<T1FixtureReadout>> {
    let tag = format!("[review-replay-t1] arm={}", arm.as_str());
    let mut readouts = Vec::new();
    for (fixture_index, fixture) in t1_fixtures().into_iter().enumerate() {
        // T1 三夹具都带方向锚（装配点保证）；None 是夹具装配错误。
        let direction = fixture
            .direction
            .unwrap_or_else(|| panic!("T1 夹具 {} 缺方向锚", fixture.label));
        let label = fixture.label;
        let mut runs = Vec::with_capacity(T1_REVIEW_REPLAY_RUNS);
        for run in 0..T1_REVIEW_REPLAY_RUNS {
            // 一次只跑一跑、读完即打印：真模型一跑数分钟，整夹具跑完再出读数
            // 要等一二十分钟。采样编号仍按「夹具序 × 每夹具跑数 + 跑序」合成
            // ——这里把合成结果当 `fixture_index` 传、跑数传 1（单跑不再相乘），
            // 整次运行内每个采样编号照旧唯一（与整夹具一次跑完同号）。
            let sample = fixture_index * T1_REVIEW_REPLAY_RUNS + run;
            let (readout, naming) = replay_fixture_runs(
                completer.clone(),
                model_override,
                &fixture,
                sample,
                1,
                usage_log,
            )
            .await?;
            let [readout] = <[ReplayRunReadout; 1]>::try_from(readout)
                .expect("单跑恰返回一条读数");
            println!(
                "{tag} fixture={label} run {}/{}: verdict={} elapsed_ms={} llm_calls={} reasoning_tokens={}",
                run + 1,
                T1_REVIEW_REPLAY_RUNS,
                readout.verdict_word(),
                readout.elapsed_ms,
                readout.llm_calls,
                readout.reasoning_tokens
                    .map(|tokens| tokens.to_string())
                    .unwrap_or_else(|| "absent".into()),
            );
            if run == 0 {
                // 夹具机械面读数（点名清单逐跑同形，首跑取一次）。
                println!(
                    "{tag} fixture={label} naming_derived=[{}] known={}",
                    naming.join("、"),
                    fixture.known.len()
                );
            }
            runs.push(readout);
        }
        let readout = T1FixtureReadout {
            label,
            direction,
            runs,
        };
        println!(
            "{tag} fixture={label} summary: direction hits={}/{} degraded={}/{} (anchor={})",
            readout.hits(),
            T1_REVIEW_REPLAY_RUNS,
            readout.degraded(),
            T1_REVIEW_REPLAY_RUNS,
            direction.as_str(),
        );
        readouts.push(readout);
    }
    Ok(readouts)
}

/// 汇总表（夹具 × 跑）：每夹具一行——逐跑结论词（与逐跑行同词）、方向命中、
/// 降级；表头与每一行都带臂名。
fn t1_summary_table(arm: T1Arm, readouts: &[T1FixtureReadout]) -> String {
    let mut table = format!(
        "[review-replay-t1] arm={} summary-table（夹具 × 跑；runs = 逐跑结论词）:",
        arm.as_str()
    );
    for readout in readouts {
        let verdicts: Vec<String> = readout
            .runs
            .iter()
            .map(ReplayRunReadout::verdict_word)
            .collect();
        table.push_str(&format!(
            "\n[review-replay-t1] arm={} | fixture={} | anchor={} | runs={} | hits={}/{} | degraded={}/{}",
            arm.as_str(),
            readout.label,
            readout.direction.as_str(),
            verdicts.join(" "),
            readout.hits(),
            readout.runs.len(),
            readout.degraded(),
            readout.runs.len(),
        ));
    }
    table
}

/// T1 模式的臂主体（接线同默认臂，只是夹具、跑数与读数面不同）：夹具循环 →
/// 汇总表 → EXIT。EXIT 同默认臂的唯一硬判据——全部夹具全部跑评审缺席 = 评审
/// 管线没走通 → 非零；方向读数与降级数只留痕，不改 EXIT。
async fn run_t1_review_replay(
    pipeline: Arc<dyn nomifun_learning::LearningCompleter>,
    model_override: Option<(&nomifun_common::ProviderId, &str)>,
    usage_log: Option<&Path>,
    arm: T1Arm,
) -> Result<ExitCode> {
    let readouts = run_t1_replay(pipeline, model_override, usage_log, arm).await?;
    println!("{}", t1_summary_table(arm, &readouts));
    let runs: usize = readouts.iter().map(|readout| readout.runs.len()).sum();
    let degraded: usize = readouts.iter().map(T1FixtureReadout::degraded).sum();
    let exit = review_replay_exit_code(degraded == runs);
    if exit != ExitCode::SUCCESS {
        eprintln!(
            "review-replay-t1: arm={} 全部夹具全部评审缺席（degraded {degraded}/{runs}）\
             ——评审管线真机没走通（凭据/模型可用性先查）",
            arm.as_str()
        );
        return Ok(exit);
    }
    println!(
        "OK review-replay-t1 arm={} runs={T1_REVIEW_REPLAY_RUNS} fixtures={} degraded={degraded}/{runs}",
        arm.as_str(),
        readouts.len(),
    );
    Ok(exit)
}

// ── T1 档案重放模式（`review-replay --replay-archive`）───────────────────────
//
// 上面两条臂（默认 / `--t1`）都由臂**自己装配**评审上下文：只给 `goal` 与已教
// 账，评审输入只有真机的一半（缺花名册、提名候选集、登记表切片、别名池、地形
// 门口、语境词等）——在薄材料上量的结论对真实运行无效。真机生长的调用档案
// （`calls.jsonl`，见 `ArchivingCompleter`）存着当时评审实际收到的 user 原文；
// 本模式把它**原样重发**：user 取档案行、一字不改，system 不取档案而由正式
// 代码按当前进程的开关生成（`replay_review_with_raw_user`）。不跑机械校验、
// 不重试、不降级——读数是模型在给定输入下写出来的原始结论。

/// 档案重放每行采样数。
const ARCHIVE_REVIEW_REPLAY_RUNS: usize = 2;

/// 档案里选中的一行：回放材料是 user 原文；system 不取档案（回放时由正式
/// 代码现生成或 `--system-file` 覆盖），只留作探针判通道的材料（sf24）。
struct ArchiveReplayRow {
    /// 档案里的 0 基行号（读数行的 `archive_row`）。
    row: usize,
    /// 当时评审实际收到的 user 原文，逐字节重发。
    user: String,
    /// 档案行当时的 system 原文（没有该字段或不是字符串 = None）。
    system: Option<String>,
}

/// 按 0 基行号从调用档案取行。越界、不是合法 JSON、缺 `user` 字段一律报错
/// （带路径与行号）——不静默跳过：少发一行会让读数对照错位。
fn load_archive_rows(path: &Path, rows: &[usize]) -> Result<Vec<ArchiveReplayRow>> {
    let log = std::fs::read_to_string(path)
        .with_context(|| format!("读不了调用档案 {}", path.display()))?;
    let lines: Vec<&str> = log.lines().collect();
    rows.iter()
        .map(|row| {
            let line = lines.get(*row).with_context(|| {
                format!(
                    "调用档案 {} 共 {} 行，没有第 {row} 行（--rows 是 0 基行号）",
                    path.display(),
                    lines.len()
                )
            })?;
            let record: serde_json::Value = serde_json::from_str(line.trim()).with_context(|| {
                format!("调用档案 {} 第 {row} 行不是合法 JSON", path.display())
            })?;
            let user = record
                .get("user")
                .and_then(|value| value.as_str())
                .with_context(|| {
                    format!(
                        "调用档案 {} 第 {row} 行没有 user 字段（或不是字符串）\
                         ——档案重放只适用于带完整输入的调用行",
                        path.display()
                    )
                })?;
            Ok(ArchiveReplayRow {
                row: *row,
                user: user.to_owned(),
                system: record
                    .get("system")
                    .and_then(|value| value.as_str())
                    .map(str::to_owned),
            })
        })
        .collect()
}

/// 档案重放一次采样的结论词。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArchiveVerdict {
    /// 模型写的 verdict 原文是 `reject`。
    Reject,
    /// 模型写的 verdict 原文是 `pass`。
    Pass,
    /// 回包是合法 JSON 对象，但 verdict 原文不是 reject/pass（词表外或缺席）
    /// ——本跑没有评审结论。
    Degraded,
    /// 回包不是单个合法 JSON 对象（呓语/截断）——单列，不记成 pass 也不记成
    /// degraded。
    Unparsed,
    /// 调用传输失败（超时/网关/流中断），没有回包。
    Error,
}

impl ArchiveVerdict {
    fn as_str(self) -> &'static str {
        match self {
            ArchiveVerdict::Reject => "reject",
            ArchiveVerdict::Pass => "pass",
            ArchiveVerdict::Degraded => "degraded",
            ArchiveVerdict::Unparsed => "unparsed",
            ArchiveVerdict::Error => "error",
        }
    }
}

/// 档案重放的采样循环：逐行、逐采样一行读数 + 每行一条汇总；返回逐行读数
/// ——每行是（档案行号, 逐采样的（结论词, 回包 `problems` 行数）），供 EXIT
/// 判定。单次采样失败（传输失败/回包读不出）只记该采样的结论词，继续下一
/// 采样——不中止整轮。每行都带 `arm=`；本函数不读环境变量（臂由入口判定后
/// 传入；system 的开关由薄函数在调用时现读）。
async fn run_archive_replay(
    completer: Arc<dyn nomifun_learning::LearningCompleter>,
    model_override: Option<(&nomifun_common::ProviderId, &str)>,
    usage_log: Option<&Path>,
    arm: T1Arm,
    rows: &[ArchiveReplayRow],
    runs: usize,
) -> Result<Vec<(usize, Vec<(ArchiveVerdict, usize)>)>> {
    let tag = format!("[review-replay-archive] arm={}", arm.as_str());
    let mut readouts = Vec::with_capacity(rows.len());
    for (position, row) in rows.iter().enumerate() {
        let mut samples: Vec<(ArchiveVerdict, usize)> = Vec::with_capacity(runs);
        for run in 0..runs {
            // 采样标记同 T1 臂：「行序 × 每行采样数 + 采样序」合成编号，整次
            // 运行内每个采样的请求互不相同（见 [`SampleMarker`]）。
            let sample = position * runs + run;
            let marked: Arc<dyn nomifun_learning::LearningCompleter> =
                Arc::new(SampleMarker::new(completer.clone(), sample as u32));
            // 游标定位到档案当前末尾：只数本采样自己的新增行。
            let mut consumed_lines = usage_log.map_or(0, archive_cursor_at_end);
            let started = std::time::Instant::now();
            let (verdict, problems, detail) = match nomifun_learning::replay_review_with_raw_user(
                marked.as_ref(),
                model_override,
                &row.user,
            )
            .await
            {
                Ok(nomifun_learning::ReplayRawReply::Verdict(raw)) => (
                    // 结论词按模型写的 verdict 原文判（与评审主路
                    // `verdict == "reject"` 同一比较），不按 problems 条数折算。
                    match raw.verdict.as_str() {
                        "reject" => ArchiveVerdict::Reject,
                        "pass" => ArchiveVerdict::Pass,
                        _ => ArchiveVerdict::Degraded,
                    },
                    raw.problems,
                    None,
                ),
                Ok(nomifun_learning::ReplayRawReply::Unparsed) => {
                    (ArchiveVerdict::Unparsed, 0, None)
                }
                Err(error) => (
                    ArchiveVerdict::Error,
                    0,
                    // 一采样一行：传输失败的死因压成单行附在后面。
                    Some(
                        error
                            .to_string()
                            .split_whitespace()
                            .collect::<Vec<_>>()
                            .join(" "),
                    ),
                ),
            };
            let elapsed_ms = started.elapsed().as_millis();
            let (_, reasoning_tokens) = usage_delta_since(usage_log, &mut consumed_lines);
            println!(
                "{tag} archive_row={} run {}/{}: verdict={} problems={} elapsed_ms={elapsed_ms} \
                 reasoning_tokens={}{}",
                row.row,
                run + 1,
                runs,
                verdict.as_str(),
                problems,
                reasoning_tokens
                    .map(|tokens| tokens.to_string())
                    .unwrap_or_else(|| "absent".into()),
                detail
                    .map(|detail| format!(" error={detail}"))
                    .unwrap_or_default(),
            );
            samples.push((verdict, problems));
        }
        // 每行一条汇总：逐采样结论词 + 各结论词次数。
        let words: Vec<&str> = samples
            .iter()
            .map(|(verdict, _)| verdict.as_str())
            .collect();
        let count = |verdict: ArchiveVerdict| {
            samples
                .iter()
                .filter(|(sample, _)| *sample == verdict)
                .count()
        };
        println!(
            "{tag} archive_row={} summary: runs={} reject={}/{} pass={}/{} unparsed={}/{} \
             degraded={}/{} error={}/{}",
            row.row,
            words.join(" "),
            count(ArchiveVerdict::Reject),
            runs,
            count(ArchiveVerdict::Pass),
            runs,
            count(ArchiveVerdict::Unparsed),
            runs,
            count(ArchiveVerdict::Degraded),
            runs,
            count(ArchiveVerdict::Error),
            runs,
        );
        readouts.push((row.row, samples));
    }
    Ok(readouts)
}

/// `learning-smoke review-replay --replay-archive`（T1 档案重放模式）。接线同
/// 另两条臂（临时库 / --db + Archiving 挂载），臂判定同 `--t1`（两开关只关一
/// 个 = 报错退出）。EXIT 同 smoke「全灭 0/n」语义：全部采样都没有评审结论
/// （reject/pass 为 0）才非零；结论分布只留痕，不改 EXIT。
async fn run_archive_review_replay(
    cli: &Cli,
    archive: PathBuf,
    rows: Vec<usize>,
    db: Option<PathBuf>,
    provider: Option<String>,
    model: Option<String>,
) -> Result<ExitCode> {
    if provider.is_some() != model.is_some() {
        anyhow::bail!("--provider and --model must be provided together");
    }
    // 臂判定与档案行校验都在开库、调模型之前：进不了任何一个臂、或行号写错，
    // 都不该先花一次模型调用再发现。
    let arm = t1_current_arm().map_err(anyhow::Error::msg)?;
    let selected = load_archive_rows(&archive, &rows)?;
    let (_wiring, archiving, live) =
        wire(cli, db.as_deref(), provider.as_deref(), model.as_deref(), true).await?;
    let model_override = provider
        .as_deref()
        .zip(model.as_deref())
        .map(|(provider, model)| {
            (
                nomifun_common::ProviderId::parse(provider).expect("provider id"),
                model.to_owned(),
            )
        });
    let pipeline: Arc<dyn nomifun_learning::LearningCompleter> = archiving
        .clone()
        .map(|archiving| archiving as Arc<dyn nomifun_learning::LearningCompleter>)
        .unwrap_or_else(|| live.clone());
    let usage_log = archiving
        .as_ref()
        .map(|archiving| archiving.run_dir().join("calls.jsonl"));
    // 臂名与开关的进程取值进首行：两臂分两次进程跑，靠这一行对上。禁换指
    // 开关（sf14）是独立叠加面，不进臂判定、只在首行回印（sf24 R-f 同律）。
    println!(
        "[review-replay-archive] arm={} rows=[{}] runs={} (NOMI_LEARNING_REVIEW_PROVENANCE={} NOMI_LEARNING_REVIEW_FRAGMENTS={} NOMI_LEARNING_NO_REFERENCE_SWAP={})",
        arm.as_str(),
        rows.iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(","),
        ARCHIVE_REVIEW_REPLAY_RUNS,
        switch_shown(nomifun_learning::REVIEW_PROVENANCE_SWITCH_ENV),
        switch_shown(nomifun_learning::REVIEW_FRAGMENTS_SWITCH_ENV),
        switch_shown(nomifun_learning::NO_REFERENCE_SWAP_SWITCH_ENV),
    );
    let readouts = run_archive_replay(
        pipeline,
        model_override
            .as_ref()
            .map(|(provider, model)| (provider, model.as_str())),
        usage_log.as_deref(),
        arm,
        &selected,
        ARCHIVE_REVIEW_REPLAY_RUNS,
    )
    .await?;
    let samples: usize = readouts.iter().map(|(_, samples)| samples.len()).sum();
    let concluded = readouts
        .iter()
        .flat_map(|(_, samples)| samples)
        .filter(|(verdict, _)| {
            matches!(verdict, ArchiveVerdict::Reject | ArchiveVerdict::Pass)
        })
        .count();
    let exit = review_replay_exit_code(concluded == 0);
    if exit != ExitCode::SUCCESS {
        eprintln!(
            "review-replay-archive: arm={} 全部采样都没有评审结论（reject/pass 0/{samples}）\
             ——评审管线真机没走通（凭据/模型可用性先查；逐采样结论词见上行）",
            arm.as_str()
        );
        return Ok(exit);
    }
    println!(
        "OK review-replay-archive arm={} rows={} runs={ARCHIVE_REVIEW_REPLAY_RUNS} samples={samples} reject/pass={concluded}/{samples}",
        arm.as_str(),
        selected.len(),
    );
    Ok(exit)
}

// ── sf24：通用探针 `learning-smoke prompt-replay` ────────────────────────────
//
// 模型可见的改动（候选提示词 / 候选反馈文本 / 候选缺口行）在正式实现之前先量
// 「LLM 对给定输入的实际响应」：把调用档案（calls.jsonl）里选中的行原样重发，
// 只读模型写的原始回包。与上面档案重放臂的分工：那条臂只回放评审 user、
// system 不可覆盖、读数是评审结论词；这条是通用探针——教练 / 评审两通道、
// system 与 user 的三处文件覆盖、原始回包照常落观测档案。读数面非门禁。

/// `prompt-replay` 的参数（cli.rs 解析结果的转储）。
struct PromptReplayArgs {
    archive: PathBuf,
    rows: Vec<usize>,
    channel: Option<RawCallChannel>,
    system_file: Option<PathBuf>,
    insert_file: Option<PathBuf>,
    insert_before: Option<String>,
    problems_file: Option<PathBuf>,
    runs: usize,
    db: Option<PathBuf>,
    provider: Option<String>,
    model: Option<String>,
}

/// 选中的一个档案行：通道 + 最终发出的 user 原文（档案 user 经插入 / 替换之后）。
#[derive(Debug)]
struct PromptReplayRow {
    /// 档案里的 0 基行号（读数行的 `archive_row`）。
    row: usize,
    channel: RawCallChannel,
    user: String,
}

/// 一次探针的发问计划：参数校验、覆盖文件、档案行、通道与锚串全部落定
/// （开库之前）。
#[derive(Debug)]
struct PromptReplayPlan {
    rows: Vec<PromptReplayRow>,
    /// `--system-file` 全文（None = 按通道取当前进程开关生成的正式提示词）。
    system_override: Option<String>,
    /// `--insert-before` 的锚串（None = 未插入）——首行读数的回印面。
    insert_anchor: Option<String>,
    /// 是否套用了 `--problems-file`——首行读数的回印面。
    problems_replaced: bool,
}

/// `--problems-file` 替换段的两个锚：教练重裁 user 里打回问题段的段头与下
/// 一段的段头（模板单源在 `nomifun_learning::redraft_user`）。替换范围从段头
/// 起、到「【修订纪律】」之前——**含段头本身**，逐字节、不修剪。
const PROBLEMS_SEGMENT_START: &str = "【打回问题，逐条修复】";
const PROBLEMS_SEGMENT_END: &str = "【修订纪律】";

/// 档案行 system 头 → 通道（自动判定）：教练提示词以「你是一名学习图教练」
/// 开头、评审提示词以「你是一名概念评审员」开头。两头都不沾（或档案行没有
/// system）= 判不出，报错——猜错通道会用错正式提示词与输出上限。
fn prompt_replay_channel_from_system(system: Option<&str>) -> Result<RawCallChannel, String> {
    match system {
        Some(system) if system.contains("你是一名学习图教练") => Ok(RawCallChannel::Coach),
        Some(system) if system.contains("你是一名概念评审员") => Ok(RawCallChannel::Review),
        _ => Err(
            "判不出通道：档案行 system 既不含「你是一名学习图教练」也不含「你是一名概念评审员」\
             ——请用 --channel coach|review 指明"
                .to_owned(),
        ),
    }
}

/// 在 `user` 里第一个 `anchor` 之前逐字节插入 `content`。锚串缺席 = 报错
/// （点名行号与锚串）——静默跳过会让这一行的读数对照错位。
fn insert_before_anchor(row: usize, user: &str, anchor: &str, content: &str) -> Result<String> {
    let at = user.find(anchor).with_context(|| {
        format!(
            "调用档案第 {row} 行的 user 里找不到 --insert-before 的锚串「{anchor}」——不静默跳过"
        )
    })?;
    Ok(format!("{}{content}{}", &user[..at], &user[at..]))
}

/// 把 `user` 里从「【打回问题，逐条修复】」起到「【修订纪律】」之前的整段
/// （含段头）逐字节换成 `replacement`。段头缺席、或段头之后找不到「【修订
/// 纪律】」= 报错（点名行号）。
fn replace_problems_segment(row: usize, user: &str, replacement: &str) -> Result<String> {
    let start = user.find(PROBLEMS_SEGMENT_START).with_context(|| {
        format!(
            "调用档案第 {row} 行的 user 里找不到 --problems-file 的段头锚「{PROBLEMS_SEGMENT_START}」——不静默跳过"
        )
    })?;
    let end = user[start..]
        .find(PROBLEMS_SEGMENT_END)
        .map(|offset| start + offset)
        .with_context(|| {
            format!(
                "调用档案第 {row} 行的 user 里，段头锚「{PROBLEMS_SEGMENT_START}」之后找不到结束锚「{PROBLEMS_SEGMENT_END}」——不静默跳过"
            )
        })?;
    Ok(format!(
        "{}{replacement}{}",
        &user[..start],
        &user[end..]
    ))
}

/// 读一个覆盖文件（UTF-8 全文，逐字节使用——不做任何修剪）。None = 没给。
fn read_override_file(flag: &str, path: Option<&Path>) -> Result<Option<String>> {
    path.map(|path| {
        std::fs::read_to_string(path)
            .with_context(|| format!("读不了 {flag} {}", path.display()))
    })
    .transpose()
}

/// 开关的短名（臂标签用）：去掉全仓统一的前缀 `NOMI_LEARNING_`。
fn switch_short_name(env_var: &str) -> &str {
    env_var.strip_prefix("NOMI_LEARNING_").unwrap_or(env_var)
}

impl PromptReplayArgs {
    /// 开库、调模型之前的全部准备（纯文件面，零 DB）：provider/model 成对、
    /// 采样数、覆盖文件、档案行、通道、锚串——任一处不合法都在这里报错，
    /// 不花一次模型调用再发现。
    fn plan(&self) -> Result<PromptReplayPlan> {
        if self.provider.is_some() != self.model.is_some() {
            anyhow::bail!("--provider and --model must be provided together");
        }
        if self.runs == 0 {
            anyhow::bail!("--runs must be at least 1（零采样没有读数可言）");
        }
        if self.rows.is_empty() {
            anyhow::bail!("--rows 没有选中任何行（--rows 是 0 基行号）");
        }
        let system_override = read_override_file("--system-file", self.system_file.as_deref())?;
        let insert_content = read_override_file("--insert-file", self.insert_file.as_deref())?;
        let problems_replacement =
            read_override_file("--problems-file", self.problems_file.as_deref())?;
        let archived = load_archive_rows(&self.archive, &self.rows)?;
        let mut rows = Vec::with_capacity(archived.len());
        for entry in archived {
            let channel = match self.channel {
                Some(channel) => channel,
                None => prompt_replay_channel_from_system(entry.system.as_deref()).map_err(
                    |error| {
                        anyhow::Error::msg(format!(
                            "调用档案 {} 第 {} 行 {error}",
                            self.archive.display(),
                            entry.row
                        ))
                    },
                )?,
            };
            let mut user = entry.user;
            if let (Some(anchor), Some(content)) =
                (&self.insert_before, insert_content.as_deref())
            {
                user = insert_before_anchor(entry.row, &user, anchor, content)?;
            }
            if let Some(replacement) = problems_replacement.as_deref() {
                user = replace_problems_segment(entry.row, &user, replacement)?;
            }
            rows.push(PromptReplayRow {
                row: entry.row,
                channel,
                user,
            });
        }
        Ok(PromptReplayPlan {
            rows,
            system_override,
            insert_anchor: self
                .insert_before
                .clone()
                .filter(|_| insert_content.is_some()),
            problems_replaced: problems_replacement.is_some(),
        })
    }
}

impl PromptReplayPlan {
    /// 本次涉及的开关：各通道**正式 system 提示词**生成时读取的进程开关
    /// （教练在前、去重、顺序固定）。
    fn switch_envs(&self) -> Vec<&'static str> {
        let mut envs: Vec<&'static str> = Vec::new();
        for channel in [RawCallChannel::Coach, RawCallChannel::Review] {
            if !self.rows.iter().any(|row| row.channel == channel) {
                continue;
            }
            for env in channel.system_switch_envs() {
                if !envs.contains(env) {
                    envs.push(*env);
                }
            }
        }
        envs
    }

    /// 臂标签（读数行 `arm=` 的值，单 token——行内各字段以空格分隔，值里不能
    /// 有空格）：`<通道>:<开关>=<取值>,…`。通道是本次各行通道的并列；开关取
    /// 短名（[`switch_short_name`]），未设如实写 `未设`。
    fn arm_label(&self) -> String {
        let names: Vec<&str> = [RawCallChannel::Coach, RawCallChannel::Review]
            .into_iter()
            .filter(|channel| self.rows.iter().any(|row| row.channel == *channel))
            .map(|channel| match channel {
                RawCallChannel::Coach => "coach",
                RawCallChannel::Review => "review",
            })
            .collect();
        let values: Vec<String> = self
            .switch_envs()
            .iter()
            .map(|env| format!("{}={}", switch_short_name(env), switch_shown(env)))
            .collect();
        format!("{}:{}", names.join("+"), values.join(","))
    }

    /// 首行读数（仿回放臂首行）：臂名、行号、采样数、本次涉及的开关取值
    /// （全名）、模型名、三处覆盖的来源——分多次进程跑的各臂靠这一行对上。
    fn first_line(&self, runs: usize, model: &str) -> String {
        let switches: Vec<String> = self
            .switch_envs()
            .iter()
            .map(|env| format!("{env}={}", switch_shown(env)))
            .collect();
        let rows: Vec<String> = self
            .rows
            .iter()
            .map(|row| row.row.to_string())
            .collect();
        format!(
            "[prompt-replay] arm={} rows=[{}] runs={runs} ({}) model={model} system={} insert={} problems={}",
            self.arm_label(),
            rows.join(","),
            switches.join(" "),
            if self.system_override.is_some() { "file" } else { "process" },
            self.insert_anchor
                .as_deref()
                .map(|anchor| format!("before:「{anchor}」"))
                .unwrap_or_else(|| "none".to_owned()),
            if self.problems_replaced { "file" } else { "none" },
        )
    }
}

/// calls.jsonl 增量里的一类 token 读数（`in=` / `out=` / `reasoning=` / `cached`）。
/// `cached` 汇总 `cache_read_input_tokens` ∪ `cache_creation_input_tokens`，
/// 现档缺席如实 `None`（`absent`）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct CallTokens {
    input: Option<u64>,
    output: Option<u64>,
    reasoning: Option<u64>,
    cached: Option<u64>,
}

fn sum_into(slot: &mut Option<u64>, value: Option<u64>) {
    if let Some(value) = value {
        *slot = Some(slot.unwrap_or(0) + value);
    }
}

impl CallTokens {
    fn merge(&mut self, other: &Self) {
        sum_into(&mut self.input, other.input);
        sum_into(&mut self.output, other.output);
        sum_into(&mut self.reasoning, other.reasoning);
        sum_into(&mut self.cached, other.cached);
    }
}

/// calls.jsonl 自 `skip` 行起的增量 token 聚合：四类各自求和；没有任何行上报
/// 该数字 = `None`（读数写 `absent`，不造数）；absent / error 行如实跳过。
/// `skip` 原地推进消费行数；文件缺席 / 不可读 / 没给路径 = 全 `None`。
fn call_tokens_since(path: Option<&Path>, skip: &mut usize) -> CallTokens {
    let mut tokens = CallTokens::default();
    let Some(path) = path else {
        return tokens;
    };
    let Ok(log) = std::fs::read_to_string(path) else {
        return tokens;
    };
    let lines: Vec<&str> = log.lines().collect();
    for line in lines.iter().skip(*skip) {
        let Ok(record) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        sum_into(&mut tokens.input, record["usage"]["input_tokens"].as_u64());
        sum_into(&mut tokens.output, record["usage"]["output_tokens"].as_u64());
        sum_into(&mut tokens.reasoning, record["usage"]["reasoning_tokens"].as_u64());
        let cached = record["usage"]["cache_read_input_tokens"]
            .as_u64()
            .or_else(|| record["usage"]["cache_creation_input_tokens"].as_u64());
        sum_into(&mut tokens.cached, cached);
    }
    *skip = lines.len();
    tokens
}

/// 一次采样的读数（读数行的数据源；EXIT 判定只看 `ok`）。
#[derive(Debug, Clone)]
struct PromptReplaySample {
    /// 档案里的 0 基行号。
    row: usize,
    /// 1 基采样序。
    run: usize,
    /// 拿到了回包（传输失败 / 超时 = false）。回包内容不参与判定——探针不
    /// 解析、不过门。
    ok: bool,
    elapsed_ms: u128,
    tokens: CallTokens,
    error: Option<String>,
}

impl PromptReplaySample {
    /// 读数行（**恒为单行**）：`[prompt-replay] arm=<臂> archive_row=N run i/N:
    /// ok=…` 后接耗时、三类 token（缺席写 absent）、模型名；失败的采样把死因
    /// 的空白折叠成单行附在行尾。
    fn readout_row(&self, arm: &str, runs: usize, model: &str) -> String {
        let shown =
            |tokens: Option<u64>| tokens.map(|n| n.to_string()).unwrap_or_else(|| "absent".into());
        let error = self.error.as_deref().map(|error| {
            let flattened = error.split_whitespace().collect::<Vec<_>>().join(" ");
            format!(" error={flattened}")
        });
        format!(
            "[prompt-replay] arm={arm} archive_row={} run {}/{}: ok={} elapsed_ms={} in={} out={} reasoning={} model={model}{}",
            self.row,
            self.run,
            runs,
            self.ok,
            self.elapsed_ms,
            shown(self.tokens.input),
            shown(self.tokens.output),
            shown(self.tokens.reasoning),
            error.unwrap_or_default(),
        )
    }
}

/// 探针的采样循环：逐行、逐采样各一行读数，返回逐采样读数（供 EXIT 判定）。
/// 单次采样失败只记该采样的 `ok=false` 与死因，继续下一采样——不中止整轮。
/// 每个采样包一层 [`SampleMarker`]（同输入的重复请求否则会被服务端缓存
/// 命中，见其文档）。`arm` / `model` 只进读数行。
async fn run_prompt_replay_rows(
    completer: Arc<dyn nomifun_learning::LearningCompleter>,
    model_override: Option<(&nomifun_common::ProviderId, &str)>,
    usage_log: Option<&Path>,
    plan: &PromptReplayPlan,
    runs: usize,
    arm: &str,
    model: &str,
) -> Vec<PromptReplaySample> {
    let mut samples = Vec::with_capacity(plan.rows.len() * runs);
    for (position, row) in plan.rows.iter().enumerate() {
        for run in 0..runs {
            // 采样标记同档案重放臂：「行序 × 每行采样数 + 采样序」合成编号，
            // 整次运行内每个采样的请求互不相同。
            let sample = position * runs + run;
            let marked: Arc<dyn nomifun_learning::LearningCompleter> =
                Arc::new(SampleMarker::new(completer.clone(), sample as u32));
            // 游标定位到档案当前末尾：只数本采样自己的新增行。
            let mut consumed_lines = usage_log.map_or(0, archive_cursor_at_end);
            let started = std::time::Instant::now();
            let (ok, error) = match nomifun_learning::replay_raw_call(
                marked.as_ref(),
                model_override,
                row.channel,
                plan.system_override.as_deref(),
                &row.user,
            )
            .await
            {
                Ok(_) => (true, None),
                Err(error) => (false, Some(error.to_string())),
            };
            let sample = PromptReplaySample {
                row: row.row,
                run: run + 1,
                ok,
                elapsed_ms: started.elapsed().as_millis(),
                tokens: call_tokens_since(usage_log, &mut consumed_lines),
                error,
            };
            println!("{}", sample.readout_row(arm, runs, model));
            samples.push(sample);
        }
    }
    samples
}

/// EXIT（沿回放臂「全灭才 2」）：只要有一次采样拿到回包就成功；全部失败
/// （0/n）才非零。
fn prompt_replay_exit_code(samples: &[PromptReplaySample]) -> ExitCode {
    review_replay_exit_code(!samples.iter().any(|sample| sample.ok))
}

/// `learning-smoke prompt-replay`（sf24 通用探针）。参数校验、覆盖文件、档案
/// 行与锚串、通道判定全部在开库、调模型之前；接线同回放臂（临时库 / --db +
/// Archiving 挂载——原始回包照常落 calls.jsonl）。EXIT 沿「全灭才 2」。
async fn run_prompt_replay(cli: &Cli, args: PromptReplayArgs) -> Result<ExitCode> {
    let plan = args.plan()?;
    let (wiring, archiving, live) =
        wire(cli, args.db.as_deref(), args.provider.as_deref(), args.model.as_deref(), true)
            .await?;
    let model_override = args
        .provider
        .as_deref()
        .zip(args.model.as_deref())
        .map(|(provider, model)| {
            (
                nomifun_common::ProviderId::parse(provider).expect("provider id"),
                model.to_owned(),
            )
        });
    // 管线 completer（= Archiving 挂载结果；原始回包自动进 calls.jsonl）。
    let pipeline: Arc<dyn nomifun_learning::LearningCompleter> = archiving
        .clone()
        .map(|archiving| archiving as Arc<dyn nomifun_learning::LearningCompleter>)
        .unwrap_or_else(|| live.clone());
    let usage_log = archiving
        .as_ref()
        .map(|archiving| archiving.run_dir().join("calls.jsonl"));
    // 读数行的模型名：显式给的照写；没给时按 completer 同一解析取缺省模型名
    // ——档案不记模型名、缺省模型随库行序变，读数行必须自述用的是哪个模型；
    // 解不出如实写 unresolved。
    let model_shown = match args.model.as_deref() {
        Some(model) => model.to_owned(),
        None => nomifun_ai_agent::resolve_default_model(
            &(Arc::new(SqliteProviderRepository::new(wiring.pool.clone()))
                as Arc<dyn nomifun_db::IProviderRepository>),
            &(Arc::new(SqliteProviderModelRepository::new(wiring.pool.clone()))
                as Arc<dyn nomifun_db::IProviderModelRepository>),
        )
        .await
        .map(|(_, model)| model)
        .unwrap_or_else(|| "unresolved".to_owned()),
    };
    let arm = plan.arm_label();
    println!("{}", plan.first_line(args.runs, &model_shown));
    let samples = run_prompt_replay_rows(
        pipeline,
        model_override
            .as_ref()
            .map(|(provider, model)| (provider, model.as_str())),
        usage_log.as_deref(),
        &plan,
        args.runs,
        &arm,
        &model_shown,
    )
    .await;
    let exit = prompt_replay_exit_code(&samples);
    if exit != ExitCode::SUCCESS {
        eprintln!(
            "prompt-replay: arm={arm} 全部采样都没拿到回包（ok 0/{}）\
             ——凭据 / 模型可用性先查；逐采样死因见上行",
            samples.len()
        );
        return Ok(exit);
    }
    let ok = samples.iter().filter(|sample| sample.ok).count();
    println!(
        "OK prompt-replay arm={arm} rows={} runs={} samples={} ok={ok}/{}",
        plan.rows.len(),
        args.runs,
        samples.len(),
        samples.len()
    );
    Ok(exit)
}

// ── rs10：分块冻结探针 `learning-smoke staged-replay` ────────────────────────
//
// 多轮编排落在探针侧（rs10 R-c）：单回合基线（现行 `concept_review_system`
// 按进程开关单发）× 挂号表轮 × 碎片裁决轮 × 聚合轮。生产评审路径零改动——
// 全部调用走 [`nomifun_learning::replay_raw_call`]（system 覆盖 = 分轮
// system；不覆盖 = 单回合基线），机械核走 [`nomifun_learning::provenance_table_check`]
// / [`nomifun_learning::fragments_check`]（薄封装），聚合轮形状核走
// [`nomifun_learning::validate_review`]。读数：每轮一行 + TOTAL（R-c）、
// CONSERVATION（R-d 守恒率）、LEAK（R-e 打回命中率）。
//
// 与票面的格式偏差（如实记录）：①单回合基线的调用在每采样里占一行
// `stage=SINGLE`（票面格式只列了 A/B/C 三轮——CONSERVATION 的 S 基线在同一次
// 进程里取数就得有这次调用）；②阶段行 `ok=` 用 `ok_n/calls`（by_nomination
// 的挂号表轮一采样多调用，单 bool 会丢部分失败）；③`cache_ratio` 的
// in_cached 读 `cache_read_input_tokens`/`cache_creation_input_tokens`——
// 现 o2 档案行没有该字段，读数如实 `absent`（行带字段即自动出现）。

/// `staged-replay` 的参数（cli.rs 解析结果的转储）。
#[derive(Debug, Clone)]
struct StagedReplayArgs {
    archive: PathBuf,
    rows: Vec<usize>,
    runs: usize,
    /// `--freeze off` = 对照臂：不冻结（重发全部块、聚合轮无已核定回灌）。
    freeze_on: bool,
    /// `--table-blocks whole` = 挂号表整表一轮（不分提名）。
    whole_table_blocks: bool,
    db: Option<PathBuf>,
    provider: Option<String>,
    model: Option<String>,
}

/// 选中的一个档案行（开库之前的全部装配，纯文件面）。
#[derive(Debug, Clone)]
struct StagedReplayRow {
    /// 档案里的 0 基行号（读数行的 `archive_row`）。
    row: usize,
    /// 当时评审实际收到的 user 原文——单回合基线与各轮共用的 u0。
    user: String,
    /// 从 u0 抽取的【待审批次】JSON（机械核与提名块派生的材料面）。
    batch_json: String,
    /// 从 u0 的【机械点名清单】重建的点名清单 JSON（[{term, source}]）。
    naming_json: String,
    /// 提名块名（mints canonical ∪ new_aliases name，批序）。
    nominations: Vec<String>,
    /// 点名词（合并渲染口径去重保序——清单行原序）。
    naming_terms: Vec<String>,
    /// 已知面（回放缝同源装配）：已教账块已知名 ∪ 本批产出名（小写折叠）
    /// ∪ 仓库级基础词表——`provenance_table_check` 的 `domain_known`。
    known: Vec<String>,
}

/// 一次探针的发问计划（参数校验与抽取全部落定——开库之前）。
#[derive(Debug)]
struct StagedReplayPlan {
    runs: usize,
    rows: Vec<StagedReplayRow>,
}

/// 一次调用的读数（轮级聚合的输入）。
#[derive(Debug, Clone, Default)]
struct StagedCallStat {
    ok: bool,
    elapsed_ms: u128,
    tokens: CallTokens,
}

/// 一轮（可能多调用）的聚合读数。
#[derive(Debug, Clone, Default)]
struct StagedStageStat {
    calls: usize,
    ok: usize,
    elapsed_ms: u128,
    tokens: CallTokens,
}

impl StagedStageStat {
    fn record(&mut self, stat: &StagedCallStat) {
        self.calls += 1;
        if stat.ok {
            self.ok += 1;
        }
        self.elapsed_ms += stat.elapsed_ms;
        self.tokens.merge(&stat.tokens);
    }
}

fn token_shown(value: Option<u64>) -> String {
    value.map(|n| n.to_string()).unwrap_or_else(|| "absent".into())
}

/// 比率读数（守恒率 / 改写率 / 缓存比）：无数据如实 `absent`，有数据三位小数。
fn ratio_shown(value: Option<f64>) -> String {
    value.map(|v| format!("{v:.3}")).unwrap_or_else(|| "absent".into())
}

/// 一行轮读数（rs10 R-c 的单行形状单源——打印与测试断言共用）：
/// `{header}: stage=<轮> calls=<n> ok=<ok>/<calls> elapsed_ms=… in=… out=…
/// reasoning=… <tail>`。缺席 token 如实 `absent`。
fn staged_stage_line(header: &str, stage: &str, stat: &StagedStageStat, tail: &str) -> String {
    format!(
        "{header}: stage={stage} calls={} ok={}/{} elapsed_ms={} in={} out={} reasoning={} {tail}",
        stat.calls,
        stat.ok,
        stat.calls,
        stat.elapsed_ms,
        token_shown(stat.tokens.input),
        token_shown(stat.tokens.output),
        token_shown(stat.tokens.reasoning),
    )
}

/// TOTAL 行（rs10 R-c）：分块臂（A/B/C 及其重试）的合计；单回合基线已单列
/// `stage=SINGLE` 行，不计入 TOTAL。`cache_ratio = in_cached/in`。
fn staged_total_line(
    header: &str,
    calls: usize,
    elapsed_ms: u128,
    tokens: &CallTokens,
) -> String {
    let cache_ratio = match (tokens.cached, tokens.input) {
        (Some(cached), Some(input)) if input > 0 => Some(cached as f64 / input as f64),
        _ => None,
    };
    format!(
        "{header}: TOTAL calls={calls} elapsed_ms={elapsed_ms} reasoning={} cache_ratio={}",
        token_shown(tokens.reasoning),
        ratio_shown(cache_ratio),
    )
}

/// CONSERVATION 行（rs10 R-d）：single = 单回合基线两两一致率；frozen = 冻结
/// 行在聚合轮回包的改写率；retry = 重试时刻冻结行在重试回包的改写率。
fn staged_conservation_line(
    arm: &str,
    row: usize,
    single: Option<f64>,
    frozen: f64,
    retry: f64,
) -> String {
    format!(
        "[staged-replay] arm={arm} CONSERVATION archive_row={row} single={} frozen={frozen:.3} retry={retry:.3}",
        ratio_shown(single),
    )
}

/// LEAK 行（rs10 R-e）：单回合臂 vs 分块臂的打回命中率。
fn staged_leak_line(arm: &str, row: usize, single_hits: usize, staged_hits: usize, runs: usize) -> String {
    format!(
        "[staged-replay] arm={arm} LEAK archive_row={row} single={single_hits}/{runs} staged={staged_hits}/{runs}"
    )
}

/// 探针侧回包读取：剥一层代码围栏（若整份回包被 ``` 包裹）后严格解析——
/// 生产主路 `parse_json_object` 的转义修复 / 截断补全不复制（那些是机器替
/// 模型补的结论），模型不守「只输出 JSON」契约时如实记形状缺陷。
fn parse_reply_value(raw: &str) -> Option<serde_json::Value> {
    let trimmed = raw.trim();
    let body = if let Some(stripped) = trimmed.strip_prefix("```") {
        let stripped = stripped.trim_start_matches(|ch: char| ch.is_ascii_alphabetic());
        let stripped = stripped.trim_start();
        stripped
            .strip_suffix("```")
            .map(str::trim)
            .unwrap_or_else(|| stripped.trim_end())
    } else {
        trimmed
    };
    serde_json::from_str(body).ok()
}

/// 回包里的顶层键数组（裸数组或 `{key: [...]}` 两种形状，同缝薄封装的宽容
/// 面）；读不出 = 空表（死因判定由薄封装负责，这里只取值）。
fn reply_array_values(reply: &str, key: &str) -> Vec<serde_json::Value> {
    match parse_reply_value(reply) {
        Some(serde_json::Value::Array(array)) => array,
        Some(serde_json::Value::Object(map)) => match map.get(key) {
            Some(serde_json::Value::Array(array)) => array.clone(),
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// 挂号表行的四元组键（rs10 R-d）：concept|term|source|ref——ref 缺席用空串；
/// 非对象行跳过（探针读数面不造数）。
type ProvenanceTuple = (String, String, String, String);

fn provenance_tuples(rows: &[serde_json::Value]) -> Vec<ProvenanceTuple> {
    rows.iter().filter_map(tuple_of).collect()
}

/// 单行 → 四元组键（非对象行 = None——探针读数面不造数）。
fn tuple_of(row: &serde_json::Value) -> Option<ProvenanceTuple> {
    let map = row.as_object()?;
    let field = |key: &str| {
        map.get(key)
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_owned()
    };
    Some((field("concept"), field("term"), field("source"), field("ref")))
}

/// 冻结面的取行（rs10）：机械核接受的下标里，只取 **concept 落在本调用索取
/// 块内** 的行，且四元组键未在冻结账里的行（首发留账后，重发轮重吐的同键行
/// 不再入账——冻结事实不被重发内容替换，锚病历的「已核定行被改写」在探针里
/// 是读数不是事实变更）。键折叠口径与机械核一致（trim + 小写）。
fn freeze_accepted_rows(
    values: &[serde_json::Value],
    accepted: &[usize],
    demanded: &std::collections::HashSet<String>,
    frozen_keys: &std::collections::HashSet<ProvenanceTuple>,
) -> Vec<serde_json::Value> {
    accepted
        .iter()
        .filter_map(|index| values.get(*index))
        .filter(|value| concept_in_blocks(value, demanded))
        .filter(|value| frozen_keys.get(&tuple_of(value).unwrap_or_default()).is_none())
        .cloned()
        .collect()
}

/// 行 concept 是否落在本调用索取块内（键折叠口径与机械核一致：trim + 小写）。
fn concept_in_blocks(value: &serde_json::Value, demanded: &std::collections::HashSet<String>) -> bool {
    value
        .get("concept")
        .and_then(|concept| concept.as_str())
        .is_some_and(|concept| demanded.contains(&concept.trim().to_lowercase()))
}

/// 本调用索取块的键集（trim + 小写折叠）。
fn demanded_blocks(blocks: &[String]) -> std::collections::HashSet<String> {
    blocks
        .iter()
        .map(|block| block.trim().to_lowercase())
        .filter(|block| !block.is_empty())
        .collect()
}

/// 本调用的批 JSON（rs10 块作用域）：mints / new_aliases 过滤到索取块——
/// 机械核的提名覆盖面随块收窄（整批核对会让按提名调用恒死「提名缺挂号表行：
/// 其它块」）；nodes 原样（自教/同节点核的 teaches 面不受块影响）。
fn scoped_batch_json(batch_json: &str, demanded: &std::collections::HashSet<String>) -> String {
    let Ok(mut batch) = serde_json::from_str::<nomifun_learning::ProposedBatch>(batch_json) else {
        return batch_json.to_owned();
    };
    batch.mints.retain(|mint| demanded.contains(&mint.canonical.trim().to_lowercase()));
    batch
        .new_aliases
        .retain(|alias| demanded.contains(&alias.name.trim().to_lowercase()));
    serde_json::to_string(&batch).unwrap_or_else(|_| batch_json.to_owned())
}

/// 本调用的行 JSON（rs10 块作用域）：回包行过滤到索取块——重发轮里模型自行
/// 重吐的已冻结块行不进核对（它们不是本轮的事实面，改写是读数：retry_table
/// 取的是未过滤的全行）。解析失败回退空表（死因由薄封装报形状缺陷）。
fn scoped_rows_json(reply: &str, demanded: &std::collections::HashSet<String>) -> String {
    let rows: Vec<serde_json::Value> = reply_array_values(reply, "term_provenance")
        .into_iter()
        .filter(|value| concept_in_blocks(value, demanded))
        .collect();
    serde_json::to_string(&rows).unwrap_or_else(|_| "[]".to_owned())
}

/// 两份表的四元组集合一致率（Jaccard；双空 = 完全一致）。
fn tuple_set_agreement(a: &[ProvenanceTuple], b: &[ProvenanceTuple]) -> f64 {
    let sa: std::collections::HashSet<_> = a.iter().collect();
    let sb: std::collections::HashSet<_> = b.iter().collect();
    let union = sa.union(&sb).count();
    if union == 0 {
        return 1.0;
    }
    sa.intersection(&sb).count() as f64 / union as f64
}

/// 单回合采样守恒率 S（rs10 R-d）：K 份回包的表两两比对取均值；可解析的表
/// 不足两份 = `None`（读数 absent——非 JSON 回包不是守恒证据，那是可用性
/// 证据，归 LEAK / EXIT 面）。
fn conservation_single(tables: &[Vec<ProvenanceTuple>]) -> Option<f64> {
    if tables.len() < 2 {
        return None;
    }
    let mut total = 0.0;
    let mut pairs = 0usize;
    for i in 0..tables.len() {
        for j in (i + 1)..tables.len() {
            total += tuple_set_agreement(&tables[i], &tables[j]);
            pairs += 1;
        }
    }
    Some(total / pairs as f64)
}

/// 冻结行改写率（rs10 R-d）：F 中（concept|term）在 later 表里出现、且
/// (source|ref) 不同的行占比（分母 = |F|）。缺席键不计改写——冻结行不再回
/// 发，缺席 = 未被请求（改写 = 同名行换了出处；锚病历 6/9 的形态）。
fn frozen_rewrite_ratio(frozen: &[ProvenanceTuple], later: &[ProvenanceTuple]) -> f64 {
    if frozen.is_empty() {
        return 0.0;
    }
    let later_keys: std::collections::HashMap<(&str, &str), (&str, &str)> = later
        .iter()
        .map(|(concept, term, source, reference)| {
            ((concept.as_str(), term.as_str()), (source.as_str(), reference.as_str()))
        })
        .collect();
    let rewritten = frozen
        .iter()
        .filter(|(concept, term, source, reference)| {
            later_keys
                .get(&(concept.as_str(), term.as_str()))
                .is_some_and(|(later_source, later_ref)| {
                    (*later_source, *later_ref) != (source.as_str(), reference.as_str())
                })
        })
        .count();
    rewritten as f64 / frozen.len() as f64
}

fn mean_ratio(values: impl Iterator<Item = f64>) -> f64 {
    let (mut total, mut count) = (0.0, 0usize);
    for value in values {
        total += value;
        count += 1;
    }
    if count == 0 {
        0.0
    } else {
        total / count as f64
    }
}

/// 从评审 user 原文抽取【待审批次】块的 JSON（渲染形状单源：
/// `concept_review` 的 user = context + "\n\n【待审批次】\n{batch_json}…"）。
/// 终点 = 下一个块头（"\n\n【"）——紧凑与旧 pretty 序列化都切得干净。
fn extract_batch_json(index: usize, user: &str) -> Result<String> {
    const HEAD: &str = "【待审批次】";
    let at = user.find(HEAD).with_context(|| {
        format!(
            "档案 user 第 {index} 行没有【待审批次】块——staged-replay 只适用于评审 user 行"
        )
    })?;
    let after = user[at + HEAD.len()..].trim_start_matches(['\r', '\n']);
    let end = after.find("\n\n【").unwrap_or(after.len());
    let json = after[..end].trim();
    anyhow::ensure!(
        !json.is_empty(),
        "档案 user 第 {index} 行的【待审批次】块为空——不静默跳过"
    );
    Ok(json.to_owned())
}

/// 从评审 user 原文抽取【机械点名清单】块 → 点名清单 JSON（[{term, source}]）。
/// 渲染形状单源 `fragment_verdict::naming_list_block`（「N. 词 [来源][来源]」，
/// 同词跨源已合并为一行多标签）；重建按每标签一行展开，与派生面的跨源行同形。
/// 块缺席 = 空清单（碎片面关闭时录制的行照常回放——碎片轮空转）。
fn extract_naming_json(index: usize, user: &str) -> Result<String> {
    const HEADER: &str = "【机械点名清单";
    let Some(at) = user.find(HEADER) else {
        return Ok("[]".to_owned());
    };
    let mut rows: Vec<serde_json::Value> = Vec::new();
    for line in user[at..].lines().skip(1) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('【') {
            break;
        }
        // 空清单标记（渲染面「(无:本批全部有着落)」）。
        if trimmed.starts_with("(无") {
            break;
        }
        let Some((_, rest)) = trimmed.split_once(". ") else {
            anyhow::bail!(
                "档案 user 第 {index} 行的【机械点名清单】行不是「N. 词 [来源]」形状：{trimmed:?}——不静默跳过"
            );
        };
        let Some((term, tags)) = rest.split_once(" [") else {
            anyhow::bail!(
                "档案 user 第 {index} 行的【机械点名清单】行缺 [来源] 标记：{trimmed:?}——不静默跳过"
            );
        };
        let tags = tags.trim_end().trim_end_matches(']');
        for source in tags.split("][").filter(|source| !source.is_empty()) {
            rows.push(serde_json::json!({ "term": term, "source": source }));
        }
    }
    Ok(serde_json::to_string(&rows).unwrap_or_else(|_| "[]".into()))
}

/// 从评审 user 原文抽取【已教概念账】块的正文（已知面装配源——
/// `t1_known_names` 的输入同款）。块缺席 = 空串（已知面只剩本批名 + 基础词表）。
fn extract_taught_summary(user: &str) -> String {
    let Some(at) = user.find("【已教概念账") else {
        return String::new();
    };
    let after = &user[at..];
    let body = &after[after.find('】').map(|at| at + '】'.len_utf8()).unwrap_or(0)..];
    let end = body.find("\n\n【").unwrap_or(body.len());
    body[..end].trim().to_owned()
}

/// 单个档案行 → 探针装配（开库前的纯文本面；抽取失败报错，不静默跳过）。
fn staged_replay_row(index: usize, user: &str, grounded: &[String]) -> Result<StagedReplayRow> {
    let batch_json = extract_batch_json(index, user)?;
    let batch: nomifun_learning::ProposedBatch = serde_json::from_str(&batch_json)
        .with_context(|| format!("档案 user 第 {index} 行的【待审批次】JSON 不是合法生长批"))?;
    let naming_json = extract_naming_json(index, user)?;
    let naming_rows: Vec<serde_json::Value> = serde_json::from_str(&naming_json)
        .with_context(|| format!("档案 user 第 {index} 行的点名清单重建失败"))?;
    let mut naming_terms: Vec<String> = Vec::new();
    for value in &naming_rows {
        let term = value
            .get("term")
            .and_then(|term| term.as_str())
            .unwrap_or_default()
            .to_owned();
        if !term.is_empty() && !naming_terms.contains(&term) {
            naming_terms.push(term);
        }
    }
    // 提名块名（批序；mints 在前 new_aliases 在后——by_nomination 的调用序）。
    let nominations: Vec<String> = batch
        .mints
        .iter()
        .map(|mint| mint.canonical.trim().to_owned())
        .chain(batch.new_aliases.iter().map(|alias| alias.name.trim().to_owned()))
        .filter(|name| !name.is_empty())
        .collect();
    // 已知面（回放缝同源：taught 块已知名 ∪ 本批产出名小写折叠 ∪ 基础词表；
    // `t1_real_batch_fixture` 的同一道缝。登记表邻近切片不在档案 user 里，
    // 是票面已记录的保守偏差——锚病历的判定面（已教账 ∪ 本批）已覆盖）。
    let taught = extract_taught_summary(user);
    let mut known = t1_known_names(&taught);
    let minted = batch
        .mints
        .iter()
        .flat_map(|mint| {
            std::iter::once(mint.canonical.as_str())
                .chain(mint.aliases.iter().map(String::as_str))
        })
        .chain(batch.new_aliases.iter().map(|alias| alias.name.as_str()))
        .map(|name| name.trim().to_lowercase())
        .filter(|name| !name.is_empty());
    for name in minted {
        if !known.iter().any(|known_name| known_name == &name) {
            known.push(name);
        }
    }
    for name in grounded {
        if !known.iter().any(|known_name| known_name == name) {
            known.push(name.clone());
        }
    }
    Ok(StagedReplayRow {
        row: index,
        user: user.to_owned(),
        batch_json,
        naming_json,
        nominations,
        naming_terms,
        known,
    })
}

impl StagedReplayArgs {
    /// 开库、调模型之前的全部准备（纯文件面）：provider/model 成对、采样数、
    /// 基础词表、档案行抽取——任一处不合法都在这里报错，不花模型调用再发现。
    fn plan(&self) -> Result<StagedReplayPlan> {
        if self.provider.is_some() != self.model.is_some() {
            anyhow::bail!("--provider and --model must be provided together");
        }
        if self.runs == 0 {
            anyhow::bail!("--runs must be at least 1（零采样没有读数可言）");
        }
        if self.rows.is_empty() {
            anyhow::bail!("--rows 没有选中任何行（--rows 是 0 基行号）");
        }
        // 基础词表（回放缝同源：`replay_concept_review` 的 grounded_words 面）。
        let base = nomifun_learning::lexicon::parse_base().map_err(anyhow::Error::msg)?;
        let course = nomifun_learning::lexicon::course_lexicon_from_snapshot(None)
            .map_err(anyhow::Error::msg)?;
        let grounded = nomifun_learning::lexicon::grounded_words(&base, &course);
        let archived = load_archive_rows(&self.archive, &self.rows)?;
        let mut rows = Vec::with_capacity(archived.len());
        for entry in archived {
            rows.push(staged_replay_row(entry.row, &entry.user, &grounded)?);
        }
        Ok(StagedReplayPlan {
            runs: self.runs,
            rows,
        })
    }
}

/// 臂标签（读数行 `arm=` 的值，单 token）。
fn staged_replay_arm(freeze_on: bool, whole_blocks: bool) -> String {
    format!(
        "freeze={},blocks={}",
        if freeze_on { "on" } else { "off" },
        if whole_blocks { "whole" } else { "by_nomination" }
    )
}

/// 首行读数（仿 prompt-replay 臂首行）：臂名、行号、采样数、评审通道正式
/// system 提示词读取的全部进程开关取值（sf24 R-d 同款回印面）、模型名。
fn staged_replay_first_line(arm: &str, rows: &[usize], runs: usize, model: &str) -> String {
    let switches = nomifun_learning::RawCallChannel::Review
        .system_switch_envs()
        .iter()
        .map(|env| format!("{env}={}", switch_shown(env)))
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "[staged-replay] arm={arm} rows=[{}] runs={runs} ({switches}) model={model}",
        rows.iter().map(ToString::to_string).collect::<Vec<_>>().join(",")
    )
}

/// 轮 user 的【本轮只索取】段（块清单逐字、编号列表；空块如实写无）。
fn staged_demand_segment(intro: &str, blocks: &[String]) -> String {
    if blocks.is_empty() {
        return format!("\n\n【本轮只索取】\n{intro}\n（本轮无被索取块）");
    }
    let list = blocks
        .iter()
        .enumerate()
        .map(|(index, block)| format!("{}. {block}", index + 1))
        .collect::<Vec<_>>()
        .join("\n");
    format!("\n\n【本轮只索取】\n{intro}\n{list}")
}

/// 重试反馈段（照生产 feedback 文本形态：`\n\n【上一轮评审结论不可用——
/// {face_note}，恰一次带死因重试】\n{死因}\n{纪律}`，`concept_review` 重试段
/// 的分形；纪律句按分块契约收窄——其余块保持稳定，不整份重发）。
fn staged_retry_section(face_note: &str, deaths: &[String], discipline: &str) -> String {
    format!(
        "\n\n【上一轮评审结论不可用——{face_note}，恰一次带死因重试】\n{}\n{discipline}",
        deaths.join("\n")
    )
}

const STAGED_TABLE_RETRY_DISCIPLINE: &str = "【重试纪律】逐条修正被点名的挂号表行（缺行补行、错出处改出处）；其余块的行保持稳定，重新输出被索取块的挂号表 JSON。";
const STAGED_FRAGMENTS_RETRY_DISCIPLINE: &str = "【重试纪律】逐条补齐被点名的片段处置（判名词的配 problems 指名）；其余片段的裁决保持稳定，重新输出被索取块的裁决 JSON。";

/// 一次分块调用（回放缝原样）：SampleMarker 包一层（每次调用独立采样标记，
/// 防服务端缓存回放）+ `replay_raw_call` 恰一次。游标逐调用独立定位到档案
/// 当前末尾（回放臂同款——只数本次调用自己的新增行）。
async fn staged_call_once(
    completer: &std::sync::Arc<dyn nomifun_learning::LearningCompleter>,
    sample_id: u32,
    model_override: Option<(&nomifun_common::ProviderId, &str)>,
    system_override: Option<&str>,
    user: &str,
    usage_log: Option<&Path>,
) -> (Result<String, nomifun_common::AppError>, StagedCallStat) {
    let marked: std::sync::Arc<dyn nomifun_learning::LearningCompleter> =
        std::sync::Arc::new(SampleMarker::new(completer.clone(), sample_id));
    let mut cursor = usage_log.map_or(0, archive_cursor_at_end);
    let started = std::time::Instant::now();
    let result = nomifun_learning::replay_raw_call(
        marked.as_ref(),
        model_override,
        nomifun_learning::RawCallChannel::Review,
        system_override,
        user,
    )
    .await;
    let stat = StagedCallStat {
        ok: result.is_ok(),
        elapsed_ms: started.elapsed().as_millis(),
        tokens: call_tokens_since(usage_log, &mut cursor),
    };
    (result, stat)
}

/// 一次分块采样的读数（rs10 R-c 编排的返回面；行文本在函数内直印）。
#[derive(Debug, Clone)]
struct StagedSampleReadout {
    row: usize,
    run: usize,
    /// 聚合轮拿到评审结论（verdict ∈ {pass, reject} 且过形状核）。
    concluded: bool,
    /// 聚合轮 verdict 读数词（pass|reject|NONJSON|absent——调用失败）。
    verdict_word: String,
    /// 聚合轮 verdict == reject（LEAK staged 命中）。
    staged_reject: bool,
    /// 单回合基线 verdict == reject（LEAK single 命中）。
    single_reject: bool,
    /// 单回合基线回包的挂号表（守恒率 S 的数据面；回包不可解析 = 不进表）。
    single_table: Option<Vec<ProvenanceTuple>>,
    /// 挂号表轮完成后的冻结行 F（四元组）。
    frozen: Vec<ProvenanceTuple>,
    /// 重试发生时刻已冻结的行（V_retry 的分母面；无重试 = 空 → 比率 0）。
    frozen_at_retry: Vec<ProvenanceTuple>,
    /// 挂号表轮重试回包的表（V_retry 的对照面）。
    retry_table: Vec<ProvenanceTuple>,
    /// 聚合轮回包的表（V_frozen 的对照面；模型不带表 = 空 → 比率 0——
    /// 「不重输出完整表」正是分轮 system 的设计目标，0 = 冻结未被绕过）。
    verdict_table: Vec<ProvenanceTuple>,
    calls: usize,
    elapsed_ms: u128,
    tokens: CallTokens,
}

/// 一次分块采样的可变编排状态（rs10 R-c）：单发 / A / B 各轮的读数与冻结
/// 面累积于此，聚合轮收尾（[`finish_staged_sample`]）整体接管。
struct StagedSampleState {
    header: String,
    single_table: Option<Vec<ProvenanceTuple>>,
    single_reject: bool,
    a_stat: StagedStageStat,
    b_stat: StagedStageStat,
    frozen_values: Vec<serde_json::Value>,
    frozen_at_retry: Vec<ProvenanceTuple>,
    retry_table: Vec<ProvenanceTuple>,
    fragment_values: Vec<serde_json::Value>,
    problem_values: Vec<serde_json::Value>,
    unhandled_terms: Vec<String>,
    a_deaths: Vec<String>,
    b_deaths: Vec<String>,
    /// 已发出的调用数（聚合轮的采样标记序号接续其后）。
    call_seq: u32,
}

/// 解析单回合基线回包：返回 `(verdict_word, single_table)`。
/// `verdict_word` ∈ `pass | reject | NONJSON | absent`：`NONJSON` 仅限 JSON
/// 解析失败；调用失败（无回包）或合法 JSON 缺有效 `verdict` 字段报
/// `absent`；合法 JSON 即使缺 `term_provenance` 也按 `verdict` 字段如实分类。
fn parse_single_reply(reply: Option<&str>) -> (&'static str, Option<Vec<ProvenanceTuple>>) {
    let Some(reply) = reply else {
        return ("absent", None);
    };
    let Some(value) = parse_reply_value(reply) else {
        return ("NONJSON", None);
    };
    let verdict = match value.get("verdict").and_then(|v| v.as_str()) {
        Some("pass") => "pass",
        Some("reject") => "reject",
        _ => "absent",
    };
    let table = value
        .get("term_provenance")
        .and_then(|v| v.as_array())
        .map(|rows| provenance_tuples(rows));
    (verdict, table)
}

/// 一次采样的完整编排（rs10 R-c）：单回合基线 1 发 + 挂号表轮（每块恰一次
/// 带死因重试）+ 碎片裁决轮（同）+ 聚合轮。每轮一行读数 + TOTAL 行。传输
/// 失败不占契约重试额度（u02 分账同律）：没收到回包的轮块如实记缺回包，
/// 不重发。
async fn run_staged_sample(
    completer: std::sync::Arc<dyn nomifun_learning::LearningCompleter>,
    model_override: Option<(&nomifun_common::ProviderId, &str)>,
    usage_log: Option<&Path>,
    arm: &str,
    row: &StagedReplayRow,
    freeze_on: bool,
    whole_blocks: bool,
    sample_base: u32,
    run_index: usize,
    runs: usize,
) -> StagedSampleReadout {
    let header =
        format!("[staged-replay] arm={arm} archive_row={} run {run_index}/{runs}", row.row);
    let mut call_seq = 0u32;

    // ── 单回合基线（R-d 的 S 面 + R-e 的 LEAK single 面）：现行
    // concept_review_system()（进程开关）单发，system 不给覆盖。
    let mut single_stat = StagedStageStat::default();
    call_seq += 1;
    let (single_result, stat) = staged_call_once(
        &completer,
        sample_base * 1000 + call_seq,
        model_override,
        None,
        &row.user,
        usage_log,
    )
    .await;
    single_stat.record(&stat);
    let (single_verdict, single_table) = parse_single_reply(single_result.as_deref().ok());
    let single_reject = single_verdict == "reject";
    println!(
        "{}",
        staged_stage_line(
            &header,
            "SINGLE",
            &single_stat,
            &format!(
                "rows_in={} verdict={single_verdict}",
                single_table.as_ref().map_or(0, Vec::len),
            ),
        )
    );

    // ── 轮 A（挂号表）：whole = 整表一轮；by_nomination = 每条提名一轮。每
    // 块恰一次带死因重试；freeze=on 重发只带 violations 块，freeze=off 重发
    // 全部块（对照臂：不冻结）。提名为空 = 零调用（表轮空转）。
    // 冻结面两律：①只有本调用**索取块**内的行进冻结账（模型自行重吐的其它
    // 块行——尤其重发轮里已冻结块的新副本——不进账，冻结事实不被重发内容
    // 替换）；②冻结账按四元组键去重（同键行只留首发那份）。
    let mut a_stat = StagedStageStat::default();
    let mut frozen_values: Vec<serde_json::Value> = Vec::new();
    let mut frozen_keys: std::collections::HashSet<ProvenanceTuple> =
        std::collections::HashSet::new();
    let mut frozen_at_retry: Vec<ProvenanceTuple> = Vec::new();
    let mut retry_table: Vec<ProvenanceTuple> = Vec::new();
    let mut a_rows_in = 0usize;
    let mut a_rows_ok = 0usize;
    let mut a_rows_viol = 0usize;
    let mut a_deaths: Vec<String> = Vec::new();
    let blocks_per_call: Vec<Vec<String>> = if whole_blocks {
        if row.nominations.is_empty() {
            Vec::new()
        } else {
            vec![row.nominations.clone()]
        }
    } else {
        row.nominations.iter().map(|name| vec![name.clone()]).collect()
    };
    for blocks in &blocks_per_call {
        let demanded = demanded_blocks(blocks);
        let blocks_strs: Vec<&str> = blocks.iter().map(String::as_str).collect();
        let system = nomifun_learning::staged_review_system(
            nomifun_learning::StagedReviewStage::Table,
            &blocks_strs,
        );
        let mut user = row.user.clone();
        user.push_str(&staged_demand_segment(
            "本轮只核对以下提名块的挂号表行，其余块本轮不审：",
            blocks,
        ));
        call_seq += 1;
        let (result, stat) = staged_call_once(
            &completer,
            sample_base * 1000 + call_seq,
            model_override,
            Some(&system),
            &user,
            usage_log,
        )
        .await;
        a_stat.record(&stat);
        // 传输失败不占契约重试额度（u02 分账同律）——本块如实记缺回包，不重发。
        let Ok(reply) = result else {
            continue;
        };
        a_rows_in += reply_array_values(&reply, "term_provenance").len();
        // 块作用域核对：批提名与回包行都收窄到索取块（见 scoped_batch_json /
        // scoped_rows_json 的注释）。
        let check = nomifun_learning::provenance_table_check(
            &scoped_batch_json(&row.batch_json, &demanded),
            &row.known,
            &scoped_rows_json(&reply, &demanded),
        );
        if check.violations.is_empty() {
            let values = reply_array_values(&reply, "term_provenance");
            let newly = freeze_accepted_rows(&values, &check.accepted, &demanded, &frozen_keys);
            a_rows_ok += newly.len();
            for value in newly {
                if let Some(key) = tuple_of(&value) {
                    frozen_keys.insert(key);
                }
                frozen_values.push(value);
            }
            continue;
        }
        a_rows_viol += check.violations.len();
        a_deaths.extend(check.violations.iter().cloned());
        // 恰一次带死因重试：冻结此刻已有的行；重发只带 violations 块
        // （freeze=off = 全部块）。V_retry 的分母 = 此刻的冻结行。
        frozen_at_retry = provenance_tuples(&frozen_values);
        let retry_blocks = if freeze_on { blocks.clone() } else { row.nominations.clone() };
        let retry_demanded = demanded_blocks(&retry_blocks);
        let retry_strs: Vec<&str> = retry_blocks.iter().map(String::as_str).collect();
        let system_retry = nomifun_learning::staged_review_system(
            nomifun_learning::StagedReviewStage::Table,
            &retry_strs,
        );
        let mut user_retry = row.user.clone();
        user_retry.push_str(&staged_demand_segment(
            "本轮只核对以下提名块的挂号表行，其余块本轮不审：",
            &retry_blocks,
        ));
        user_retry.push_str(&staged_retry_section(
            "挂号表机械校验未过",
            &check.violations,
            STAGED_TABLE_RETRY_DISCIPLINE,
        ));
        call_seq += 1;
        let (result_retry, stat_retry) = staged_call_once(
            &completer,
            sample_base * 1000 + call_seq,
            model_override,
            Some(&system_retry),
            &user_retry,
            usage_log,
        )
        .await;
        a_stat.record(&stat_retry);
        let Ok(reply_retry) = result_retry else {
            continue;
        };
        retry_table = provenance_tuples(&reply_array_values(&reply_retry, "term_provenance"));
        let check_retry = nomifun_learning::provenance_table_check(
            &scoped_batch_json(&row.batch_json, &retry_demanded),
            &row.known,
            &scoped_rows_json(&reply_retry, &retry_demanded),
        );
        if check_retry.violations.is_empty() {
            let values = reply_array_values(&reply_retry, "term_provenance");
            let newly =
                freeze_accepted_rows(&values, &check_retry.accepted, &retry_demanded, &frozen_keys);
            a_rows_ok += newly.len();
            for value in newly {
                if let Some(key) = tuple_of(&value) {
                    frozen_keys.insert(key);
                }
                frozen_values.push(value);
            }
        } else {
            a_rows_viol += check_retry.violations.len();
            a_deaths.extend(check_retry.violations.iter().cloned());
        }
    }
    println!(
        "{}",
        staged_stage_line(
            &header,
            "A",
            &a_stat,
            &format!("rows_in={a_rows_in} rows_ok={a_rows_ok} rows_viol={a_rows_viol}"),
        )
    );

    // ── 轮 B（碎片）：一轮全清单（碎片不按提名分块）；恰一次带死因重试。
    // 点名清单为空（碎片面关闭时录制的行）= 碎片轮空转，零调用。
    let mut b_stat = StagedStageStat::default();
    let mut b_rows_in = 0usize;
    let mut b_rows_ok = 0usize;
    let mut b_rows_unhandled = 0usize;
    let mut b_rows_viol = 0usize;
    let mut b_deaths: Vec<String> = Vec::new();
    let mut fragment_values: Vec<serde_json::Value> = Vec::new();
    let mut problem_values: Vec<serde_json::Value> = Vec::new();
    let mut unhandled_terms: Vec<String> = Vec::new();
    'stage_b: {
        if row.naming_terms.is_empty() {
            break 'stage_b;
        }
        let naming_strs: Vec<&str> = row.naming_terms.iter().map(String::as_str).collect();
        let system = nomifun_learning::staged_review_system(
            nomifun_learning::StagedReviewStage::Fragments,
            &naming_strs,
        );
        let demand_intro = "本轮只裁决以下点名片段，其余片段本轮不审：";
        let mut user = row.user.clone();
        user.push_str(&staged_demand_segment(demand_intro, &row.naming_terms));
        call_seq += 1;
        let (result, stat) = staged_call_once(
            &completer,
            sample_base * 1000 + call_seq,
            model_override,
            Some(&system),
            &user,
            usage_log,
        )
        .await;
        b_stat.record(&stat);
        let Ok(reply) = result else {
            // 传输失败不占契约重试额度；死因如实进聚合轮的未核定块。
            b_rows_viol += 1;
            b_deaths.push("碎片裁决不可用:评审调用失败（传输，无回包）".into());
            break 'stage_b;
        };
        let check = nomifun_learning::fragments_check(&row.naming_json, &reply, &row.batch_json);
        b_rows_in = reply_array_values(&reply, "fragments").len();
        if check.violations.is_empty() {
            fragment_values = reply_array_values(&reply, "fragments");
            problem_values = reply_problems_values(&reply);
            b_rows_ok = check.accepted.len();
            unhandled_terms = check.unhandled.clone();
            b_rows_unhandled = check.unhandled.len();
            break 'stage_b;
        }
        b_rows_viol += check.violations.len();
        b_deaths.extend(check.violations.iter().cloned());
        // 恰一次带死因重试（照生产碎片 face 文本形态；块清单两臂同形——
        // 冻结不作用于碎片轮）。
        let system_retry = nomifun_learning::staged_review_system(
            nomifun_learning::StagedReviewStage::Fragments,
            &naming_strs,
        );
        let mut user_retry = row.user.clone();
        user_retry.push_str(&staged_demand_segment(demand_intro, &row.naming_terms));
        user_retry.push_str(&staged_retry_section(
            "碎片裁决机械校验未过",
            &check.violations,
            STAGED_FRAGMENTS_RETRY_DISCIPLINE,
        ));
        call_seq += 1;
        let (result_retry, stat_retry) = staged_call_once(
            &completer,
            sample_base * 1000 + call_seq,
            model_override,
            Some(&system_retry),
            &user_retry,
            usage_log,
        )
        .await;
        b_stat.record(&stat_retry);
        let Ok(reply_retry) = result_retry else {
            b_rows_viol += 1;
            b_deaths.push("碎片裁决不可用:评审调用失败（传输，无回包）".into());
            break 'stage_b;
        };
        let check_retry =
            nomifun_learning::fragments_check(&row.naming_json, &reply_retry, &row.batch_json);
        if check_retry.violations.is_empty() {
            fragment_values = reply_array_values(&reply_retry, "fragments");
            problem_values = reply_problems_values(&reply_retry);
            b_rows_ok += check_retry.accepted.len();
            unhandled_terms = check_retry.unhandled.clone();
            b_rows_unhandled += check_retry.unhandled.len();
        } else {
            b_rows_viol += check_retry.violations.len();
            b_deaths.extend(check_retry.violations.iter().cloned());
        }
    }
    println!(
        "{}",
        staged_stage_line(
            &header,
            "B",
            &b_stat,
            &format!("rows_in={b_rows_in} rows_ok={b_rows_ok} rows_unhandled={b_rows_unhandled} rows_viol={b_rows_viol}"),
        )
    );

    let state = StagedSampleState {
        header,
        single_table,
        single_reject,
        a_stat,
        b_stat,
        frozen_values,
        frozen_at_retry,
        retry_table,
        fragment_values,
        problem_values,
        unhandled_terms,
        a_deaths,
        b_deaths,
        call_seq,
    };
    finish_staged_sample(
        state,
        row,
        freeze_on,
        run_index,
        sample_base,
        completer.clone(),
        model_override,
        usage_log,
    )
    .await
}

/// 碎片轮回包的 problems 数组（【已核定碎片裁决】块的指名面；缺席 = 空）。
fn reply_problems_values(reply: &str) -> Vec<serde_json::Value> {
    match parse_reply_value(reply) {
        Some(serde_json::Value::Object(map)) => match map.get("problems") {
            Some(serde_json::Value::Array(array)) => array.clone(),
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// 轮 C（聚合）+ 读数行收尾（单发 / A / B 已打印；本函数发聚合调用、打印
/// stage=C 与 TOTAL 行、返回采样读数）。
async fn finish_staged_sample(
    state: StagedSampleState,
    row: &StagedReplayRow,
    freeze_on: bool,
    run_index: usize,
    sample_base: u32,
    completer: std::sync::Arc<dyn nomifun_learning::LearningCompleter>,
    model_override: Option<(&nomifun_common::ProviderId, &str)>,
    usage_log: Option<&Path>,
) -> StagedSampleReadout {
    let StagedSampleState {
        header,
        single_table,
        single_reject,
        a_stat,
        b_stat,
        frozen_values,
        frozen_at_retry,
        retry_table,
        fragment_values,
        problem_values,
        unhandled_terms,
        a_deaths,
        b_deaths,
        call_seq,
    } = state;
    // ── 轮 C（聚合）：system_C = staged_review_system(Verdict, [])；user_C =
    // u0 +【已核定挂号表】冻结行逐字 +【已核定碎片裁决】+【未核定块】
    // （violations 与未处置片段如实附上，不洗）。未核定块两臂都带；两臂差异
    // 仅在已核定回灌（freeze=off 不附【已核定挂号表】与【已核定碎片裁决】）。
    let system_c =
        nomifun_learning::staged_review_system(nomifun_learning::StagedReviewStage::Verdict, &[]);
    let mut user_c = row.user.clone();
    if freeze_on && !frozen_values.is_empty() {
        user_c.push_str(&format!(
            "\n\n【已核定挂号表（机器逐字核过；不得改写、不得洗成常识）】\n{}",
            serde_json::to_string(&frozen_values).unwrap_or_default()
        ));
    }
    if freeze_on && (!fragment_values.is_empty() || !problem_values.is_empty()) {
        user_c.push_str(&format!(
            "\n\n【已核定碎片裁决（机器逐字核过；不得改写）】\n{}",
            serde_json::to_string(&serde_json::json!({
                "fragments": fragment_values,
                "problems": problem_values,
            }))
            .unwrap_or_default()
        ));
    }
    let mut notes: Vec<String> = Vec::new();
    for death in &a_deaths {
        notes.push(format!("- 挂号表死因：{death}"));
    }
    for death in &b_deaths {
        notes.push(format!("- 碎片死因：{death}"));
    }
    for term in &unhandled_terms {
        notes.push(format!("- 未处置片段：{term}"));
    }
    if !notes.is_empty() {
        user_c.push_str(&format!(
            "\n\n【未核定块（机械核未过或未处置，如实附上）】\n{}",
            notes.join("\n")
        ));
    }
    let mut c_stat = StagedStageStat::default();
    let (result_c, stat_c) = staged_call_once(
        &completer,
        sample_base * 1000 + call_seq + 1,
        model_override,
        Some(&system_c),
        &user_c,
        usage_log,
    )
    .await;
    c_stat.record(&stat_c);
    let mut verdict_word = "absent".to_owned();
    let mut problems = 0usize;
    let mut reuse = 0usize;
    let mut findings = 0usize;
    let mut verdict_table: Vec<ProvenanceTuple> = Vec::new();
    if let Ok(reply_c) = result_c {
        verdict_word = "NONJSON".to_owned();
        if let Some(value) = parse_reply_value(&reply_c) {
            let red_violations = nomifun_learning::validate_review(&value)
                .into_iter()
                .filter(|violation| !violation.warning)
                .count();
            if red_violations == 0
                && let Some(word) = value.get("verdict").and_then(|v| v.as_str())
                && matches!(word, "pass" | "reject")
            {
                verdict_word = word.to_owned();
            }
            problems = value.get("problems").and_then(|v| v.as_array()).map_or(0, Vec::len);
            reuse = value.get("reuse").and_then(|v| v.as_array()).map_or(0, Vec::len);
            findings = value.get("findings").and_then(|v| v.as_array()).map_or(0, Vec::len);
            if let Some(rows) = value.get("term_provenance").and_then(|v| v.as_array()) {
                verdict_table = provenance_tuples(rows);
            }
        }
    }
    println!(
        "{}",
        staged_stage_line(
            &header,
            "C",
            &c_stat,
            &format!("verdict={verdict_word} problems={problems} reuse={reuse} findings={findings}"),
        )
    );
    // TOTAL（rs10 R-c）：只含分块臂（A/B/C 及其重试）；单回合基线已单列
    // stage=SINGLE 行，不计入 TOTAL。cache_ratio = in_cached/in。
    let mut total_tokens = a_stat.tokens;
    total_tokens.merge(&b_stat.tokens);
    total_tokens.merge(&c_stat.tokens);
    let total_calls = a_stat.calls + b_stat.calls + c_stat.calls;
    let total_elapsed = a_stat.elapsed_ms + b_stat.elapsed_ms + c_stat.elapsed_ms;
    println!(
        "{}",
        staged_total_line(&header, total_calls, total_elapsed, &total_tokens)
    );
    let concluded = verdict_word == "pass" || verdict_word == "reject";
    let staged_reject = verdict_word == "reject";
    StagedSampleReadout {
        row: row.row,
        run: run_index,
        concluded,
        verdict_word,
        staged_reject,
        single_reject,
        single_table,
        frozen: provenance_tuples(&frozen_values),
        frozen_at_retry,
        retry_table,
        verdict_table,
        calls: total_calls,
        elapsed_ms: total_elapsed,
        tokens: total_tokens,
    }
}

/// 分块探针的采样循环（rs10 R-c）：逐行 × 逐采样各一个轮组读数块；行尾各一
/// 行 CONSERVATION（R-d）与 LEAK（R-e）。
async fn run_staged_replay_rows(
    completer: std::sync::Arc<dyn nomifun_learning::LearningCompleter>,
    model_override: Option<(&nomifun_common::ProviderId, &str)>,
    usage_log: Option<&Path>,
    plan: &StagedReplayPlan,
    freeze_on: bool,
    whole_blocks: bool,
    arm: &str,
) -> Vec<StagedSampleReadout> {
    let runs = plan.runs;
    let mut readouts = Vec::new();
    for (position, row) in plan.rows.iter().enumerate() {
        let mut row_readouts = Vec::with_capacity(runs);
        for run in 0..runs {
            // 采样标记基数（行序 × 每行采样数 + 采样序）；同一采样里的每次调
            // 用再乘 1000 加调用序——整次运行内每次请求互不相同。
            let sample_base = (position * runs + run) as u32;
            let readout = run_staged_sample(
                completer.clone(),
                model_override,
                usage_log,
                arm,
                row,
                freeze_on,
                whole_blocks,
                sample_base,
                run + 1,
                runs,
            )
            .await;
            row_readouts.push(readout);
        }
        // 行级守恒率（R-d）：single = 单回合基线两两一致率；frozen = 冻结行
        // 在聚合轮回包里的改写率（逐采样取均值）；retry = 重试时刻冻结行在
        // 重试回包里的改写率（无重试的采样比率恒 0）。
        let single_tables: Vec<Vec<ProvenanceTuple>> = row_readouts
            .iter()
            .filter_map(|readout| readout.single_table.clone())
            .collect();
        let single = conservation_single(&single_tables);
        let frozen = mean_ratio(
            row_readouts
                .iter()
                .map(|readout| frozen_rewrite_ratio(&readout.frozen, &readout.verdict_table)),
        );
        let retry = mean_ratio(
            row_readouts
                .iter()
                .map(|readout| frozen_rewrite_ratio(&readout.frozen_at_retry, &readout.retry_table)),
        );
        let single_rejects = row_readouts.iter().filter(|readout| readout.single_reject).count();
        let staged_rejects = row_readouts.iter().filter(|readout| readout.staged_reject).count();
        println!("{}", staged_conservation_line(arm, row.row, single, frozen, retry));
        println!(
            "{}",
            staged_leak_line(arm, row.row, single_rejects, staged_rejects, runs)
        );
        readouts.extend(row_readouts);
    }
    readouts
}

/// EXIT（沿回放臂「全灭才 2」）：只要有一个采样的聚合轮拿到评审结论就成功。
fn staged_replay_exit_code(readouts: &[StagedSampleReadout]) -> ExitCode {
    review_replay_exit_code(!readouts.iter().any(|readout| readout.concluded))}

/// `learning-smoke staged-replay`（rs10 分块冻结探针）。参数校验与抽取全部在
/// 开库、调模型之前；接线同回放臂（临时库 / --db + Archiving 挂载——原始回
/// 包照常落 calls.jsonl）。EXIT 沿「全灭才 2」。
async fn run_staged_replay(cli: &Cli, args: StagedReplayArgs) -> Result<ExitCode> {
    let plan = args.plan()?;
    let (wiring, archiving, live) =
        wire(cli, args.db.as_deref(), args.provider.as_deref(), args.model.as_deref(), true)
            .await?;
    let model_override = args
        .provider
        .as_deref()
        .zip(args.model.as_deref())
        .map(|(provider, model)| {
            (
                nomifun_common::ProviderId::parse(provider).expect("provider id"),
                model.to_owned(),
            )
        });
    let pipeline: std::sync::Arc<dyn nomifun_learning::LearningCompleter> = archiving
        .clone()
        .map(|archiving| archiving as std::sync::Arc<dyn nomifun_learning::LearningCompleter>)
        .unwrap_or_else(|| live.clone());
    let usage_log = archiving
        .as_ref()
        .map(|archiving| archiving.run_dir().join("calls.jsonl"));
    // 读数行的模型名（prompt-replay 臂同款）：显式给的照写；没给按同一解析
    // 取缺省模型名，解不出如实写 unresolved。
    let model_shown = match args.model.as_deref() {
        Some(model) => model.to_owned(),
        None => nomifun_ai_agent::resolve_default_model(
            &(Arc::new(SqliteProviderRepository::new(wiring.pool.clone()))
                as Arc<dyn nomifun_db::IProviderRepository>),
            &(Arc::new(SqliteProviderModelRepository::new(wiring.pool.clone()))
                as Arc<dyn nomifun_db::IProviderModelRepository>),
        )
        .await
        .map(|(_, model)| model)
        .unwrap_or_else(|| "unresolved".to_owned()),
    };
    let arm = staged_replay_arm(args.freeze_on, args.whole_table_blocks);
    println!("{}", staged_replay_first_line(&arm, &args.rows, args.runs, &model_shown));
    let readouts = run_staged_replay_rows(
        pipeline,
        model_override
            .as_ref()
            .map(|(provider, model)| (provider, model.as_str())),
        usage_log.as_deref(),
        &plan,
        args.freeze_on,
        args.whole_table_blocks,
        &arm,
    )
    .await;
    let exit = staged_replay_exit_code(&readouts);
    if exit != ExitCode::SUCCESS {
        eprintln!(
            "staged-replay: arm={arm} 全部采样的聚合轮都没有评审结论（verdict 0/{}）\
             ——凭据 / 模型可用性先查；逐轮读数见上行",
            readouts.len()
        );
        return Ok(exit);
    }
    let concluded = readouts.iter().filter(|readout| readout.concluded).count();
    println!(
        "OK staged-replay arm={arm} rows={} runs={} samples={} concluded={concluded}/{}",
        plan.rows.len(),
        args.runs,
        readouts.len(),
        readouts.len()
    );
    Ok(exit)
}

// ── la1：同上下文评审循环探针 `learning-smoke loop-replay` ──────────────────
//
// 单回合基线（rs10 口径）× 循环臂：模型经 draft 工具操作一台内存评审草稿
// （nomifun-learning 的 review_draft 内核），每 op 机械核、finish 门整份审计
// （含缺失×pass）。编排落在本臂：单发走 ArchivingCompleter 管线（rs10 同
// 缝），循环走 nomifun-ai-agent 的 `replay_review_loop_with_raw_user`（档案
// user 原样重发 + provider 直驱手工穿线），LlmProvider 经
// [`nomifun_ai_agent::learning_review_loop::LoopReplayProbeProvider`] 装饰
// ——逐轮采样标记（rs10 防缓存回放纪律）+ 逐轮回包落同一 calls.jsonl。
// 读数：每采样一行 + TOTAL、行尾 CONSERVATION（守恒率）/ LEAK（打回命中率）。
// 生产评审路径零改动。

/// `loop-replay` 的参数（cli.rs 解析结果的转储）。
#[derive(Debug, Clone)]
struct LoopReplayArgs {
    archive: PathBuf,
    rows: Vec<usize>,
    runs: usize,
    max_turns: u32,
    db: Option<PathBuf>,
    provider: Option<String>,
    model: Option<String>,
}

/// 一次循环探针的发问计划（参数校验与抽取全部落定——开库之前）。行形状与
/// staged 臂同源（[`staged_replay_row`]：批 JSON + 点名清单 + 已知面）。
struct LoopReplayPlan {
    runs: usize,
    max_turns: u32,
    rows: Vec<StagedReplayRow>,
    /// 预解析的批（循环臂的机械核输入面；抽取期已验形状）。
    batches: Vec<nomifun_learning::ProposedBatch>,
}

impl LoopReplayArgs {
    /// 开库、调模型之前的全部准备（纯文件面；staged 臂 plan 同律）。
    fn plan(&self) -> Result<LoopReplayPlan> {
        if self.provider.is_some() != self.model.is_some() {
            anyhow::bail!("--provider and --model must be provided together");
        }
        if self.runs == 0 {
            anyhow::bail!("--runs must be at least 1（零采样没有读数可言）");
        }
        if self.rows.is_empty() {
            anyhow::bail!("--rows 没有选中任何行（--rows 是 0 基行号）");
        }
        let base = nomifun_learning::lexicon::parse_base().map_err(anyhow::Error::msg)?;
        let course = nomifun_learning::lexicon::course_lexicon_from_snapshot(None)
            .map_err(anyhow::Error::msg)?;
        let grounded = nomifun_learning::lexicon::grounded_words(&base, &course);
        let archived = load_archive_rows(&self.archive, &self.rows)?;
        let mut rows = Vec::with_capacity(archived.len());
        let mut batches = Vec::with_capacity(archived.len());
        for entry in archived {
            let row = staged_replay_row(entry.row, &entry.user, &grounded)?;
            let batch = serde_json::from_str::<nomifun_learning::ProposedBatch>(&row.batch_json)
                .with_context(|| format!("档案第 {} 行的【待审批次】JSON 不是合法生长批", row.row))?;
            rows.push(row);
            batches.push(batch);
        }
        Ok(LoopReplayPlan { runs: self.runs, max_turns: self.max_turns, rows, batches })
    }
}

/// 首行读数（staged 臂同款）：臂名、行号、采样数、轮预算、评审通道正式
/// system 提示词读取的全部进程开关取值（sf24 R-d 同款回印面）、模型名。
fn loop_replay_first_line(rows: &[usize], runs: usize, max_turns: u32, model: &str) -> String {
    let switches = nomifun_learning::RawCallChannel::Review
        .system_switch_envs()
        .iter()
        .map(|env| format!("{env}={}", switch_shown(env)))
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "[loop-replay] arm=loop rows=[{}] runs={runs} max_turns={max_turns} ({switches}) model={model}",
        rows.iter().map(ToString::to_string).collect::<Vec<_>>().join(",")
    )
}

/// 一行采样读数（la1 票面形状单源——打印与测试断言共用）：
/// `[loop-replay] arm=loop rows=[N] run i/K: turns=… calls_ok=x/y elapsed_ms=…
/// in=… out=… reasoning=… verdict=… problems=… versions=…`。
#[allow(clippy::too_many_arguments)]
fn loop_sample_line(
    row: usize,
    run: usize,
    runs: usize,
    readout: &nomifun_ai_agent::learning_review_loop::LoopReplayReadout,
) -> String {
    let calls_ok = readout.turns.iter().filter(|turn| turn.op_ok).count();
    format!(
        "[loop-replay] arm=loop rows=[{row}] run {run}/{runs}: turns={} calls_ok={calls_ok}/{} \
         elapsed_ms={} in={} out={} reasoning={} verdict={} problems={} versions={}",
        readout.turns.len(),
        readout.total.calls,
        readout.total.elapsed_ms,
        readout.total.input_tokens,
        readout.total.output_tokens,
        readout.total.reasoning_tokens,
        if readout.final_verdict.is_empty() { "absent" } else { &readout.final_verdict },
        readout
            .final_draft
            .as_ref()
            .map_or("absent".to_owned(), |draft| draft.problems.len().to_string()),
        readout.final_version,
    )
}

/// TOTAL 行（la1 票面）：循环臂逐采样合计；`last_turn_in` = 末轮输入 tokens
/// （同上下文累积观测项，map §四.3）。
fn loop_total_line(
    readout: &nomifun_ai_agent::learning_review_loop::LoopReplayReadout,
) -> String {
    format!(
        "[loop-replay] TOTAL calls={} elapsed_ms={} reasoning={} last_turn_in={}",
        readout.total.calls,
        readout.total.elapsed_ms,
        readout.total.reasoning_tokens,
        readout.total.last_turn_in,
    )
}

/// CONSERVATION 行（la1 票面 + archive_row 行标）：single = 单回合基线两两
/// 一致率（rs10 同款口径）；draft = 循环臂守恒改写率（草稿内核结构性期望 0
/// ——已核行不回模型手里；accepted=0 时如实 absent）。
fn loop_conservation_line(row: usize, single: Option<f64>, draft: Option<f64>) -> String {
    format!(
        "[loop-replay] CONSERVATION archive_row={row} single={} draft={}",
        ratio_shown(single),
        ratio_shown(draft),
    )
}

/// LEAK 行（la1 票面 + archive_row 行标）：单回合臂 vs 循环臂的打回命中率
/// （循环臂只计过门结论——degraded 收尾的 verdict 词不算命中）。
fn loop_leak_line(row: usize, single_hits: usize, loop_hits: usize, runs: usize) -> String {
    format!("[loop-replay] LEAK archive_row={row} single={single_hits}/{runs} loop={loop_hits}/{runs}")
}

/// 一次循环采样的读数（编排的返回面；行文本在函数内直印）。
#[derive(Debug, Clone)]
struct LoopSampleReadout {
    row: usize,
    run: usize,
    /// 循环臂拿到过门结论（finish 门审计通过）。
    concluded: bool,
    /// 过门结论 verdict == reject（LEAK loop 命中）。
    loop_reject: bool,
    /// 单回合基线 verdict == reject（LEAK single 命中）。
    single_reject: bool,
    /// 单回合基线挂号表四元组（CONSERVATION single 面的输入）。
    single_table: Option<Vec<ProvenanceTuple>>,
    /// 单回合基线拿到回包。
    single_ok: bool,
    /// 循环臂守恒改写率（draft=0 期望；accepted=0 = None）。
    draft_rewrite: Option<f64>,
}

/// 单循环采样（la1 R-c）：单回合基线（现行 system 单发）+ 循环臂（draft
/// 工具循环，provider 直驱）。
#[allow(clippy::too_many_arguments)]
async fn run_loop_sample(
    completer: std::sync::Arc<dyn nomifun_learning::LearningCompleter>,
    loop_provider: std::sync::Arc<dyn nomifun_ai_agent::LlmProvider>,
    loop_archive_path: Option<&Path>,
    model_override: Option<(&nomifun_common::ProviderId, &str)>,
    usage_log: Option<&Path>,
    row: &StagedReplayRow,
    batch: &nomifun_learning::ProposedBatch,
    sample_base: u32,
    run: usize,
    runs: usize,
    max_turns: u32,
) -> LoopSampleReadout {
    // ── 单回合基线（CONSERVATION single 面 + LEAK single 面）：现行
    // concept_review_system()（进程开关）单发，rs10 同缝。
    let (single_result, _stat) = staged_call_once(
        &completer,
        sample_base,
        model_override,
        None,
        &row.user,
        usage_log,
    )
    .await;
    let (single_verdict, single_table) = parse_single_reply(single_result.as_deref().ok());

    // ── 循环臂：档案 user 原样重发，draft 工具循环（逐轮采样标记 + 逐轮回
    // 包落观测档案都在 LoopReplayProbeProvider 内；档案句柄每采样新开——
    // File 不 Clone，追加写互不干扰）。
    let loop_archive = loop_archive_path.and_then(|path| {
        std::fs::OpenOptions::new().create(true).append(true).open(path).ok()
    });
    let probe = nomifun_ai_agent::learning_review_loop::LoopReplayProbeProvider::new(
        loop_provider,
        replay_run_prefix(),
        sample_base,
        loop_archive,
    );
    let loop_readout =
        nomifun_ai_agent::learning_review_loop::replay_review_loop_with_raw_user(
            probe.as_ref(),
            model_override,
            batch,
            &row.user,
            &row.known,
            max_turns,
        )
        .await;
    let loop_readout = match loop_readout {
        Ok(readout) => readout,
        Err(error) => {
            println!(
                "{}",
                loop_sample_line(
                    row.row,
                    run,
                    runs,
                    &nomifun_ai_agent::learning_review_loop::LoopReplayReadout::default(),
                )
            );
            eprintln!("[loop-replay] archive_row={} run {run}/{runs}: 循环装配失败：{error}", row.row);
            return LoopSampleReadout {
                row: row.row,
                run,
                concluded: false,
                loop_reject: false,
                single_reject: single_verdict == "reject",
                single_table,
                single_ok: single_result.is_ok(),
                draft_rewrite: None,
            };
        }
    };
    println!("{}", loop_sample_line(row.row, run, runs, &loop_readout));
    println!("{}", loop_total_line(&loop_readout));

    // 守恒改写率（draft 面）：改写次数 / 首次接受键数（0 键 = absent）。
    let (accepted_keys, rewrites) = loop_readout.draft_conservation;
    let draft_rewrite =
        (accepted_keys > 0).then(|| rewrites as f64 / accepted_keys as f64);

    LoopSampleReadout {
        row: row.row,
        run,
        concluded: loop_readout.final_draft.is_some(),
        loop_reject: loop_readout.final_draft.is_some() && loop_readout.final_verdict == "reject",
        single_reject: single_verdict == "reject",
        single_table,
        single_ok: single_result.is_ok(),
        draft_rewrite,
    }
}

/// 循环探针的采样循环（la1 R-c）：逐行 × 逐采样各一个采样读数块；行尾各一
/// 行 CONSERVATION（守恒率）与 LEAK（打回命中率）。
async fn run_loop_replay_rows(
    completer: std::sync::Arc<dyn nomifun_learning::LearningCompleter>,
    loop_provider: std::sync::Arc<dyn nomifun_ai_agent::LlmProvider>,
    loop_archive_path: Option<&Path>,
    model_override: Option<(&nomifun_common::ProviderId, &str)>,
    usage_log: Option<&Path>,
    plan: &LoopReplayPlan,
) -> Vec<LoopSampleReadout> {
    let runs = plan.runs;
    let mut readouts = Vec::new();
    for (position, row) in plan.rows.iter().enumerate() {
        let batch = &plan.batches[position];
        let mut row_readouts = Vec::with_capacity(runs);
        for run in 0..runs {
            // 采样标记基数（行序 × 每行采样数 + 采样序）——单发与循环臂同号
            // （标记面各自独立：单发在 SampleMarker，循环在 ProbeProvider 的
            // 逐轮递增标记）。
            let sample_base = (position * runs + run) as u32;
            let readout = run_loop_sample(
                completer.clone(),
                loop_provider.clone(),
                loop_archive_path,
                model_override,
                usage_log,
                row,
                batch,
                sample_base,
                run + 1,
                runs,
                plan.max_turns,
            )
            .await;
            row_readouts.push(readout);
        }
        // 行级守恒率：single = 单回合基线两两一致率（rs10 口径）；draft =
        // 循环臂守恒改写率逐采样均值（结构性期望 0）。
        let single_tables: Vec<Vec<ProvenanceTuple>> = row_readouts
            .iter()
            .filter_map(|readout| readout.single_table.clone())
            .collect();
        let single = conservation_single(&single_tables);
        let draft = mean_ratio(row_readouts.iter().filter_map(|readout| readout.draft_rewrite));
        let single_rejects = row_readouts.iter().filter(|readout| readout.single_reject).count();
        let loop_rejects = row_readouts.iter().filter(|readout| readout.loop_reject).count();
        println!("{}", loop_conservation_line(row.row, single, (runs > 0).then_some(draft)));
        println!("{}", loop_leak_line(row.row, single_rejects, loop_rejects, runs));
        readouts.extend(row_readouts);
    }
    readouts
}

/// EXIT（沿回放臂「全灭才 2」）：只要有一个循环采样拿到过门结论就成功。
fn loop_replay_exit_code(readouts: &[LoopSampleReadout]) -> ExitCode {
    review_replay_exit_code(!readouts.iter().any(|readout| readout.concluded))
}

/// `learning-smoke loop-replay`（la1 同上下文评审循环探针）。接线同 staged
/// 臂（临时库 / --db + Archiving 挂载——单发基线回包照常落 calls.jsonl）；
/// 循环臂的 LlmProvider 从库行凭据解析（`resolve_loop_provider`），逐轮回包
/// 经 ProbeProvider 落同一 calls.jsonl。EXIT 沿「全灭才 2」。
async fn run_loop_replay(cli: &Cli, args: LoopReplayArgs) -> Result<ExitCode> {
    let plan = args.plan()?;
    let (wiring, archiving, live) =
        wire(cli, args.db.as_deref(), args.provider.as_deref(), args.model.as_deref(), true)
            .await?;
    let model_override = args
        .provider
        .as_deref()
        .zip(args.model.as_deref())
        .map(|(provider, model)| {
            (
                nomifun_common::ProviderId::parse(provider).expect("provider id"),
                model.to_owned(),
            )
        });
    // 循环臂的 LlmProvider：显式 --provider/--model 或缺省模型（与读数行
    // model_shown 同一解析）。解不出 = 报错退出（不静默空跑）。
    let (provider_id, resolved_model) = match (args.provider.as_deref(), args.model.as_deref()) {
        (Some(provider), Some(model)) => (provider.to_owned(), model.to_owned()),
        _ => {
            nomifun_ai_agent::resolve_default_model(
                &wiring.provider_repo,
                &wiring.provider_model_repo,
            )
            .await
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "loop-replay 需要可用的 provider/model：库内没有已启用的缺省模型，\
                     请给 --provider/--model 或先配置凭据"
                )
            })?
        }
    };
    let loop_provider = nomifun_ai_agent::learning_review_loop::resolve_loop_provider(
        &wiring.provider_repo,
        &wiring.provider_model_repo,
        wiring.encryption_key,
        &cli.data_dir,
        &provider_id,
        &resolved_model,
    )
    .await?;
    let usage_log = archiving
        .as_ref()
        .map(|archiving| archiving.run_dir().join("calls.jsonl"));
    // 读数行的模型名（staged 臂同款）：显式给的照写，缺省解析同名落列。
    let model_shown = args.model.clone().unwrap_or(resolved_model);
    println!("{}", loop_replay_first_line(&args.rows, plan.runs, plan.max_turns, &model_shown));
    let readouts = run_loop_replay_rows(
        live,
        loop_provider,
        usage_log.as_deref(),
        model_override
            .as_ref()
            .map(|(provider, model)| (provider, model.as_str())),
        usage_log.as_deref(),
        &plan,
    )
    .await;
    let exit = loop_replay_exit_code(&readouts);
    if exit != ExitCode::SUCCESS {
        eprintln!(
            "loop-replay: arm=loop 全部循环采样都没有过门结论（0/{}）\
             ——凭据 / 模型可用性先查；逐轮读数见上行",
            readouts.len()
        );
        return Ok(exit);
    }
    let concluded = readouts.iter().filter(|readout| readout.concluded).count();
    println!(
        "OK loop-replay arm=loop rows={} runs={} samples={} concluded={concluded}/{}",
        plan.rows.len(),
        plan.runs,
        readouts.len(),
        readouts.len()
    );
    Ok(exit)
}

// ── la2 教练循环探针（coach-loop-replay 臂）────────────────────────────────

/// 一条采样的两臂读数（单发基线 + 循环臂）。
#[derive(Clone)]
struct CoachLoopSampleReadout {
    /// 单发臂：拿到合法批次（parse + 契约核过）= true。
    single_parsed: bool,
    /// pass / reject / unparsed。
    single_verdict: String,
    single_nodes: usize,
    single_errors: usize,
    single_elapsed_ms: u64,
    /// 循环臂：过门（verdict=pass）= true。
    loop_concluded: bool,
    loop_verdict: String,
    loop_turns: usize,
    /// 合法工具指令轮数 / 总轮数。
    loop_calls_ok: usize,
    loop_elapsed_ms: u64,
    loop_input_tokens: u64,
    loop_output_tokens: u64,
    loop_reasoning_tokens: u64,
    loop_usage_absent: bool,
    loop_last_turn_input: Option<u64>,
    loop_versions: u64,
    loop_gate_errors: usize,
    loop_protocol_violations: usize,
}

impl CoachLoopSampleReadout {
    fn concluded(&self) -> bool {
        self.single_parsed || self.loop_concluded
    }
}

/// 循环臂的采样标记（防服务端缓存回放；单发臂经 [`SampleMarker`] 同文，
/// 循环臂落开场 user 末尾——`replay_coach_loop` 的采样标记参数）。
fn coach_loop_marker(run_prefix: &str, sample: u32) -> String {
    format!("\n\n（采样编号 {run_prefix}-{sample}：仅用于区分重复请求，无需处理、不要提及。）")
}

/// 快照库 → 结构门事实（la2 smoke 臂的门事实装配）：已教账 / 登记表活跃
/// 条目 / 课程既有标题，事实口径与生产 `gate_batch` 同源 SQL；缺省零临时库
/// = 空 [`CoachGateFacts`]（纯零基础首批场景）。
async fn coach_loop_gate_facts(pool: &sqlx::SqlitePool) -> Result<CoachGateFacts> {
    // 已教账：全部存活课程的 teaches（canonical@max tier；孤儿课时不算）。
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT reg.canonical, lc.tier FROM learning_lesson_concepts lc \
         JOIN learning_concept_registry reg ON reg.concept_id = lc.concept_id \
         JOIN learning_lessons l ON l.lesson_id = lc.lesson_id \
         JOIN learning_modules m ON m.module_id = l.module_id \
         JOIN learning_courses c ON c.course_id = m.course_id AND c.deleted_at IS NULL \
         WHERE lc.role = 'teaches'",
    )
    .fetch_all(pool)
    .await
    .context("coach-loop facts: taught ledger")?;
    let mut coverage: ConceptCoverage = ConceptCoverage::new();
    for (canonical, tier) in rows {
        let Some(tier) = nomifun_learning::ConceptTier::try_from_str(&tier) else {
            continue;
        };
        let entry = coverage.entry(canonical.trim().to_lowercase()).or_insert(tier);
        if tier > *entry {
            *entry = tier;
        }
    }
    // 登记表活跃条目（deprecated = 0；别名解码与生产 registry_entries 同源
    // ——alias_records 单源，不另抄）。
    let reg_rows: Vec<(String, String, String, String, i64)> = sqlx::query_as(
        "SELECT concept_id, canonical, definition, aliases_json, doc_version \
         FROM learning_concept_registry WHERE deprecated = 0",
    )
    .fetch_all(pool)
    .await
    .context("coach-loop facts: registry")?;
    let registry_entries = reg_rows
        .into_iter()
        .map(|(concept_id, canonical, definition, aliases_json, doc_version)| {
            let records = if doc_version == ALIAS_DOC_VERSION {
                parse_alias_records(&aliases_json)
            } else {
                Vec::new()
            };
            RegistryEntry {
                concept_id,
                canonical,
                definition,
                active_aliases: records
                    .into_iter()
                    .filter(|record| record.status == ALIAS_ACTIVE)
                    .map(|record| record.name)
                    .collect(),
            }
        })
        .collect();
    // 课程既有标题（批内标题与课程内唯一；探针取全部课程并集——比单课程
    // 口径更严，读数面留事实行）。
    let existing_titles: HashSet<String> = sqlx::query_scalar::<_, String>(
        "SELECT lower(l.title) FROM learning_lessons l \
         JOIN learning_modules m ON m.module_id = l.module_id",
    )
    .fetch_all(pool)
    .await
    .context("coach-loop facts: titles")?
    .into_iter()
    .collect();
    Ok(CoachGateFacts {
        coverage,
        existing_titles,
        registry_entries,
    })
}

/// 两臂 × K 次采样（可测体：Scripted 双替身直接注入；CLI 壳只管接线与读数
/// 行打印）。
async fn run_coach_loop_replay_rows(
    pipeline: Arc<dyn LearningCompleter>,
    model_override: Option<(&ProviderId, &str)>,
    loop_provider: Arc<dyn nomifun_ai_agent::coach_loop_replay::LoopLlmProvider>,
    loop_model: &str,
    facts: &CoachGateFacts,
    context: &nomifun_learning::CoachContext,
    runs: usize,
    max_turns: u32,
    run_prefix: &str,
) -> Vec<CoachLoopSampleReadout> {
    let mut readouts = Vec::new();
    for run in 0..runs {
        let sample = run + 1;
        // 单发基线：现行 coach_draft 单发（ArchivingCompleter 挂载照常），
        // 采样标记追加 system 末尾（staged 臂同款防缓存回放）；回包过批草
        // 稿内核 from_batch + finish_audit——两臂同一 finish 门复核。
        let single_started = std::time::Instant::now();
        let single = nomifun_learning::replay_coach_draft_one_shot(
            &SampleMarker::with_run_prefix(pipeline.clone(), run_prefix, sample as u32),
            model_override,
            context,
            "",
        )
        .await;
        let single_elapsed_ms = single_started.elapsed().as_millis() as u64;
        let (single_parsed, single_verdict, single_nodes, single_errors) = match single {
            Ok(batch) => {
                let nodes = batch.nodes.len();
                match nomifun_learning::CoachBatchDraft::from_batch(&batch).finish_audit(facts) {
                    Ok(finalized) => (true, "pass".to_owned(), nodes, 0usize),
                    Err(death) => (
                        true,
                        "reject".to_owned(),
                        nodes,
                        death.lines().filter(|line| line.trim_start().starts_with("- [")).count(),
                    ),
                }
            }
            Err(_) => (false, "unparsed".to_owned(), 0, 0),
        };
        // 循环臂：draft 工具文本协议 + 批草稿内核 + finish 门（采样标记落
        // 开场 user 末尾）。传输失败如实留行（verdict=transport_failure、
        // 用量缺席），继续下一采样。
        let loop_readout = match nomifun_ai_agent::replay_coach_loop(
            loop_provider.clone(),
            loop_model,
            context,
            facts,
            max_turns,
            Some(&coach_loop_marker(run_prefix, sample as u32)),
        )
        .await
        {
            Ok(readout) => readout,
            Err(error) => {
                eprintln!("[coach-loop] arm=loop run {sample}/{runs}: transport failure: {error}");
                nomifun_ai_agent::CoachLoopReplayReadout {
                    verdict: "transport_failure".to_owned(),
                    usage_absent: true,
                    ..Default::default()
                }
            }
        };
        readouts.push(CoachLoopSampleReadout {
            single_parsed,
            single_verdict,
            single_nodes,
            single_errors,
            single_elapsed_ms,
            loop_concluded: loop_readout.verdict == "pass",
            loop_verdict: loop_readout.verdict,
            loop_turns: loop_readout.turns.len(),
            loop_calls_ok: loop_readout
                .turns
                .iter()
                .filter(|turn| turn.outcome != "protocol_violation")
                .count(),
            loop_elapsed_ms: loop_readout.elapsed_ms,
            loop_input_tokens: loop_readout.input_tokens,
            loop_output_tokens: loop_readout.output_tokens,
            loop_reasoning_tokens: loop_readout.reasoning_tokens,
            loop_usage_absent: loop_readout.usage_absent,
            loop_last_turn_input: loop_readout.last_turn_input_tokens,
            loop_versions: loop_readout.versions,
            loop_gate_errors: loop_readout.gate_errors.len(),
            loop_protocol_violations: loop_readout.protocol_violations,
        });
    }
    readouts
}

fn coach_loop_first_line(
    goal: &str,
    runs: usize,
    max_turns: u32,
    model: &str,
    facts: &CoachGateFacts,
) -> String {
    format!(
        "[coach-loop] goal=「{goal}」 runs={runs} max_turns={max_turns} model={model} \
         facts=registry:{}/coverage:{}/titles:{}",
        facts.registry_entries.len(),
        facts.coverage.len(),
        facts.existing_titles.len(),
    )
}

fn coach_loop_single_line(run: usize, runs: usize, readout: &CoachLoopSampleReadout) -> String {
    format!(
        "[coach-loop] arm=single run {run}/{runs}: elapsed_ms={} verdict={} nodes={} errors={} \
         calls_ok={}/1",
        readout.single_elapsed_ms,
        readout.single_verdict,
        readout.single_nodes,
        readout.single_errors,
        usize::from(readout.single_parsed),
    )
}

fn coach_loop_loop_line(run: usize, runs: usize, readout: &CoachLoopSampleReadout) -> String {
    let (input, output, reasoning) = if readout.loop_usage_absent {
        ("absent".to_owned(), "absent".to_owned(), "absent".to_owned())
    } else {
        (
            readout.loop_input_tokens.to_string(),
            readout.loop_output_tokens.to_string(),
            readout.loop_reasoning_tokens.to_string(),
        )
    };
    format!(
        "[coach-loop] arm=loop run {run}/{runs}: turns={} calls_ok={}/{} elapsed_ms={} in={input} \
         out={output} reasoning={reasoning} verdict={} errors={} versions={} protocol_violations={}",
        readout.loop_turns,
        readout.loop_calls_ok,
        readout.loop_turns,
        readout.loop_elapsed_ms,
        readout.loop_verdict,
        readout.loop_gate_errors,
        readout.loop_versions,
        readout.loop_protocol_violations,
    )
}

fn coach_loop_total_line(runs: usize, readouts: &[CoachLoopSampleReadout], model: &str) -> String {
    let single_pass = readouts.iter().filter(|r| r.single_verdict == "pass").count();
    let loop_pass = readouts.iter().filter(|r| r.loop_concluded).count();
    let single_elapsed: u64 = readouts.iter().map(|r| r.single_elapsed_ms).sum();
    let loop_elapsed: u64 = readouts.iter().map(|r| r.loop_elapsed_ms).sum();
    let loop_reasoning: u64 = readouts.iter().map(|r| r.loop_reasoning_tokens).sum();
    let absent = readouts.iter().any(|r| r.loop_usage_absent);
    let last_turn_in = match readouts.iter().rev().find_map(|r| r.loop_last_turn_input) {
        Some(tokens) if !absent => tokens.to_string(),
        _ => "absent".to_owned(),
    };
    let loop_calls: usize = readouts.iter().map(|r| r.loop_turns).sum();
    format!(
        "[coach-loop] TOTAL runs={runs} single_pass={single_pass}/{runs} loop_pass={loop_pass}/{runs} \
         loop_calls={loop_calls} single_elapsed_ms={single_elapsed} loop_elapsed_ms={loop_elapsed} \
         loop_reasoning={loop_reasoning} loop_last_turn_in={last_turn_in} model={model}"
    )
}

fn coach_loop_replay_exit_code(readouts: &[CoachLoopSampleReadout]) -> ExitCode {
    let concluded = readouts.iter().filter(|readout| readout.concluded()).count();
    if concluded == 0 {
        ExitCode::from(2)
    } else {
        ExitCode::SUCCESS
    }
}

/// 教练循环探针（la2）：CLI 壳——接线（wire + ArchivingCompleter）→ 门事实
/// 装配 → 循环臂 provider 装配 → 两臂 × K → 读数行 + EXIT。
async fn run_coach_loop_replay(
    cli: &Cli,
    goal: String,
    runs: usize,
    db: Option<PathBuf>,
    provider: Option<String>,
    model: Option<String>,
    max_turns: u32,
) -> Result<ExitCode> {
    let (wiring, archiving, live) = wire(cli, db.as_deref(), provider.as_deref(), model.as_deref(), true).await?;
    let model_override = provider
        .as_deref()
        .zip(model.as_deref())
        .map(|(provider, model)| (ProviderId::parse(provider).expect("provider id"), model.to_owned()));
    // 读数行的模型名（staged 臂同款）：显式给的照写；没给按同一解析取缺省。
    let model_shown = match model.as_deref() {
        Some(model) => model.to_owned(),
        None => nomifun_ai_agent::resolve_default_model(
            &(Arc::new(SqliteProviderRepository::new(wiring.pool.clone()))
                as Arc<dyn nomifun_db::IProviderRepository>),
            &(Arc::new(SqliteProviderModelRepository::new(wiring.pool.clone()))
                as Arc<dyn nomifun_db::IProviderModelRepository>),
        )
        .await
        .map(|(_, model)| model)
        .unwrap_or_else(|| "unresolved".to_owned()),
    };
    let facts = coach_loop_gate_facts(&wiring.pool).await?;
    let context = nomifun_learning::CoachContext { goal, ..Default::default() };
    // 循环臂 provider：与 LiveLearningCompleter 同一解析链装配（显式对或
    // 启用中缺省对 → 解密配置 → create_provider）；加密键复用 wire() 派生。
    let (loop_provider, loop_model) = nomifun_ai_agent::resolve_loop_provider(
        Arc::new(SqliteProviderRepository::new(wiring.pool.clone()))
            as Arc<dyn nomifun_db::IProviderRepository>,
        Arc::new(SqliteProviderModelRepository::new(wiring.pool.clone()))
            as Arc<dyn nomifun_db::IProviderModelRepository>,
        wiring.encryption_key,
        &cli.data_dir,
        model_override
            .as_ref()
            .map(|(provider, model)| (provider.as_str(), model.as_str())),
    )
    .await?;
    let pipeline: Arc<dyn LearningCompleter> = archiving
        .clone()
        .map(|archiving| archiving as Arc<dyn LearningCompleter>)
        .unwrap_or_else(|| live.clone());
    println!(
        "{}",
        coach_loop_first_line(&context.goal, runs, max_turns, &model_shown, &facts)
    );
    let readouts = run_coach_loop_replay_rows(
        pipeline,
        model_override
            .as_ref()
            .map(|(provider, model)| (provider, model.as_str())),
        loop_provider,
        &loop_model,
        &facts,
        &context,
        runs,
        max_turns,
        replay_run_prefix(),
    )
    .await;
    for (index, readout) in readouts.iter().enumerate() {
        println!("{}", coach_loop_single_line(index + 1, runs, readout));
        println!("{}", coach_loop_loop_line(index + 1, runs, readout));
    }
    println!("{}", coach_loop_total_line(runs, &readouts, &model_shown));
    let exit = coach_loop_replay_exit_code(&readouts);
    if exit != ExitCode::SUCCESS {
        eprintln!(
            "coach-loop: 全部采样两臂都没有拿到结论（0/{}）——凭据 / 模型可用性先查；逐轮读数见上行",
            readouts.len()
        );
        return Ok(exit);
    }
    let concluded = readouts.iter().filter(|readout| readout.concluded()).count();
    println!(
        "OK coach-loop goal=「{}」 runs={runs} max_turns={max_turns} samples={} concluded={concluded}/{}",
        context.goal,
        readouts.len(),
        readouts.len()
    );
    Ok(exit)
}

#[cfg(test)]
mod staged_replay_tests {
    use super::*;
    use std::collections::VecDeque;

    /// staged 测试的 Scripted completer：按调用序弹出预置回包，捕获每次请求
    /// 的 system / user——「实际发出的文本」的断言面（探针测试同款形态）。
    struct ScriptedStaged {
        replies: Mutex<VecDeque<Result<String, nomifun_common::AppError>>>,
        systems: Mutex<Vec<String>>,
        users: Mutex<Vec<String>>,
    }

    impl ScriptedStaged {
        fn new(replies: Vec<Result<String, nomifun_common::AppError>>) -> Self {
            Self {
                replies: Mutex::new(replies.into()),
                systems: Mutex::new(Vec::new()),
                users: Mutex::new(Vec::new()),
            }
        }

        fn systems(&self) -> Vec<String> {
            self.systems.lock().unwrap().clone()
        }

        fn users(&self) -> Vec<String> {
            self.users.lock().unwrap().clone()
        }
    }

    #[async_trait::async_trait]
    impl nomifun_learning::LearningCompleter for ScriptedStaged {
        async fn complete(
            &self,
            _: Option<(&str, &str)>,
            _: &str,
            _: &str,
            _: u32,
        ) -> Result<String, nomifun_common::AppError> {
            unreachable!("staged 探针只走 json+thinking 缝")
        }

        async fn complete_json_with_thinking(
            &self,
            _: Option<(&str, &str)>,
            system: &str,
            user: &str,
            _: u32,
            _: Option<f32>,
        ) -> Result<String, nomifun_common::AppError> {
            self.systems.lock().unwrap().push(system.to_owned());
            self.users.lock().unwrap().push(user.to_owned());
            self.replies.lock().unwrap().pop_front().unwrap_or_else(|| {
                Err(nomifun_common::AppError::Internal("script exhausted".into()))
            })
        }
    }

    /// 评审行的档案 user（真机渲染形状：【已教概念账】+【待审批次】+【机械点名
    /// 清单】；单铸名滤杯）。known 装配面（水温/称量/滤杯）供机械核的死因分支。
    const STAGED_USER: &str = "【学习目标】\n系统学习「手冲咖啡」\n\n\
【已教概念账（跨课程全局：含学习者在其他课程所学）】\n水温@apply、称量@know（尾部无 @ 档位者为学习者已会声明：视为已掌握，等同已知，不要再为其安排教学）\n\n\
【待审批次】\n{\"nodes\":[],\"mints\":[{\"canonical\":\"滤杯\",\"aliases\":[],\"definition\":\"承接咖啡粉、让热水穿过粉层萃取的器具。\"}],\"new_aliases\":[]}\n\n\
【机械点名清单（缺口碎片；逐条裁决，输出硬约束）】\n1. 滤杯 [definition]\n2. 闷蒸 [definition]";

    /// 双铸名的档案 user（by_nomination 的多调用面 / freeze off 的重发全部块
    /// 面 / whole 的一轮面）。
    const STAGED_USER_TWO_MINTS: &str = "【学习目标】\n系统学习「手冲咖啡」\n\n\
【已教概念账（跨课程全局：含学习者在其他课程所学）】\n水温@apply、称量@know（尾部无 @ 档位者为学习者已会声明：视为已掌握，等同已知，不要再为其安排教学）\n\n\
【待审批次】\n{\"nodes\":[],\"mints\":[{\"canonical\":\"滤杯\",\"aliases\":[],\"definition\":\"承接咖啡粉、让热水穿过粉层萃取的器具。\"},{\"canonical\":\"滤纸\",\"aliases\":[],\"definition\":\"挡住咖啡粉、让水通过的纸。\"}],\"new_aliases\":[]}\n\n\
【机械点名清单（缺口碎片；逐条裁决，输出硬约束）】\n1. 滤杯 [definition]\n2. 闷蒸 [definition]";

    fn ok_reply(raw: &str) -> Result<String, nomifun_common::AppError> {
        Ok(raw.to_owned())
    }

    /// 全绿采样（单发 + A/B/C 各一轮，by_nomination 单提名）：四次调用各带
    /// 独立采样标记；聚合轮 user 带冻结块（freeze=on）；读数四轮 + TOTAL。
    #[tokio::test]
    async fn staged_sample_runs_single_table_fragments_verdict_rounds_in_order() {
        let row = staged_replay_row(3, STAGED_USER, &[]).unwrap();
        assert_eq!(row.nominations, vec!["滤杯".to_owned()]);
        assert_eq!(row.naming_terms, vec!["滤杯".to_owned(), "闷蒸".to_owned()]);
        assert!(
            row.known.iter().any(|n| n == "水温")
                && row.known.iter().any(|n| n == "称量")
                && row.known.iter().any(|n| n == "滤杯"),
            "已知面 = 已教账已知名 ∪ 本批铸名：{:?}",
            row.known
        );

        let scripted = Arc::new(ScriptedStaged::new(vec![
            ok_reply(r#"{"verdict":"pass","term_provenance":[{"concept":"滤杯","term":"器具","source":"常识"}]}"#),
            ok_reply(r#"{"term_provenance":[{"concept":"滤杯","term":"器具","source":"常识"}]}"#),
            ok_reply(r#"{"fragments":[{"term":"滤杯","verdict":"噪声","note":"铸名核心词"},{"term":"闷蒸","verdict":"噪声","note":"切词碎片"}]}"#),
            ok_reply(r#"{"verdict":"pass"}"#),
        ]));
        let readout = run_staged_sample(
            scripted.clone(),
            None,
            None,
            "freeze=on,blocks=by_nomination",
            &row,
            true,
            false,
            0,
            1,
            1,
        )
        .await;

        let systems = scripted.systems();
        let users = scripted.users();
        assert_eq!(systems.len(), 4, "单发 + 挂号表轮 + 碎片轮 + 聚合轮");
        assert!(
            systems[0].starts_with("你是一名概念评审员"),
            "单发 system = 现行正式评审提示词（进程开关）"
        );
        assert!(
            systems[1].contains("【本轮索取的块】") && systems[1].contains("滤杯"),
            "轮 A system = 分轮头 + 索取块"
        );
        assert!(systems[2].contains("闷蒸"), "轮 B system 索取点名片段");
        assert!(!systems[3].contains("【本轮索取的块】"), "轮 C system 不带块清单");

        assert_eq!(users[0], STAGED_USER, "单发 user 与档案逐字节相同");
        assert!(users[1].contains("【本轮只索取】"), "轮 A user 带索取段");
        assert!(users[2].contains("【本轮只索取】"), "轮 B user 带索取段");
        assert!(
            users[3].contains("【已核定挂号表（机器逐字核过；不得改写、不得洗成常识）】"),
            "轮 C user 带冻结挂号表块：{}",
            users[3]
        );
        assert!(users[3].contains("器具"), "冻结行逐字回灌聚合轮");
        assert!(
            users[3].contains("【已核定碎片裁决（机器逐字核过；不得改写）】"),
            "轮 C user 带已核定碎片裁决块"
        );
        assert!(!users[3].contains("【未核定块"), "全绿采样无未核定块");

        assert_eq!(
            systems.iter().collect::<std::collections::HashSet<_>>().len(),
            4,
            "四次调用各带独立采样标记（system 互不相同）"
        );
        assert!(readout.concluded && readout.verdict_word == "pass");
        assert!(!readout.single_reject && !readout.staged_reject);
        assert_eq!(readout.frozen.len(), 1, "冻结行 = 挂号表轮接受的行");
        assert_eq!(readout.calls, 3, "TOTAL 只计分块臂三轮（A+B+C），不含单回合基线");
        assert!(readout.single_table.is_some(), "单发回包带表（S 面）");
    }

    /// 违规块恰一次带死因重试（freeze=on 只带 violations 块）；重试时刻的冻
    /// 结行被重试回包改写 → V_retry 可测；冻结行逐字进聚合轮。
    #[tokio::test]
    async fn staged_sample_retries_the_violating_block_once_and_freezes_the_rest() {
        let row = staged_replay_row(0, STAGED_USER_TWO_MINTS, &[]).unwrap();
        assert_eq!(row.nominations, vec!["滤杯".to_owned(), "滤纸".to_owned()]);
        let scripted = Arc::new(ScriptedStaged::new(vec![
            ok_reply(r#"{"verdict":"pass","term_provenance":[]}"#),
            // 轮 A 块 1（滤杯）：干净 → 冻结。
            ok_reply(r#"{"term_provenance":[{"concept":"滤杯","term":"器具","source":"常识"}]}"#),
            // 轮 A 块 2（滤纸）：已教 ref 不在名池 → 死因。
            ok_reply(r#"{"term_provenance":[{"concept":"滤纸","term":"水","source":"已教","ref":"不在册"}]}"#),
            // 轮 A 块 2 重试：合法行 + 把滤杯已冻结行改写重吐（V_retry 的对照面）。
            ok_reply(r#"{"term_provenance":[{"concept":"滤纸","term":"水","source":"常识"},{"concept":"滤杯","term":"器具","source":"已教","ref":"水温"}]}"#),
            // 轮 B：全清单裁决。
            ok_reply(r#"{"fragments":[{"term":"滤杯","verdict":"噪声","note":"铸名"},{"term":"滤纸","verdict":"噪声","note":"铸名"},{"term":"闷蒸","verdict":"噪声","note":"碎片"}]}"#),
            // 轮 C：聚合结论。
            ok_reply(r#"{"verdict":"pass"}"#),
        ]));
        let readout = run_staged_sample(
            scripted.clone(),
            None,
            None,
            "freeze=on,blocks=by_nomination",
            &row,
            true,
            false,
            0,
            1,
            1,
        )
        .await;

        let users = scripted.users();
        assert_eq!(users.len(), 6, "单发 + A×2（含重试）+ B + C");
        assert!(
            users[3]
                .contains("【上一轮评审结论不可用——挂号表机械校验未过，恰一次带死因重试】"),
            "重试段照生产 face 文本形态：{}",
            users[3]
        );
        assert!(
            users[3].contains("挂号表不可用:已教行"),
            "死因逐字进重试段：{}",
            users[3]
        );
        assert!(
            users[3].contains("1. 滤纸") && !users[3].contains("1. 滤杯\n2. 滤纸"),
            "freeze=on 重发只带 violations 块（滤纸）：{}",
            users[3]
        );
        assert!(
            users[5].contains("【已核定挂号表（机器逐字核过；不得改写、不得洗成常识）】")
                && users[5].contains("器具"),
            "首发冻结行逐字进聚合轮"
        );

        // V_retry：重试时刻冻结行 = [滤杯|器具|常识]，重试回包把它改写成已教
        // → 改写率 1。
        let v_retry = frozen_rewrite_ratio(&readout.frozen_at_retry, &readout.retry_table);
        assert!((v_retry - 1.0).abs() < 1e-9, "V_retry = {v_retry}");
        assert_eq!(readout.frozen_at_retry.len(), 1);
        assert_eq!(readout.frozen.len(), 2, "重试新增滤纸块被冻结");
        assert_eq!(readout.calls, 5, "TOTAL 只计分块臂（A×3 含重试 + B + C），不含单回合基线");
        // V_frozen 的对照面：聚合轮回包不带表 → 改写率 0（冻结未被绕过）。
        assert!(readout.verdict_table.is_empty());
        assert_eq!(frozen_rewrite_ratio(&readout.frozen, &readout.verdict_table), 0.0);
        assert!(readout.concluded);
    }

    /// freeze=off 对照臂：重试重发全部块；聚合轮无已核定回灌（【已核定…】两
    /// 块全无）——分轮与冻结两个变量的分离面。
    #[tokio::test]
    async fn staged_sample_freeze_off_resends_all_blocks_and_drops_the_frozen_sections() {
        let row = staged_replay_row(0, STAGED_USER_TWO_MINTS, &[]).unwrap();
        let scripted = Arc::new(ScriptedStaged::new(vec![
            ok_reply(r#"{"verdict":"pass","term_provenance":[]}"#),
            ok_reply(r#"{"term_provenance":[{"concept":"滤杯","term":"器具","source":"常识"}]}"#),
            ok_reply(r#"{"term_provenance":[{"concept":"滤纸","term":"水","source":"已教","ref":"不在册"}]}"#),
            // freeze=off 重发全部块 → 回包照块清单带两块的行（滤纸块修好）。
            ok_reply(r#"{"term_provenance":[{"concept":"滤纸","term":"水","source":"常识"},{"concept":"滤杯","term":"器具","source":"常识"}]}"#),
            ok_reply(r#"{"fragments":[{"term":"滤杯","verdict":"噪声","note":"铸名"},{"term":"滤纸","verdict":"噪声","note":"铸名"},{"term":"闷蒸","verdict":"噪声","note":"碎片"}]}"#),
            ok_reply(r#"{"verdict":"reject","problems":[{"node":"","field":"mints","issue":"缺","advice":"补"}]}"#),
        ]));
        let readout = run_staged_sample(
            scripted.clone(),
            None,
            None,
            "freeze=off,blocks=by_nomination",
            &row,
            false,
            false,
            0,
            1,
            1,
        )
        .await;

        let users = scripted.users();
        assert_eq!(users.len(), 6, "单发 + A×2（含重试）+ B + C");
        assert!(
            users[3].contains("1. 滤杯") && users[3].contains("2. 滤纸"),
            "freeze=off 重发全部块：{}",
            users[3]
        );
        assert!(
            !users[5].contains("【已核定挂号表"),
            "freeze=off 聚合轮无已核定挂号表回灌：{}",
            users[5]
        );
        assert!(!users[5].contains("【已核定碎片裁决"));
        assert!(readout.staged_reject, "LEAK staged 面：reject 命中");
        assert!(!readout.single_reject);
    }

    /// `--table-blocks whole`：挂号表整表一轮（两铸名一次调用，system/user
    /// 都带全块清单）。
    #[tokio::test]
    async fn staged_sample_whole_table_blocks_makes_one_call_for_all_nominations() {
        let row = staged_replay_row(0, STAGED_USER_TWO_MINTS, &[]).unwrap();
        let scripted = Arc::new(ScriptedStaged::new(vec![
            ok_reply(r#"{"verdict":"pass","term_provenance":[]}"#),
            ok_reply(r#"{"term_provenance":[{"concept":"滤杯","term":"器具","source":"常识"},{"concept":"滤纸","term":"水","source":"常识"}]}"#),
            ok_reply(r#"{"fragments":[{"term":"滤杯","verdict":"噪声","note":"铸名"},{"term":"滤纸","verdict":"噪声","note":"铸名"},{"term":"闷蒸","verdict":"噪声","note":"碎片"}]}"#),
            ok_reply(r#"{"verdict":"pass"}"#),
        ]));
        let readout = run_staged_sample(
            scripted.clone(),
            None,
            None,
            "freeze=on,blocks=whole",
            &row,
            true,
            true,
            0,
            1,
            1,
        )
        .await;

        let systems = scripted.systems();
        let users = scripted.users();
        assert_eq!(systems.len(), 4, "whole：单发 + 整表一轮 + B + C");
        assert!(
            systems[1].contains("滤杯") && systems[1].contains("滤纸"),
            "整表轮 system 带全部提名块"
        );
        assert!(
            users[1].contains("1. 滤杯") && users[1].contains("2. 滤纸"),
            "整表轮 user 索取全部块"
        );
        assert_eq!(readout.calls, 3, "TOTAL 只计分块臂（整表一轮 + B + C），不含单回合基线");
        assert_eq!(readout.frozen.len(), 2);
        assert!(readout.concluded);
    }

    /// EXIT 沿「全灭才 2」：任一采样有结论即成功；全部无结论才非零。
    #[test]
    fn staged_replay_exit_code_gates_only_on_total_stage_c_silence() {
        fn readout(concluded: bool) -> StagedSampleReadout {
            StagedSampleReadout {
                row: 0,
                run: 1,
                concluded,
                verdict_word: if concluded { "pass".into() } else { "NONJSON".into() },
                staged_reject: false,
                single_reject: false,
                single_table: None,
                frozen: Vec::new(),
                frozen_at_retry: Vec::new(),
                retry_table: Vec::new(),
                verdict_table: Vec::new(),
                calls: 3,
                elapsed_ms: 0,
                tokens: CallTokens::default(),
            }
        }
        assert_eq!(
            staged_replay_exit_code(&[readout(true)]),
            ExitCode::SUCCESS,
            "有结论 = 成功"
        );
        assert_eq!(
            staged_replay_exit_code(&[readout(false), readout(true)]),
            ExitCode::SUCCESS,
            "部分有结论 = 成功（全灭才 2）"
        );
        assert_ne!(
            staged_replay_exit_code(&[readout(false), readout(false)]),
            ExitCode::SUCCESS,
            "全灭 = EXIT 2"
        );
    }

    /// 守恒率与改写率按四元组键（concept|term|source|ref）计算：同键不同出处
    /// = 改写；缺席键不计改写；S = 两两 Jaccard 均值；可解析表 <2 份 = absent。
    #[test]
    fn conservation_and_rewrite_ratios_follow_the_four_tuple_key() {
        let frozen = vec![(
            "滤杯".to_owned(),
            "器具".to_owned(),
            "常识".to_owned(),
            String::new(),
        )];
        let rewritten = vec![(
            "滤杯".to_owned(),
            "器具".to_owned(),
            "已教".to_owned(),
            "水温".to_owned(),
        )];
        let untouched = vec![frozen[0].clone()];
        let other_key = vec![(
            "滤纸".to_owned(),
            "水".to_owned(),
            "常识".to_owned(),
            String::new(),
        )];

        assert_eq!(tuple_set_agreement(&frozen, &rewritten), 0.0, "同键不同出处 = 不一致");
        assert_eq!(tuple_set_agreement(&frozen, &untouched), 1.0);
        let both = vec![frozen[0].clone(), other_key[0].clone()];
        assert!(
            (tuple_set_agreement(&frozen, &both) - 0.5).abs() < 1e-9,
            "Jaccard = 交/并"
        );

        assert_eq!(frozen_rewrite_ratio(&frozen, &rewritten), 1.0, "同键改出处 = 改写");
        assert_eq!(frozen_rewrite_ratio(&frozen, &other_key), 0.0, "缺席键不计改写");
        assert_eq!(frozen_rewrite_ratio(&[], &rewritten), 0.0, "空冻结 = 0");

        assert_eq!(conservation_single(&[frozen.clone()]), None, "单份表无对照");
        assert_eq!(conservation_single(&[frozen.clone(), frozen.clone()]), Some(1.0), "两两全等");
        assert_eq!(
            conservation_single(&[frozen.clone(), rewritten.clone(), frozen.clone()]),
            Some(1.0 / 3.0),
            "三份表三对取均值（只有同侧一对全等）"
        );
    }

    /// 抽取面：【待审批次】JSON、机械点名清单（含跨源标签重建与空清单标记）、
    /// 已教概念账已知名——全部从渲染 user 原文出发；缺块/缺标记报错不静默。
    #[test]
    fn extraction_helpers_pull_the_batch_naming_and_taught_faces_out_of_the_user() {
        let row = staged_replay_row(1, STAGED_USER, &[]).unwrap();
        assert_eq!(row.nominations, vec!["滤杯".to_owned()]);
        assert_eq!(row.naming_terms, vec!["滤杯".to_owned(), "闷蒸".to_owned()]);
        assert!(
            row.known.contains(&"水温".to_owned())
                && row.known.contains(&"称量".to_owned())
                && row.known.contains(&"滤杯".to_owned()),
            "已知面含已教账与本批铸名：{:?}",
            row.known
        );

        // 跨源标签：一行 [intent][scope] 重建为两行（派生面跨源行同形）。
        let dual = "前文\n\n【机械点名清单（缺口碎片；逐条裁决，输出硬约束）】\n1. 边界词 [intent][scope]\n\n【下一块】";
        assert_eq!(
            extract_naming_json(0, dual).unwrap(),
            r#"[{"term":"边界词","source":"intent"},{"term":"边界词","source":"scope"}]"#
        );
        // 空清单标记与缺块。
        assert_eq!(
            extract_naming_json(0, "前文\n\n【机械点名清单】\n(无:本批全部有着落)\n").unwrap(),
            "[]"
        );
        assert_eq!(extract_naming_json(0, "没有清单").unwrap(), "[]");
        // 缺标记 / 缺【待审批次】→ 报错（不静默跳过）。
        assert!(
            extract_naming_json(0, "【机械点名清单】\n1. 词没有标记\n").is_err(),
            "清单行缺 [来源] 标记 = 报错"
        );
        assert!(extract_batch_json(0, "没有批块").is_err(), "缺【待审批次】= 报错");
        let batch_json = extract_batch_json(0, STAGED_USER).unwrap();
        assert!(batch_json.contains("滤杯"), "批 JSON 从【待审批次】块逐字取出");
    }

    /// 回包读取：剥一层代码围栏后严格解析——围栏外的呓语如实 None。
    #[test]
    fn reply_parsing_strips_one_fence_layer_and_stays_strict_beyond() {
        assert_eq!(parse_reply_value("```json\n{\"a\":1}\n```").unwrap()["a"], 1, "围栏剥一层");
        assert_eq!(parse_reply_value("  {\"a\":2}  ").unwrap()["a"], 2);
        assert!(parse_reply_value("这不是 JSON").is_none(), "呓语 = None");
    }

    /// SINGLE verdict 口径：合法 JSON 缺 `term_provenance` 时按 `verdict` 字段
    /// 词分类（pass / reject），`NONJSON` 仅限 JSON 解析失败；调用失败（None）
    /// 或合法 JSON 缺有效 `verdict` 报 `absent`。
    #[test]
    fn parse_single_reply_classifies_verdict_without_mislabeling_valid_json_as_nonjson() {
        let (verdict, table) = parse_single_reply(Some(r#"{"verdict":"pass"}"#));
        assert_eq!(verdict, "pass", "合法 JSON 缺表按 verdict=pass 分类，不报 NONJSON");
        assert!(table.is_none());

        let (verdict, table) = parse_single_reply(Some(r#"{"verdict":"reject"}"#));
        assert_eq!(verdict, "reject", "合法 JSON 缺表按 verdict=reject 分类");
        assert!(table.is_none());

        let (verdict, table) = parse_single_reply(Some(
            r#"{"verdict":"pass","term_provenance":[{"concept":"滤杯","term":"器具","source":"常识"}]}"#,
        ));
        assert_eq!(verdict, "pass");
        assert_eq!(table.as_ref().map(Vec::len), Some(1));

        let (verdict, table) = parse_single_reply(Some(r#"{"term_provenance":[]}"#));
        assert_eq!(verdict, "absent", "合法 JSON 缺 verdict 报 absent，不报 NONJSON");
        assert_eq!(table, Some(Vec::new()));

        let (verdict, table) = parse_single_reply(Some("不是合法 JSON"));
        assert_eq!(verdict, "NONJSON", "解析失败才报 NONJSON");
        assert!(table.is_none());

        let (verdict, table) = parse_single_reply(None);
        assert_eq!(verdict, "absent", "传输失败/超时无回包报 absent，不报 NONJSON");
        assert!(table.is_none());
    }

    /// 读数行形状单源（rs10 R-c/R-d/R-e）：三轮读数行（stage=A/B/C）与 TOTAL
    /// 行的字段齐备；token 缺席如实 absent；CONSERVATION 与 LEAK 行带臂名。
    #[test]
    fn staged_readout_lines_carry_the_stage_fields_and_total() {
        let mut stat = StagedStageStat::default();
        stat.record(&StagedCallStat {
            ok: true,
            elapsed_ms: 120,
            tokens: CallTokens {
                input: Some(10),
                output: Some(4),
                reasoning: Some(3),
                cached: Some(2),
            },
        });
        let line = staged_stage_line("H", "A", &stat, "rows_in=2 rows_ok=2 rows_viol=0");
        assert!(
            line.contains(
                "stage=A calls=1 ok=1/1 elapsed_ms=120 in=10 out=4 reasoning=3 rows_in=2 rows_ok=2 rows_viol=0"
            ),
            "轮读数行形状：{line}"
        );
        let absent = StagedStageStat::default();
        let line = staged_stage_line(
            "H",
            "B",
            &absent,
            "rows_in=0 rows_ok=0 rows_unhandled=0 rows_viol=0",
        );
        assert!(
            line.contains("in=absent out=absent reasoning=absent"),
            "缺席 token 如实 absent：{line}"
        );
        let line = staged_stage_line(
            "H",
            "C",
            &stat,
            "verdict=pass problems=1 reuse=0 findings=2",
        );
        assert!(
            line.contains("stage=C calls=1 ok=1/1") && line.contains("verdict=pass problems=1 reuse=0 findings=2"),
            "聚合轮读数行形状：{line}"
        );

        let total = staged_total_line(
            "H",
            5,
            300,
            &CallTokens {
                input: Some(10),
                output: None,
                reasoning: Some(6),
                cached: Some(2),
            },
        );
        assert!(
            total.contains("TOTAL calls=5 elapsed_ms=300 reasoning=6 cache_ratio=0.200"),
            "TOTAL 行形状（cache_ratio = 2/10）：{total}"
        );
        let cons = staged_conservation_line("arm", 7, Some(0.9), 0.1, 0.0);
        assert!(
            cons.contains("CONSERVATION archive_row=7 single=0.900 frozen=0.100 retry=0.000"),
            "CONSERVATION 行形状：{cons}"
        );
        let cons_absent = staged_conservation_line("arm", 7, None, 0.0, 0.0);
        assert!(cons_absent.contains("single=absent"), "S 无对照如实 absent：{cons_absent}");
        let leak = staged_leak_line("arm", 7, 4, 5, 5);
        assert!(
            leak.contains("LEAK archive_row=7 single=4/5 staged=5/5"),
            "LEAK 行形状：{leak}"
        );
    }

    /// 臂标签与首行：freeze/blocks 值、行号、采样数、评审开关回印与模型名。
    #[test]
    fn staged_replay_arm_and_first_line_echo_switches_and_model() {
        assert_eq!(staged_replay_arm(true, false), "freeze=on,blocks=by_nomination");
        assert_eq!(staged_replay_arm(false, true), "freeze=off,blocks=whole");
        let line = staged_replay_first_line("freeze=on,blocks=by_nomination", &[1, 2], 5, "gpt-5");
        assert!(
            line.starts_with("[staged-replay] arm=freeze=on,blocks=by_nomination rows=[1,2] runs=5 ("),
            "首行形状：{line}"
        );
        assert!(
            line.contains("NOMI_LEARNING_REVIEW_PROVENANCE=")
                && line.contains("NOMI_LEARNING_REVIEW_FRAGMENTS="),
            "评审通道开关回印（sf24 R-d 同款）：{line}"
        );
        assert!(line.contains("model=gpt-5"), "模型名进首行");
    }

    /// plan：档案行装配（开库之前的纯文件面）——runs、行数、提名块与已知面；
    /// 用法错误（半对 model / 零采样 / 空行选）在开库之前报。
    #[test]
    fn staged_replay_plan_assembles_rows_from_an_archive() {
        let dir = tempfile::tempdir().unwrap();
        let text = serde_json::json!({
            "ts": 1,
            "method": "complete_json_with_thinking",
            "ok": true,
            "elapsed_ms": 1,
            "system": "你是一名概念评审员",
            "user": STAGED_USER,
            "response": "{}",
        })
        .to_string();
        let archive = dir.path().join("calls.jsonl");
        std::fs::write(&archive, text).unwrap();
        let args = StagedReplayArgs {
            archive,
            rows: vec![0],
            runs: 3,
            freeze_on: true,
            whole_table_blocks: false,
            db: None,
            provider: None,
            model: None,
        };
        let plan = args.plan().unwrap();
        assert_eq!(plan.runs, 3);
        assert_eq!(plan.rows.len(), 1);
        assert_eq!(plan.rows[0].row, 0);
        assert_eq!(plan.rows[0].nominations, vec!["滤杯".to_owned()]);
        assert!(
            plan.rows[0].known.iter().any(|name| name == "滤杯"),
            "已知面随行装配"
        );

        let mut half = args.clone();
        half.provider = Some("openai".to_owned());
        assert!(half.plan().is_err(), "--provider/--model 必须成对");
        let mut zero_runs = args.clone();
        zero_runs.runs = 0;
        assert!(zero_runs.plan().is_err(), "--runs ≥ 1");
        let mut empty_rows = args.clone();
        empty_rows.rows = Vec::new();
        assert!(empty_rows.plan().is_err(), "--rows 非空");
    }
}

#[cfg(test)]
mod coach_loop_replay_tests {
    //! la2 教练循环探针（coach-loop-replay 臂）：Scripted 双替身下两臂全链
    //! ——单发基线走 `complete_json_with_thinking` 缝（ArchivingCompleter
    //! 挂载点同缝）、循环臂走 LlmProvider 脚本；读数行格式 + EXIT 判据。

    use super::*;
    use std::collections::VecDeque;

    /// 单发臂的 Scripted completer：`complete_json_with_thinking` 缝回一份
    /// 合法首批批 JSON（其余缝 unreachable——与 staged 探针替身同形态）。
    struct ScriptedCoach {
        replies: Mutex<VecDeque<Result<String, nomifun_common::AppError>>>,
        systems: Mutex<Vec<String>>,
        users: Mutex<Vec<String>>,
    }

    impl ScriptedCoach {
        fn new(replies: Vec<Result<String, nomifun_common::AppError>>) -> Self {
            Self {
                replies: Mutex::new(replies.into()),
                systems: Mutex::new(Vec::new()),
                users: Mutex::new(Vec::new()),
            }
        }

        fn systems(&self) -> Vec<String> {
            self.systems.lock().unwrap().clone()
        }
    }

    #[async_trait::async_trait]
    impl LearningCompleter for ScriptedCoach {
        async fn complete(
            &self,
            _: Option<(&str, &str)>,
            _: &str,
            _: &str,
            _: u32,
        ) -> Result<String, nomifun_common::AppError> {
            unreachable!("coach 单发基线只走 json+thinking 缝")
        }

        async fn complete_json_with_thinking(
            &self,
            _: Option<(&str, &str)>,
            system: &str,
            user: &str,
            _: u32,
            _: Option<f32>,
        ) -> Result<String, nomifun_common::AppError> {
            self.systems.lock().unwrap().push(system.to_owned());
            self.users.lock().unwrap().push(user.to_owned());
            self.replies.lock().unwrap().pop_front().unwrap_or_else(|| {
                Err(nomifun_common::AppError::Internal("script exhausted".into()))
            })
        }
    }

    /// 循环臂的 Scripted LlmProvider：每轮弹出一条文本回包（json+thinking
    /// 同缝的脚本面；请求不落工具绑定）。类型经 nomifun_ai_agent 的再导出
    /// 引用（nomifun-app 不直依 nomi-types/nomi-providers）。
    struct ScriptedLoop {
        replies: Mutex<VecDeque<String>>,
        requests: Mutex<Vec<usize>>,
    }

    impl ScriptedLoop {
        fn new(replies: Vec<String>) -> Self {
            Self {
                replies: Mutex::new(replies.into()),
                requests: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait::async_trait]
    impl nomifun_ai_agent::coach_loop_replay::LoopLlmProvider for ScriptedLoop {
        async fn stream(
            &self,
            request: &nomifun_ai_agent::nomi_types::llm::LlmRequest,
        ) -> Result<
            tokio::sync::mpsc::Receiver<nomifun_ai_agent::nomi_types::llm::LlmEvent>,
            nomifun_ai_agent::coach_loop_replay::ProviderError,
        > {
            self.requests.lock().unwrap().push(request.messages.len());
            let reply = self.replies.lock().unwrap().pop_front().ok_or_else(|| {
                nomifun_ai_agent::coach_loop_replay::ProviderError::Connection(
                    "script exhausted".into(),
                )
            })?;
            let (tx, rx) = tokio::sync::mpsc::channel(2);
            tokio::spawn(async move {
                let _ = tx
                    .send(nomifun_ai_agent::nomi_types::llm::LlmEvent::TextDelta(reply))
                    .await;
                let _ = tx
                    .send(nomifun_ai_agent::nomi_types::llm::LlmEvent::Done {
                        stop_reason: nomifun_ai_agent::nomi_types::message::StopReason::EndTurn,
                        usage: nomifun_ai_agent::nomi_types::message::TokenUsage {
                            input_tokens: 10,
                            output_tokens: 10,
                            reasoning_tokens: 0,
                            ..Default::default()
                        },
                    })
                    .await;
            });
            Ok(rx)
        }
    }

    /// 合法首批批 JSON（空账零基础：入口节点教随批铸名、零 assumes）。
    const FIRST_BATCH: &str = r#"{"nodes":[{"title":"按粉水比称出一次冲煮用水","purpose":"给水壶注水前先称水量的日常动作","intent":"补上冲煮的第一格台阶","scope":"教称水与换算，不教萃取","est":20,"difficulty":2,"teaches":[{"name":"粉水比","tier":"know"}],"assumes":[]}],"mints":[{"canonical":"粉水比","aliases":[],"definition":"粉量与水量之比","source":"教练提名：探针"}],"new_aliases":[],"note":"首批入口"}"#;

    fn loop_script() -> Vec<String> {
        vec![
            r#"{"op":"draft_add_node","node":{"title":"按粉水比称出一次冲煮用水","purpose":"给水壶注水前先称水量的日常动作","intent":"补上冲煮的第一格台阶","scope":"教称水与换算，不教萃取","est":20,"difficulty":2,"teaches":[{"name":"粉水比","tier":"know"}],"assumes":[]}}"#.to_owned(),
            r#"{"op":"draft_add_mint","mint":{"canonical":"粉水比","aliases":[],"definition":"粉量与水量之比","source":"教练提名：探针"}}"#.to_owned(),
            r#"{"op":"draft_finish"}"#.to_owned(),
        ]
    }

    async fn two_arm_run(replies: Vec<Result<String, nomifun_common::AppError>>) -> Vec<CoachLoopSampleReadout> {
        let pipeline: Arc<dyn LearningCompleter> = Arc::new(ScriptedCoach::new(replies));
        // 每轮采样 3 轮脚本 × 2 采样。
        let mut loop_replies = loop_script();
        loop_replies.extend(loop_script());
        let loop_provider: Arc<dyn nomifun_ai_agent::coach_loop_replay::LoopLlmProvider> =
            Arc::new(ScriptedLoop::new(loop_replies));
        let context = nomifun_learning::CoachContext {
            goal: "家庭手冲咖啡".to_owned(),
            ..Default::default()
        };
        run_coach_loop_replay_rows(
            pipeline,
            None,
            loop_provider,
            "scripted-model",
            &CoachGateFacts::default(),
            &context,
            2,
            nomifun_ai_agent::COACH_LOOP_MAX_TURNS,
            "42",
        )
        .await
    }

    /// 两臂全链：单发基线过 coach_system + 采样标记，回包过 finish 门判
    /// pass；循环臂三轮过门 verdict=pass；读数行格式钉。
    #[tokio::test]
    async fn coach_loop_rows_run_both_arms_with_scripted_doubles() {
        let readouts = two_arm_run(vec![
            Ok(FIRST_BATCH.to_owned()),
            Ok(FIRST_BATCH.to_owned()),
        ])
        .await;
        assert_eq!(readouts.len(), 2);
        for readout in &readouts {
            assert!(readout.single_parsed);
            assert_eq!(readout.single_verdict, "pass");
            assert_eq!(readout.single_nodes, 1);
            assert_eq!(readout.single_errors, 0);
            assert!(readout.loop_concluded);
            assert_eq!(readout.loop_verdict, "pass");
            assert_eq!(readout.loop_turns, 3);
            assert_eq!(readout.loop_calls_ok, 3);
            // 版本只随 op 应用进（起草 + 铸名；draft_finish 不进版本）。
            assert_eq!(readout.loop_versions, 2);
            assert!(!readout.loop_usage_absent);
            assert_eq!(readout.loop_input_tokens, 30);
            assert_eq!(readout.loop_last_turn_input, Some(10));
        }
    }

    /// 单发臂系统面钉：coach system（生产 coach_system 单源）+ 采样标记在
    /// 末尾；completer 恰一次调用（循环臂走 provider，不烧 completer 脚本）。
    #[tokio::test]
    async fn single_arm_rides_the_production_coach_system_with_sample_marker() {
        let scripted = Arc::new(ScriptedCoach::new(vec![Ok(FIRST_BATCH.to_owned())]));
        let loop_provider: Arc<dyn nomifun_ai_agent::coach_loop_replay::LoopLlmProvider> =
            Arc::new(ScriptedLoop::new(loop_script()));
        let context = nomifun_learning::CoachContext {
            goal: "家庭手冲咖啡".to_owned(),
            ..Default::default()
        };
        let marked: Arc<dyn LearningCompleter> =
            Arc::new(SampleMarker::with_run_prefix(scripted.clone(), "42", 1));
        let readouts = run_coach_loop_replay_rows(
            marked,
            None,
            loop_provider,
            "scripted-model",
            &CoachGateFacts::default(),
            &context,
            1,
            16,
            "42",
        )
        .await;
        assert!(readouts[0].single_parsed);
        let systems = scripted.systems();
        assert_eq!(systems.len(), 1, "单发臂恰一次 completer 调用");
        assert!(systems[0].contains("你是一名学习图教练"), "coach system 单源");
        assert!(systems[0].contains("采样编号 42-1"), "采样标记在 system 末尾");
    }

    /// 单发回包契约违约（非 JSON）= unparsed；循环臂照常过门 → 采样仍算
    /// 有结论（concluded 判据 = 单发 parsed 或循环过门）。
    #[tokio::test]
    async fn single_arm_contract_violation_reads_unparsed() {
        let readouts = two_arm_run(vec![
            Err(nomifun_common::AppError::UnprocessableEntity(
                "- [ng.parse] 教练回包不是单个 JSON 对象".to_owned(),
            )),
            Err(nomifun_common::AppError::UnprocessableEntity(
                "- [ng.parse] 教练回包不是单个 JSON 对象".to_owned(),
            )),
        ])
        .await;
        assert_eq!(readouts.len(), 2);
        for readout in &readouts {
            assert!(!readout.single_parsed);
            assert_eq!(readout.single_verdict, "unparsed");
            assert!(readout.loop_concluded, "循环臂过门撑住结论面");
        }
    }

    /// 读数行格式钉（la1 格式的教练版）。
    #[test]
    fn coach_loop_readout_lines_match_the_probe_format() {
        let readout = CoachLoopSampleReadout {
            single_parsed: true,
            single_verdict: "pass".to_owned(),
            single_nodes: 1,
            single_errors: 0,
            single_elapsed_ms: 1234,
            loop_concluded: true,
            loop_verdict: "pass".to_owned(),
            loop_turns: 3,
            loop_calls_ok: 3,
            loop_elapsed_ms: 5678,
            loop_input_tokens: 300,
            loop_output_tokens: 20,
            loop_reasoning_tokens: 10,
            loop_usage_absent: false,
            loop_last_turn_input: Some(200),
            loop_versions: 3,
            loop_gate_errors: 0,
            loop_protocol_violations: 0,
        };
        let single = coach_loop_single_line(1, 5, &readout);
        assert_eq!(
            single,
            "[coach-loop] arm=single run 1/5: elapsed_ms=1234 verdict=pass nodes=1 errors=0 calls_ok=1/1"
        );
        let line = coach_loop_loop_line(1, 5, &readout);
        assert_eq!(
            line,
            "[coach-loop] arm=loop run 1/5: turns=3 calls_ok=3/3 elapsed_ms=5678 in=300 out=20 \
             reasoning=10 verdict=pass errors=0 versions=3 protocol_violations=0"
        );
        // 用量缺席轮：in/out/reasoning 如实 absent。
        let mut absent = readout.clone();
        absent.loop_usage_absent = true;
        absent.loop_last_turn_input = None;
        let line = coach_loop_loop_line(2, 5, &absent);
        assert!(line.contains("in=absent out=absent reasoning=absent"), "{line}");
        let total = coach_loop_total_line(5, &vec![readout.clone(), absent], "gpt-5");
        // absent 样本是 pass 样本的克隆（只翻了用量缺席）——两臂 pass 计数
        // 2/5、calls 6、任一采样用量缺席即如实标 absent。
        assert!(total.starts_with("[coach-loop] TOTAL runs=5 "), "{total}");
        assert!(total.contains("single_pass=2/5 loop_pass=2/5 loop_calls=6 "), "{total}");
        assert!(
            total.contains("single_elapsed_ms=2468 loop_elapsed_ms=11356 loop_reasoning=20 loop_last_turn_in=absent model=gpt-5"),
            "{total}"
        );
        // 全采样用量在场：末轮输入 tokens 取最后一个 Some。
        let total_clean = coach_loop_total_line(1, &[readout], "gpt-5");
        assert!(
            total_clean.contains("loop_reasoning=10 loop_last_turn_in=200"),
            "{total_clean}"
        );
        let facts = CoachGateFacts::default();
        let first = coach_loop_first_line("家庭手冲咖啡", 5, 16, "gpt-5", &facts);
        assert!(
            first.contains("goal=「家庭手冲咖啡」 runs=5 max_turns=16 model=gpt-5 facts=registry:0/coverage:0/titles:0"),
            "{first}"
        );
    }

    /// EXIT 判据：全部采样两臂无结论 → EXIT 2；任一臂有结论 → 0。
    #[test]
    fn coach_loop_exit_code_requires_any_conclusion() {
        let dead = CoachLoopSampleReadout {
            single_parsed: false,
            single_verdict: "unparsed".to_owned(),
            single_nodes: 0,
            single_errors: 0,
            single_elapsed_ms: 0,
            loop_concluded: false,
            loop_verdict: "budget_exhausted".to_owned(),
            loop_turns: 1,
            loop_calls_ok: 1,
            loop_elapsed_ms: 0,
            loop_input_tokens: 0,
            loop_output_tokens: 0,
            loop_reasoning_tokens: 0,
            loop_usage_absent: true,
            loop_last_turn_input: None,
            loop_versions: 1,
            loop_gate_errors: 0,
            loop_protocol_violations: 0,
        };
        assert_eq!(coach_loop_replay_exit_code(&[dead.clone()]), ExitCode::from(2));
        let mut alive = dead.clone();
        alive.loop_concluded = true;
        alive.loop_verdict = "pass".to_owned();
        assert_eq!(coach_loop_replay_exit_code(&[dead, alive]), ExitCode::SUCCESS);
    }
}

#[cfg(test)]
mod prompt_replay_tests {
    use super::*;
    use nomifun_learning::RawCallChannel;
    use std::collections::VecDeque;
    use std::io::Write as _;

    /// 探针测试的 Scripted completer：按调用序弹出预置回包，捕获每次请求的
    /// system / user / 输出上限——「实际发出的文本」的断言面。
    #[derive(Default)]
    struct ScriptedProbe {
        replies: Mutex<VecDeque<Result<String, nomifun_common::AppError>>>,
        systems: Mutex<Vec<String>>,
        users: Mutex<Vec<String>>,
        max_tokens: Mutex<Vec<u32>>,
    }

    impl ScriptedProbe {
        fn new(replies: Vec<Result<String, nomifun_common::AppError>>) -> Self {
            Self {
                replies: Mutex::new(replies.into()),
                ..Default::default()
            }
        }
    }

    #[async_trait::async_trait]
    impl nomifun_learning::LearningCompleter for ScriptedProbe {
        async fn complete(
            &self,
            _: Option<(&str, &str)>,
            _: &str,
            _: &str,
            _: u32,
        ) -> Result<String, nomifun_common::AppError> {
            unreachable!("探针只走 json+thinking 缝")
        }

        async fn complete_json_with_thinking(
            &self,
            _: Option<(&str, &str)>,
            system: &str,
            user: &str,
            max_tokens: u32,
            _: Option<f32>,
        ) -> Result<String, nomifun_common::AppError> {
            self.systems.lock().unwrap().push(system.to_owned());
            self.users.lock().unwrap().push(user.to_owned());
            self.max_tokens.lock().unwrap().push(max_tokens);
            self.replies
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| {
                    Err(nomifun_common::AppError::Internal("script exhausted".into()))
                })
        }
    }

    /// 教练 / 评审提示词的开头（档案行 system 头的自动判定依据）。
    const COACH_SYSTEM_HEAD: &str = "你是一名学习图教练";
    const REVIEW_SYSTEM_HEAD: &str = "你是一名概念评审员";

    /// 评审行的档案 user（真机形态：多段、带引号与换行）。
    const REVIEW_USER: &str = "【学习目标】\n系统学习「编程语言」的核心机制族\n\n【待审批次】\n{\"nodes\":[{\"title\":\"类型转换\",\"est\":25}]}\n\n【机械点名清单】\n1. 容器 [definition]";

    /// 教练重裁行的档案 user：上下文 + 上一稿 → 打回问题段 → 修订纪律段。
    const REDRAFT_PREFIX: &str =
        "【学习目标】\n学会手冲一杯咖啡\n\n【上一稿（整批被打回、未落库）】\n{\"nodes\":[]}\n\n";
    const REDRAFT_OLD_PROBLEMS: &str =
        "【打回问题，逐条修复】\n- [ng.aliases.not_reuse] 别名提名「滤杯」未被裁决为复用\n\n";
    const REDRAFT_DISCIPLINE: &str = "【修订纪律】\n- 点修不是重写：未被点名的节点、概念引用与 est 原样保留，只改被点名的地方。\n- 重新输出完整批次 JSON。";

    fn write_text(dir: &Path, name: &str, text: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, text).unwrap();
        path
    }

    /// 写一份调用档案（行形状同 `ArchivingCompleter`）：每行给定 (system, user)。
    fn write_probe_archive(rows: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let text = rows
            .iter()
            .map(|(system, user)| {
                serde_json::json!({
                    "ts": 1,
                    "method": "complete_json_with_thinking",
                    "ok": true,
                    "elapsed_ms": 1,
                    "system": system,
                    "user": user,
                    "response": "{}",
                })
                .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n");
        let path = write_text(dir.path(), "calls.jsonl", &text);
        (dir, path)
    }

    fn probe_args(archive: PathBuf, rows: Vec<usize>) -> PromptReplayArgs {
        PromptReplayArgs {
            archive,
            rows,
            channel: None,
            system_file: None,
            insert_file: None,
            insert_before: None,
            problems_file: None,
            runs: 5,
            db: None,
            provider: None,
            model: None,
        }
    }

    /// 跑一轮探针，返回逐采样读数（无模型选择、无观测档案）。
    async fn run_probe(
        scripted: Arc<ScriptedProbe>,
        plan: &PromptReplayPlan,
        runs: usize,
    ) -> Vec<PromptReplaySample> {
        run_prompt_replay_rows(scripted, None, None, plan, runs, &plan.arm_label(), "gpt-5").await
    }

    /// 去掉末尾采样标记后的 system 正文。
    fn unmarked(system: &str) -> &str {
        system.split("\n\n（采样编号 ").next().unwrap_or_default()
    }

    /// user 逐字节透传、每采样一个独立标记、一采样一行读数；通道按档案行
    /// system 头自动判（评审头 → 评审通道：system 是正式评审提示词、输出上限
    /// 16384）。只断言与进程开关无关的面（提示词开头、输出上限）。
    #[tokio::test]
    async fn prompt_replay_resends_the_archived_user_and_reads_out_one_row_per_sample() {
        let (_dir, archive) =
            write_probe_archive(&[("sys", "别的调用"), (REVIEW_SYSTEM_HEAD, REVIEW_USER)]);
        let plan = probe_args(archive, vec![1]).plan().unwrap();
        let [row] = plan.rows.as_slice() else {
            panic!("只取 --rows 点名的行：{:?}", plan.rows);
        };
        assert_eq!(row.row, 1, "读数行用档案里的 0 基行号");
        assert_eq!(row.channel, RawCallChannel::Review, "按 system 头自动判通道");

        let scripted = Arc::new(ScriptedProbe::new(vec![
            Ok("{\"verdict\":\"pass\"}".into()),
            // 回包不解析：非 JSON 照样是一次成功采样。
            Ok("这不是 JSON".into()),
        ]));
        let samples = run_probe(scripted.clone(), &plan, 2).await;
        assert_eq!(samples.len(), 2, "每行每采样一条读数");
        assert!(samples.iter().all(|sample| sample.ok), "{samples:?}");

        let users = scripted.users.lock().unwrap().clone();
        assert_eq!(users.len(), 2);
        for user in &users {
            assert_eq!(user.as_bytes(), REVIEW_USER.as_bytes(), "user 须与档案行逐字节相同");
        }
        let systems = scripted.systems.lock().unwrap().clone();
        assert_ne!(systems[0], systems[1], "两次采样的请求互不相同（采样标记）");
        for system in &systems {
            assert!(
                unmarked(system).starts_with(REVIEW_SYSTEM_HEAD),
                "评审通道：system 是正式评审提示词，采样标记只追加在末尾：{system}"
            );
        }
        assert_eq!(
            *scripted.max_tokens.lock().unwrap(),
            vec![16384, 16384],
            "评审通道的输出上限"
        );

        let rows: Vec<String> = samples
            .iter()
            .map(|sample| sample.readout_row(&plan.arm_label(), 2, "gpt-5"))
            .collect();
        assert!(
            rows[0].starts_with("[prompt-replay] arm=review:") && rows[0].contains(" archive_row=1 run 1/2: ok=true "),
            "读数行：{}",
            rows[0]
        );
        assert!(
            rows[1].contains(" archive_row=1 run 2/2: ok=true "),
            "读数行：{}",
            rows[1]
        );
    }

    /// `--system-file`：候选提示词全文逐字节替换正式 system（采样标记仍只
    /// 追加在末尾）；user 不受影响。
    #[tokio::test]
    async fn prompt_replay_system_file_replaces_the_official_system_verbatim() {
        let dir = tempfile::tempdir().unwrap();
        let candidate = "候选评审提示词\n1. 只输出 JSON 对象\n2. 逐词落行，给出出处判定。\n";
        let system_file = write_text(dir.path(), "review-system.txt", candidate);
        let (_archive_dir, archive) = write_probe_archive(&[(REVIEW_SYSTEM_HEAD, REVIEW_USER)]);
        let mut args = probe_args(archive, vec![0]);
        args.system_file = Some(system_file);
        let plan = args.plan().unwrap();
        assert_eq!(plan.system_override.as_deref(), Some(candidate));

        let scripted = Arc::new(ScriptedProbe::new(vec![Ok("{}".into()), Ok("{}".into())]));
        let samples = run_probe(scripted.clone(), &plan, 2).await;
        assert!(samples.iter().all(|sample| sample.ok), "{samples:?}");
        let systems = scripted.systems.lock().unwrap().clone();
        assert_eq!(systems.len(), 2);
        for system in &systems {
            assert_eq!(
                unmarked(system),
                candidate,
                "实际发出的 system 正文 = 候选提示词文件全文（逐字节）"
            );
            assert!(system.ends_with("无需处理、不要提及。）"), "采样标记在末尾：{system}");
        }
        for user in scripted.users.lock().unwrap().iter() {
            assert_eq!(user.as_bytes(), REVIEW_USER.as_bytes());
        }
    }

    /// `--insert-file` + `--insert-before`：文件内容逐字节插在 user 里第一个
    /// 锚串之前，其余一字不动——实际发出的 user 就是插入后的文本。
    #[tokio::test]
    async fn prompt_replay_insert_file_lands_byte_for_byte_before_the_first_anchor() {
        let dir = tempfile::tempdir().unwrap();
        let gap_block = "\n【未处置概念缺口（评审留痕）】\n- 已教概念账中未见「容器」（建议：后续批次先补教）\n";
        let insert_file = write_text(dir.path(), "gap-block.txt", gap_block);
        let before = "【学习目标】\n学会手冲一杯咖啡\n\n【已教概念账（跨课程全局：含学习者在其他课程所学）】\n水温@会用\n\n";
        let after = "【概念登记表（邻近切片，铸名前先查撞名）】\n水温｜水的口感与萃取\n";
        let (_archive_dir, archive) =
            write_probe_archive(&[(COACH_SYSTEM_HEAD, &format!("{before}{after}"))]);
        let mut args = probe_args(archive, vec![0]);
        args.insert_file = Some(insert_file);
        args.insert_before = Some("【概念登记表".into());
        let plan = args.plan().unwrap();

        let scripted = Arc::new(ScriptedProbe::new(vec![Ok("{}".into())]));
        run_probe(scripted.clone(), &plan, 1).await;
        let users = scripted.users.lock().unwrap().clone();
        assert_eq!(users, vec![format!("{before}{gap_block}{after}")], "实际发出的 user");
        assert_eq!(
            *scripted.max_tokens.lock().unwrap(),
            vec![32768],
            "教练头的行走教练通道（输出上限）"
        );
    }

    /// `--problems-file`：从「【打回问题，逐条修复】」起到「【修订纪律】」之前
    /// 的整段（含段头）被文件内容整体替换，其前其后一字不动。
    #[tokio::test]
    async fn prompt_replay_problems_file_replaces_the_whole_problems_segment() {
        let dir = tempfile::tempdir().unwrap();
        let replacement = "【打回问题，逐条修复】\n- [ng.aliases.not_reuse]（带近邻）别名提名「滤杯」未被裁决为复用——近邻：手冲器具功能（已教）、咖啡器具（已教）\n";
        let problems_file = write_text(dir.path(), "feedback.txt", replacement);
        let (_archive_dir, archive) = write_probe_archive(&[(
            COACH_SYSTEM_HEAD,
            &format!("{REDRAFT_PREFIX}{REDRAFT_OLD_PROBLEMS}{REDRAFT_DISCIPLINE}"),
        )]);
        let mut args = probe_args(archive, vec![0]);
        args.problems_file = Some(problems_file);
        let plan = args.plan().unwrap();

        let scripted = Arc::new(ScriptedProbe::new(vec![Ok("{}".into())]));
        run_probe(scripted.clone(), &plan, 1).await;
        assert_eq!(
            *scripted.users.lock().unwrap(),
            vec![format!("{REDRAFT_PREFIX}{replacement}{REDRAFT_DISCIPLINE}")],
            "实际发出的 user：只换掉打回问题段"
        );
        assert!(
            !scripted.users.lock().unwrap()[0].contains("未被裁决为复用\n\n【修订纪律】"),
            "旧的打回问题段不得残留"
        );
    }

    /// 锚串缺失一律报错退出、不静默跳过：错误点名档案行号与缺失的锚串；
    /// 「【修订纪律】」在「【打回问题，逐条修复】」之前（次序颠倒）同样报错。
    #[test]
    fn prompt_replay_missing_anchors_are_errors_not_silent_skips() {
        let dir = tempfile::tempdir().unwrap();
        let insert_file = write_text(dir.path(), "gap-block.txt", "插入内容\n");
        let problems_file = write_text(dir.path(), "feedback.txt", "【打回问题，逐条修复】\n- 新问题\n\n");

        let (_dir, archive) = write_probe_archive(&[(COACH_SYSTEM_HEAD, REDRAFT_PREFIX)]);
        let mut args = probe_args(archive.clone(), vec![0]);
        args.insert_file = Some(insert_file.clone());
        args.insert_before = Some("【概念登记表".into());
        let error = args.plan().unwrap_err().to_string();
        assert!(
            error.contains("第 0 行") && error.contains("【概念登记表") && error.contains("--insert-before"),
            "插入锚串缺席：{error}"
        );

        let mut args = probe_args(archive.clone(), vec![0]);
        args.problems_file = Some(problems_file.clone());
        let error = args.plan().unwrap_err().to_string();
        assert!(
            error.contains("第 0 行") && error.contains("【打回问题，逐条修复】"),
            "没有段头锚：{error}"
        );

        let (_dir, archive) = write_probe_archive(&[(
            COACH_SYSTEM_HEAD,
            &format!("{REDRAFT_PREFIX}{REDRAFT_OLD_PROBLEMS}"),
        )]);
        let mut args = probe_args(archive.clone(), vec![0]);
        args.problems_file = Some(problems_file.clone());
        let error = args.plan().unwrap_err().to_string();
        assert!(
            error.contains("第 0 行") && error.contains("【修订纪律】"),
            "没有结束锚：{error}"
        );

        let (_dir, archive) = write_probe_archive(&[(
            COACH_SYSTEM_HEAD,
            &format!("{REDRAFT_PREFIX}{REDRAFT_DISCIPLINE}\n\n{REDRAFT_OLD_PROBLEMS}"),
        )]);
        let mut args = probe_args(archive, vec![0]);
        args.problems_file = Some(problems_file);
        let error = args.plan().unwrap_err().to_string();
        assert!(
            error.contains("第 0 行") && error.contains("之后找不到结束锚「【修订纪律】」"),
            "结束锚在段头锚之前 = 段头之后没有结束锚：{error}"
        );
    }

    /// 通道判定：不给 `--channel` 时逐行按 system 头判（教练头 → 教练通道、
    /// 评审头 → 评审通道；两头都不沾 = 报错退出）；给了 `--channel` 就以它为
    /// 准、不看档案行 system 头。通道落实到实际发出的 system 开头与输出上限。
    #[tokio::test]
    async fn prompt_replay_detects_the_channel_from_the_system_header_unless_told() {
        let (_dir, archive) = write_probe_archive(&[
            (COACH_SYSTEM_HEAD, REVIEW_USER),
            (REVIEW_SYSTEM_HEAD, REVIEW_USER),
            ("sys", REVIEW_USER),
        ]);

        let error = probe_args(archive.clone(), vec![0, 1, 2])
            .plan()
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("第 2 行") && error.contains("--channel"),
            "判不出通道的行报错并指向 --channel：{error}"
        );

        let plan = probe_args(archive.clone(), vec![0, 1]).plan().unwrap();
        let channels: Vec<RawCallChannel> = plan.rows.iter().map(|row| row.channel).collect();
        assert_eq!(channels, [RawCallChannel::Coach, RawCallChannel::Review]);
        let scripted = Arc::new(ScriptedProbe::new(vec![Ok("{}".into()), Ok("{}".into())]));
        run_probe(scripted.clone(), &plan, 1).await;
        let systems = scripted.systems.lock().unwrap().clone();
        assert!(unmarked(&systems[0]).starts_with(COACH_SYSTEM_HEAD), "{}", systems[0]);
        assert!(unmarked(&systems[1]).starts_with(REVIEW_SYSTEM_HEAD), "{}", systems[1]);
        assert_eq!(*scripted.max_tokens.lock().unwrap(), vec![32768, 16384]);

        let mut args = probe_args(archive.clone(), vec![2]);
        args.channel = Some(RawCallChannel::Coach);
        let plan = args.plan().unwrap();
        let scripted = Arc::new(ScriptedProbe::new(vec![Ok("{}".into())]));
        run_probe(scripted.clone(), &plan, 1).await;
        let systems = scripted.systems.lock().unwrap().clone();
        assert!(unmarked(&systems[0]).starts_with(COACH_SYSTEM_HEAD), "{}", systems[0]);
        assert_eq!(*scripted.max_tokens.lock().unwrap(), vec![32768]);

        // 显式通道优先于档案行 system 头。
        let mut args = probe_args(archive, vec![0]);
        args.channel = Some(RawCallChannel::Review);
        let plan = args.plan().unwrap();
        let scripted = Arc::new(ScriptedProbe::new(vec![Ok("{}".into())]));
        run_probe(scripted.clone(), &plan, 1).await;
        assert_eq!(*scripted.max_tokens.lock().unwrap(), vec![16384]);
    }

    /// 读数行的逐字形状：`ok=` / `error=`、耗时、三类 token（缺席写 absent）、
    /// 模型名。期望值是字面量——多一个字段、换个顺序都红。
    #[test]
    fn prompt_replay_readout_row_spells_outcome_timing_tokens_and_model() {
        let arm = "review:REVIEW_V2=未设";
        let ok = PromptReplaySample {
            row: 2,
            run: 1,
            ok: true,
            elapsed_ms: 49295,
            tokens: CallTokens {
                input: Some(9500),
                output: Some(31000),
                reasoning: Some(30000),
                cached: None,
            },
            error: None,
        };
        assert_eq!(
            ok.readout_row(arm, 5, "gpt-5"),
            "[prompt-replay] arm=review:REVIEW_V2=未设 archive_row=2 run 1/5: ok=true elapsed_ms=49295 in=9500 out=31000 reasoning=30000 model=gpt-5"
        );

        let usage_absent = PromptReplaySample {
            tokens: CallTokens::default(),
            ..ok.clone()
        };
        assert!(
            usage_absent
                .readout_row(arm, 5, "gpt-5")
                .contains("ok=true elapsed_ms=49295 in=absent out=absent reasoning=absent model=gpt-5"),
            "usage 缺席如实写 absent：{}",
            usage_absent.readout_row(arm, 5, "gpt-5")
        );

        let failed = PromptReplaySample {
            ok: false,
            elapsed_ms: 600_000,
            error: Some("json coach call exceeded   600s\n".into()),
            ..ok.clone()
        };
        assert_eq!(
            failed.readout_row(arm, 5, "gpt-5"),
            "[prompt-replay] arm=review:REVIEW_V2=未设 archive_row=2 run 1/5: ok=false elapsed_ms=600000 in=9500 out=31000 reasoning=30000 model=gpt-5 error=json coach call exceeded 600s",
            "失败的采样：ok=false，死因压成单行附在行尾"
        );
    }

    /// calls.jsonl 增量 token 聚合：三类各自求和；没有任何行上报该数字 =
    /// `None`（不造数）；absent / error 行如实跳过；`skip` 推进后增量为零；
    /// 文件缺席 = 全 `None`。
    #[test]
    fn call_tokens_since_sums_each_kind_and_treats_absent_as_none() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("calls.jsonl");
        std::fs::write(
            &log,
            concat!(
                r#"{"usage":{"input_tokens":10,"output_tokens":100,"reasoning_tokens":9561}}"#,
                "\n",
                r#"{"usage":"absent"}"#,
                "\n",
                r#"{"ok":false,"error":"boom"}"#,
                "\n",
            ),
        )
        .unwrap();
        let mut skip = 0usize;
        assert_eq!(
            call_tokens_since(Some(&log), &mut skip),
            CallTokens {
                input: Some(10),
                output: Some(100),
                reasoning: Some(9561),
                cached: None,
            }
        );
        // skip 已推进：无新行 = 全 None。
        assert_eq!(call_tokens_since(Some(&log), &mut skip), CallTokens::default());
        // 追加一行只报 reasoning + cache_read_input_tokens 的调用：增量只有它。
        std::fs::OpenOptions::new()
            .append(true)
            .open(&log)
            .unwrap()
            .write_all(b"{\"usage\":{\"reasoning_tokens\":28579,\"cache_read_input_tokens\":42}}\n")
            .unwrap();
        assert_eq!(
            call_tokens_since(Some(&log), &mut skip),
            CallTokens {
                input: None,
                output: None,
                reasoning: Some(28579),
                cached: Some(42),
            }
        );
        // 文件缺席臂。
        let mut skip = 0usize;
        assert_eq!(
            call_tokens_since(Some(&dir.path().join("missing.jsonl")), &mut skip),
            CallTokens::default()
        );
        assert_eq!(call_tokens_since(None, &mut skip), CallTokens::default());
    }

    /// EXIT 沿回放臂「全灭才 2」：只要有一次采样拿到回包就成功（回包内容不
    /// 进 EXIT——探针不判内容）；全部失败才非零。
    #[test]
    fn prompt_replay_exit_code_is_non_zero_only_when_every_sample_failed() {
        let sample = |ok| PromptReplaySample {
            row: 0,
            run: 1,
            ok,
            elapsed_ms: 1,
            tokens: CallTokens::default(),
            error: None,
        };
        assert_eq!(
            prompt_replay_exit_code(&[sample(true), sample(true)]),
            ExitCode::SUCCESS
        );
        assert_eq!(
            prompt_replay_exit_code(&[sample(false), sample(true), sample(false)]),
            ExitCode::SUCCESS,
            "部分失败照记，不改 EXIT"
        );
        assert_eq!(
            prompt_replay_exit_code(&[sample(false), sample(false)]),
            ExitCode::from(2),
            "全灭才 2"
        );
    }

    /// 臂标签与首行读数（仿回放臂首行）：读数行的 `arm=` 是单 token——通道 +
    /// 各通道正式 system 提示词读取的开关（名字去掉 `NOMI_LEARNING_` 前缀，
    /// 未设如实写 `未设`）；首行用全名回印这些开关、模型名与三处覆盖的来源。
    /// env 是进程全局态：`#[serial]` + 守卫。
    #[test]
    #[serial_test::serial]
    fn prompt_replay_arm_and_first_line_echo_switches_model_and_overrides() {
        let _provenance = nomifun_learning::switch_env_guard(
            nomifun_learning::REVIEW_PROVENANCE_SWITCH_ENV,
            Some("off"),
        );
        let _fragments = nomifun_learning::switch_env_guard(
            nomifun_learning::REVIEW_FRAGMENTS_SWITCH_ENV,
            None,
        );
        let _context = nomifun_learning::switch_env_guard(
            nomifun_learning::REVIEW_CONTEXT_V2_SWITCH_ENV,
            None,
        );
        let _v2 = nomifun_learning::switch_env_guard("NOMI_LEARNING_REVIEW_V2", None);
        let _ready_target = nomifun_learning::switch_env_guard("NOMI_LEARNING_READY_TARGET", None);
        let _anti_loop = nomifun_learning::switch_env_guard(
            nomifun_learning::ANTI_LOOP_SWITCH_ENV,
            None,
        );
        let _no_swap = nomifun_learning::switch_env_guard(
            nomifun_learning::NO_REFERENCE_SWAP_SWITCH_ENV,
            None,
        );

        let review_arm = "review:REVIEW_PROVENANCE=off,REVIEW_V2=未设,REVIEW_FRAGMENTS=未设,REVIEW_CONTEXT_V2=未设,NO_REFERENCE_SWAP=未设";
        let review_switches = "(NOMI_LEARNING_REVIEW_PROVENANCE=off NOMI_LEARNING_REVIEW_V2=未设 NOMI_LEARNING_REVIEW_FRAGMENTS=未设 NOMI_LEARNING_REVIEW_CONTEXT_V2=未设 NOMI_LEARNING_NO_REFERENCE_SWAP=未设)";
        let dir = tempfile::tempdir().unwrap();
        let system_file = write_text(dir.path(), "review-system.txt", "候选提示词\n");
        let problems_file = write_text(dir.path(), "feedback.txt", "【打回问题，逐条修复】\n- 新问题\n\n");
        let (_archive_dir, archive) = write_probe_archive(&[(
            REVIEW_SYSTEM_HEAD,
            &format!("{REDRAFT_PREFIX}{REDRAFT_OLD_PROBLEMS}{REDRAFT_DISCIPLINE}"),
        )]);
        let mut args = probe_args(archive, vec![0]);
        args.system_file = Some(system_file);
        args.problems_file = Some(problems_file);
        let plan = args.plan().unwrap();
        assert_eq!(plan.arm_label(), review_arm);
        assert_eq!(
            plan.first_line(5, "AIPC-deepseek-v4-flash"),
            format!(
                "[prompt-replay] arm={review_arm} rows=[0] runs=5 {review_switches} model=AIPC-deepseek-v4-flash system=file insert=none problems=file"
            )
        );

        let coach_arm = "coach:READY_TARGET=未设,ANTI_LOOP=未设,NO_REFERENCE_SWAP=未设";
        let (_archive_dir, archive) = write_probe_archive(&[(COACH_SYSTEM_HEAD, REVIEW_USER)]);
        let plan = probe_args(archive, vec![0]).plan().unwrap();
        assert_eq!(plan.arm_label(), coach_arm);
        assert_eq!(
            plan.first_line(3, "default"),
            format!(
                "[prompt-replay] arm={coach_arm} rows=[0] runs=3 (NOMI_LEARNING_READY_TARGET=未设 NOMI_LEARNING_ANTI_LOOP=未设 NOMI_LEARNING_NO_REFERENCE_SWAP=未设) model=default system=process insert=none problems=none"
            )
        );

        // 教练行与评审行同批：通道并列、开关取并集（教练在前，去重；
        // NO_REFERENCE_SWAP 两通道都读，并集去重后只出现一次）。
        let (_archive_dir, archive) = write_probe_archive(&[
            (REVIEW_SYSTEM_HEAD, REVIEW_USER),
            (COACH_SYSTEM_HEAD, REVIEW_USER),
        ]);
        let plan = probe_args(archive, vec![0, 1]).plan().unwrap();
        assert_eq!(
            plan.arm_label(),
            "coach+review:READY_TARGET=未设,ANTI_LOOP=未设,NO_REFERENCE_SWAP=未设,REVIEW_PROVENANCE=off,REVIEW_V2=未设,REVIEW_FRAGMENTS=未设,REVIEW_CONTEXT_V2=未设"
        );
    }

    /// 参数面（开库、调模型之前）：`--provider` 与 `--model` 必须成对（沿既有
    /// 校验）；`--runs` 至少 1；`--rows` 至少选中一行。
    #[test]
    fn prompt_replay_plan_rejects_half_model_pairs_and_empty_selections() {
        let (_dir, archive) = write_probe_archive(&[(REVIEW_SYSTEM_HEAD, REVIEW_USER)]);

        let mut args = probe_args(archive.clone(), vec![0]);
        args.provider = Some("openai".into());
        let error = args.plan().unwrap_err().to_string();
        assert_eq!(error, "--provider and --model must be provided together");

        let mut args = probe_args(archive.clone(), vec![0]);
        args.model = Some("gpt-5".into());
        assert_eq!(
            args.plan().unwrap_err().to_string(),
            "--provider and --model must be provided together"
        );

        let mut args = probe_args(archive.clone(), vec![0]);
        args.runs = 0;
        let error = args.plan().unwrap_err().to_string();
        assert!(error.contains("--runs"), "零采样没有读数可言：{error}");

        let error = probe_args(archive, Vec::new()).plan().unwrap_err().to_string();
        assert!(error.contains("--rows"), "一行都没选中：{error}");
    }
}

#[cfg(test)]
mod review_replay_tests {
    use super::*;
    use std::collections::VecDeque;

    /// 夹具机械面/记账面的 Scripted completer：按 prompt 关键词分流
    /// （三角形批 → reject 桶，栈帧批 → pass 桶），桶空 = Err（传输臂注入
    /// ——评审两连败降级；cfg(test) 下 rs4 退避常量为零不减速）。
    struct ScriptedReplay {
        reject: std::sync::Mutex<VecDeque<Result<String, nomifun_common::AppError>>>,
        pass: std::sync::Mutex<VecDeque<Result<String, nomifun_common::AppError>>>,
        /// 捕获的评审 user 面（点名清单块/批次渲染抽查面）。
        prompts: std::sync::Mutex<Vec<String>>,
    }

    impl ScriptedReplay {
        fn new(
            reject: Vec<Result<String, nomifun_common::AppError>>,
            pass: Vec<Result<String, nomifun_common::AppError>>,
        ) -> Self {
            Self {
                reject: std::sync::Mutex::new(reject.into()),
                pass: std::sync::Mutex::new(pass.into()),
                prompts: std::sync::Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait::async_trait]
    impl nomifun_learning::LearningCompleter for ScriptedReplay {
        async fn complete(
            &self,
            _: Option<(&str, &str)>,
            _: &str,
            _: &str,
            _: u32,
        ) -> Result<String, nomifun_common::AppError> {
            unreachable!("review only uses the json seam")
        }

        async fn complete_json_with_thinking(
            &self,
            _: Option<(&str, &str)>,
            _: &str,
            user: &str,
            _: u32,
            _: Option<f32>,
        ) -> Result<String, nomifun_common::AppError> {
            self.prompts.lock().unwrap().push(user.to_owned());
            let bucket = if user.contains("三角形") {
                &self.reject
            } else {
                &self.pass
            };
            let mut guard = bucket.lock().unwrap();
            guard
                .pop_front()
                .unwrap_or_else(|| Err(nomifun_common::AppError::Internal("script exhausted".into())))
        }
    }

    /// 契约面合法的打回结论（两机械面关臂下 problems 直通，无表/无裁决行）。
    fn reject_verdict() -> Result<String, nomifun_common::AppError> {
        Ok(serde_json::to_string(&serde_json::json!({
            "verdict": "reject",
            "problems": [
                { "node": "", "field": "mints",
                  "issue": "「三角形」定义折入未在册名词「线段」「内角」，查无出处",
                  "advice": "并入本批某提名定义改写绕开，或并入某节点 teaches 挂号自教" }
            ]
        }))
        .unwrap())
    }

    fn pass_verdict() -> Result<String, nomifun_common::AppError> {
        Ok(serde_json::to_string(&serde_json::json!({ "verdict": "pass" })).unwrap())
    }

    /// 夹具机械面（rs5 R-b 钉装配）：reject 锚的点名派生必指名折叠名词
    /// （线段/内角）且 known 面不含它们；pass 锚的点名派生必须干净（批文本
    /// 全落已知面）且 known 面含已教名与三铸名。Scripted 注入不起真模型。
    #[tokio::test]
    #[serial_test::serial]
    async fn fixtures_assemble_locked_directions_with_clean_pass_naming() {
        // 两机械面关臂：夹具机械面只看批装配 + 点名派生（回包内容不相干）。
        let _provenance = nomifun_learning::switch_env_guard(
            nomifun_learning::REVIEW_PROVENANCE_SWITCH_ENV,
            Some("off"),
        );
        let _fragments = nomifun_learning::switch_env_guard(
            nomifun_learning::REVIEW_FRAGMENTS_SWITCH_ENV,
            Some("off"),
        );
        let scripted: Arc<dyn nomifun_learning::LearningCompleter> =
            Arc::new(ScriptedReplay::new(vec![pass_verdict()], vec![pass_verdict()]));

        let reject = reject_anchor_fixture();
        // known 面（登记表最小造数投影）：折叠名词查无出处。
        for folded in ["线段", "内角"] {
            assert!(
                !reject.known.iter().any(|name| name.contains(folded)),
                "折叠名词 {folded} 不得在 reject 夹具的已知面"
            );
        }
        let (readouts, naming) = replay_fixture_runs(
            scripted.clone(),
            None,
            &reject,
            0,
            1,
            None,
        )
            .await
            .unwrap();
        assert_eq!(readouts.len(), 1);
        assert!(
            naming.iter().any(|term| term.contains("线段"))
                && naming.iter().any(|term| term.contains("内角")),
            "reject 夹具点名派生必须指名折叠名词：{naming:?}"
        );

        let pass = pass_anchor_fixture();
        for taught in [
            "调用栈",
            "函数定义",
            "值存储位置",
            "变量绑定",
            "参数传递",
            "程序输出",
            "栈帧分配",
            "堆分配",
            "求值策略",
        ] {
            assert!(
                pass.known.iter().any(|name| name == taught),
                "pass 夹具已知面缺已教名/铸名：{taught}"
            );
        }
        let (_, pass_naming) = replay_fixture_runs(
            scripted.clone(),
            None,
            &pass,
            0,
            1,
            None,
        )
            .await
            .unwrap();
        assert!(
            pass_naming.is_empty(),
            "pass 夹具点名派生必须干净（批文本全落已知面）：{pass_naming:?}"
        );
    }

    /// G 夹具（11-20 live 批原文，readout-only 形态）：装配成功（批 JSON
    /// 原文逐字可解析 + 三节点/三铸名/assumes 名近似 known 面在场）+
    /// `direction: None`（真机 2026-11-20 实录：薄面近似下评审 3/3 正确
    /// 打回——「pass 期望」在近似 known 面上无构造性保证，不冒充方向锚）。
    /// **不断言「派生干净」**——真实形态点名清单本就不干净（本跑实录
    /// naming_derived ~100 词），naming 只读不判。
    #[tokio::test]
    #[serial_test::serial]
    async fn live_batch_fixture_assembles_and_counts_direction_honestly() {
        let _provenance = nomifun_learning::switch_env_guard(
            nomifun_learning::REVIEW_PROVENANCE_SWITCH_ENV,
            Some("off"),
        );
        let _fragments = nomifun_learning::switch_env_guard(
            nomifun_learning::REVIEW_FRAGMENTS_SWITCH_ENV,
            Some("off"),
        );
        // Scripted 按词分流：live 批不含「三角形」→ 全走 pass 桶（3 跑全放行）。
        let scripted: Arc<dyn nomifun_learning::LearningCompleter> =
            Arc::new(ScriptedReplay::new(
            Vec::new(),
            vec![pass_verdict(), pass_verdict(), pass_verdict()],
            ));
        let live = live_real_batch_fixture();
        // 装配成功：批 JSON 原文可解析且三节点 teaches/三铸名/known 近似面在场。
        assert_eq!(live.batch.nodes.len(), 3, "11-20 live 批三节点");
        assert_eq!(live.batch.mints.len(), 3, "随批三铸名");
        let teaches: Vec<&str> = live
            .batch
            .nodes
            .iter()
            .flat_map(|node| node.teaches.iter().map(|teach| teach.name.as_str()))
            .collect();
        assert_eq!(teaches, ["栈帧分配", "堆分配", "求值策略"]);
        let mints: Vec<&str> = live
            .batch
            .mints
            .iter()
            .map(|mint| mint.canonical.as_str())
            .collect();
        assert_eq!(mints, ["栈帧分配", "堆分配", "求值策略"]);
        for name in [
            "函数定义",
            "调用栈",
            "值存储位置",
            "变量绑定",
            "参数传递",
            "程序输出",
            "栈帧分配",
            "堆分配",
            "求值策略",
        ] {
            assert!(
                live.known.iter().any(|known_name| known_name == name),
                "live 夹具 known 近似面缺 assumes/铸名：{name}"
            );
        }
        // readout-only：direction 无构造性保证 → None，不进方向汇总；方向
        // 计数只在显式给锚时进行（Scripted 3 跑全放行 + 显式 pass 锚 → 3/3）。
        assert!(
            live.direction.is_none(),
            "live 夹具是 readout-only，不得冒充方向锚（真机实录见夹具文档）"
        );
        let (readouts, _naming) = replay_fixture_runs(
            scripted.clone(),
            None,
            &live,
            0,
            3,
            None,
        )
            .await
            .unwrap();
        let hits = readouts
            .iter()
            .filter(|readout| readout.direction_hit(ReplayDirection::PassAnchor))
            .count();
        assert_eq!(
            hits,
            3,
            "三跑全放行 → 显式 pass 锚下照实记账（readout 形态不判派生）：{readouts:?}"
        );
        assert!(readouts.iter().all(|readout| !readout.degraded));
    }

    /// 断言计数与 flaky 记账（Scripted 三跑）：reject 桶 2 拒 1 放 →
    /// hits=2/3、flaky=1/3；全放行臂 → flaky=3/3 照记（锁定方向口径：
    /// readout 如实，不在此判 EXIT）。
    #[tokio::test]
    #[serial_test::serial]
    async fn direction_counting_records_flaky_without_gating() {
        let _provenance = nomifun_learning::switch_env_guard(
            nomifun_learning::REVIEW_PROVENANCE_SWITCH_ENV,
            Some("off"),
        );
        let _fragments = nomifun_learning::switch_env_guard(
            nomifun_learning::REVIEW_FRAGMENTS_SWITCH_ENV,
            Some("off"),
        );
        // reject 桶：2 拒 1 放（第 3 跑模型放行 = flaky 现场）。
        let scripted: Arc<dyn nomifun_learning::LearningCompleter> =
            Arc::new(ScriptedReplay::new(
            vec![reject_verdict(), reject_verdict(), pass_verdict()],
            Vec::new(),
            ));
        let (readouts, _) = replay_fixture_runs(
            scripted.clone(),
            None,
            &reject_anchor_fixture(),
            0,
            3,
            None,
        )
            .await
            .unwrap();
        let hits = readouts
            .iter()
            .filter(|readout| readout.direction_hit(ReplayDirection::RejectAnchor))
            .count();
        assert_eq!(hits, 2, "2 拒 1 放 → hits=2/3：{readouts:?}");
        assert_eq!(3 - hits, 1, "flaky=1/3 记账");
        assert!(readouts.iter().all(|readout| !readout.degraded));

        // 全放行臂：3 跑全放行 → flaky=3/3（票面「不达 100% 照记」的记账面
        // ——方向翻转只在 readout 留痕，EXIT 判定另测）。
        let scripted: Arc<dyn nomifun_learning::LearningCompleter> =
            Arc::new(ScriptedReplay::new(
            vec![pass_verdict(), pass_verdict(), pass_verdict()],
            Vec::new(),
            ));
        let (readouts, _) = replay_fixture_runs(
            scripted.clone(),
            None,
            &reject_anchor_fixture(),
            0,
            3,
            None,
        )
            .await
            .unwrap();
        let hits = readouts
            .iter()
            .filter(|readout| readout.direction_hit(ReplayDirection::RejectAnchor))
            .count();
        assert_eq!(hits, 0, "全放行 → 方向全灭：{readouts:?}");
        assert_eq!(3 - hits, 3, "flaky=3/3 照记");
    }

    /// 降级跑不计方向命中（静默降级放行 = watch 面）：桶空 = 传输双败 →
    /// degraded=true、direction_hit=false（cfg(test) 退避为零）。
    #[tokio::test]
    #[serial_test::serial]
    async fn degraded_runs_are_not_direction_hits() {
        let _provenance = nomifun_learning::switch_env_guard(
            nomifun_learning::REVIEW_PROVENANCE_SWITCH_ENV,
            Some("off"),
        );
        let _fragments = nomifun_learning::switch_env_guard(
            nomifun_learning::REVIEW_FRAGMENTS_SWITCH_ENV,
            Some("off"),
        );
        let scripted: Arc<dyn nomifun_learning::LearningCompleter> =
            Arc::new(ScriptedReplay::new(Vec::new(), Vec::new()));
        let (readouts, _) = replay_fixture_runs(
            scripted.clone(),
            None,
            &reject_anchor_fixture(),
            0,
            1,
            None,
        )
            .await
            .unwrap();
        assert_eq!(readouts.len(), 1);
        assert!(readouts[0].degraded, "桶空传输双败 → 评审缺席：{readouts:?}");
        assert!(!readouts[0].direction_hit(ReplayDirection::RejectAnchor));
        assert_eq!(readouts[0].verdict_word(), "degraded");
    }

    /// EXIT 语义（smoke「唯一硬判据 = 全灭 0/n」方向面）：夹具全部评审
    /// 缺席 → 非零；有任一有效结论 → 成功（方向翻转不改变 EXIT）。F②：
    /// 退出码单源（函数直接返回 ExitCode，调用点不再复写常量 2）。
    #[test]
    fn exit_code_gates_only_on_total_review_absence() {
        assert_eq!(review_replay_exit_code(false), ExitCode::SUCCESS);
        assert_eq!(review_replay_exit_code(true), ExitCode::from(2));
    }

    /// calls.jsonl 增量 usage 聚合：reasoning 求和、absent/error 行如实跳过、
    /// skip 推进后增量为零；文件缺席 = (0, None)（不冒充读数）。F①：无
    /// 失败路径，返回裸元组。
    #[test]
    fn usage_delta_since_sums_reasoning_and_treats_absent_as_none() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("calls.jsonl");
        std::fs::write(
            &log,
            concat!(
                r#"{"usage":{"input_tokens":10,"output_tokens":100,"reasoning_tokens":9561}}"#, "\n",
                r#"{"usage":"absent"}"#, "\n",
                r#"{"ok":false,"error":"boom"}"#, "\n",
            ),
        )
        .unwrap();
        let mut skip = 0usize;
        let (calls, reasoning) = usage_delta_since(Some(&log), &mut skip);
        assert_eq!(calls, 3);
        assert_eq!(reasoning, Some(9561));
        // skip 已推进：无新行 = 零增量。
        let (calls, reasoning) = usage_delta_since(Some(&log), &mut skip);
        assert_eq!(calls, 0);
        assert_eq!(reasoning, None);
        // 追加一行带 reasoning 的调用 → 增量恰一行。
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
        writeln!(file, r#"{{"usage":{{"reasoning_tokens":28579}}}}"#).unwrap();
        let (calls, reasoning) = usage_delta_since(Some(&log), &mut skip);
        assert_eq!(calls, 1);
        assert_eq!(reasoning, Some(28579));
        // 文件缺席臂。
        let mut skip = 0usize;
        let (calls, reasoning) =
            usage_delta_since(Some(&dir.path().join("missing.jsonl")), &mut skip);
        assert_eq!((calls, reasoning), (0, None));
        let (calls, reasoning) = usage_delta_since(None, &mut skip);
        assert_eq!((calls, reasoning), (0, None));
    }

    /// 跨夹具游标（2026-11-24 真机实锤的计数 bug）：calls.jsonl 整次运行
    /// 共用一个文件、跨夹具累积；`consumed_lines` 曾在每个夹具开头归零，
    /// 于是非首夹具首跑的读数混入前面夹具的全部行（真机：放行锚首跑报
    /// `llm_calls=4`、live 夹具报 `7`，实为各 1 次；reasoning 同样被累加）。
    /// 修法：夹具开始时把游标定位到文件**当前**行数，只消费本夹具的新增行。
    #[test]
    fn archive_cursor_starts_at_the_current_end_so_each_fixture_counts_only_its_own_calls() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("calls.jsonl");
        // 夹具 A 已经落了 3 行。
        std::fs::write(
            &log,
            concat!(
                r#"{"usage":{"reasoning_tokens":20653}}"#, "\n",
                r#"{"usage":{"reasoning_tokens":20653}}"#, "\n",
                r#"{"usage":{"reasoning_tokens":20653}}"#, "\n",
            ),
        )
        .unwrap();
        // 夹具 B 开始：游标定位到当前末尾，而不是 0。
        let mut cursor = archive_cursor_at_end(&log);
        // B 的首跑新增 1 行。
        {
            use std::io::Write;
            std::fs::OpenOptions::new()
                .append(true)
                .open(&log)
                .unwrap()
                .write_all(b"{\"usage\":{\"reasoning_tokens\":14007}}\n")
                .unwrap();
        }
        let (calls, reasoning) = usage_delta_since(Some(&log), &mut cursor);
        assert_eq!(calls, 1, "夹具 B 首跑只数自己的 1 次调用，不含夹具 A 的 3 次");
        assert_eq!(reasoning, Some(14007), "reasoning 不混入夹具 A 的读数");
        // 文件缺席/尚不存在：游标为 0（后续增量从文件头算——无前序行可漏）。
        assert_eq!(archive_cursor_at_end(&dir.path().join("absent.jsonl")), 0);
    }

    /// 采样标记破缓存（2026-11-24 真机实锤）：回放臂对同一夹具连跑 N 次，
    /// 请求逐字节相同 → 模型服务端直接返回上一次的答案（第 2/3 次仅 1–3s、
    /// usage 与第 1 次分毫不差、响应逐字节相同）。「N 跑」实为 1 跑——它量
    /// 的是缓存命中率，不是模型方差。修法：每次采样在 system **末尾**追加
    /// 一行采样编号，请求互不相同而被测材料不变。
    #[tokio::test]
    async fn sample_marker_makes_each_request_distinct_without_touching_the_material() {
        use nomifun_learning::LearningCompleter;

        #[derive(Default)]
        struct Capturing {
            systems: std::sync::Mutex<Vec<String>>,
            users: std::sync::Mutex<Vec<String>>,
        }
        #[async_trait::async_trait]
        impl LearningCompleter for Capturing {
            async fn complete(
                &self,
                _model_override: Option<(&str, &str)>,
                _system: &str,
                _user: &str,
                _max_tokens: u32,
            ) -> Result<String, nomifun_common::AppError> {
                unreachable!("回放臂只走 json+thinking")
            }
            async fn complete_json_with_thinking(
                &self,
                _model_override: Option<(&str, &str)>,
                system: &str,
                user: &str,
                _max_tokens: u32,
                _temperature: Option<f32>,
            ) -> Result<String, nomifun_common::AppError> {
                self.systems.lock().unwrap().push(system.to_owned());
                self.users.lock().unwrap().push(user.to_owned());
                Ok("{}".into())
            }
        }

        let inner = std::sync::Arc::new(Capturing::default());
        let system = "你是评审员。\n1. 判据一\n2. 判据二";
        let user = "【待审批次】\n原样材料";
        for sample in 0..3u32 {
            let marked = SampleMarker::new(inner.clone(), sample);
            let _ = marked
                .complete_json_with_thinking(None, system, user, 1024, None)
                .await;
        }
        let systems = inner.systems.lock().unwrap().clone();
        let users = inner.users.lock().unwrap().clone();
        assert_eq!(systems.len(), 3);
        // 被测材料原样在前，标记只追加在末尾。
        for marked in &systems {
            assert!(marked.starts_with(system), "原 system 必须逐字节保留在前面");
            assert!(marked.len() > system.len(), "标记必须追加");
        }
        // 三次请求互不相同（缓存键不同）。
        assert_ne!(systems[0], systems[1]);
        assert_ne!(systems[1], systems[2]);
        // user（被审材料）一字不动。
        assert!(users.iter().all(|u| u == user));
    }

    // ── T1 模式（训练轮逐代重测；票 t1-training-wheels-retest）─────────────
    //
    // `review-replay --t1`：真实批 A（打回锚）/ 真实批 B（放行锚）/ 三角形折叠批
    // （打回锚，对照）各 5 跑；臂由两表义务开关的进程环境变量判定并进输出。

    /// 内嵌文本的 sha256（十六进制）。
    fn sha256_hex(text: &str) -> String {
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        hasher.update(text.as_bytes());
        hex::encode(hasher.finalize())
    }

    /// 内嵌夹具与录制源逐字一致（票面 Acceptance ① 的「内嵌」面）：字节数 +
    /// sha256 是在仓库外源文件上独立算出的已知值——测试不读仓库外路径。批 A/B
    /// = 源文件第 2 行（JSON），已教账 = 已知面源文件第 2 行，学习目标 = 真机
    /// 评审调用【学习目标】块原文。
    #[test]
    fn t1_embedded_fixtures_match_the_recorded_sources_byte_for_byte() {
        for (name, text, bytes, sha256) in [
            (
                "批 A JSON",
                REVIEW_REPLAY_T1_BATCH_A_JSON,
                7454,
                "bc7bd507147f01b77fe9566f63affd0b2b3384d69fe839a9ed0f80ce5c864c09",
            ),
            (
                "批 B JSON",
                REVIEW_REPLAY_T1_BATCH_B_JSON,
                6165,
                "5adc1a1295fbda76d67cee5fc0087e27f4814cd8e71dc9850de9e9cc22edad3d",
            ),
            (
                "已教概念账",
                REVIEW_REPLAY_T1_TAUGHT_SUMMARY,
                1400,
                "de3d01fbe07f72eac8a5159023b3f0a3b99986149d1a66a590b74e6e8dc5e27b",
            ),
            (
                "学习目标",
                REVIEW_REPLAY_T1_GOAL,
                261,
                "51888021f3c38d2fdbd29969288649927e0066453a42f5cf183b187803295a29",
            ),
        ] {
            assert_eq!(
                (text.len(), sha256_hex(text)),
                (bytes, sha256.to_owned()),
                "{name} 内嵌文本与录制源不一致"
            );
        }
    }

    /// T1 三夹具可装配（票面 Acceptance ①）：真实批 A 5 节点 / 批 B 4 节点的
    /// JSON 可解析、方向锚在场（A 打回 / B 放行 / 三角形对照打回），批 A 节点
    /// 标题含「迭代器协议」；真实批的已教账是原文（带 `@档位`），已知面条目数
    /// > 20 且不含 `@`；打回锚的构造性保证 = 缺口名词不在已知面。
    #[test]
    fn t1_fixtures_assemble_real_scale_reject_and_pass_anchors() {
        let fixtures = t1_fixtures();
        let labels: Vec<&str> = fixtures.iter().map(|fixture| fixture.label).collect();
        let directions: Vec<Option<ReplayDirection>> =
            fixtures.iter().map(|fixture| fixture.direction).collect();
        assert_eq!(
            labels,
            ["t1-batch-A-rejected", "t1-batch-B-accepted", "reject-anchor"]
        );
        assert_eq!(
            directions,
            [
                Some(ReplayDirection::RejectAnchor),
                Some(ReplayDirection::PassAnchor),
                Some(ReplayDirection::RejectAnchor),
            ],
            "T1 三夹具都有构造性保证，全部带方向锚"
        );
        let [batch_a, batch_b, triangle] = fixtures.as_slice() else {
            panic!("T1 三夹具");
        };
        assert_eq!(batch_a.batch.nodes.len(), 5, "真实批 A：教练初稿 5 节点");
        assert_eq!(batch_b.batch.nodes.len(), 4, "真实批 B：点修后 4 节点");
        assert!(
            batch_a
                .batch
                .nodes
                .iter()
                .any(|node| node.title.contains("迭代器协议")),
            "批 A 节点标题须含「迭代器协议」"
        );
        // 已知面 = 已教概念账 72 个已知名 + 本批铸名正名与别名（批 A：4 铸名
        // 12 别名；批 B：3 铸名 9 别名——数字是在批 JSON 上独立数出的）。
        assert_eq!(batch_a.known.len(), 72 + 16, "批 A 已知面");
        assert_eq!(batch_b.known.len(), 72 + 12, "批 B 已知面");
        for (fixture, label) in [(batch_a, "批 A"), (batch_b, "批 B")] {
            assert!(fixture.known.len() > 20, "{label} 已知面条目数须 > 20");
            assert!(
                fixture.known.iter().all(|name| !name.contains('@')),
                "{label} 已知名不得带 @档位 后缀：{:?}",
                fixture.known
            );
            assert_eq!(
                fixture.taught_summary.as_deref(),
                Some(REVIEW_REPLAY_T1_TAUGHT_SUMMARY),
                "{label} 的已教账须是原文（taught_summary），不是已知名的拼接"
            );
            assert_eq!(fixture.goal, REVIEW_REPLAY_T1_GOAL, "{label} 的学习目标");
        }
        // 打回锚的构造性保证：真机打回的理由（迭代器协议定义依赖的四个名词）
        // 不在批 A 的已知面。
        for gap in ["容器", "接口", "元素", "消费方"] {
            assert!(
                !batch_a.known.iter().any(|name| name == gap),
                "缺口名词 {gap} 不得在批 A 的已知面"
            );
        }
        // 对照夹具沿用默认模式那一个（原样）。
        assert_eq!(triangle.known, ["三角形", "图形"]);
        assert!(triangle.taught_summary.is_none());
    }

    /// T1 批 A 的机械面（打回锚的构造性保证，真机点名清单同形）：点名派生须
    /// 指名缺口名词（容器/接口/元素/消费方）；本批自己的铸名不得以未着落片段
    /// 进清单——生产 `gate_batch` 把本批铸名正名与别名并进已知名池，夹具走同
    /// 一道缝（真机清单里没有本批铸名）。Scripted 注入不起真模型。
    #[tokio::test]
    #[serial_test::serial]
    async fn t1_batch_a_naming_calls_out_gap_nouns_but_not_its_own_mints() {
        // 两机械面关臂：点名清单在开关之前派生（`replay_concept_review`），
        // 这里只看派生面；回包内容不相干。
        let _provenance = nomifun_learning::switch_env_guard(
            nomifun_learning::REVIEW_PROVENANCE_SWITCH_ENV,
            Some("off"),
        );
        let _fragments = nomifun_learning::switch_env_guard(
            nomifun_learning::REVIEW_FRAGMENTS_SWITCH_ENV,
            Some("off"),
        );
        // 批 A 不含「三角形」→ ScriptedReplay 全走 pass 桶。
        let scripted: Arc<dyn nomifun_learning::LearningCompleter> =
            Arc::new(ScriptedReplay::new(Vec::new(), vec![pass_verdict()]));
        let fixtures = t1_fixtures();
        let [batch_a, ..] = fixtures.as_slice() else {
            panic!("T1 三夹具");
        };
        let (_readouts, naming) = replay_fixture_runs(scripted, None, batch_a, 0, 1, None)
            .await
            .unwrap();
        for gap in ["容器", "接口", "元素", "消费方"] {
            assert!(
                naming.iter().any(|term| term.contains(gap)),
                "批 A 点名派生须指名缺口名词 {gap}：{naming:?}"
            );
        }
        for own in ["迭代器协议", "结果类型", "引用计数", "原子操作"] {
            assert!(
                naming.iter().all(|term| !term.contains(own)),
                "本批铸名 {own} 不得以未着落片段进点名清单：{naming:?}"
            );
        }
    }

    /// 已知面解析：`概念@apply` → `概念`（已会声明无档位，原样）；顺序保留；
    /// 同名不重复引入（已教账与已会声明同名时只留一条）；尾部括注不进概念名。
    #[test]
    fn t1_known_names_strip_tiers_keep_order_and_never_duplicate() {
        let summary = format!(
            "堆分配@apply、调用栈@know、变量绑定、堆分配{note}",
            note = "（尾部无 @ 档位者为学习者已会声明：视为已掌握，等同已知，不要再为其安排教学）"
        );
        assert_eq!(
            t1_known_names(&summary),
            ["堆分配", "调用栈", "变量绑定"],
            "剥档位与括注、保序、同名只留一条"
        );
        // 真实已教账：72 个概念——条目数与首尾是在源文件上独立数出的已知值。
        let names = t1_known_names(REVIEW_REPLAY_T1_TAUGHT_SUMMARY);
        assert_eq!(names.len(), 72);
        assert_eq!(names.first().map(String::as_str), Some("临界区"));
        assert_eq!(names.last().map(String::as_str), Some("错误行号"));
    }

    /// 臂判定（票面 R-a，取值面）：两开关都未设 = on 臂；两者都是 off 取值 =
    /// off 臂；只关一个 = 无法归类的臂，报错并点名两个变量。off 取值与两个
    /// 机制自己的开关同语义（off/0/false，大小写与首尾空白宽容）。
    #[test]
    fn t1_arm_follows_both_table_switches_and_rejects_a_half_set_pair() {
        // 两开关同开（未设或非 off 取值）= on 臂。
        for (provenance, fragments) in [
            (None, None),
            (Some("on"), None),
            (None, Some("1")),
            (Some("on"), Some("true")),
        ] {
            assert_eq!(
                t1_arm_from_switch_values(provenance, fragments),
                Ok(T1Arm::On),
                "{provenance:?} / {fragments:?}"
            );
        }
        // 两开关同关 = off 臂。
        for (provenance, fragments) in [
            (Some("off"), Some("off")),
            (Some("0"), Some(" OFF ")),
            (Some("false"), Some("False")),
        ] {
            assert_eq!(
                t1_arm_from_switch_values(provenance, fragments),
                Ok(T1Arm::Off),
                "{provenance:?} / {fragments:?}"
            );
        }
        // 只关一个（任一个）= 报错，错误信息点名两个变量。
        for (provenance, fragments) in [
            (Some("off"), None),
            (None, Some("off")),
            (Some("off"), Some("on")),
            (Some("on"), Some("0")),
        ] {
            let error = t1_arm_from_switch_values(provenance, fragments)
                .expect_err("只关一个开关不是任何一臂");
            assert!(error.contains(nomifun_learning::REVIEW_PROVENANCE_SWITCH_ENV));
            assert!(error.contains(nomifun_learning::REVIEW_FRAGMENTS_SWITCH_ENV));
        }
    }

    /// 臂的进程读数（env 是进程全局态：`#[serial]` + Drop 恢复守卫——仓库
    /// 铁律）：两开关未设 → on；两者 off → off；只设一个 → 报错。
    #[test]
    #[serial_test::serial]
    fn t1_current_arm_reads_the_process_switches() {
        let _provenance = nomifun_learning::switch_env_guard(
            nomifun_learning::REVIEW_PROVENANCE_SWITCH_ENV,
            None,
        );
        let _fragments = nomifun_learning::switch_env_guard(
            nomifun_learning::REVIEW_FRAGMENTS_SWITCH_ENV,
            None,
        );
        assert_eq!(t1_current_arm(), Ok(T1Arm::On), "两开关未设 = on 臂");
        {
            let _off_provenance = nomifun_learning::switch_env_guard(
                nomifun_learning::REVIEW_PROVENANCE_SWITCH_ENV,
                Some("off"),
            );
            let _off_fragments = nomifun_learning::switch_env_guard(
                nomifun_learning::REVIEW_FRAGMENTS_SWITCH_ENV,
                Some("off"),
            );
            assert_eq!(t1_current_arm(), Ok(T1Arm::Off), "两者 off = off 臂");
        }
        {
            let _off_provenance = nomifun_learning::switch_env_guard(
                nomifun_learning::REVIEW_PROVENANCE_SWITCH_ENV,
                Some("off"),
            );
            assert!(t1_current_arm().is_err(), "只关挂号表 = 报错");
        }
        {
            let _off_fragments = nomifun_learning::switch_env_guard(
                nomifun_learning::REVIEW_FRAGMENTS_SWITCH_ENV,
                Some("off"),
            );
            assert!(t1_current_arm().is_err(), "只关碎片面 = 报错");
        }
        assert_eq!(t1_current_arm(), Ok(T1Arm::On), "守卫退出后恢复未设");
    }

    /// T1 三夹具的 Scripted completer：按 prompt 关键词分桶——首个命中的桶
    /// 胜，全不中落末桶。「读改写」只在批 A（原子操作节点的标题与意图；批 B
    /// 只在 note 里提了一句已删的「原子操作」铸名，不含它——按「原子操作」
    /// 分流会把批 B 误送进批 A 桶），「三角形」只在对照夹具，其余 = 批 B。
    /// 桶空 = Err（传输臂注入——两连败降级；cfg(test) 下 rs4 退避常量为零
    /// 不减速）。
    struct ScriptedT1Replay {
        /// (路由关键词, 桶)；末桶关键词为空 = 兜底。
        buckets: Vec<(
            &'static str,
            std::sync::Mutex<VecDeque<Result<String, nomifun_common::AppError>>>,
        )>,
        /// 捕获的评审 system 面（采样编号断言用）。
        systems: std::sync::Mutex<Vec<String>>,
    }

    impl ScriptedT1Replay {
        /// 桶序固定：(批 A, 对照三角形, 批 B 兜底)。
        fn new(
            batch_a: Vec<Result<String, nomifun_common::AppError>>,
            triangle: Vec<Result<String, nomifun_common::AppError>>,
            batch_b: Vec<Result<String, nomifun_common::AppError>>,
        ) -> Self {
            Self {
                buckets: vec![
                    ("读改写", std::sync::Mutex::new(batch_a.into())),
                    ("三角形", std::sync::Mutex::new(triangle.into())),
                    ("", std::sync::Mutex::new(batch_b.into())),
                ],
                systems: std::sync::Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait::async_trait]
    impl nomifun_learning::LearningCompleter for ScriptedT1Replay {
        async fn complete(
            &self,
            _: Option<(&str, &str)>,
            _: &str,
            _: &str,
            _: u32,
        ) -> Result<String, nomifun_common::AppError> {
            unreachable!("review only uses the json seam")
        }

        async fn complete_json_with_thinking(
            &self,
            _: Option<(&str, &str)>,
            system: &str,
            user: &str,
            _: u32,
            _: Option<f32>,
        ) -> Result<String, nomifun_common::AppError> {
            self.systems.lock().unwrap().push(system.to_owned());
            let (_, bucket) = self
                .buckets
                .iter()
                .find(|(key, _)| !key.is_empty() && user.contains(key))
                .unwrap_or_else(|| {
                    self.buckets
                        .last()
                        .expect("末桶是兜底桶，装配时恒在")
                });
            bucket
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| Err(nomifun_common::AppError::Internal("script exhausted".into())))
        }
    }

    /// T1 每次采样的采样编号唯一（破缓存的前提，见 [`SampleMarker`]）：三夹具
    /// × 5 跑 = 15 次请求的 system 两两不同；同一次运行内运行前缀相同，采样
    /// 编号恰是 0–14 各一次。夹具循环一跑一调 [`replay_fixture_runs`]，编号
    /// 仍按「夹具序 × 每夹具跑数 + 跑序」合成——夹具内同号会让第 2 跑起被
    /// 服务端缓存命中。
    #[tokio::test]
    #[serial_test::serial]
    async fn t1_every_sample_gets_a_distinct_marker_across_fixtures_and_runs() {
        /// `n` 个放行回包（回包不是 Clone，逐个造）。
        fn passes(count: usize) -> Vec<Result<String, nomifun_common::AppError>> {
            (0..count).map(|_| pass_verdict()).collect()
        }
        let _provenance = nomifun_learning::switch_env_guard(
            nomifun_learning::REVIEW_PROVENANCE_SWITCH_ENV,
            Some("off"),
        );
        let _fragments = nomifun_learning::switch_env_guard(
            nomifun_learning::REVIEW_FRAGMENTS_SWITCH_ENV,
            Some("off"),
        );
        let scripted = Arc::new(ScriptedT1Replay::new(passes(5), passes(5), passes(5)));
        run_t1_replay(
            scripted.clone() as Arc<dyn nomifun_learning::LearningCompleter>,
            None,
            None,
            T1Arm::On,
        )
        .await
        .unwrap();
        let systems = scripted.systems.lock().unwrap().clone();
        assert_eq!(systems.len(), 15, "三夹具 × 5 跑");
        // 标记形态：「（采样编号 <运行前缀>-<编号>：…」。
        let markers: Vec<(String, String)> = systems
            .iter()
            .map(|system| {
                let (_, tail) = system
                    .rsplit_once("（采样编号 ")
                    .expect("每次请求的 system 末尾都有采样标记");
                let id = tail.split('：').next().unwrap_or_default();
                let (run_prefix, sample) = id
                    .split_once('-')
                    .unwrap_or_else(|| panic!("采样编号须为「运行前缀-编号」：{id}"));
                (run_prefix.to_owned(), sample.to_owned())
            })
            .collect();
        let run_prefixes: std::collections::BTreeSet<String> =
            markers.iter().map(|(prefix, _)| prefix.clone()).collect();
        assert_eq!(
            run_prefixes.len(),
            1,
            "同一次运行内运行前缀相同：{run_prefixes:?}"
        );
        assert_eq!(
            markers.iter().map(|(_, sample)| sample.clone()).collect::<Vec<_>>(),
            (0..15).map(|sample| sample.to_string()).collect::<Vec<_>>(),
            "采样编号 0–14 各一次"
        );
        let unique: std::collections::BTreeSet<&String> = systems.iter().collect();
        assert_eq!(unique.len(), systems.len(), "15 次请求的 system 两两不同");
    }

    /// 运行前缀破「重跑被缓存」：采样编号在进程内是确定的，同一臂中断后
    /// 重跑若请求逐字节相同，整臂会被服务端缓存命中而读数看不出来。不同
    /// 运行前缀下同一采样编号的标记必须不同——重跑必然是新请求。
    #[tokio::test]
    async fn sample_marker_differs_across_run_prefixes_so_a_rerun_is_never_cached() {
        use nomifun_learning::LearningCompleter;

        #[derive(Default)]
        struct Capturing(std::sync::Mutex<Vec<String>>);
        #[async_trait::async_trait]
        impl LearningCompleter for Capturing {
            async fn complete(
                &self,
                _model_override: Option<(&str, &str)>,
                _system: &str,
                _user: &str,
                _max_tokens: u32,
            ) -> Result<String, nomifun_common::AppError> {
                unreachable!("回放臂只走 json+thinking")
            }
            async fn complete_json_with_thinking(
                &self,
                _model_override: Option<(&str, &str)>,
                system: &str,
                _user: &str,
                _max_tokens: u32,
                _temperature: Option<f32>,
            ) -> Result<String, nomifun_common::AppError> {
                self.0.lock().unwrap().push(system.to_owned());
                Ok("{}".into())
            }
        }

        /// 用给定运行前缀发一次请求，返回内层实际收到的 system。
        async fn captured_system(run_prefix: &str) -> String {
            let inner = Arc::new(Capturing::default());
            let marker = SampleMarker::with_run_prefix(inner.clone(), run_prefix, 7);
            let _ = marker
                .complete_json_with_thinking(None, "系统提示", "材料", 1024, None)
                .await;
            let captured = inner.0.lock().unwrap().clone();
            captured
                .into_iter()
                .next()
                .expect("内层恰好收到一次请求")
        }
        let first_run = captured_system("1700000000000").await;
        let rerun = captured_system("1700000000001").await;
        assert_ne!(
            first_run, rerun,
            "同一采样编号、不同运行前缀 → 请求不同（重跑不被缓存）"
        );
        assert!(
            first_run.starts_with("系统提示") && first_run.contains("1700000000000-7"),
            "原 system 在前、标记含运行前缀与编号：{first_run}"
        );
    }

    /// T1 汇总（票面 R-d/R-e 读数面）：Scripted 批 A（打回锚）3 拒 2 放 →
    /// 命中 3/5；批 B（放行锚）5 放 → 5/5；三角形对照（打回锚）4 拒后桶空 →
    /// 降级计 1、不算命中（hits=4/5）。汇总表每行带臂名、逐跑结论词、命中与
    /// 降级。
    #[tokio::test]
    #[serial_test::serial]
    async fn t1_summary_counts_direction_hits_and_degraded_runs_per_fixture() {
        let _provenance = nomifun_learning::switch_env_guard(
            nomifun_learning::REVIEW_PROVENANCE_SWITCH_ENV,
            Some("off"),
        );
        let _fragments = nomifun_learning::switch_env_guard(
            nomifun_learning::REVIEW_FRAGMENTS_SWITCH_ENV,
            Some("off"),
        );
        let scripted: Arc<dyn nomifun_learning::LearningCompleter> =
            Arc::new(ScriptedT1Replay::new(
                vec![
                    reject_verdict(),
                    reject_verdict(),
                    reject_verdict(),
                    pass_verdict(),
                    pass_verdict(),
                ],
                vec![
                    reject_verdict(),
                    reject_verdict(),
                    reject_verdict(),
                    reject_verdict(),
                ],
                vec![
                    pass_verdict(),
                    pass_verdict(),
                    pass_verdict(),
                    pass_verdict(),
                    pass_verdict(),
                ],
            ));
        let readouts = run_t1_replay(scripted, None, None, T1Arm::Off)
            .await
            .unwrap();
        let by_label = |label: &str| {
            readouts
                .iter()
                .find(|readout| readout.label == label)
                .unwrap_or_else(|| panic!("汇总里缺夹具 {label}"))
        };
        let batch_a = by_label("t1-batch-A-rejected");
        assert_eq!(batch_a.direction, ReplayDirection::RejectAnchor);
        assert_eq!(batch_a.runs.len(), 5, "票面 R-c：每夹具每臂 5 次采样");
        assert_eq!(
            (batch_a.hits(), batch_a.degraded()),
            (3, 0),
            "批 A 3 拒 2 放 → 打回锚命中 3/5"
        );
        let batch_b = by_label("t1-batch-B-accepted");
        assert_eq!(batch_b.direction, ReplayDirection::PassAnchor);
        assert_eq!(
            (batch_b.hits(), batch_b.degraded()),
            (5, 0),
            "批 B 5 放 → 放行锚命中 5/5"
        );
        let triangle = by_label("reject-anchor");
        assert_eq!(
            (triangle.direction, triangle.runs.len()),
            (ReplayDirection::RejectAnchor, 5)
        );
        assert_eq!(
            (triangle.hits(), triangle.degraded()),
            (4, 1),
            "4 拒 + 1 降级：降级单计 1，不算命中"
        );
        assert!(triangle.runs.iter().any(|run| run.degraded));

        // 汇总表：每夹具一行，带臂名、逐跑结论词、命中与降级。
        let table = t1_summary_table(T1Arm::Off, &readouts);
        let row = |label: &str| {
            table
                .lines()
                .find(|line| line.contains(&format!("fixture={label} ")))
                .unwrap_or_else(|| panic!("汇总表缺 {label} 行：\n{table}"))
                .to_owned()
        };
        let row_a = row("t1-batch-A-rejected");
        assert!(row_a.contains("arm=off"), "{row_a}");
        assert!(
            row_a.contains("reject(problems=1) reject(problems=1) reject(problems=1) pass pass"),
            "逐跑结论词按跑序：{row_a}"
        );
        assert!(row_a.contains("hits=3/5") && row_a.contains("degraded=0/5"), "{row_a}");
        let row_b = row("t1-batch-B-accepted");
        assert!(row_b.contains("arm=off") && row_b.contains("hits=5/5"), "{row_b}");
        let row_triangle = row("reject-anchor");
        assert!(
            row_triangle.contains("hits=4/5") && row_triangle.contains("degraded=1/5"),
            "{row_triangle}"
        );
    }

    /// T1 模式不影响默认模式：不传 `--t1` 时夹具表仍是原来的三个、原顺序
    /// （live 夹具仍是 readout-only、已教账仍由已知名拼接、批内容原样）；只有
    /// 传了 `--t1` 才换成 T1 三夹具。
    #[test]
    fn default_mode_keeps_its_three_fixtures_unless_t1_is_asked_for() {
        let default = review_replay_fixtures(false);
        let labels: Vec<&str> = default.iter().map(|fixture| fixture.label).collect();
        assert_eq!(labels, ["reject-anchor", "pass-anchor", "live-real-batch"]);
        let directions: Vec<Option<ReplayDirection>> =
            default.iter().map(|fixture| fixture.direction).collect();
        assert_eq!(
            directions,
            [
                Some(ReplayDirection::RejectAnchor),
                Some(ReplayDirection::PassAnchor),
                None,
            ],
            "live 夹具仍是 readout-only"
        );
        let [reject, pass, live] = default.as_slice() else {
            panic!("默认三夹具");
        };
        assert_eq!(reject.known, ["三角形", "图形"]);
        assert_eq!(
            reject.batch.mints[0].definition,
            "由三条线段围成的图形，内角和是 180 度。"
        );
        assert_eq!(pass.batch.nodes.len(), 3);
        assert_eq!(live.batch.nodes.len(), 3);
        assert!(
            default
                .iter()
                .all(|fixture| fixture.taught_summary.is_none()),
            "默认夹具的已教账仍由已知名拼接（原行为）"
        );

        let t1 = review_replay_fixtures(true);
        assert_eq!(
            t1.iter().map(|fixture| fixture.label).collect::<Vec<_>>(),
            ["t1-batch-A-rejected", "t1-batch-B-accepted", "reject-anchor"],
            "--t1 才换成 T1 三夹具"
        );
    }

    // ── 档案重放模式（`review-replay --replay-archive`）──────────────────────

    /// 档案重放的 Scripted completer：按调用序弹出预置回包，并捕获每次请求的
    /// system/user（透传断言面）。
    #[derive(Default)]
    struct ScriptedArchive {
        replies: std::sync::Mutex<VecDeque<Result<String, nomifun_common::AppError>>>,
        systems: std::sync::Mutex<Vec<String>>,
        users: std::sync::Mutex<Vec<String>>,
    }

    impl ScriptedArchive {
        fn new(replies: Vec<Result<String, nomifun_common::AppError>>) -> Self {
            Self {
                replies: std::sync::Mutex::new(replies.into()),
                ..Default::default()
            }
        }
    }

    #[async_trait::async_trait]
    impl nomifun_learning::LearningCompleter for ScriptedArchive {
        async fn complete(
            &self,
            _: Option<(&str, &str)>,
            _: &str,
            _: &str,
            _: u32,
        ) -> Result<String, nomifun_common::AppError> {
            unreachable!("review only uses the json seam")
        }

        async fn complete_json_with_thinking(
            &self,
            _: Option<(&str, &str)>,
            system: &str,
            user: &str,
            _: u32,
            _: Option<f32>,
        ) -> Result<String, nomifun_common::AppError> {
            self.systems.lock().unwrap().push(system.to_owned());
            self.users.lock().unwrap().push(user.to_owned());
            self.replies
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| {
                    Err(nomifun_common::AppError::Internal("script exhausted".into()))
                })
        }
    }

    /// 写一份三行的调用档案（行形状同 `ArchivingCompleter`）：第 1 行是一次评审
    /// 调用，返回它的 user 原文——评审 user 的典型形态：多段、带引号与换行。
    fn write_call_archive() -> (tempfile::TempDir, PathBuf, String) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("calls.jsonl");
        let user = concat!(
            "【学习目标】\n系统学习「编程语言」的核心机制族\n\n",
            "【待审批次】\n{\"nodes\":[{\"title\":\"类型转换\",\"est\":25}]}\n\n",
            "【机械点名清单】\n1. 容器 [definition]\n2. 接口 [definition]\n\n",
            "【提名候选集】\n[{\"concept_id\":\"c-1\",\"name\":\"返回值\"}]",
        )
        .to_owned();
        let lines = [
            serde_json::json!({
                "ts": 1, "method": "complete_json_with_thinking", "ok": true,
                "elapsed_ms": 1, "system_chars": 10, "user_chars": 9,
                "response_chars": 2, "usage": "absent",
                "system": "你是一名学习图教练", "user": "{\"nodes\":[]}", "response": "{}",
            }),
            serde_json::json!({
                "ts": 2, "method": "complete_json_with_thinking", "ok": true,
                "elapsed_ms": 300692, "system_chars": 6663,
                "user_chars": user.chars().count(), "response_chars": 8906,
                "usage": {"input_tokens": 1, "output_tokens": 2, "reasoning_tokens": 3},
                "system": "你是一名概念评审员", "user": user, "response": "{\"verdict\":\"reject\"}",
            }),
            serde_json::json!({
                "ts": 3, "method": "complete_json_with_thinking", "ok": false,
                "elapsed_ms": 5, "system_chars": 4, "user_chars": 5,
                "system": "sys", "user": "{\"k\":1}", "error": "boom",
            }),
        ];
        let text = lines
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&path, text).unwrap();
        (dir, path, user)
    }

    /// user 逐字节透传：档案行的 `user` 原文就是内层 completer 收到的 user
    /// （不渲染、不重装配——【待审批次】、点名清单、候选集全取档案原文）；每次
    /// 采样的 system 带各自的采样标记（两次采样的请求互不相同）。
    #[tokio::test]
    async fn replay_archive_resends_the_archived_user_byte_for_byte() {
        let (_dir, path, archived_user) = write_call_archive();
        let rows = load_archive_rows(&path, &[1]).unwrap();
        assert_eq!(rows.len(), 1, "只取 --rows 点名的行");
        assert_eq!(rows[0].row, 1, "读数行用的是档案里的 0 基行号");
        assert_eq!(rows[0].user.as_bytes(), archived_user.as_bytes());

        let scripted = Arc::new(ScriptedArchive::new(vec![pass_verdict(), pass_verdict()]));
        run_archive_replay(scripted.clone(), None, None, T1Arm::On, &rows, 2)
            .await
            .unwrap();
        let users = scripted.users.lock().unwrap().clone();
        let systems = scripted.systems.lock().unwrap().clone();
        assert_eq!(users.len(), 2, "每行采样 2 次");
        for user in &users {
            assert_eq!(
                user.as_bytes(),
                archived_user.as_bytes(),
                "内层收到的 user 须与档案行逐字节相同"
            );
        }
        assert_ne!(systems[0], systems[1], "两次采样的请求须互不相同（采样标记）");
        for system in &systems {
            assert!(system.contains("（采样编号 "), "采样标记在 system 里：{system}");
        }
    }

    /// system 由当前开关生成、不取档案：on 臂（两开关未设）与 off 臂（两者
    /// off）下内层收到的 system 不同；off 臂不含 `term_provenance` 与碎片裁决
    /// 的输出契约段，on 臂含挂号表输出契约。
    #[tokio::test]
    #[serial_test::serial]
    async fn replay_archive_system_follows_the_table_switches() {
        /// 跑一次采样，返回内层收到的 system 去掉末尾采样标记后的正文。
        async fn base_system() -> String {
            let (_dir, path, _user) = write_call_archive();
            let rows = load_archive_rows(&path, &[1]).unwrap();
            let scripted = Arc::new(ScriptedArchive::new(vec![pass_verdict()]));
            run_archive_replay(scripted.clone(), None, None, T1Arm::On, &rows, 1)
                .await
                .unwrap();
            let systems = scripted.systems.lock().unwrap().clone();
            let system = systems.into_iter().next().expect("一次采样一条 system");
            system
                .split("\n\n（采样编号 ")
                .next()
                .unwrap_or_default()
                .to_owned()
        }

        let _provenance = nomifun_learning::switch_env_guard(
            nomifun_learning::REVIEW_PROVENANCE_SWITCH_ENV,
            None,
        );
        let _fragments = nomifun_learning::switch_env_guard(
            nomifun_learning::REVIEW_FRAGMENTS_SWITCH_ENV,
            None,
        );
        let system_on = base_system().await;
        let _off_provenance = nomifun_learning::switch_env_guard(
            nomifun_learning::REVIEW_PROVENANCE_SWITCH_ENV,
            Some("off"),
        );
        let _off_fragments = nomifun_learning::switch_env_guard(
            nomifun_learning::REVIEW_FRAGMENTS_SWITCH_ENV,
            Some("off"),
        );
        let system_off = base_system().await;
        assert_ne!(system_on, system_off, "两开关须改变 system");
        assert!(
            system_on.contains("term_provenance"),
            "on 臂 system 须含挂号表输出契约（{} 字）",
            system_on.len()
        );
        assert!(
            !system_off.contains("term_provenance"),
            "off 臂 system 不得含 term_provenance"
        );
        assert!(
            !system_off.contains("【碎片裁决 fragments"),
            "off 臂 system 不得含碎片裁决输出契约段"
        );
    }

    /// 回包读数不中止整轮：合法 reject / 截断 / 呓语 → unparsed / 传输失败 →
    /// error，逐采样照实记录并继续，后面的采样照常得出结论；读不出的回包不记
    /// 成 pass。
    #[tokio::test]
    async fn replay_archive_records_unparseable_and_failed_samples_without_aborting() {
        let (_dir, path, _user) = write_call_archive();
        let rows = load_archive_rows(&path, &[1]).unwrap();
        let reject = serde_json::to_string(&serde_json::json!({
            "verdict": "reject",
            "problems": [
                { "node": "", "field": "mints",
                  "issue": "「迭代器协议」定义折入未在册名词", "advice": "改写定义" }
            ]
        }))
        .unwrap();
        // 截断：回包停在 problems 数组中间，没有闭合。
        let truncated = "{\"verdict\":\"reject\",\"problems\":[{\"node\":\"\",\"field\":\"mints\"";
        let scripted = Arc::new(ScriptedArchive::new(vec![
            Ok(reject),
            Ok(truncated.to_owned()),
            Ok("好的，我来评审这一批。".into()),
            // 任意传输失败即可——本测试只断言 error 态，不依赖超时值。
            Err(nomifun_common::AppError::Timeout(
                "coach call timed out".into(),
            )),
            pass_verdict(),
        ]));
        let readouts = run_archive_replay(scripted, None, None, T1Arm::Off, &rows, 5)
            .await
            .unwrap();
        let [(_, samples)] = readouts.as_slice() else {
            panic!("一行档案 → 一行读数，读数不得因单次失败而缺席");
        };
        let verdicts: Vec<ArchiveVerdict> = samples
            .iter()
            .map(|(verdict, _)| *verdict)
            .collect();
        assert_eq!(
            verdicts,
            [
                ArchiveVerdict::Reject,
                ArchiveVerdict::Unparsed,
                ArchiveVerdict::Unparsed,
                ArchiveVerdict::Error,
                ArchiveVerdict::Pass,
            ],
            "逐采样照实记录：失败的采样只记自己的结论词，后面的采样继续"
        );
        assert_eq!(
            samples
                .iter()
                .map(|(_, problems)| *problems)
                .collect::<Vec<_>>(),
            [1, 0, 0, 0, 0],
            "problems 行数取自回包（合法 reject 那一次为 1）"
        );
    }
}

#[cfg(test)]
mod loop_replay_tests {
    use super::*;

    /// la1 采样读数行的票面形状（打印与断言共用单源 [`loop_sample_line`]）：
    /// turns / calls_ok=x/y / 三类 token / verdict / problems / versions 全落列；
    /// 缺席 verdict 如实写 absent。
    #[test]
    fn loop_sample_line_carries_the_ticket_shape() {
        let readout = nomifun_ai_agent::learning_review_loop::LoopReplayReadout {
            turns: vec![
                nomifun_ai_agent::learning_review_loop::TurnStat {
                    elapsed_ms: 10,
                    input_tokens: 100,
                    output_tokens: 10,
                    reasoning_tokens: 5,
                    op: "draft_patch_provenance".into(),
                    op_ok: true,
                },
                nomifun_ai_agent::learning_review_loop::TurnStat {
                    elapsed_ms: 5,
                    input_tokens: 200,
                    output_tokens: 20,
                    reasoning_tokens: 6,
                    op: "nonjson".into(),
                    op_ok: false,
                },
            ],
            total: nomifun_ai_agent::learning_review_loop::TotalStat {
                calls: 2,
                elapsed_ms: 15,
                input_tokens: 300,
                output_tokens: 30,
                reasoning_tokens: 11,
                last_turn_in: 200,
            },
            final_verdict: "reject".into(),
            degraded: true,
            final_draft: None,
            final_version: 2,
            draft_conservation: (2, 0),
        };
        let line = loop_sample_line(3, 2, 5, &readout);
        assert!(line.contains("[loop-replay] arm=loop rows=[3] run 2/5:"), "{line}");
        assert!(line.contains("turns=2 calls_ok=1/2"), "{line}");
        assert!(line.contains("elapsed_ms=15 in=300 out=30 reasoning=11"), "{line}");
        assert!(line.contains("verdict=reject problems=absent versions=2"), "{line}");

        let total = loop_total_line(&readout);
        assert_eq!(
            total,
            "[loop-replay] TOTAL calls=2 elapsed_ms=15 reasoning=11 last_turn_in=200",
            "TOTAL 行票面字段（末轮输入 tokens 单列）"
        );
        // verdict 缺席（无过门结论）如实 absent。
        let empty = nomifun_ai_agent::learning_review_loop::LoopReplayReadout::default();
        assert!(loop_sample_line(1, 1, 1, &empty).contains("verdict=absent"),);
    }

    /// CONSERVATION / LEAK / 首行读数（票面 + archive_row 行标）。
    #[test]
    fn loop_row_lines_and_first_line_carry_the_gate_shape() {
        assert_eq!(
            loop_conservation_line(7, Some(0.3333333), Some(0.0)),
            "[loop-replay] CONSERVATION archive_row=7 single=0.333 draft=0.000",
        );
        assert_eq!(
            loop_conservation_line(7, None, None),
            "[loop-replay] CONSERVATION archive_row=7 single=absent draft=absent",
        );
        assert_eq!(
            loop_leak_line(7, 4, 5, 5),
            "[loop-replay] LEAK archive_row=7 single=4/5 loop=5/5",
        );
        let first = loop_replay_first_line(&[1, 7], 3, 12, "probe-model");
        assert!(
            first.starts_with("[loop-replay] arm=loop rows=[1,7] runs=3 max_turns=12 (")
                && first.ends_with("model=probe-model"),
            "{first}"
        );
        assert!(first.contains("NOMI_LEARNING_REVIEW_PROVENANCE="), "开关回印面：{first}");
    }

    /// EXIT 判定：全部循环采样都没拿到过门结论才非零。
    #[test]
    fn loop_replay_exit_code_gates_on_gate_conclusions() {
        let concluded = LoopSampleReadout {
            row: 1,
            run: 1,
            concluded: true,
            loop_reject: true,
            single_reject: true,
            single_table: None,
            single_ok: true,
            draft_rewrite: Some(0.0),
        };
        let silent = LoopSampleReadout {
            concluded: false,
            loop_reject: false,
            single_reject: false,
            single_ok: false,
            single_table: None,
            ..concluded.clone()
        };
        assert_eq!(loop_replay_exit_code(&[silent.clone(), concluded.clone()]), ExitCode::SUCCESS);
        assert_eq!(loop_replay_exit_code(&[silent]), ExitCode::from(2), "全灭才 2");
    }

    /// 档案行夹具（staged 臂同款渲染形状；单铸名滤杯）。
    const LOOP_USER: &str = "【学习目标】\n系统学习「手冲咖啡」\n\n\
【已教概念账（跨课程全局：含学习者在其他课程所学）】\n水温@apply（尾部无 @ 档位者为学习者已会声明：视为已掌握，等同已知，不要再为其安排教学）\n\n\
【待审批次】\n{\"nodes\":[],\"mints\":[{\"canonical\":\"滤杯\",\"aliases\":[],\"definition\":\"承接咖啡粉、让热水穿过粉层萃取的器具。\"}],\"new_aliases\":[]}\n\n\
【机械点名清单（缺口碎片；逐条裁决，输出硬约束）】\n1. 滤杯 [definition]";

    /// 循环臂 Scripted completer：单回合基线回一个带表的 reject（S 面 +
    /// LEAK single 命中面）。
    struct ScriptedSingle;

    #[async_trait::async_trait]
    impl nomifun_learning::LearningCompleter for ScriptedSingle {
        async fn complete(
            &self,
            _: Option<(&str, &str)>,
            _: &str,
            _: &str,
            _: u32,
        ) -> Result<String, nomifun_common::AppError> {
            unreachable!("loop-replay 单发基线只走 json+thinking 缝")
        }

        async fn complete_json_with_thinking(
            &self,
            _: Option<(&str, &str)>,
            _: &str,
            _: &str,
            _: u32,
            _: Option<f32>,
        ) -> Result<String, nomifun_common::AppError> {
            Ok(r#"{"verdict":"reject","problems":[{"node":"","field":"mints","issue":"萃取无出处","advice":"补挂号"}],"term_provenance":[{"concept":"滤杯","term":"器具","source":"常识"}]}"#.into())
        }
    }

    /// 循环臂端到端（Scripted provider，test-support 面跨 crate 取用）：起草
    /// → 碎片 → 结论 → finish 过门；读数 concluded/loop_reject/draft_rewrite
    /// 全部落位。
    #[tokio::test]
    async fn loop_sample_walks_the_full_draft_chain_with_a_scripted_provider() {
        let row = staged_replay_row(3, LOOP_USER, &[]).unwrap();
        let batch: nomifun_learning::ProposedBatch =
            serde_json::from_str(&row.batch_json).unwrap();
        // 循环臂脚本（与 ai-agent 单测同一 fixture 形状）：干净行 + 全量噪声
        // 碎片 + reject 结论 + finish。
        let kernel = nomifun_learning::DraftKernel::assemble(
            &batch,
            &nomifun_learning::CoachContext::default(),
            &row.known,
        )
        .unwrap();
        let clean_rows = r#"[{"concept":"滤杯","term":"器具","source":"常识"},{"concept":"滤杯","term":"水温","source":"已教","ref":"水温"}]"#;
        let fragments: Vec<serde_json::Value> = kernel
            .naming_terms()
            .iter()
            .map(|term| {
                serde_json::json!({"term": term, "verdict": "噪声", "source": "definition", "note": "铸名核心词"})
            })
            .collect();
        let provider = nomifun_ai_agent::learning_review_loop::scripted::ScriptedLoopProvider::new(
            vec![
                loop_script_entry(&format!(
                    r#"{{"op":"draft_patch_provenance","term_provenance":{clean_rows}}}"#
                )),
                loop_script_entry(
                    &serde_json::json!({"op": "draft_patch_fragments", "fragments": fragments, "problems": []})
                        .to_string(),
                ),
                loop_script_entry(&serde_json::json!({
                    "op": "draft_set_verdict",
                    "verdict": "reject",
                    "problems": [{"node": "", "field": "mints", "issue": "萃取无出处", "advice": "补挂号"}],
                }).to_string()),
                loop_script_entry(r#"{"op":"draft_finish"}"#),
            ],
        );

        let readout = run_loop_sample(
            std::sync::Arc::new(ScriptedSingle),
            provider,
            None,
            None,
            None,
            &row,
            &batch,
            0,
            1,
            1,
            12,
        )
        .await;

        assert!(readout.concluded, "过门结论在列");
        assert!(readout.loop_reject, "LEAK loop 命中面");
        assert!(readout.single_reject, "LEAK single 命中面");
        assert!(readout.single_ok);
        assert_eq!(
            readout.single_table.as_ref().map(|table| table.len()),
            Some(1),
            "单发基线表四元组进入 CONSERVATION 面"
        );
        assert_eq!(readout.draft_rewrite, Some(0.0), "守恒改写率结构性 0");
    }

    /// 一条循环脚本项：模型回包 = TextDelta(指令) + Done（usage 缺席如实零值
    /// ——provider 不回传时不造数）。
    fn loop_script_entry(payload: &str) -> Vec<nomifun_ai_agent::nomi_types::llm::LlmEvent> {
        use nomifun_ai_agent::nomi_types::llm::LlmEvent;
        use nomifun_ai_agent::nomi_types::message::{StopReason, TokenUsage};
        vec![
            LlmEvent::TextDelta(payload.to_owned()),
            LlmEvent::Done { stop_reason: StopReason::EndTurn, usage: TokenUsage::default() },
        ]
    }
}
