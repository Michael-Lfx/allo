//! TV plaza and campaigns. Canvas channels and canvas packages are refused.
//!
//! Cloud paths, query strings, optional session, and publish bodies follow
//! Flowy 1.7.7 (`/vimax/tv-show/*`, `/vimax/campaigns/*`, `/vimax/skills/*`).

use std::path::{Path, PathBuf};

use flowy_auth::AuthClient;
use flowy_media_gateway::{envelope_data, public_get};
use flowy_media_jobs::{HttpPort, MediaPort};
use flowy_vimax::{SessionStore, VimaxError, import_archive, refuse_if_canvas};
use serde::{Deserialize, Serialize};

/// 1.7.7 TV plaza page size.
pub const TV_PAGE_SIZE: i32 = 28;
/// 1.7.7 default plaza sort.
pub const TV_SORT_LATEST: &str = "publishedAtDesc";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TvAuthor {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TvVideo {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub cover_url: String,
    #[serde(default)]
    pub preview_url: Option<String>,
    #[serde(default)]
    pub workflow: String,
    #[serde(default)]
    pub style: Option<String>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub like_count: i64,
    #[serde(default)]
    pub liked: bool,
    #[serde(default)]
    pub is_mine: bool,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub package_url: Option<String>,
    #[serde(default)]
    pub author: TvAuthor,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TvList {
    #[serde(default)]
    pub total: i64,
    #[serde(default)]
    pub page: i32,
    #[serde(default)]
    pub page_size: i32,
    #[serde(default)]
    pub list: Vec<TvVideo>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CampaignItem {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub title_en: Option<String>,
    #[serde(default)]
    pub media_type: String,
    #[serde(default)]
    pub media_url: String,
    #[serde(default)]
    pub poster_url: Option<String>,
    #[serde(default)]
    pub cover_url: Option<String>,
    #[serde(default)]
    pub link_url: Option<String>,
    #[serde(default)]
    pub show_in_list: bool,
    #[serde(default)]
    pub start_at: String,
    #[serde(default)]
    pub end_at: String,
}

impl CampaignItem {
    /// Poster used by the home carousel and campaign list.
    #[must_use]
    pub fn poster(&self) -> String {
        let poster = self
            .poster_url
            .as_deref()
            .or(self.cover_url.as_deref())
            .unwrap_or("")
            .trim();
        if !poster.is_empty() {
            return poster.to_string();
        }
        if self.media_type.eq_ignore_ascii_case("video") {
            return String::new();
        }
        self.media_url.trim().to_string()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CampaignCarousel {
    #[serde(default)]
    pub list: Vec<CampaignItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CampaignDetail {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub start_at: String,
    #[serde(default)]
    pub end_at: String,
    #[serde(default)]
    pub title_en: Option<String>,
    #[serde(default)]
    pub summary_en: Option<String>,
    #[serde(default)]
    pub content_en: Option<String>,
    #[serde(default)]
    pub cover_url: Option<String>,
    #[serde(default)]
    pub phase: Option<String>,
    #[serde(default)]
    pub can_submit: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CloudSkill {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub liked: bool,
    #[serde(default)]
    pub like_count: i64,
    #[serde(default)]
    pub install_count: i64,
    #[serde(default)]
    pub is_mine: bool,
    #[serde(default)]
    pub client_skill_id: Option<String>,
    #[serde(default)]
    pub reject_reason: Option<String>,
    #[serde(default)]
    pub package_url: Option<String>,
    #[serde(default)]
    pub playbook: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CloudSkillList {
    #[serde(default)]
    pub list: Vec<CloudSkill>,
}

struct UploadGrant {
    url: String,
    object_key: Option<String>,
    size: i64,
}

#[derive(Clone)]
pub struct TvClient {
    client: AuthClient,
    token: Option<String>,
}

impl std::fmt::Debug for TvClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TvClient")
            .field("signed_in", &self.token.is_some())
            .finish_non_exhaustive()
    }
}

impl TvClient {
    #[must_use]
    pub fn new(token: Option<String>) -> Self {
        Self {
            client: AuthClient::from_env(),
            token: token.filter(|value| !value.trim().is_empty()),
        }
    }

    pub fn list(&self, workflow: Option<&str>) -> Result<TvList, String> {
        self.list_query(workflow, None, TV_SORT_LATEST, 1)
    }

    pub fn list_query(
        &self,
        workflow: Option<&str>,
        keyword: Option<&str>,
        sort: &str,
        page: i32,
    ) -> Result<TvList, String> {
        self.list_query_award(workflow, keyword, sort, page, None)
    }

    pub fn list_featured(&self) -> Result<TvList, String> {
        self.list_query_award(None, None, TV_SORT_LATEST, 1, Some("featured"))
    }

    fn list_query_award(
        &self,
        workflow: Option<&str>,
        keyword: Option<&str>,
        sort: &str,
        page: i32,
        award_level: Option<&str>,
    ) -> Result<TvList, String> {
        let mut path = tv_list_path_query(
            "/vimax/tv-show/list",
            workflow,
            keyword,
            sort,
            page,
        );
        if let Some(level) =
            award_level.map(str::trim).filter(|value| !value.is_empty())
        {
            path.push_str("&awardLevel=");
            path.push_str(level);
        }
        let mut list: TvList = self.parse_browse(&path)?;
        list.list.retain(|item| !is_canvas_workflow(&item.workflow));
        Ok(list)
    }

    pub fn mine(&self) -> Result<TvList, String> {
        self.mine_query(None, TV_SORT_LATEST, 1)
    }

    pub fn mine_query(
        &self,
        keyword: Option<&str>,
        sort: &str,
        page: i32,
    ) -> Result<TvList, String> {
        let token = self.require_token()?;
        let mut path = format!(
            "/vimax/tv-show/mine?page={}&pageSize={TV_PAGE_SIZE}&sort={sort}",
            page.max(1)
        );
        if let Some(keyword) =
            keyword.map(str::trim).filter(|item| !item.is_empty())
        {
            path.push_str("&keyword=");
            path.push_str(keyword);
        }
        let mut list: TvList = parse_auth(&self.client, token, &path)?;
        list.list.retain(|item| !is_canvas_workflow(&item.workflow));
        Ok(list)
    }

    pub fn detail(&self, id: i64) -> Result<TvVideo, String> {
        self.parse_browse(&format!("/vimax/tv-show/{id}"))
    }

    pub fn delete(&self, id: i64) -> Result<(), String> {
        let token = self.require_token()?;
        flowy_media_gateway::delete_path(
            &self.client,
            token,
            &format!("/vimax/tv-show/{id}"),
        )
        .map_err(|error| format!("{error:?}"))?;
        Ok(())
    }

    pub fn like(&self, id: i64, liked: bool) -> Result<(), String> {
        let token = self.require_token()?;
        let path = format!("/vimax/tv-show/{id}/like");
        if liked {
            flowy_media_gateway::post_json(
                &self.client,
                token,
                &path,
                &serde_json::json!({}),
            )
            .map_err(|error| format!("{error:?}"))?;
        } else {
            flowy_media_gateway::delete_path(&self.client, token, &path)
                .map_err(|error| format!("{error:?}"))?;
        }
        Ok(())
    }

    pub fn carousel(&self) -> Result<CampaignCarousel, String> {
        self.parse_browse("/vimax/campaigns/carousel")
    }

    pub fn campaign(&self, id: i64) -> Result<CampaignDetail, String> {
        self.parse_browse(&format!("/vimax/campaigns/{id}"))
    }

    pub fn campaigns(&self) -> Result<CampaignCarousel, String> {
        self.campaigns_query(true)
    }

    pub fn campaigns_query(
        &self,
        include_ended: bool,
    ) -> Result<CampaignCarousel, String> {
        self.campaigns_query_page(include_ended, 1)
    }

    pub fn campaigns_query_page(
        &self,
        include_ended: bool,
        page: i32,
    ) -> Result<CampaignCarousel, String> {
        self.parse_browse(&format!(
            "/vimax/campaigns/list?page={}&pageSize=20&includeEnded={include_ended}",
            page.max(1)
        ))
    }

    pub fn campaign_submissions(&self, id: i64) -> Result<TvList, String> {
        let path = format!(
            "/vimax/campaigns/{id}/submissions?page=1&pageSize={TV_PAGE_SIZE}&sort={TV_SORT_LATEST}"
        );
        let mut list: TvList = self.parse_browse(&path)?;
        list.list.retain(|item| !is_canvas_workflow(&item.workflow));
        Ok(list)
    }

    pub fn campaign_winners(&self, id: i64) -> Result<TvList, String> {
        let mut list: TvList =
            self.parse_browse(&format!("/vimax/campaigns/{id}/winners"))?;
        list.list.retain(|item| !is_canvas_workflow(&item.workflow));
        Ok(list)
    }

    pub fn skills(&self) -> Result<CloudSkillList, String> {
        self.skill_hub_list(None)
    }

    pub fn skill_hub_list(
        &self,
        keyword: Option<&str>,
    ) -> Result<CloudSkillList, String> {
        let token = self.require_token()?;
        let mut path =
            "/vimax/skills/list?page=1&pageSize=50&sort=new".to_string();
        if let Some(keyword) =
            keyword.map(str::trim).filter(|item| !item.is_empty())
        {
            path.push_str("&keyword=");
            path.push_str(keyword);
        }
        parse_auth(&self.client, token, &path)
    }

    pub fn skill_hub_mine(&self) -> Result<CloudSkillList, String> {
        let token = self.require_token()?;
        parse_auth(&self.client, token, "/vimax/skills/mine?page=1&pageSize=50")
    }

    pub fn skill_install(&self, id: i64) -> Result<CloudSkill, String> {
        let token = self.require_token()?;
        let response = flowy_media_gateway::post_json(
            &self.client,
            token,
            &format!("/vimax/skills/{id}/install"),
            &serde_json::json!({}),
        )
        .map_err(|error| format!("{error:?}"))?;
        if let Ok(skill) = decode::<CloudSkill>(&response.bytes) {
            return Ok(skill);
        }
        let value: serde_json::Value = decode(&response.bytes)?;
        Ok(CloudSkill {
            id,
            name: value
                .get("name")
                .and_then(|item| item.as_str())
                .unwrap_or("")
                .to_string(),
            display_name: value
                .get("displayName")
                .or_else(|| value.get("display_name"))
                .and_then(|item| item.as_str())
                .unwrap_or("")
                .to_string(),
            description: value
                .get("description")
                .and_then(|item| item.as_str())
                .unwrap_or("")
                .to_string(),
            package_url: value
                .get("packageUrl")
                .or_else(|| value.get("package_url"))
                .and_then(|item| item.as_str())
                .map(ToOwned::to_owned),
            playbook: value
                .get("playbook")
                .and_then(|item| item.as_str())
                .map(ToOwned::to_owned),
            ..CloudSkill::default()
        })
    }

    pub fn skill_like(&self, id: i64, liked: bool) -> Result<(), String> {
        let token = self.require_token()?;
        let path = format!("/vimax/skills/{id}/like");
        if liked {
            flowy_media_gateway::post_json(
                &self.client,
                token,
                &path,
                &serde_json::json!({}),
            )
            .map_err(|error| format!("{error:?}"))?;
        } else {
            flowy_media_gateway::delete_path(&self.client, token, &path)
                .map_err(|error| format!("{error:?}"))?;
        }
        Ok(())
    }

    pub fn skill_unpublish(&self, id: i64) -> Result<(), String> {
        let token = self.require_token()?;
        flowy_media_gateway::post_json(
            &self.client,
            token,
            &format!("/vimax/skills/{id}/unpublish"),
            &serde_json::json!({}),
        )
        .map_err(|error| format!("{error:?}"))?;
        Ok(())
    }

    pub fn skill_delete(&self, id: i64) -> Result<(), String> {
        let token = self.require_token()?;
        flowy_media_gateway::delete_path(
            &self.client,
            token,
            &format!("/vimax/skills/{id}"),
        )
        .map_err(|error| format!("{error:?}"))?;
        Ok(())
    }

    pub fn skill_publish(
        &self,
        video_root: &Path,
        skill_id: &str,
        name: &str,
        display_name: &str,
        description: &str,
        playbook: &str,
    ) -> Result<(), String> {
        let token = self.require_token()?;
        let scratch = video_root.join("skill-scratch");
        flowy_core::fs::create_dir_all(&scratch)
            .map_err(|error| error.to_string())?;
        let archive = scratch.join(format!("{name}.vimaxskill"));
        flowy_vimax::pack_skill(video_root, skill_id, &archive)
            .map_err(|error| error.to_string())?;
        let port = HttpPort::new(token);
        let package = upload_file(&port, &archive, "application/octet-stream")?;
        let mut body = serde_json::json!({
            "name": name,
            "displayName": display_name,
            "description": description,
            "playbook": playbook,
            "packageUrl": package.url,
            "clientSkillId": skill_id,
        });
        if let Some(map) = body.as_object_mut() {
            insert_opt_str(map, "packageObjectKey", package.object_key);
        }
        flowy_media_gateway::post_json(
            &self.client,
            token,
            "/vimax/skills/publish",
            &body,
        )
        .map_err(|error| format!("{error:?}"))?;
        Ok(())
    }

    pub fn download_preview(
        &self,
        url: &str,
        dest: &Path,
    ) -> Result<(), String> {
        if url.trim().is_empty() {
            return Err("preview url missing".into());
        }
        if flowy_core::fs::is_file(Path::new(url)) {
            flowy_core::fs::copy(Path::new(url), dest)
                .map_err(|error| error.to_string())?;
            return Ok(());
        }
        let token = self.token.clone().unwrap_or_default();
        let bytes = HttpPort::new(&token)
            .download(url)
            .map_err(|error| format!("{error:?}"))?;
        if let Some(parent) = dest.parent() {
            flowy_core::fs::create_dir_all(parent)
                .map_err(|error| error.to_string())?;
        }
        flowy_core::fs::write(dest, bytes).map_err(|error| error.to_string())
    }

    pub fn remix(
        &self,
        id: i64,
        video_root: &Path,
        scratch: &Path,
    ) -> Result<String, String> {
        let token = self.require_token()?;
        let detail = self.detail(id)?;
        if is_canvas_workflow(&detail.workflow) {
            return Err("canvas packages are not supported".into());
        }
        let url = detail
            .package_url
            .ok_or_else(|| "package url missing".to_string())?;
        let port = HttpPort::new(token);
        let bytes =
            port.download(&url).map_err(|error| format!("{error:?}"))?;
        flowy_core::fs::create_dir_all(scratch)
            .map_err(|error| error.to_string())?;
        let archive = scratch.join(format!("tv-{id}.nomivimax"));
        flowy_core::fs::write(&archive, bytes)
            .map_err(|error| error.to_string())?;
        refuse_if_canvas(&archive).map_err(|error| error.to_string())?;
        let store = SessionStore::new(video_root);
        let record = import_archive(&store, &archive)
            .map_err(|error| error.to_string())?;
        Ok(record.session_id)
    }

    pub fn publish(
        &self,
        video_root: &Path,
        session_id: &str,
        title: &str,
        campaign_id: Option<i64>,
    ) -> Result<String, String> {
        let token = self.require_token()?;
        let store = SessionStore::new(video_root);
        let record =
            store.get(session_id).map_err(|error| error.to_string())?;
        let status = flowy_vimax::read_status(Path::new(&record.working_dir))
            .map_err(|error| error.to_string())?;
        if status.status != flowy_vimax::RunStatus::Succeeded {
            return Err("only succeeded sessions can be published".into());
        }
        let working = PathBuf::from(&record.working_dir);
        let _ = flowy_vimax::restore_session_live_film(&working);
        let cover = flowy_vimax::live_cover_path(&working);
        let film = working.join(flowy_vimax::FINAL_VIDEO_FILENAME);
        if !flowy_core::fs::is_file(&cover) || !flowy_core::fs::is_file(&film) {
            return Err("cover and film are required".into());
        }
        let scratch = video_root.join("tv-scratch");
        flowy_core::fs::create_dir_all(&scratch)
            .map_err(|error| error.to_string())?;
        let archive = scratch.join(format!("{session_id}.nomivimax"));
        flowy_vimax::export_session(&store, session_id, &archive)
            .map_err(|error| error.to_string())?;
        let port = HttpPort::new(token);
        let cover_mime = match cover
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str()
        {
            "jpg" | "jpeg" => "image/jpeg",
            "webp" => "image/webp",
            _ => "image/png",
        };
        let cover_up = upload_file(&port, &cover, cover_mime)?;
        let preview_up = upload_file(&port, &film, "video/mp4")?;
        let package_up =
            upload_file(&port, &archive, "application/octet-stream")?;
        let title = {
            let trimmed = title.trim();
            if trimmed.is_empty() {
                record.title.trim()
            } else {
                trimmed
            }
        };
        let title = if title.is_empty() { "Untitled" } else { title };
        let description = if !record.idea.trim().is_empty() {
            record.idea.trim()
        } else if !record.script.trim().is_empty() {
            record.script.trim()
        } else {
            record.novel_text.trim()
        };
        let style = record.style.trim();
        let mut body = serde_json::json!({
            "clientSessionId": session_id,
            "title": title.chars().take(200).collect::<String>(),
            "workflow": record.workflow.as_str(),
            "coverUrl": cover_up.url,
            "previewUrl": preview_up.url,
            "packageUrl": package_up.url,
            "packageSizeBytes": package_up.size,
            "archiveVersion": 1,
        });
        if let Some(map) = body.as_object_mut() {
            if !description.is_empty() {
                map.insert(
                    "description".into(),
                    serde_json::Value::String(
                        description.chars().take(1000).collect(),
                    ),
                );
            }
            if !style.is_empty() {
                map.insert(
                    "style".into(),
                    serde_json::Value::String(
                        style.chars().take(200).collect(),
                    ),
                );
            }
            insert_opt_str(map, "coverObjectKey", cover_up.object_key);
            insert_opt_str(map, "previewObjectKey", preview_up.object_key);
            insert_opt_str(map, "packageObjectKey", package_up.object_key);
            if let Some(id) = campaign_id.filter(|value| *value > 0) {
                map.insert("campaignId".into(), serde_json::json!(id));
            }
            if let Some(target) =
                record.target_duration_secs.filter(|value| *value > 0)
            {
                map.insert(
                    "targetDurationSecs".into(),
                    serde_json::json!(target),
                );
            } else if let Ok(shots) =
                flowy_vimax::load_storyboard(Path::new(&record.working_dir))
            {
                let total: u32 =
                    shots.iter().map(|shot| shot.duration_secs).sum();
                if total > 0 {
                    map.insert(
                        "targetDurationSecs".into(),
                        serde_json::json!(total),
                    );
                }
            }
        }
        let response = flowy_media_gateway::post_json(
            &self.client,
            token,
            "/vimax/tv-show/publish",
            &body,
        )
        .map_err(|error| format!("{error:?}"))?;
        let data = envelope_data(&response.bytes).map_err(str::to_string)?;
        Ok(data
            .get("status")
            .and_then(|value| value.as_str())
            .unwrap_or("pending")
            .to_string())
    }

    fn parse_browse<T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
    ) -> Result<T, String> {
        // Plaza, carousel, and campaign browse are public in 1.7.7. Try the
        // unauthenticated GET first so a hung or expired session cannot keep
        // the home page empty; fall back to the signed-in GET for liked flags.
        match parse_public(&self.client, path) {
            Ok(value) => Ok(value),
            Err(public_error) => {
                if let Some(token) = self.token.as_deref() {
                    parse_auth(&self.client, token, path).or(Err(public_error))
                } else {
                    Err(public_error)
                }
            }
        }
    }

    fn require_token(&self) -> Result<&str, String> {
        self.token
            .as_deref()
            .ok_or_else(|| "not signed in".to_string())
    }
}

#[must_use]
pub fn tv_list_path(
    base: &str,
    workflow: Option<&str>,
    latest: bool,
) -> String {
    tv_list_path_query(
        base,
        workflow,
        None,
        if latest { TV_SORT_LATEST } else { "" },
        1,
    )
}

#[must_use]
pub fn tv_list_path_query(
    base: &str,
    workflow: Option<&str>,
    keyword: Option<&str>,
    sort: &str,
    page: i32,
) -> String {
    let page = page.max(1);
    let mut path = format!("{base}?page={page}&pageSize={TV_PAGE_SIZE}");
    if !sort.trim().is_empty() {
        path.push_str("&sort=");
        path.push_str(sort.trim());
    }
    if let Some(workflow) = workflow.filter(|value| {
        !value.is_empty() && *value != "canvas" && *value != "all"
    }) {
        path.push_str("&workflow=");
        path.push_str(workflow);
    }
    if let Some(keyword) =
        keyword.map(str::trim).filter(|value| !value.is_empty())
    {
        path.push_str("&keyword=");
        path.push_str(keyword);
    }
    path
}

#[must_use]
pub fn is_canvas_workflow(workflow: &str) -> bool {
    let folded = workflow.trim().to_ascii_lowercase();
    folded.contains("canvas") || folded.contains("creation")
}

#[must_use]
pub fn sanitize_campaign_html(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        let Some(end) = rest[start..].find('>') else {
            break;
        };
        let tag = &rest[start + 1..start + end];
        let name = tag
            .trim()
            .trim_start_matches('/')
            .split(|ch: char| ch.is_whitespace() || ch == '/')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if matches!(
            name.as_str(),
            "p" | "br"
                | "h1"
                | "h2"
                | "h3"
                | "ul"
                | "ol"
                | "li"
                | "a"
                | "img"
                | "strong"
                | "em"
        ) && !tag.to_ascii_lowercase().contains("javascript:")
        {
            out.push('<');
            out.push_str(tag);
            out.push('>');
        }
        rest = &rest[start + end + 1..];
    }
    out.push_str(rest);
    out
}

fn parse_public<T: for<'de> Deserialize<'de>>(
    client: &AuthClient,
    path: &str,
) -> Result<T, String> {
    let response =
        public_get(client, path).map_err(|error| format!("{error:?}"))?;
    decode(&response.bytes)
}

fn parse_auth<T: for<'de> Deserialize<'de>>(
    client: &AuthClient,
    token: &str,
    path: &str,
) -> Result<T, String> {
    let response = flowy_media_gateway::get_path(client, token, path)
        .map_err(|error| format!("{error:?}"))?;
    decode(&response.bytes)
}

fn decode<T: for<'de> Deserialize<'de>>(bytes: &[u8]) -> Result<T, String> {
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    if value.get("code").is_some() {
        let data = envelope_data(bytes).map_err(str::to_string)?;
        return serde_json::from_value(data).map_err(|error| error.to_string());
    }
    serde_json::from_value(value).map_err(|error| error.to_string())
}

fn upload_file(
    port: &HttpPort,
    path: &Path,
    content_type: &str,
) -> Result<UploadGrant, String> {
    let bytes =
        flowy_core::fs::read(path).map_err(|error| error.to_string())?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("file.bin");
    let presign = port
        .post_json(
            flowy_media_gateway::OSS_PRESIGN_PATH,
            &flowy_media_gateway::build_presign_body(
                &flowy_media_gateway::PresignRequest {
                    file_name: name.to_string(),
                    content_type: content_type.to_string(),
                    expires_seconds: 600,
                },
            ),
        )
        .map_err(|error| format!("{error:?}"))?;
    let grant = flowy_media_gateway::parse_presign(&presign.bytes)
        .map_err(str::to_string)?;
    let object_key = envelope_data(&presign.bytes).ok().and_then(|data| {
        data.get("objectKey")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned)
    });
    let headers = flowy_media_gateway::put_headers(&grant, content_type);
    port.put_bytes(&grant.upload_url, &headers, &bytes)
        .map_err(|error| format!("{error:?}"))?;
    let size = i64::try_from(bytes.len()).unwrap_or(i64::MAX);
    Ok(UploadGrant {
        url: grant.public_url,
        object_key,
        size,
    })
}

fn insert_opt_str(
    map: &mut serde_json::Map<String, serde_json::Value>,
    key: &str,
    value: Option<String>,
) {
    if let Some(value) = value.filter(|item| !item.is_empty()) {
        map.insert(key.into(), serde_json::Value::String(value));
    }
}

#[must_use]
pub fn canvas_import_error() -> VimaxError {
    VimaxError::InvalidParams("canvas packages are not supported".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canvas_workflow_and_html_are_filtered() {
        assert!(is_canvas_workflow("canvas"));
        assert!(!is_canvas_workflow("idea2video"));
        let clean = sanitize_campaign_html(
            "<p>Hello</p><script>alert(1)</script><a href=\"https://x\">x</a>",
        );
        assert!(clean.contains("<p>Hello</p>"));
        assert!(!clean.contains("script"));
    }

    #[test]
    fn plaza_list_matches_177_query() {
        assert_eq!(
            tv_list_path("/vimax/tv-show/list", None, true),
            "/vimax/tv-show/list?page=1&pageSize=28&sort=publishedAtDesc"
        );
        assert_eq!(
            tv_list_path("/vimax/tv-show/list", Some("idea2video"), true),
            "/vimax/tv-show/list?page=1&pageSize=28&sort=publishedAtDesc&workflow=idea2video"
        );
    }

    #[test]
    fn plaza_payload_decodes_live_shape() {
        let raw = r#"{
            "code": 200,
            "data": {
                "total": 1,
                "page": 1,
                "pageSize": 28,
                "list": [{
                    "id": 22,
                    "title": "朱砂印",
                    "coverUrl": "http://download.flowyaipc.cn/cover.png",
                    "previewUrl": "http://download.flowyaipc.cn/film.mp4",
                    "workflow": "idea2video",
                    "status": "published",
                    "likeCount": 0,
                    "liked": false,
                    "isMine": false,
                    "author": {"id": 1418, "name": "demo"}
                }]
            }
        }"#;
        let list: TvList = decode(raw.as_bytes()).unwrap_or_default();
        assert_eq!(list.list.len(), 1);
        assert_eq!(list.list[0].id, 22);
        assert_eq!(list.list[0].workflow, "idea2video");
    }

    #[test]
    fn failed_envelope_is_not_an_empty_list() {
        let raw = r#"{"code":401,"msg":"login","data":null}"#;
        assert!(decode::<TvList>(raw.as_bytes()).is_err());
        let rejected = r#"{"code":500,"msg":"no","data":{"list":[]}}"#;
        assert!(decode::<TvList>(rejected.as_bytes()).is_err());
    }

    #[test]
    fn carousel_and_campaign_list_decode() {
        let carousel = r#"{
            "code": 200,
            "data": {"list": [{
                "id": 1,
                "title": "短剧工坊",
                "mediaType": "video",
                "mediaUrl": "http://download.flowyaipc.cn/camp.mp4",
                "posterUrl": "http://download.flowyaipc.cn/camp.png",
                "showInList": false,
                "startAt": "2026-08-31T07:07:00Z",
                "endAt": "2027-01-31T07:07:00Z"
            }]}
        }"#;
        let parsed: CampaignCarousel =
            decode(carousel.as_bytes()).unwrap_or_default();
        assert_eq!(parsed.list.len(), 1);
        assert_eq!(
            parsed.list[0].poster(),
            "http://download.flowyaipc.cn/camp.png"
        );
        let list = r#"{
            "code": 200,
            "data": {"total": 1, "page": 1, "pageSize": 24, "list": [{
                "id": 9,
                "title": "活动",
                "coverUrl": "http://download.flowyaipc.cn/cover.png",
                "showInList": true,
                "startAt": "2026-08-31T07:07:00Z",
                "endAt": "2027-01-31T07:07:00Z"
            }]}
        }"#;
        let parsed: CampaignCarousel =
            decode(list.as_bytes()).unwrap_or_default();
        assert_eq!(parsed.list.len(), 1);
        assert_eq!(
            parsed.list[0].poster(),
            "http://download.flowyaipc.cn/cover.png"
        );
        assert!(parsed.list[0].show_in_list);
    }

    #[test]
    #[ignore = "hits the live TV plaza"]
    fn live_plaza_list_returns_published_films() {
        let list = TvClient::new(None).list(None).unwrap_or_default();
        assert!(list.total > 0);
        assert!(!list.list.is_empty());
        assert!(
            list.list
                .iter()
                .all(|item| !is_canvas_workflow(&item.workflow))
        );
        let carousel = TvClient::new(None).carousel().unwrap_or_default();
        assert!(!carousel.list.is_empty());
    }
}
