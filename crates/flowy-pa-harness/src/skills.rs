//! Installed instructions are read-only data. Looking up a skill cannot grant
//! the tools it mentions. The client determines ownership and current access.
use crate::{Harness, Inner, Outcome, live, pi};
use regex::{Regex, RegexBuilder};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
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
impl Skill {
    fn fingerprint(&self) -> String {
        let source = json!([
            self.owner_type,
            self.owner_id,
            self.name,
            self.description,
            self.tools,
            self.content
        ]);
        format!("{:x}", Sha256::digest(source.to_string().as_bytes()))
    }
}

type ReadSet = Vec<(String, String)>;

// A stopped turn never commits its reads. The catalog supplies the body
// only while the originating skill and its owner are still available.
#[derive(Clone)]
pub(crate) struct SkillReads {
    role: SkillRole,
    reads: Arc<std::sync::Mutex<ReadSet>>,
}

fn current<'a>(
    catalog: &'a [Skill],
    read: &(String, String),
) -> Option<&'a Skill> {
    let mut matches = catalog.iter().filter(|s| s.name == read.0);
    let skill = matches.next()?;
    (matches.next().is_none() && skill.fingerprint() == read.1).then_some(skill)
}

impl SkillReads {
    pub(crate) fn new(role: SkillRole) -> Self {
        Self {
            role,
            reads: Default::default(),
        }
    }
    fn remember(&self, read: (String, String)) -> Outcome<()> {
        let mut reads =
            self.reads.lock().map_err(|_| "skill reads unavailable")?;
        if !reads.contains(&read) {
            reads.retain(|(name, _)| name != &read.0);
            reads.push(read);
        }
        Ok(())
    }

    pub(crate) fn restore(
        &self,
        host: &Inner,
        task: &crate::Task,
    ) -> Outcome<Option<String>> {
        if task.skill_reads.is_empty() {
            return Ok(None);
        }
        let Some(catalog) =
            host.skills.get().and_then(|resolve| resolve(self.role))
        else {
            return Ok(None);
        };
        let mut reads = Vec::new();
        for read in &task.skill_reads {
            if let Some(skill) = current(&catalog, read) {
                self.remember(read.clone())?;
                reads.push(json!({"name":skill.name,"content":skill.content}));
            }
        }
        Ok((!reads.is_empty())
            .then(|| json!({"prior_skill_reads":reads}).to_string()))
    }

    pub(crate) fn snapshot(&self) -> Outcome<ReadSet> {
        self.reads
            .lock()
            .map(|r| r.clone())
            .map_err(|_| "skill reads unavailable".into())
    }

    fn authorized(&self, owner: &Weak<Inner>) -> bool {
        let Ok(reads) = self.snapshot() else {
            return false;
        };
        reads.is_empty()
            || owner
                .upgrade()
                .and_then(|h| h.skills.get()?(self.role))
                .is_some_and(|catalog| {
                    reads.iter().all(|read| current(&catalog, read).is_some())
                })
    }

    pub(crate) fn guard(
        &self,
        owner: &Weak<Inner>,
        stream: rpi_agent::StreamFn,
    ) -> rpi_agent::StreamFn {
        let owner = owner.clone();
        let reads = self.clone();
        Arc::new(move |model, context, options| {
            if !reads.authorized(&owner) {
                options.signal.cancel();
                return rpi_ai::event_stream::create_assistant_message_event_stream().1;
            }
            stream(model, context, options)
        })
    }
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

pub(crate) fn work_skill(host: &Inner, name: &str) -> Outcome<String> {
    let items = host
        .skills
        .get()
        .and_then(|f| f(SkillRole::Work))
        .ok_or("skills unavailable")?;
    let mut matches = items.iter().filter(|item| item.name == name);
    let skill = matches.next().ok_or("unknown skill")?;
    if matches.next().is_some() {
        return Err("ambiguous skill".into());
    }
    Ok(skill.name.to_owned())
}
pub(crate) fn slash<'a>(
    host: &Inner,
    text: &'a str,
) -> Option<(String, &'a str)> {
    let request = text.trim_start().strip_prefix('/')?;
    let (name, body) = request
        .split_once(char::is_whitespace)
        .unwrap_or((request, ""));
    Some((work_skill(host, name).ok()?, body.trim()))
}
pub(crate) fn main_input(host: &Inner, text: &str) -> String {
    let Some((name, body)) = slash(host, text) else {
        return text.into();
    };
    let body = if body.is_empty() {
        "No task text was supplied. Tell the task to ask what to do with the skill."
    } else {
        body
    };
    format!(
        "The guardian explicitly invoked skill {}. Do not read or run it yourself. Delegate it with chat_start, agent main, the exact skill name and a short title. Write a self-contained brief. Send no acknowledgement.\n\nRequest: {body}",
        json!(name)
    )
}
pub(crate) fn work_input(
    host: &Inner,
    task: &crate::Task,
) -> Outcome<Option<String>> {
    let scheduled = task.is_scheduled_revision();
    let name = if task.received == 0 || scheduled {
        task.invocation.clone()
    } else {
        None
    };
    let direct = if !scheduled
        && let Some(request) = task.requests.last()
        && request.revision == Some(task.revision)
    {
        let source = host.store()?.message(&request.parent)?;
        source
            .filter(|m| {
                m.task_id.as_deref() == Some(&task.id) && m.wait_id.is_none()
            })
            .and_then(|m| slash(host, &m.text).map(|(n, _)| n))
    } else {
        None
    };
    let Some(name) = direct.or(name) else {
        return Ok(None);
    };
    work_skill(host, &name)?;
    Ok(Some(format!(
        "The guardian invoked skill {} for this turn. Read it now using read_skill with this exact skill_name and follow its instructions for this task, within your existing permissions. If no task was given, ask what the guardian wants to do.",
        json!(name)
    )))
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
    reads: &SkillReads,
    task: Option<(&str, u64)>,
    tools: &mut Vec<Arc<dyn rpi_agent::AgentTool>>,
) {
    let Some(resolve) = owner.upgrade().and_then(|h| h.skills.get().cloned())
    else {
        return;
    };
    let role = reads.role;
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
        let reads = reads.clone();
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
                if check()? != current {
                    return Err("skill catalog changed".into());
                }
                if name == "read_skill" {
                    let id = result["name"].as_str().ok_or("missing skill")?;
                    let skill = current
                        .iter()
                        .find(|s| s.name == id)
                        .ok_or("missing skill")?;
                    if !initial.contains(skill) {
                        return Err("skill changed during turn".into());
                    }
                    reads.remember((id.to_owned(), skill.fingerprint()))?;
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
