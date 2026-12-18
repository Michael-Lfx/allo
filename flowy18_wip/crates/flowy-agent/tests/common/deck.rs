//! Test fixture for verifying and reading slide decks.
use rpptx::Presentation;
use std::path::Path;
const MAX_DECK_SLIDES: usize = 12;
const MAX_DECK_TEXT_BYTES: usize = 512 * 1024;
fn validate_deck_inputs(title: &str, slides: &[String]) -> Result<(), String> {
    if slides.is_empty() {
        return Err("a deck needs at least one slide".to_owned());
    }
    if slides.len() > MAX_DECK_SLIDES {
        return Err(format!(
            "a deck may have at most {MAX_DECK_SLIDES} slides (got {})",
            slides.len()
        ));
    }
    let total_text: usize = title
        .len()
        .saturating_add(slides.iter().map(String::len).sum::<usize>());
    if total_text > MAX_DECK_TEXT_BYTES {
        return Err(format!(
            "deck text exceeds {MAX_DECK_TEXT_BYTES}-byte limit"
        ));
    }
    Ok(())
}

fn render_deck_bytes(
    path: &Path,
    title: &str,
    slides: &[String],
) -> Result<Vec<u8>, String> {
    validate_deck_inputs(title, slides)?;
    let mut presentation =
        Presentation::new().map_err(|error| error.to_string())?;
    for (index, body) in slides.iter().enumerate() {
        let slide_index = presentation.slides().len();
        presentation
            .add_slide(0)
            .map_err(|error| error.to_string())?;
        let mut slide = presentation
            .slide_mut(slide_index)
            .ok_or_else(|| "the new slide disappeared".to_owned())?;
        let heading = if index == 0 {
            title.to_owned()
        } else {
            format!("{title} · {}", index + 1)
        };
        let mut title_box = slide
            .add_textbox(
                rpptx::Emu::from_inches(0.6),
                rpptx::Emu::from_inches(0.4),
                rpptx::Emu::from_inches(9.0),
                rpptx::Emu::from_inches(0.9),
            )
            .map_err(|error| error.to_string())?;
        title_box
            .set_name(&format!("S{index}-title"))
            .map_err(|error| error.to_string())?;
        title_box
            .set_text(&heading)
            .map_err(|error| error.to_string())?;
        if !body.trim().is_empty() {
            let mut body_box = slide
                .add_textbox(
                    rpptx::Emu::from_inches(0.6),
                    rpptx::Emu::from_inches(1.6),
                    rpptx::Emu::from_inches(9.0),
                    rpptx::Emu::from_inches(4.6),
                )
                .map_err(|error| error.to_string())?;
            body_box
                .set_name(&format!("S{index}-body"))
                .map_err(|error| error.to_string())?;
            body_box.set_text(body).map_err(|error| error.to_string())?;
        }
    }
    presentation
        .to_bytes_for_path(path)
        .map_err(|error| error.to_string())
}

pub fn write_deck(
    path: &Path,
    title: &str,
    slides: &[String],
) -> Result<usize, String> {
    let bytes = render_deck_bytes(path, title, slides)?;
    std::fs::write(path, bytes).map_err(|e| e.to_string())?;
    Ok(slides.len())
}
