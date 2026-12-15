//! Local debug-only correlation. Never log paths, prompt text or tool arguments.
//! References are process-local and never used for authorization or matching.
use std::hash::{BuildHasher, RandomState};
use std::path::Path;
use std::sync::LazyLock;

static KEYS: LazyLock<RandomState> = LazyLock::new(RandomState::new);

pub(super) fn enabled() -> bool {
    tracing::enabled!(target: "flowy.delivery_gate", tracing::Level::DEBUG)
}

pub(super) fn opaque(value: &str) -> u64 {
    KEYS.hash_one(value)
}

pub(super) fn path_ref(path: &Path) -> u64 {
    // Lexical only. No additional filesystem probes during settlement.
    KEYS.hash_one(path)
}

pub(super) fn dispatch(
    submission: Option<&str>,
    call: Option<&str>,
    source: &'static str,
    item: &flowy_agent_core::RequiredDeliverable,
) {
    tracing::debug!(
        target: "flowy.delivery_gate",
        stage = "dispatch", call_ref = call.map(opaque), router_submission = submission.map(opaque),
        source, object_ref = item.filename.as_deref().map(Path::new).map(path_ref),
        named = item.filename.is_some(),
        "deliverable candidate"
    );
}

pub(super) fn path(task: &str, path: &Path, source: &'static str) {
    tracing::debug!(
        target: "flowy.delivery_gate",
        stage = "gate", task_ref = opaque(task), object_ref = path_ref(path),
        source, "office path evidence"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gate_trace_distinguishes_same_basename_without_disk_access() {
        let a = Path::new("first/report.xlsx");
        assert_eq!(path_ref(a), path_ref(a));
        assert_ne!(path_ref(a), path_ref(Path::new("other/report.xlsx")));
    }
}
