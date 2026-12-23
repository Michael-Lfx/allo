//! Keep volatile tool output out of call identity. A verification can start
//! a new iteration only after a separate commit and a previously unseen result.
use std::collections::{HashMap, HashSet};

use super::{ToolOutcomeClass, sha256_hex};

#[derive(Clone, Debug, Default)]
pub(super) struct Progress {
    prior_epoch: usize,
    epoch: usize,
    checks: HashMap<String, Check>,
    reads: HashSet<String>,
    shell_credits: usize,
}

#[derive(Clone, Debug, Default)]
struct Check {
    epoch: usize,
    seen: HashSet<String>,
}

impl Progress {
    pub(super) fn begin_turn(&mut self, committed: bool) {
        // A check cannot use its own turn's commit, now or on its next poll.
        self.prior_epoch = self.epoch;
        self.epoch = self.epoch.saturating_add(usize::from(committed));
    }

    pub(super) fn observe(
        &mut self,
        signature: &str,
        tool: &str,
        digest: &str,
        stall_limit: usize,
    ) -> (bool, bool) {
        let check = self.checks.entry(signature.to_owned()).or_default();
        let first = check.seen.is_empty();
        let changed = check.seen.insert(digest.to_owned());
        // Consume the observed epoch even on an unchanged check. A later
        // noisy poll must not be able to reuse an unrelated old commit.
        let verified = !first && check.epoch < self.prior_epoch && changed;
        check.epoch = self.epoch;

        // Shell stdout is weaker evidence than a native read. Grant at most
        // half a stall window per submission, once per command and output.
        let mut fresh = self.reads.insert(digest.to_owned());
        if matches!(tool, "powershell" | "bash") {
            fresh &= first && self.shell_credits < stall_limit / 2;
            if fresh {
                self.shell_credits += 1;
            }
        }
        (verified, fresh)
    }
}

pub(super) fn read_digest(
    tool: &str,
    outcome: ToolOutcomeClass,
    raw: &str,
) -> Option<String> {
    if outcome != ToolOutcomeClass::Success {
        return None;
    }
    let envelope;
    let text = match tool {
        "read_file" | "grep" | "glob" => raw.trim(),
        "powershell" | "bash" => {
            envelope = serde_json::from_str::<serde_json::Value>(raw).ok()?;
            if envelope["status"] != "OK"
                || envelope["exit_code"] != 0
                || !envelope["changed_files"].as_array()?.is_empty()
                || envelope["stdout_truncated"] == true
            {
                return None;
            }
            envelope["stdout"].as_str()?.trim()
        }
        _ => return None,
    };
    (!matches!(text, "" | "[]" | "{}" | "null")
        && !text.starts_with("no files match")
        && !text.starts_with("no matches"))
    .then(|| sha256_hex(text.as_bytes()))
}
