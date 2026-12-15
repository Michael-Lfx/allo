//! Resolve relationships with OPC. Keep the original ZIP for byte-preserving copies.

use std::collections::{BTreeMap, HashSet};
use std::io::{Cursor, Read, Write};
use std::ops::Range;

use oxml_opc::{OpcPackage, PackageReadLimits};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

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
    ext: String,
    pub(super) changes: BTreeMap<String, String>,
    entries: HashSet<String>,
    removed: HashSet<String>,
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
            ext: ext.into(),
            changes: BTreeMap::new(),
            entries: entry_names,
            removed: HashSet::new(),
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
        let changed = part
            .rsplit_once('/')
            .and_then(|(dir, file)| {
                self.changes.get(&format!("{dir}/_rels/{file}.rels"))
            })
            .map(|xml| {
                oxml_opc::Relationships::from_xml(xml.as_bytes())
                    .map_err(message)
            })
            .transpose()?;
        let rel = changed
            .as_ref()
            .or_else(|| self.opc.get_part_rels(&source))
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
        if let Some(xml) = self.changes.get(name) {
            return Ok(xml);
        }
        let data = self
            .opc
            .parts
            .get(&format!("/{name}"))
            .ok_or_else(|| format!("missing part {name}"))?;
        std::str::from_utf8(data).map_err(message)
    }

    pub(super) fn replace(
        &mut self,
        name: &str,
        xml: String,
    ) -> Result<(), String> {
        let allowed = match self.ext.as_str() {
            "docx" => name == self.main(),
            "xlsx" => name.starts_with("xl/worksheets/"),
            "pptx" => name.starts_with("ppt/slides/"),
            _ => false,
        };
        if !allowed
            || std::path::Path::new(name)
                .extension()
                .is_none_or(|ext| ext != "xml")
            || self.changes.contains_key(name)
        {
            return Err(format!("unexpected or duplicate edit of {name}"));
        }
        if self.xml(name)? != xml {
            roxmltree::Document::parse(&xml).map_err(message)?;
            self.changes.insert(name.to_owned(), xml);
        }
        Ok(())
    }

    pub(super) fn has(&self, name: &str) -> bool {
        !self.removed.contains(name)
            && (self.entries.contains(name) || self.changes.contains_key(name))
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
    // Only internal OOXML operations supply a part path. Never accept a path from tool arguments.
    pub(super) fn update_xlsx(
        &mut self,
        name: &str,
        xml: String,
    ) -> Result<(), String> {
        if self.ext != "xlsx"
            || name.contains("..")
            || name.contains(['\\', ':'])
            || !(matches!(name, "[Content_Types].xml" | "xl/styles.xml")
                || ["xl/worksheets/", "xl/drawings/", "xl/charts/"].iter().any(
                    |p| {
                        name.starts_with(p)
                            && (name.as_bytes().ends_with(b".xml")
                                || name.ends_with(".xml.rels"))
                    },
                ))
            || self.removed.contains(name)
            || xml.len() > 32 << 20
        {
            return Err("unexpected package mutation".into());
        }
        roxmltree::Document::parse(&xml).map_err(message)?;
        self.changes.insert(name.to_owned(), xml);
        Ok(())
    }
    pub(super) fn remove_chart(&mut self, name: &str) -> Result<(), String> {
        if self.ext != "xlsx"
            || !name.starts_with("xl/charts/")
            || !name.as_bytes().ends_with(b".xml")
            || !self.entries.contains(name)
            || !self.removed.insert(name.to_owned())
        {
            return Err("invalid chart removal".into());
        }
        self.changes.remove(name);
        Ok(())
    }
    pub(super) fn finish(&self) -> Result<Vec<u8>, String> {
        let mut source =
            ZipArchive::new(Cursor::new(&self.original)).map_err(message)?;
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        for i in 0..source.len() {
            let entry = source.by_index_raw(i).map_err(message)?;
            if self.removed.contains(entry.name()) {
                continue;
            }
            if let Some(xml) = self.changes.get(entry.name()) {
                writer
                    .start_file(entry.name(), SimpleFileOptions::default())
                    .map_err(message)?;
                writer.write_all(xml.as_bytes()).map_err(message)?;
            } else {
                writer.raw_copy_file(entry).map_err(message)?;
            }
        }
        let mut added = 0;
        for (name, xml) in &self.changes {
            if !self.entries.contains(name) {
                writer
                    .start_file(name, SimpleFileOptions::default())
                    .map_err(message)?;
                writer.write_all(xml.as_bytes()).map_err(message)?;
                added += 1;
            }
        }
        let bytes = writer.finish().map_err(message)?.into_inner();
        let reopened = Self::open(&bytes, &self.ext)?;
        let mut actual =
            ZipArchive::new(Cursor::new(&bytes)).map_err(message)?;
        if actual.len() + self.removed.len() != source.len() + added
            || reopened.main != self.main
        {
            return Err("package structure changed".into());
        }
        // Compare exact decompressed bytes, including .rels and [Content_Types].xml.
        for i in 0..source.len() {
            let old = source.by_index(i).map_err(message)?;
            if self.removed.contains(old.name()) {
                continue;
            }
            let current = actual.by_name(old.name()).map_err(message)?;
            if let Some(xml) = self.changes.get(old.name()) {
                if &reopened.part_text(old.name())? != xml {
                    return Err("edited part failed readback".into());
                }
            } else if read_part(old)? != read_part(current)? {
                return Err("unrelated Office part changed".into());
            }
        }
        for (name, xml) in &self.changes {
            if !self.entries.contains(name) && &reopened.part_text(name)? != xml
            {
                return Err("added part failed readback".into());
            }
        }
        Ok(bytes)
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

pub(super) fn escape(text: &str) -> Result<String, String> {
    crate::office_write::reject_disallowed_xml_text(text)?;
    Ok(text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;"))
}

pub(super) fn patch(
    xml: &str,
    mut edits: Vec<(Range<usize>, String)>,
) -> Result<String, String> {
    edits.sort_by_key(|(range, _)| range.start);
    let mut result = String::with_capacity(xml.len());
    let mut end = 0;
    let mut previous = None;
    for (range, value) in edits {
        if previous == Some(range.start) || xml.get(range.clone()).is_none() {
            return Err("conflicting or invalid XML edit".into());
        }
        result.push_str(
            xml.get(end..range.start).ok_or("overlapping XML edits")?,
        );
        result.push_str(&value);
        if result.len() > 32 << 20 {
            return Err("edited XML exceeds size limit".into());
        }
        end = range.end;
        previous = Some(range.start);
    }
    result.push_str(&xml[end..]);
    Ok(result)
}
