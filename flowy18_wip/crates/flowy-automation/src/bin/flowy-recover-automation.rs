//! Offline recovery for custodians who can independently verify ownership.
use flowy_automation::{
    AutomationId,
    store::{export_legacy_history, legacy_task_ids},
};
use std::path::Path;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    const USAGE: &str = "usage: flowy-recover-automation list <automation-dir> | export <automation-dir> <task-id> <new-file.json> --ownership-verified";
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    match args.as_slice() {
        [cmd, dir] if cmd == "list" => {
            for id in legacy_task_ids(Path::new(dir))? {
                println!("{id}");
            }
        }
        [cmd, dir, id, output, confirm]
            if cmd == "export" && confirm == "--ownership-verified" =>
        {
            let task =
                AutomationId::parse(id.to_str().ok_or("invalid task id")?)?;
            export_legacy_history(Path::new(dir), task, Path::new(output))?;
        }
        _ => return Err(USAGE.into()),
    }
    Ok(())
}
