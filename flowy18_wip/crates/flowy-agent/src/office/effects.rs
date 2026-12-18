//! Track writes when replaying sessions that used the retired Office tools.
use serde_json::Value;

pub fn mutation_name<'a>(
    name: &str,
    args: impl Fn() -> Option<&'a Value>,
) -> Option<&'static str> {
    match name {
        "publish_file" => Some("publish_file"),
        "create_xlsx" | "edit_xlsx"
            if args().is_some_and(|v| v["validate_only"] == true) =>
        {
            None
        }
        _ => super::tracked_writer(name),
    }
}
