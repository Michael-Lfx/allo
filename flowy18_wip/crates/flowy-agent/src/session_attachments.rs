//! Durable per-session storage for Composer-staged attachments.

use flowy_core::fs;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::OpenOptions;
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::local_path as lp;
use crate::{ContextReference, PromptSubmission};

pub const COMPOSER_STAGED_DIR: &str = "composer_staged";
pub const SESSION_ATTACHMENTS_DIR: &str = "session_attachments";
const MAX_BYTES: u64 = 128 * 1024 * 1024;

/// Two-phase promotion transaction for Composer-staged attachments.
#[derive(Debug, Default)]
#[must_use = "commit() after durable persistence or drop to roll back"]
pub struct PreparedAttachmentPromotion {
    submission: PromptSubmission,
    staged_sources: Vec<PathBuf>,
    created_dests: Vec<PathBuf>,
    created_dir: Option<PathBuf>,
    committed: bool,
}

impl PreparedAttachmentPromotion {
    #[must_use]
    pub const fn submission(&self) -> &PromptSubmission {
        &self.submission
    }

    pub fn commit(mut self) {
        self.committed = true;
        for p in self.staged_sources.drain(..) {
            if let Err(e) = fs::remove_file(&p)
                && e.kind() != ErrorKind::NotFound
            {
                tracing::warn!(target: "flowy.storage", path = %p.display(), error = %e, "unlink staged failed");
            }
        }
    }
}

impl Drop for PreparedAttachmentPromotion {
    fn drop(&mut self) {
        if !self.committed {
            self.created_dests.iter().rev().for_each(|p| {
                let _ = fs::remove_file(p);
            });
            let _ = self.created_dir.as_ref().map(fs::remove_dir);
        }
    }
}

fn inv(m: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, m)
}
fn denied(m: &str) -> io::Error {
    io::Error::new(ErrorKind::PermissionDenied, m)
}

pub fn validate_session_id(sid: &str) -> io::Result<&str> {
    let ok_c = |b: u8| b.is_ascii_alphanumeric() || b"-_.".contains(&b);
    let ok = !sid.is_empty()
        && sid.len() <= 128
        && !sid.contains("..")
        && !sid.starts_with('.')
        && !sid.ends_with('.')
        && sid.bytes().all(ok_c)
        && !crate::has_reserved_device_component(Path::new(sid));
    ok.then_some(sid).ok_or_else(|| inv("invalid session_id"))
}

pub fn is_managed_attachment_dir_component(name: &OsStr) -> bool {
    name.eq_ignore_ascii_case(COMPOSER_STAGED_DIR)
        || name.eq_ignore_ascii_case(SESSION_ATTACHMENTS_DIR)
}

fn in_dir(dir: &Path, f: &Path) -> bool {
    lp::resolve_safe_local_dir(dir)
        .is_some_and(|d| lp::is_within_local_dir(&d, f))
}

pub fn is_under_managed_attachment_dir(r: &Path, f: &Path) -> bool {
    in_dir(&r.join(COMPOSER_STAGED_DIR), f)
        || in_dir(&r.join(SESSION_ATTACHMENTS_DIR), f)
}

pub fn is_authorized_managed_attachment(r: &Path, sid: &str, f: &Path) -> bool {
    validate_session_id(sid).is_ok_and(|s| {
        in_dir(&r.join(COMPOSER_STAGED_DIR), f)
            || in_dir(&r.join(SESSION_ATTACHMENTS_DIR).join(s), f)
    })
}

fn safe_existing_dir(p: &Path) -> io::Result<Option<PathBuf>> {
    if lp::is_lexical_unsafe_path(p) {
        return Err(inv("unsafe dir"));
    }
    match fs::symlink_metadata(p) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
        Ok(_) => lp::resolve_safe_local_dir(p)
            .map(Some)
            .ok_or_else(|| inv("unsafe dir")),
    }
}

fn ensure_safe_dir(parent: &Path, child: &str) -> io::Result<PathBuf> {
    let p = parent.join(child);
    if let Err(e) = fs::create_dir(&p)
        && e.kind() != ErrorKind::AlreadyExists
    {
        return Err(e);
    }
    let safe = lp::resolve_safe_local_dir(&p).ok_or_else(|| inv("bad dir"))?;
    lp::is_within_local_dir(parent, &safe)
        .then_some(safe)
        .ok_or_else(|| denied("escaped"))
}

fn unique_dest(dir: &Path, name: &OsStr) -> io::Result<PathBuf> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let p = dir.join(name);
    match fs::symlink_metadata(&p) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(p),
        Err(e) => Err(e),
        Ok(m) if lp::is_link_or_unsafe_reparse(&p, &m) => Err(inv("dest link")),
        Ok(_) => {
            let (pid, n) =
                (std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed));
            Ok(dir.join(format!("{pid}-{n}-{}", name.to_string_lossy())))
        }
    }
}

fn copy_staged(sroot: &Path, src: &Path, dest: &Path) -> io::Result<()> {
    static TMP: AtomicU64 = AtomicU64::new(0);
    let rel = src
        .strip_prefix(sroot)
        .map_err(|_| denied("outside staged"))?;
    let pin = crate::artifact_source::open(sroot, rel)?;
    if pin.file.metadata()?.len() > MAX_BYTES {
        return Err(inv("exceeds 128 MiB"));
    }
    let (pid, n) = (std::process::id(), TMP.fetch_add(1, Ordering::Relaxed));
    let tmp = dest.with_file_name(format!(".promote-{pid}-{n}.tmp"));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    let mut out = fs::open_with(&tmp, &options)?;
    let ok = match io::copy(&mut (&pin.file).take(MAX_BYTES + 1), &mut out) {
        Ok(k) if k > MAX_BYTES => Err(inv("grew past 128 MiB")),
        Ok(_) => out.sync_all(),
        Err(e) => Err(e),
    };
    drop((out, pin));
    let res = ok.and_then(|()| publish_staged_file_no_overwrite(&tmp, dest));
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

fn publish_staged_file_no_overwrite(tmp: &Path, dest: &Path) -> io::Result<()> {
    if let Err(e) = fs::hard_link(tmp, dest) {
        if e.kind() != ErrorKind::Unsupported {
            return Err(e);
        }
        return match fs::symlink_metadata(dest) {
            Ok(_) => Err(io::Error::new(ErrorKind::AlreadyExists, "exists")),
            Err(m) if m.kind() == ErrorKind::NotFound => fs::rename(tmp, dest),
            Err(m) => Err(m),
        };
    }
    let _ = fs::remove_file(tmp);
    Ok(())
}

pub fn prepare_submission_attachments(
    store_root: &Path,
    session_id: &str,
    mut submission: PromptSubmission,
) -> io::Result<PreparedAttachmentPromotion> {
    let sid = validate_session_id(session_id)?;
    let root =
        safe_existing_dir(store_root)?.ok_or_else(|| inv("missing root"))?;
    let mut tx = PreparedAttachmentPromotion::default();
    let targets: Vec<&mut PathBuf> = submission
        .attachments
        .iter_mut()
        .filter_map(|a| a.staged.then_some(&mut a.path))
        .chain(submission.references.iter_mut().filter_map(|r| match r {
            ContextReference::PastedSnippet {
                staged_path: Some(p),
                ..
            } => Some(p),
            _ => None,
        }))
        .collect();
    if targets.is_empty() {
        (tx.submission, tx.committed) = (submission, true);
        return Ok(tx);
    }
    let att_p = root.join(SESSION_ATTACHMENTS_DIR);
    let stg_p = root.join(COMPOSER_STAGED_DIR);
    let mut sdir = safe_existing_dir(&att_p)?
        .map(|r| safe_existing_dir(&r.join(sid)))
        .transpose()?
        .flatten();
    let mut sroot: Option<PathBuf> = None;
    let mut copied: HashMap<PathBuf, PathBuf> = HashMap::new();

    for slot in targets {
        let raw = slot.to_str().ok_or_else(|| inv("non-utf8 path"))?;
        let src = lp::resolve_safe_local_file(raw)
            .ok_or_else(|| inv("bad staged src"))?;
        if sdir
            .as_deref()
            .is_some_and(|d| lp::is_within_local_dir(d, &src))
        {
            *slot = src;
            continue;
        }
        let sr = if let Some(d) = &sroot {
            d
        } else {
            sroot.insert(
                lp::resolve_safe_local_dir(&stg_p)
                    .ok_or_else(|| inv("staged dir unsafe"))?,
            )
        };
        if !lp::is_within_local_dir(sr, &src) {
            return Err(denied("escapes staged"));
        }
        let name = src.file_name().ok_or_else(|| inv("no filename"))?;
        if let Some(prev) = copied.get(&src) {
            slot.clone_from(prev);
            continue;
        }
        let dir = if let Some(d) = &sdir {
            d
        } else {
            let r = ensure_safe_dir(&root, SESSION_ATTACHMENTS_DIR)?;
            let d = ensure_safe_dir(&r, sid)?;
            tx.created_dir = Some(d.clone());
            sdir.insert(d)
        };
        let dest = unique_dest(dir, name)?;
        copy_staged(sr, &src, &dest)?;
        tx.created_dests.push(dest.clone());
        copied.insert(src.clone(), dest.clone());
        tx.staged_sources.push(src);
        *slot = dest;
    }
    tx.submission = submission;
    Ok(tx)
}

pub fn cleanup_session_attachments<'a>(
    store_root: &Path,
    session_ids: impl IntoIterator<Item = &'a str>,
) -> io::Result<()> {
    let ids: HashSet<&str> = session_ids
        .into_iter()
        .map(validate_session_id)
        .collect::<io::Result<_>>()?;
    let Some(root) = safe_existing_dir(store_root)? else {
        return Ok(());
    };
    let Some(aroot) = safe_existing_dir(&root.join(SESSION_ATTACHMENTS_DIR))?
    else {
        return Ok(());
    };
    let mut first_err = None;
    for sid in ids {
        let r = safe_existing_dir(&aroot.join(sid)).and_then(|opt| {
            let Some(d) = opt else { return Ok(()) };
            if !lp::is_within_local_dir(&aroot, &d) {
                return Err(denied("escaped root"));
            }
            for e in fs::read_dir(&d)? {
                let p = e?.path();
                let cm = fs::symlink_metadata(&p)?;
                if lp::is_link_or_unsafe_reparse(&p, &cm) || !cm.is_file() {
                    return Err(inv("link or non-file"));
                }
                fs::remove_file(&p)?;
            }
            fs::remove_dir(&d)
        });
        if let Err(e) = r {
            first_err.get_or_insert(e);
        }
    }
    first_err.map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AttachmentReference;

    struct Scratch(PathBuf);
    impl Scratch {
        fn new(tag: &str) -> Self {
            static N: AtomicU64 = AtomicU64::new(0);
            let n = N.fetch_add(1, Ordering::Relaxed);
            let raw = std::env::temp_dir()
                .join(format!("flowy-satt-{tag}-{}-{n}", std::process::id()));
            let _ = fs::remove_dir_all(&raw);
            fs::create_dir_all(&raw).unwrap();
            Self(lp::resolve_safe_local_dir(&raw).unwrap())
        }
        fn put(&self, rel: &str, data: &[u8]) -> PathBuf {
            let p = self.0.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, data).unwrap();
            p
        }
        fn sdir(&self, sid: &str) -> PathBuf {
            self.0.join(SESSION_ATTACHMENTS_DIR).join(sid)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn att(p: &Path, name: &str, staged: bool) -> AttachmentReference {
        AttachmentReference {
            path: p.into(),
            mime: "image/png".into(),
            display_name: name.into(),
            byte_len: 10,
            staged,
        }
    }

    fn paste(id: &str, p: &Path) -> ContextReference {
        ContextReference::PastedSnippet {
            staging_id: id.into(),
            staged_path: Some(p.into()),
            byte_len: 10,
            line_count: 1,
            preview: None,
        }
    }

    fn sub(
        a: Vec<AttachmentReference>,
        r: Vec<ContextReference>,
    ) -> PromptSubmission {
        PromptSubmission {
            attachments: a,
            references: r,
            ..Default::default()
        }
    }

    #[test]
    fn promote_is_idempotent_owner_scoped_preserves_external_and_cleans_up() {
        let (s, prep) = (Scratch::new("ok"), prepare_submission_attachments);
        let png = s.put("composer_staged/shot.png", b"\x89PNGdata");
        let txt = s.put("composer_staged/paste.txt", b"pasted");
        let notes = s.put("ext/notes.md", b"# ext");
        let req = sub(
            vec![att(&png, "shot.png", true), att(&notes, "notes.md", false)],
            vec![paste("p1", &txt)],
        );
        let tx = prep(&s.0, "sess-1", req).unwrap();
        let pro = tx.submission().clone();
        tx.commit();
        let sdir = s.sdir("sess-1");
        assert!(
            fs::is_file(sdir.join("shot.png"))
                && !fs::exists(&png).unwrap_or(false)
        );
        assert!(
            fs::is_file(sdir.join("paste.txt"))
                && !fs::exists(&txt).unwrap_or(false)
        );
        assert!(
            fs::is_file(&notes)
                && !fs::exists(sdir.join("notes.md")).unwrap_or(false)
        );
        assert_eq!(pro.attachments[0].path, sdir.join("shot.png"));
        assert_eq!(pro.attachments[1].path, notes);
        assert_eq!(pro.references[0], paste("p1", &sdir.join("paste.txt")));

        let tx2 = prep(&s.0, "sess-1", pro.clone()).unwrap();
        assert_eq!(tx2.submission(), &pro);
        tx2.commit();

        let sp = pro.attachments[0].path.to_str().unwrap();
        let safe = lp::resolve_safe_local_file(sp).unwrap();
        assert!(is_under_managed_attachment_dir(&s.0, &safe));
        assert!(is_authorized_managed_attachment(&s.0, "sess-1", &safe));
        assert!(!is_authorized_managed_attachment(&s.0, "sess-2", &safe));
        cleanup_session_attachments(&s.0, ["sess-1"]).unwrap();
        assert!(!fs::exists(&sdir).unwrap_or(false) && fs::is_file(&notes));
    }

    #[test]
    fn no_overwrite_dedup_uncommitted_rollback_and_collision_disambiguation() {
        let (s, prep) = (Scratch::new("tx"), prepare_submission_attachments);
        let src = s.put("composer_staged/dup.png", b"dup-bytes");
        let cur = s.put("session_attachments/sess-c/dup.png", b"keep");
        let tmp = s.put("session_attachments/sess-c/.tmp", b"new");
        let e = publish_staged_file_no_overwrite(&tmp, &cur).unwrap_err();
        assert!(
            e.kind() == ErrorKind::AlreadyExists
                && fs::read(&cur).unwrap() == b"keep"
        );

        let dup = sub(
            vec![att(&src, "dup.png", true), att(&src, "dup.png", true)],
            vec![paste("d", &src)],
        );
        let tx = prep(&s.0, "sess-rb", dup).unwrap();
        let dst = tx.submission().attachments[0].path.clone();
        assert_eq!(tx.submission().attachments[1].path, dst);
        assert_eq!(tx.submission().references[0], paste("d", &dst));
        assert!(fs::is_file(&src));
        drop(tx);
        assert!(
            !fs::exists(&dst).unwrap_or(false)
                && !fs::exists(s.sdir("sess-rb")).unwrap_or(false)
                && fs::is_file(&src)
        );

        let one = sub(vec![att(&src, "dup.png", true)], vec![]);
        let tx2 = prep(&s.0, "sess-c", one).unwrap();
        let alt = tx2.submission().attachments[0].path.clone();
        tx2.commit();
        assert!(
            fs::is_file(&alt)
                && alt != cur
                && !fs::exists(&src).unwrap_or(false)
        );
    }

    #[test]
    fn hostile_ids_unc_escapes_and_symlinks_fail_closed() {
        let (s, prep) =
            (Scratch::new("hostile"), prepare_submission_attachments);
        for id in [
            "", ".", "..", "../e", "a/b", r"a\b", "CON", "aux.txt", "a:b",
            ".hid", "tr.", "a..b", "a b",
        ] {
            let e = prep(&s.0, id, PromptSubmission::default()).unwrap_err();
            assert_eq!(e.kind(), ErrorKind::InvalidInput);
            assert!(cleanup_session_attachments(&s.0, [id]).is_err());
        }
        for bad in [
            r"\\evil\share\a.png",
            "//evil/share/a.png",
            r"\??\C:\a.png",
            r"\\.\PhysicalDrive0",
        ] {
            let p = Path::new(bad);
            let r = sub(vec![att(p, "a.png", true)], vec![]);
            assert!(prep(&s.0, "ok", r).is_err());
            assert!(prep(p, "ok", PromptSubmission::default()).is_err());
        }
        let out = s.put("outside/secret.txt", b"keep");
        let esc = sub(vec![att(&out, "secret.txt", true)], vec![]);
        assert!(prep(&s.0, "ok", esc).is_err());

        let trap = s.sdir("sess-trap");
        fs::create_dir_all(trap.parent().unwrap()).unwrap();
        let out_dir = s.0.join("outside");
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&out_dir, &trap).is_ok();
        #[cfg(windows)]
        let linked = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .args([&trap, &out_dir])
            .output()
            .is_ok_and(|o| o.status.success());
        if linked {
            assert!(cleanup_session_attachments(&s.0, ["sess-trap"]).is_err());
            let ok = s.put("composer_staged/ok.txt", b"hi");
            let r = sub(vec![], vec![paste("ok", &ok)]);
            assert!(prep(&s.0, "sess-trap", r).is_err());
            assert!(fs::is_file(&out) && fs::is_file(&ok));
        }
    }
}
