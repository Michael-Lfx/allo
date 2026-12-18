//! Resolve relationships with OPC. Read drawing parts from the original ZIP.

use std::collections::HashSet;
use std::io::{Cursor, Read};

use oxml_opc::{OpcPackage, PackageReadLimits};
use zip::ZipArchive;

use crate::office_read::{
    MAX_OFFICE_PREVIEW_BYTES, guard_xlsx_expansion_bytes,
};

const LIMITS: PackageReadLimits = PackageReadLimits {
    max_entries: 4096,
    max_part_uncompressed_bytes: 32 << 20,
    max_total_uncompressed_bytes: 64 << 20,
};

pub(super) struct Package {
    original: Vec<u8>,
    opc: OpcPackage,
    main: String,
    entries: HashSet<String>,
}

fn message(error: impl std::fmt::Display) -> String {
    error.to_string()
}

impl Package {
    pub(super) fn open(bytes: &[u8], ext: &str) -> Result<Self, String> {
        if bytes.len() as u64 > MAX_OFFICE_PREVIEW_BYTES {
            return Err("Office package exceeds size limit".into());
        }
        let opc =
            OpcPackage::from_reader_with_limits(Cursor::new(bytes), LIMITS)
                .map_err(message)?;
        let main = opc.main_document_part().ok_or("missing main document")?;
        let kind = match ext {
            "docx" => "wordprocessingml.document",
            "xlsx" => "spreadsheetml.sheet",
            "pptx" => "presentationml.presentation",
            _ => return Err("unsupported Office format".into()),
        };
        let mime = format!(
            "application/vnd.openxmlformats-officedocument.{kind}.main+xml"
        );
        if opc.content_types.content_type_for(&main) != Some(mime.as_str())
            || !opc.parts.contains_key(&main)
        {
            return Err("unsupported or mismatched Office content type".into());
        }
        let archive = ZipArchive::new(Cursor::new(bytes)).map_err(message)?;
        let mut entry_names = HashSet::new();
        for name in archive.file_names() {
            let lower = name.to_ascii_lowercase();
            if !entry_names.insert(name.to_owned()) {
                return Err(format!("duplicate ZIP entry {name}"));
            }
            if name.contains(['\\', ':', '\0'])
                || name
                    .trim_end_matches('/')
                    .split('/')
                    .any(|s| matches!(s, "" | "." | ".."))
                || lower.contains("_xmlsignatures/")
                || lower.contains("vbaproject")
                || lower.contains("/macrosheets/")
            {
                return Err("unsafe, signed or macro-enabled package".into());
            }
        }
        for rels in
            std::iter::once(&opc.package_rels).chain(opc.part_rels.values())
        {
            let mut ids = HashSet::new();
            for rel in &rels.items {
                if !ids.insert(&rel.id)
                    || rel.rel_type.contains("digital-signature")
                    || rel.rel_type.ends_with("/vbaProject")
                {
                    return Err(
                        "ambiguous or unsupported Office relationship".into()
                    );
                }
            }
        }
        if ext == "xlsx" {
            guard_xlsx_expansion_bytes(bytes)?;
        }
        let result = Self {
            original: bytes.to_vec(),
            opc,
            main: main.trim_start_matches('/').to_owned(),
            entries: entry_names,
        };
        if let Some(settings) = result.opc.parts.get("/word/settings.xml") {
            let xml = std::str::from_utf8(settings).map_err(message)?;
            if roxmltree::Document::parse(xml)
                .map_err(message)?
                .descendants()
                .any(|n| {
                    matches!(
                        n.tag_name().name(),
                        "documentProtection"
                            | "writeProtection"
                            | "trackRevisions"
                    )
                })
            {
                return Err("protected or tracked Word document".into());
            }
        }
        Ok(result)
    }

    pub(super) fn main(&self) -> &str {
        &self.main
    }

    pub(super) fn names(&self) -> impl Iterator<Item = &str> {
        self.opc.parts.keys().map(|k| k.trim_start_matches('/'))
    }

    pub(super) fn related(
        &self,
        part: &str,
        id: &str,
    ) -> Result<String, String> {
        let source = format!("/{part}");
        let rel = self
            .opc
            .get_part_rels(&source)
            .and_then(|rels| rels.get_by_id(id))
            .ok_or_else(|| format!("missing relationship {id} in {part}"))?;
        if rel
            .target_mode
            .as_deref()
            .is_some_and(|mode| mode != "Internal")
        {
            return Err("external relationship refused".into());
        }
        let target = OpcPackage::resolve_rel_target(&source, &rel.target);
        if !self.has(target.trim_start_matches('/')) {
            return Err(format!("missing relationship target in {part}"));
        }
        Ok(target.trim_start_matches('/').into())
    }

    pub(super) fn xml(&self, name: &str) -> Result<&str, String> {
        let data = self
            .opc
            .parts
            .get(&format!("/{name}"))
            .ok_or_else(|| format!("missing part {name}"))?;
        std::str::from_utf8(data).map_err(message)
    }

    pub(super) fn has(&self, name: &str) -> bool {
        self.entries.contains(name)
    }
    pub(super) fn part_text(&self, name: &str) -> Result<String, String> {
        if !self.has(name) {
            return Err(format!("missing part {name}"));
        }
        if let Ok(xml) = self.xml(name) {
            return Ok(xml.to_owned());
        }
        let mut zip =
            ZipArchive::new(Cursor::new(&self.original)).map_err(message)?;
        String::from_utf8(read_part(zip.by_name(name).map_err(message)?)?)
            .map_err(message)
    }
}
fn read_part(entry: impl Read) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    entry
        .take(LIMITS.max_part_uncompressed_bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(message)?;
    Ok(bytes)
}
