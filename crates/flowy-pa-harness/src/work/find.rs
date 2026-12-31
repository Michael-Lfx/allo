//! Search the current turn's authorized working files only. The directory
//! index comes from successful writes, never a scan of the host's paths.
use super::{Inner, Outcome, Task, TurnDrafts, Value};
use glob::{MatchOptions, Pattern};
use regex::RegexBuilder;
use serde_json::json;

pub(crate) fn schema(content: bool) -> Value {
    let mut spec = json!({"type":"object","required":["pattern"],"additionalProperties":false,
        "properties":{"pattern":{"type":"string","minLength":1,"maxLength":1024}}});
    if content {
        spec["properties"]["glob"] =
            json!({"type":"string","minLength":1,"maxLength":256});
        spec["properties"]["-i"] = json!({"type":"boolean"});
        spec["properties"]["output_mode"] = json!({"enum":["content","files_with_matches","count"],"type":"string"});
    }
    spec
}

fn scope(pattern: &str) -> Outcome<Pattern> {
    let leaf = pattern.strip_prefix("**/").unwrap_or(pattern);
    if leaf.is_empty()
        || leaf.len() > 256
        || leaf == ".."
        || leaf.contains(['/', '\\', ':', '\0'])
    {
        return Err("expected a pattern in the current working folder".into());
    }
    Pattern::new(leaf).map_err(|_| "invalid file pattern".into())
}

impl TurnDrafts {
    pub(super) fn search(
        &self,
        host: &Inner,
        t: &Task,
        tool: &str,
        args: &Value,
    ) -> Outcome<String> {
        let pattern = args
            .get("pattern")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && s.len() <= 1024)
            .ok_or("missing or invalid pattern")?;
        let grep = tool == "Grep";
        let files = scope(if grep {
            args.get("glob")
                .map(|v| v.as_str().ok_or("invalid glob"))
                .transpose()?
                .unwrap_or("*")
        } else {
            pattern
        })?;
        let query = if grep {
            Some(
                RegexBuilder::new(pattern)
                    .case_insensitive(args["-i"].as_bool().unwrap_or(false))
                    .size_limit(512 * 1024)
                    .build()
                    .map_err(|_| "invalid text search pattern")?,
            )
        } else {
            None
        };
        let mode = args["output_mode"].as_str().unwrap_or("files_with_matches");
        let options = MatchOptions {
            case_sensitive: true,
            require_literal_separator: true,
            require_literal_leading_dot: true,
        };
        let mut hits = Vec::new();
        let mut remaining = 16 * 1024;
        let mut truncated = false;
        let project = args["scope"] == "project";
        let names: Vec<String> = if project {
            self.project.with(host, t, |view| view.files())?
        } else {
            self.names(t)?.map(str::to_owned).collect()
        };
        for name in &names {
            if !files.matches_with(name, options) {
                continue;
            }
            if host.cancel.is_cancelled() {
                return Err("work session closed".into());
            }
            let text = if project {
                self.project.with(host, t, |view| view.read(name))?
            } else {
                self.read(host, t, name)?
            };
            let Some(regex) = &query else {
                hits.push(json!(name));
                continue;
            };
            let mut count = 0;
            for (index, line) in text.lines().enumerate() {
                if !regex.is_match(line) {
                    continue;
                }
                count += 1;
                match mode {
                    "content" => {
                        let hit =
                            json!({"file":name,"line":index+1,"text":line});
                        let len = hit.to_string().len();
                        if len > remaining || hits.len() >= 100 {
                            truncated = true;
                            break;
                        }
                        remaining -= len;
                        hits.push(hit);
                    }
                    "files_with_matches" => {
                        hits.push(json!(name));
                        break;
                    }
                    "count" => {}
                    _ => return Err("invalid output mode".into()),
                }
            }
            if truncated {
                break;
            }
            if mode == "count" && count > 0 {
                hits.push(json!({"file":name,"count":count}));
            }
        }
        super::current_work(&*host.store()?, &t.id, t.revision)?;
        if host.cancel.is_cancelled() {
            return Err("work session closed".into());
        }
        Ok(json!({"items":hits,"truncated":truncated,"untrusted":true})
            .to_string())
    }
}
