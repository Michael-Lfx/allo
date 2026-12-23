use super::{RunScriptArgs, TOOL_NAME, deny};
use flowy_agent_core::{PreToolHook, prepare_image_content};
use flowy_core::{fs, persistence::ensure_no_symlink_components};
use flowy_skills::{InstallOrigin, InstalledSkill};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    path::{Component, Path, PathBuf},
    sync::Arc,
};

pub fn guard_vision(vision: bool, hook: PreToolHook) -> PreToolHook {
    Arc::new(move |call, name, args| {
        if !vision && name == TOOL_NAME && args["share_previews"] == true {
            return deny(
                "Vision unavailable. Keep previews local and report visual checks or transcription as incomplete.",
            );
        }
        hook(call, name, args)
    })
}

pub(super) fn bundled(skill: &InstalledSkill) -> bool {
    let version = match skill.id.slug.as_str() {
        "pdf" | "docx" | "pptx" => "2.0.1",
        _ => "2.0.0",
    };
    skill.origin == InstallOrigin::Official
        && skill.id.owner_handle == "flowy"
        && skill.id.version == version
}

pub(super) struct Batch {
    source: PathBuf,
    output: PathBuf,
    first: u32,
    last: u32,
    digest: String,
    all: bool,
}

fn local(cwd: &Path, raw: &str) -> Result<PathBuf, String> {
    if raw.is_empty()
        || raw.starts_with('-')
        || raw.contains([':', '\\'])
        || raw.chars().any(char::is_control)
        || !Path::new(raw)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
    {
        return Err("Use workspace-relative paths with forward slashes".into());
    }
    let path = cwd.join(raw);
    ensure_no_symlink_components(&path).map_err(|e| e.to_string())?;
    Ok(path)
}

fn fingerprint(path: &Path) -> Result<String, String> {
    let mut file = fs::open_regular_reader(path).map_err(|e| e.to_string())?;
    let mut digest = Sha256::new();
    std::io::copy(&mut file, &mut digest).map_err(|e| e.to_string())?;
    Ok(format!("{:x}", digest.finalize()))
}

fn range(args: &[String]) -> Result<(u32, u32, bool), String> {
    let [_, _, mode, mode_value, first, start, last, end, tail @ ..] = args
    else {
        return Err("Specify source, output, --mode, --first and --last".into());
    };
    if mode != "--mode"
        || !matches!(mode_value.as_str(), "mixed" | "all")
        || first != "--first"
        || last != "--last"
        || !(tail.is_empty()
            || matches!(tail,[flag,dpi] if flag=="--dpi" && matches!(dpi.parse::<u32>(),Ok(36..=300))))
    {
        return Err(
            "Expected --mode mixed|all --first N --last M [--dpi 36..300]"
                .into(),
        );
    }
    match (start.parse::<u32>(), end.parse::<u32>()) {
        (Ok(start_page), Ok(end_page))
            if start_page > 0
                && end_page >= start_page
                && end_page - start_page < 4 =>
        {
            Ok((start_page, end_page, mode_value == "all"))
        }
        _ => Err("Share one to four consecutive pages per approval".into()),
    }
}

impl Batch {
    pub(super) fn check(
        skill: &InstalledSkill,
        args: &RunScriptArgs,
        cwd: &Path,
    ) -> Result<Self, String> {
        if !bundled(skill)
            || !matches!(skill.id.slug.as_str(), "pdf" | "docx" | "pptx")
            || !matches!(args.script.as_str(), "pages.py" | "scripts/pages.py")
        {
            return Err(
                "Only built-in PDFium page scripts can send images".into()
            );
        }
        let (first, last, all) = range(&args.arguments)?;
        let source = local(cwd, &args.arguments[0])?;
        let output = local(cwd, &args.arguments[1])?;
        if !source
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
            || fs::exists(&output).unwrap_or(true)
        {
            return Err("Expected PDF and a new output directory".into());
        }
        let digest = fingerprint(&source)?;
        if !digest.eq_ignore_ascii_case(&args.source_sha256) {
            return Err("Missing or changed source_sha256. Inspect the PDF locally again.".into());
        }
        Ok(Self {
            source,
            output,
            first,
            last,
            digest,
            all,
        })
    }

    pub(super) fn warning(&self) -> String {
        format!(
            "Send pages {}–{} of {} as images to the configured model (may leave this device)",
            self.first,
            self.last,
            self.source.display()
        )
    }

    pub(super) fn images(&self) -> Result<Value, String> {
        let index = local(&self.output, "pages.jsonl")?;
        if fingerprint(&self.source)? != self.digest
            || fs::metadata(&index).map_err(|e| e.to_string())?.len() > 8192
        {
            return Err("Changed source or invalid index".into());
        }
        let rows = fs::read_to_string(index).map_err(|e| e.to_string())?;
        let mut lines = rows.lines();
        let mut images = vec![];
        for page in self.first..=self.last {
            let row: Value =
                serde_json::from_str(lines.next().unwrap_or_default())
                    .map_err(|e| e.to_string())?;
            if row["page"] != page || row["source_sha256"] != self.digest {
                return Err("Preview source or page mismatch".into());
            }
            if !self.all && row["has_text"] == true {
                continue;
            }
            let name = format!("page-{page:06}.png");
            if row["preview"] != name {
                return Err("Missing preview".into());
            }
            let path = local(&self.output, &name)?;
            let image = prepare_image_content(&path, "image/png")
                .map_err(|e| e.to_string())?;
            if row["preview_sha256"] != image.sha256 {
                return Err("Preview changed after rendering".into());
            }
            images.push(json!({"page":page,"image":image.content}));
        }
        Ok(Value::Array(images))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flowy_agent_core::PreToolDecision;
    #[test]
    fn preview_permissions() {
        let hook =
            guard_vision(false, Arc::new(|_, _, _| PreToolDecision::Allow));
        assert!(matches!(
            hook("1", TOOL_NAME, &json!({"share_previews":true})),
            PreToolDecision::Deny { .. }
        ));
        assert_eq!(hook("1", TOOL_NAME, &json!({})), PreToolDecision::Allow);
        let hook = guard_vision(true, Arc::new(|_, _, _| deny("user refused")));
        assert_eq!(
            hook("1", TOOL_NAME, &json!({"share_previews":true})),
            deny("user refused")
        );
        for path in ["../out", "C:/x", "/etc", "foo:bar", "-c"] {
            assert!(local(Path::new("."), path).is_err());
        }
        let args = |s: &str| {
            s.split_whitespace().map(String::from).collect::<Vec<_>>()
        };
        assert_eq!(
            range(&args("in out --mode mixed --first 9 --last 12")).unwrap(),
            (9, 12, false)
        );
        assert!(range(&args("in out --mode all --first 1 --last 5")).is_err());
        assert!(
            range(&args("in out --mode all --first 1 --last 2 --last 8"))
                .is_err()
        );
    }
}
