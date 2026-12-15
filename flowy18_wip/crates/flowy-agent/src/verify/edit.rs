//! Candidate-only checks. Contract revision and delivery receipts belong to `verify_artifact`.
pub fn validate_edit_candidate(bytes: &[u8], ext: &str) -> Result<(), String> {
    crate::office_edit::validate_candidate(bytes, ext)?;
    if ext == "xlsx" {
        super::ooxml_spreadsheet_checks::validate_formula_caches(bytes)?;
    }
    Ok(())
}
