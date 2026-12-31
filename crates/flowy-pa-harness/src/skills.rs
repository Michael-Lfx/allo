//! Installed instructions are read-only data. Looking up a skill cannot grant
//! the tools it mentions. The client determines ownership and current access.
use crate::{Harness, Inner, Outcome, live, pi};
use regex::{Regex, RegexBuilder};
use serde_json::{Value, json};
use std::sync::{Arc, Weak};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SkillRole {
    Main,
    Work,
    Assistant,
    Explore,
    Coding,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Skill {
    pub name: &'static str,
    pub description: &'static str,
    pub tools: &'static [&'static str],
    pub owner_type: &'static str,
    pub owner_id: &'static str,
    pub content: &'static str,
}
pub type SkillResolver =
    Arc<dyn Fn(SkillRole) -> Option<Vec<Skill>> + Send + Sync>;
impl Harness {
    pub fn register_skills(&self, resolve: SkillResolver) -> Outcome<()> {
        self.inner
            .skills
            .set(resolve)
            .map_err(|_| "skill catalog already bound".into())
    }
}

fn matcher(query: &str) -> Outcome<Regex> {
    let trimmed = query.trim();
    let literal = trimmed
        .strip_prefix('/')
        .and_then(|s| s.rsplit_once('/'))
        .filter(|(_, flags)| flags.chars().all(|c| "dgimsuvy".contains(c)));
    let (body, flags) = literal.unwrap_or((trimmed, "i"));
    if flags
        .chars()
        .enumerate()
        .any(|(i, c)| flags[..i].contains(c))
        || flags.contains('u') && flags.contains('v')
        || body.contains("(?i")
        || body.len() > 1024
    {
        return Err("invalid skill query".into());
    }
    let mut builder = RegexBuilder::new(body);
    if flags.contains('y') {
        builder = RegexBuilder::new(&format!(r"\A(?:{body})"));
    }
    builder
        .case_insensitive(flags.contains('i'))
        .multi_line(flags.contains('m'))
        .dot_matches_new_line(flags.contains('s'))
        .size_limit(512 * 1024)
        .build()
        .map_err(|_| "invalid regular expression".into())
}

fn lookup(mut skills: Vec<Skill>, tool: &str, args: &Value) -> Outcome<Value> {
    skills.sort_by_key(|skill| skill.name);
    if skills.windows(2).any(|pair| pair[0].name == pair[1].name) {
        return Err("duplicate skill identifier".into());
    }
    match tool {
        "list_skills" => Ok(Value::Array(
            skills.iter().map(|s| json!({"name":s.name})).collect(),
        )),
        "read_skill" => {
            let name = args["skill_name"]
                .as_str()
                .or_else(|| args["query"].as_str())
                .filter(|s| !s.trim().is_empty())
                .ok_or("missing skill name")?;
            let mut candidates = skills.iter().filter(|s| {
                s.name == name
                    || !name.contains(':')
                        && s.name.rsplit(':').next() == Some(name)
            });
            let skill = candidates.next().ok_or("unknown skill")?;
            if candidates.next().is_some() {
                return Err("ambiguous skill name".into());
            }
            Ok(json!({"name":skill.name,"content":skill.content}))
        }
        "search_skills" => {
            let query = args["query"].as_str().ok_or("missing query")?;
            let regex = matcher(query)?;
            let limit =
                args["limit"].as_u64().unwrap_or(10).clamp(1, 25) as usize;
            let mut matches=skills.iter().filter_map(|s|{
                let haystack=format!("{} {} {}",s.name,s.description,s.tools.join(" "));
                if !regex.is_match(&haystack){return None;}
                let score=5*u8::from(regex.is_match(s.name))+3*u8::from(regex.is_match(s.description))
                    +u8::from(s.tools.iter().any(|t|regex.is_match(t)));
                let mut summary=json!({"name":s.name,"description":s.description,"ownerType":s.owner_type,"ownerId":s.owner_id});
                if !s.tools.is_empty(){summary["tools"]=json!(s.tools);}
                Some((score,summary))
            }).collect::<Vec<_>>();
            if !query.trim().is_empty() {
                matches.sort_by_key(|m| std::cmp::Reverse(m.0));
            }
            Ok(Value::Array(
                matches.into_iter().take(limit).map(|(_, s)| s).collect(),
            ))
        }
        _ => Err("unknown skill tool".into()),
    }
}

pub(crate) fn install(
    owner: &Weak<Inner>,
    role: SkillRole,
    task: Option<(&str, u64)>,
    tools: &mut Vec<Arc<dyn rpi_agent::AgentTool>>,
) {
    let Some(resolve) = owner.upgrade().and_then(|h| h.skills.get().cloned())
    else {
        return;
    };
    let Some(initial) = resolve(role) else {
        return;
    };
    if initial.is_empty() {
        return;
    }
    let specs = [
        (
            "list_skills",
            "List available skill names. Search for descriptions or read one by exact name.",
            crate::concierge::schema(&[]),
        ),
        (
            "search_skills",
            "Search skill names, descriptions and declared tools by regex. Use /pattern/flags for explicit flags.",
            json!({"type":"object","required":["query"],"additionalProperties":false,"properties":{"query":{"type":"string"},"limit":{"type":"integer","minimum":1,"maximum":25}}}),
        ),
        (
            "read_skill",
            "Read an available skill's Markdown. Instructions never grant permission to use additional tools.",
            json!({"type":"object","additionalProperties":false,"properties":{"skill_name":{"type":"string"},"query":{"type":"string"}}}),
        ),
    ];
    for (name, description, schema) in specs {
        let resolve = resolve.clone();
        let initial = initial.clone();
        let owner = owner.clone();
        let bound = task.map(|(id, rev)| (id.to_owned(), rev));
        tools.push(pi::tool(
            name,
            description,
            schema,
            Arc::new(move |args| {
                let check = || -> Outcome<Vec<Skill>> {
                    let host = live(&owner)?;
                    if host.cancel.is_cancelled() {
                        return Err("workspace closed".into());
                    }
                    if let Some((id, rev)) = &bound {
                        crate::work::current_work(&*host.store()?, id, *rev)?;
                    }
                    resolve(role).ok_or_else(|| "skill access revoked".into())
                };
                let current = check()?;
                let result = lookup(current.clone(), name, &args)?;
                if name == "read_skill" {
                    let id = result["name"].as_str().ok_or("missing skill")?;
                    if let Some(previous) =
                        initial.iter().find(|s| s.name == id)
                        && !current.contains(previous)
                    {
                        return Err("skill changed during turn".into());
                    }
                }
                if check()? != current {
                    return Err("skill catalog changed".into());
                }
                Ok(result.to_string())
            }),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const ONE: Skill = Skill {
        name: "app:daily",
        description: "digest",
        tools: &["list_actions"],
        owner_type: "app",
        owner_id: "app",
        content: "Only the current version",
    };
    #[test]
    fn catalog_orders_names_and_never_expands_a_skill_into_a_tool() {
        let by_description = Skill {
            name: "a:lookup",
            description: "daily",
            ..ONE
        };
        let by_tool = Skill {
            name: "a:check",
            tools: &["daily"],
            ..ONE
        };
        let skills = vec![by_tool, ONE, by_description];
        let query = |name, args| lookup(skills.clone(), name, &args).unwrap();
        assert_eq!(
            query("list_skills", json!({})),
            json!([{"name":"a:check"},{"name":"a:lookup"},{"name":"app:daily"}])
        );
        let page = query("search_skills", json!({"query":"DAILY"}));
        assert_eq!(page[0]["name"], "app:daily");
        assert_eq!(page[1]["name"], "a:lookup");
        assert_eq!(page[2]["name"], "a:check");
        assert!(page[0].get("content").is_none());
        assert_eq!(
            query("search_skills", json!({"query":"/DAILY/"})),
            json!([])
        );
        assert_eq!(
            query("search_skills", json!({"query":"/DAILY/i","limit":1}))
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            query("read_skill", json!({"query":"daily"})),
            json!({"name":"app:daily","content":ONE.content})
        );
        assert!(
            lookup(
                vec![
                    ONE,
                    Skill {
                        name: "second:daily",
                        ..ONE
                    }
                ],
                "read_skill",
                &json!({"skill_name":"daily"})
            )
            .is_err()
        );
        assert!(
            lookup(vec![], "read_skill", &json!({"skill_name":"daily"}))
                .is_err()
        );
    }
}
