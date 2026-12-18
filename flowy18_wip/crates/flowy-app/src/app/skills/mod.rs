//! Skill marketplace, local library, detail dialogs, and background install workflows.

mod controller;
mod detail_views;
mod loader;
mod market_view;
mod mine_view;
mod shelf_modal;
#[cfg(test)]
mod tests;

pub(in crate::app) use controller::{SkillsController, SkillsEvent};
pub(in crate::app) use detail_views::{
    SkillDetailProps, render_skill_dialog_layers,
};
pub(in crate::app) use market_view::{
    MarketViewProps, render_market_canvas, render_market_top_bar_actions,
};
pub(in crate::app) use mine_view::{
    MineViewProps, render_mine_canvas, render_mine_top_bar_actions,
    render_skills_create_menu,
};
pub(in crate::app) use shelf_modal::{
    ShelfModalProps, render_skill_shelf_layer,
};

// Keep the full catalog available to the agent, including auto-invoked skills.
pub(in crate::app) fn visible_installed(
    catalog: &[flowy_skills::InstalledSkill],
) -> impl Iterator<Item = &flowy_skills::InstalledSkill> {
    catalog
        .iter()
        .filter(|s| s.origin != flowy_skills::InstallOrigin::Official)
}

// Remote cards and saved keys only carry the owner and slug.
fn is_bundled(owner: &str, slug: &str) -> bool {
    owner == "flowy" && flowy_skills::bundled_markdown(slug).is_some()
}
