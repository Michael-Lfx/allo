//! Built-in skill definitions, market categories, shared shelf UI models, and studio chip projection.

use crate::app::FlowyApp;
use crate::prefs::Plan;
use gpui::Context;
use std::collections::HashSet;

/// Market tabs, in shelf order. Labels live in the locale files.
pub(super) const MARKET_CATEGORIES: &[(&str, &str)] = &[
    ("integrations", "skills.cat_integrations"),
    ("automation", "skills.cat_automation"),
    ("research", "skills.cat_research"),
    ("development", "skills.cat_development"),
    ("productivity", "skills.cat_productivity"),
    ("communication", "skills.cat_communication"),
    ("creative", "skills.cat_creative"),
    ("knowledge", "skills.cat_knowledge"),
    ("agents", "skills.cat_agents"),
    ("operations", "skills.cat_operations"),
    ("security", "skills.cat_security"),
    ("finance", "skills.cat_finance"),
    ("lifestyle", "skills.cat_lifestyle"),
    ("other", "skills.cat_other"),
];

/// One skill card on the market shelf.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct ShelfCard {
    pub(super) owner: String,
    pub(super) slug: String,
    pub(super) version: String,
    pub(super) title: String,
    pub(super) summary: String,
    pub(super) categories: Vec<String>,
    pub(super) official: bool,
    pub(super) downloads: Option<u64>,
    pub(super) installs: Option<u64>,
    pub(super) updated_at_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum InstallPhase {
    Downloading,
    Installing,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct InstallUi {
    pub(super) key: String,
    pub(super) phase: InstallPhase,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Category {
    Coding,
    Data,
    Automation,
    Business,
    Design,
    Media,
    Content,
    App,
}

impl Category {
    pub(super) const fn key(self) -> &'static str {
        match self {
            Self::Coding => "skills.cat_coding",
            Self::Data => "skills.cat_data",
            Self::Automation => "skills.cat_automation",
            Self::Business => "skills.cat_business",
            Self::Design => "skills.cat_design",
            Self::Media => "skills.cat_media",
            Self::Content => "skills.cat_content",
            Self::App => "skills.cat_app",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Author {
    Official,
    Community,
}

impl Author {
    pub(super) const fn key(self) -> &'static str {
        match self {
            Self::Official => "skills.author_official",
            Self::Community => "skills.author_community",
        }
    }
}

pub(super) struct Skill {
    pub(super) id: &'static str,
    /// Slash-command name without the leading `/`.
    pub(super) command: &'static str,
    pub(super) title: &'static str,
    pub(super) body: &'static str,
    pub(super) summary: &'static str,
    pub(super) categories: &'static [Category],
    pub(super) author: Author,
    pub(super) uses: &'static str,
    pub(super) date: &'static str,
    pub(super) tint: u32,
    pub(super) mark: &'static str,
    pub(super) prompts: &'static [&'static str],
    pub(super) required_plan: Plan,
    pub(super) details_url: Option<&'static str>,
}

pub(super) const SKILLS: &[Skill] = &[
    Skill {
        id: "excel",
        command: "excel",
        title: "skills.excel",
        body: "skills.excel_body",
        summary: "skills.excel_summary",
        categories: &[Category::Data, Category::App],
        author: Author::Official,
        uses: "9.8k",
        date: "skills.excel_date",
        tint: 0x001e_7a46,
        mark: "X",
        prompts: &["skills.excel_p1", "skills.excel_p2", "skills.excel_p3"],
        required_plan: Plan::Free,
        details_url: None,
    },
    Skill {
        id: "traffic",
        command: "traffic",
        title: "skills.traffic",
        body: "skills.traffic_body",
        summary: "skills.traffic_summary",
        categories: &[Category::Data],
        author: Author::Official,
        uses: "4.8k",
        date: "skills.traffic_date",
        tint: 0x001a_2744,
        mark: "TR",
        prompts: &[
            "skills.traffic_p1",
            "skills.traffic_p2",
            "skills.traffic_p3",
        ],
        required_plan: Plan::Free,
        details_url: None,
    },
    Skill {
        id: "slides",
        command: "slides",
        title: "skills.slides",
        body: "skills.slides_body",
        summary: "skills.slides_summary",
        categories: &[Category::Content],
        author: Author::Official,
        uses: "13.6k",
        date: "skills.slides_date",
        tint: 0x00c4_5c26,
        mark: "SD",
        prompts: &["skills.slides_p1", "skills.slides_p2", "skills.slides_p3"],
        required_plan: Plan::Free,
        details_url: None,
    },
    Skill {
        id: "research",
        command: "research",
        title: "skills.research",
        body: "skills.research_body",
        summary: "skills.research_summary",
        categories: &[Category::Content],
        author: Author::Official,
        uses: "4.7k",
        date: "skills.research_date",
        tint: 0x00e8_e4dc,
        mark: "Aa",
        prompts: &[
            "skills.research_p1",
            "skills.research_p2",
            "skills.research_p3",
        ],
        required_plan: Plan::Free,
        details_url: None,
    },
    Skill {
        id: "nano",
        command: "nano-banana",
        title: "skills.nano",
        body: "skills.nano_body",
        summary: "skills.nano_summary",
        categories: &[Category::Design],
        author: Author::Community,
        uses: "3.3k",
        date: "skills.nano_date",
        tint: 0x00f2_c94c,
        mark: "NB",
        prompts: &["skills.nano_p1", "skills.nano_p2", "skills.nano_p3"],
        required_plan: Plan::Pro,
        details_url: None,
    },
    Skill {
        id: "flux",
        command: "flux",
        title: "skills.flux",
        body: "skills.flux_body",
        summary: "skills.flux_summary",
        categories: &[Category::Design],
        author: Author::Community,
        uses: "2.8k",
        date: "skills.flux_date",
        tint: 0x00d4_5a2a,
        mark: "FX",
        prompts: &["skills.flux_p1", "skills.flux_p2", "skills.flux_p3"],
        required_plan: Plan::Pro,
        details_url: None,
    },
    Skill {
        id: "script",
        command: "script",
        title: "skills.script",
        body: "skills.script_body",
        summary: "skills.script_summary",
        categories: &[Category::Coding, Category::Automation],
        author: Author::Official,
        uses: "6.1k",
        date: "skills.script_date",
        tint: 0x0024_3b55,
        mark: "</>",
        prompts: &["skills.script_p1", "skills.script_p2", "skills.script_p3"],
        required_plan: Plan::Free,
        details_url: None,
    },
    Skill {
        id: "pipeline",
        command: "ops-pipeline",
        title: "skills.pipeline",
        body: "skills.pipeline_body",
        summary: "skills.pipeline_summary",
        categories: &[Category::Automation, Category::Business],
        author: Author::Community,
        uses: "2.1k",
        date: "skills.pipeline_date",
        tint: 0x003a_2f5c,
        mark: ">>",
        prompts: &[
            "skills.pipeline_p1",
            "skills.pipeline_p2",
            "skills.pipeline_p3",
        ],
        required_plan: Plan::Pro,
        details_url: None,
    },
    Skill {
        id: "clip",
        command: "highlight-clip",
        title: "skills.clip",
        body: "skills.clip_body",
        summary: "skills.clip_summary",
        categories: &[Category::Media],
        author: Author::Official,
        uses: "5.4k",
        date: "skills.clip_date",
        tint: 0x0011_1a28,
        mark: "AV",
        prompts: &["skills.clip_p1", "skills.clip_p2", "skills.clip_p3"],
        required_plan: Plan::Ultra,
        details_url: None,
    },
];

pub(super) fn skill_by_id(id: &str) -> Option<&'static Skill> {
    SKILLS.iter().find(|skill| skill.id == id)
}

pub(super) fn installed_skill_chips(
    installed: &[flowy_skills::InstalledSkill],
) -> Vec<flowy_studio::SkillChip> {
    let mut seen = HashSet::new();
    let mut chips = Vec::with_capacity(installed.len());
    for skill in installed {
        if !skill.user_invocable {
            continue;
        }
        let invocation_id =
            format!("{}/{}", skill.id.owner_handle, skill.id.slug);
        if seen.insert(invocation_id.clone()) {
            let trimmed_name = skill.name.trim();
            let title = if trimmed_name.is_empty() {
                skill.id.slug.clone()
            } else {
                trimmed_name.to_owned()
            };
            chips.push(flowy_studio::SkillChip {
                id: invocation_id,
                title,
                summary: skill.description.trim().to_owned(),
                argument_hint: skill.argument_hint.clone(),
                official: matches!(
                    skill.origin,
                    flowy_skills::InstallOrigin::Official
                ),
            });
        }
    }
    let mut title_counts: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    for chip in &chips {
        *title_counts.entry(chip.title.clone()).or_insert(0) += 1;
    }
    for chip in &mut chips {
        if title_counts.get(&chip.title).copied().unwrap_or(0) > 1 {
            chip.title = format!("{} ({})", chip.title, chip.id);
        }
    }
    chips
}

impl FlowyApp {
    /// Publishes only locally installed skills (`self.skills.installed`) into
    /// `StudioPanel` using real `/skill:<owner>/<slug>` invocation identities.
    pub(in crate::app) fn sync_studio_skills(
        &self,
        cx: &mut Context<'_, Self>,
    ) {
        let chips = installed_skill_chips(&self.skills.installed);
        self.studio
            .update(cx, |panel, cx| panel.set_installed_skills(chips, cx));
    }
}
