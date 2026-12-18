//! One text-model pass for rewrite, cast extraction, and storyboard breakdown.
//!
//! The call is blocking and runs on a named worker thread. The studio file is
//! opened inside that thread.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use flowy_production::{
    ProductionStore, apply_video_prompts, json_object, parse_board, parse_cast,
    save_board, save_cast, screen_rel, screenplay_text, stored_picture,
    studios_dir, write_picture,
};
use serde_json::{Value, json};

use super::apply::read_script;
use super::pump::session_token;

const CAST_SYSTEM: &str = r#"你是制片助理。只输出一个 JSON 对象，不要写解释，不要用代码围栏。
从这一集正文里找出真正出场、或被明确提到并且这一集用得上的角色、场景和道具。
角色：name、role（主角/配角/龙套）、appearance（年龄感、五官、体态、神态。性格写成看得见的神态）、styling（这一集的主发型、衣服、妆面、配饰）。同一人如果还有另一套明显不同的衣服，放进 stylings，每项含 name 和 styling，不要覆盖默认 styling。袖口挽起、头发微乱不要另开一条。
场景：location、time（白天、黄昏、深夜这类时段。同一地点不同时段分成两条）、prompt（空间、陈设、年代质感，不要写人）、lighting（光源、色调、明暗）。
道具最多 3 件，而且必须同时推动情节、并且值得单独生成一张图。日常杂物、家具和只被提到一次的背景物品不要写。道具：name、type、description（只写材质、颜色、形状、新旧，不写剧情用途）。没有就给空数组。
名字用正文里的称呼，去掉括号里的说明。下面列出的已有资产按名字复用，不要改成近名。
形如 {"characters":[],"scenes":[],"props":[]}。
"#;

const BOARD_SYSTEM: &str = r#"你是分镜师。只输出一个 JSON 对象，不要写解释，不要用代码围栏。
一个分镜段落等于一条 8 到 15 秒的视频。段落里用【镜头1】【镜头2】写 2 到 4 个子镜头，子镜头可以换景别，但不能换场景。
先按叙事转折分段，再让总时长大约等于正文汉字数除以每分钟 500 字。过渡段 8 到 10 秒，叙事段 10 到 15 秒，爆发段 12 到 15 秒。段落时长不能短于段内台词字数除以每秒 4.5 字再加 2 秒。
每段字段：title、description、atmosphere、video_prompt、duration、shot_type、angle、movement、scene、characters、props。
video_prompt 第一行写出场人物和场景，后面每 3 秒一行。人物、场景、道具用 @名字，名字必须和已有资产完全一致。台词只从对应【镜头N】里取，不要新写台词。
scene、characters、props 只能从已有资产里选。道具只在被看见、被使用或给特写时列入。
形如 {"segments":[]}。
"#;

const VIDEO_SYSTEM: &str = r#"你是视频提示词作者。只输出一个 JSON 对象，不要解释，不要用代码围栏。
按给定分镜的顺序，为每一段重写 video_prompt。不要增减段落，不要改情节。
第一行写这一段出场的人物和场景。之后每 3 秒一行，行数要盖住该段时长。
人物、场景、道具用 @名字，名字必须和已有资产完全一致。台词只使用该段 description 里已经有的对白。
形如 {"prompts":[{"number":1,"video_prompt":""}]}。
"#;

const PICTURE_SYSTEM: &str = r"你是造型和置景提示词作者。只输出一段可直接交给绘图模型的中文提示词，不要解释，不要 JSON。
角色：同一张设定图里放正面特写，以及正面、侧面、背面的全身。五官、年龄感和主妆造保持一致，不要换脸，不要多个人。
场景：空镜。画面里不能有人，包括背影、剪影和倒影。写清前景、中景、后景和光线。
道具：白底单品，只有这一件物品，不要人，不要场景。
只根据给定设定来写，不要新增身份、剧情，也不要写成其他造型里的衣服。
";

const REWRITE_SYSTEM: &str = r"你是编剧。把给定正文改写成可拍摄的短剧剧本，只输出剧本正文，不要解释。
每个场景用一行标题：## 场景 | 内景或外景 · 地点 | 时间段。
动作写成自然段，不要写景别和运镜。
对白写成：角色名：（状态）台词。
保留原有情节、人名和关键道具，不要加新的人物，不要把正文缩成梗概。
";

#[derive(Clone, Copy)]
pub(super) enum StudioJob {
    Extract,
    Board,
    Rewrite,
    Picture,
}

pub(super) struct StudioRequest {
    pub catalog: PathBuf,
    pub folder: PathBuf,
    pub opus_id: String,
    pub episode_id: String,
    pub script_rel: String,
    pub kind: StudioJob,
    pub text_model: String,
    pub text_endpoint: String,
    pub bible_id: String,
    pub image_model: String,
    pub image_size: String,
    pub style_id: String,
}

pub(super) struct StudioRead {
    pub count: usize,
    pub reload: bool,
    pub kind: StudioJob,
}

struct TextRoute {
    endpoint: String,
    model: String,
    token: String,
}

pub(super) fn run(request: StudioRequest) -> Result<StudioRead, String> {
    let route = text_route(
        &request.catalog,
        &request.text_model,
        &request.text_endpoint,
    )?;
    let store = ProductionStore::open(
        &studios_dir(&request.catalog)
            .join(format!("{}.sqlite", request.opus_id)),
        &request.folder,
    )
    .map_err(|_| "store".to_string())?;
    let (count, reload) = match request.kind {
        StudioJob::Picture => (picture(&route, &store, &request)?, false),
        StudioJob::Extract => {
            (extract(&route, &store, &script_text(&request)?)?, false)
        }
        StudioJob::Board => (
            board(
                &route,
                &store,
                &request.episode_id,
                &script_text(&request)?,
            )?,
            false,
        ),
        StudioJob::Rewrite => (
            rewrite(&route, &store, &request, &script_text(&request)?)?,
            true,
        ),
    };
    Ok(StudioRead {
        count,
        reload,
        kind: request.kind,
    })
}

fn script_text(request: &StudioRequest) -> Result<String, String> {
    let script = read_script(&request.folder, &request.script_rel);
    if script.trim().is_empty() {
        Err("script".to_string())
    } else {
        Ok(script)
    }
}

fn extract(
    route: &TextRoute,
    store: &ProductionStore,
    script: &str,
) -> Result<usize, String> {
    let reply = complete(route, CAST_SYSTEM, &context(store, script))?;
    let sheet = parse_cast(&json_object(&reply)?);
    if sheet.people.is_empty() && sheet.places.is_empty() {
        return Err("json".to_string());
    }
    save_cast(store, &sheet).map_err(|_| "store".to_string())
}

fn board(
    route: &TextRoute,
    store: &ProductionStore,
    episode_id: &str,
    script: &str,
) -> Result<usize, String> {
    let reply = complete(route, BOARD_SYSTEM, &context(store, script))?;
    let mut shots = parse_board(&json_object(&reply)?);
    if shots.is_empty() {
        return Err("json".to_string());
    }
    polish_prompts(route, store, &mut shots);
    save_board(store, episode_id, &shots).map_err(|_| "store".to_string())
}

fn polish_prompts(
    route: &TextRoute,
    store: &ProductionStore,
    shots: &mut [flowy_production::BoardShot],
) {
    let mut body = String::from("已有资产：\n");
    append_assets(store, &mut body);
    body.push_str("\n分镜：\n");
    for (index, shot) in shots.iter().enumerate() {
        let number = index.saturating_add(1);
        let scene = shot.scene.as_deref().unwrap_or("未指定");
        let _ = writeln!(
            body,
            "段落 {number}，{} 秒，场景 {scene}\n{}",
            shot.duration_secs, shot.description
        );
    }
    let Ok(reply) = complete(route, VIDEO_SYSTEM, &body) else {
        return;
    };
    let Ok(value) = json_object(&reply) else {
        return;
    };
    apply_video_prompts(shots, &value);
}

fn picture(
    route: &TextRoute,
    store: &ProductionStore,
    request: &StudioRequest,
) -> Result<usize, String> {
    let assets = store.assets().map_err(|_| "store".to_string())?;
    let asset = assets
        .iter()
        .find(|asset| asset.bible_id == request.bible_id)
        .ok_or_else(|| "asset".to_string())?;
    let rel = asset.file_rel.clone();
    let kind = asset.kind.clone();
    let name = asset.name.clone();
    let regenerate = asset.image_rel.is_some();
    let markdown = store.read_rel(&rel).map_or(String::new(), |bytes| {
        String::from_utf8_lossy(&bytes).into_owned()
    });
    if stored_picture(&markdown).is_none() || regenerate {
        let user = format!("类型：{kind}\n名字：{name}\n\n{markdown}");
        if let Ok(reply) = complete(route, PICTURE_SYSTEM, &user) {
            let prompt = fence_text(&reply);
            if prompt.chars().count() >= 12 && !prompt.starts_with('{') {
                let next = write_picture(&markdown, &prompt);
                let _ = store.write_rel(&rel, next.as_bytes());
            }
        }
    }
    super::apply::enqueue_image(
        store,
        &request.bible_id,
        &request.image_model,
        &request.style_id,
        &request.image_size,
    )?;
    Ok(1)
}

fn fence_text(reply: &str) -> String {
    reply
        .trim()
        .trim_start_matches("```text")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim()
        .to_string()
}

fn rewrite(
    route: &TextRoute,
    store: &ProductionStore,
    request: &StudioRequest,
    script: &str,
) -> Result<usize, String> {
    let reply = complete(route, REWRITE_SYSTEM, &clip(script))?;
    let text = screenplay_text(&reply).ok_or_else(|| "json".to_string())?;
    let rel = screen_rel(&request.script_rel);
    store
        .write_rel(&rel, text.as_bytes())
        .map_err(|_| "store".to_string())?;
    store
        .point_script(&request.episode_id, &rel)
        .map_err(|_| "store".to_string())?;
    Ok(1)
}

fn context(store: &ProductionStore, script: &str) -> String {
    let mut body = String::from("已有资产：\n");
    append_assets(store, &mut body);
    body.push_str("\n正文：\n");
    body.push_str(&clip(script));
    body
}

fn append_assets(store: &ProductionStore, body: &mut String) {
    if let Ok(assets) = store.assets() {
        for asset in assets {
            let _ = writeln!(body, "- {} {}", asset.kind, asset.name);
        }
    }
}

fn clip(script: &str) -> String {
    script.chars().take(16_000).collect()
}

fn text_route(
    catalog: &Path,
    model: &str,
    endpoint: &str,
) -> Result<TextRoute, String> {
    let token = session_token(catalog).ok_or_else(|| "model".to_string())?;
    if model.trim().is_empty() || endpoint.trim().is_empty() {
        return Err("model".to_string());
    }
    Ok(TextRoute {
        endpoint: endpoint.to_string(),
        model: model.to_string(),
        token,
    })
}

fn complete(
    route: &TextRoute,
    system: &str,
    user: &str,
) -> Result<String, String> {
    let client = flowy_net::configure(
        reqwest::blocking::Client::builder().timeout(Duration::from_secs(180)),
    )
    .build()
    .map_err(|_| "model".to_string())?;
    let url =
        format!("{}/chat/completions", route.endpoint.trim_end_matches('/'));
    let response = client
        .post(url)
        .bearer_auth(&route.token)
        .header("token", &route.token)
        .json(&json!({
            "model": route.model,
            "temperature": 0.2,
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": user}
            ]
        }))
        .send()
        .map_err(|_| "model".to_string())?;
    if !response.status().is_success() {
        return Err("model".to_string());
    }
    let value: Value = response.json().map_err(|_| "model".to_string())?;
    message_text(&value).ok_or_else(|| "model".to_string())
}

fn message_text(value: &Value) -> Option<String> {
    let choices = value
        .get("choices")
        .or_else(|| value.pointer("/data/choices"))?;
    let content = choices.get(0)?.pointer("/message/content")?;
    let text = content.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_string())
}
