use super::*;

#[test]
fn workspace_failure_is_retryable_and_preserves_active_marker() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let service = Environment::new(temp.path());
    fs::create_dir_all(&service.root)?;
    let marker = service.root.join("core.active");
    fs::write(&marker, "previous")?;
    fs::write(temp.path().join("sessions"), "blocked")?;
    let mut notices = Vec::new();
    service.prepare(None, |status| notices.push(status));
    assert_eq!(notices.len(), 1);
    assert!(!notices[0].workspace_ready);
    assert_eq!(notices[0].phase, Phase::Failed(Failure::Storage));
    assert_eq!(fs::read_to_string(marker)?, "previous");
    fs::remove_file(temp.path().join("sessions"))?;
    service.prepare(None, |status| notices.push(status));
    assert!(notices[1].workspace_ready);
    assert_eq!(notices[1].phase, Phase::Ready);
    assert!(notices[1].core.is_none());
    Ok(())
}

#[test]
fn concurrent_prepare_does_not_start_another_worker() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let service = Environment::new(temp.path());
    let _permit = service.lock.lock().map_err(|_| io::Error::other("lock"))?;
    let mut notices = Vec::new();
    service.clone().prepare(None, |status| notices.push(status));
    assert_eq!(notices.len(), 0);
    assert!(fs::probe_symlink_metadata(&service.root)?.is_none());
    Ok(())
}

#[test]
#[cfg(all(windows, target_arch = "x86_64"))]
#[ignore = "requires the signed release archives in FLOWY_TEST_KIT"]
fn offline_kit() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let kit = PathBuf::from(std::env::var("FLOWY_TEST_KIT")?);
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("办公 kit");
    let env = Environment::new(&root);
    let cache = env.root.join("downloads");
    fs::create_dir_all(&cache)?;
    for p in catalog::packages()? {
        fs::copy(kit.join(&p.file), cache.join(format!("{}.part", p.sha256)))?;
    }
    let mut s = Status::default();
    for part in [Component::Core, Component::Office] {
        env.run(Some(part), &mut s, &mut |s| {
            assert_eq!(s.component, part);
            println!("{:?} {:?}", s.component, s.phase);
        })?;
        assert!(s.core.is_some());
        assert_eq!(s.office.is_some(), part == Component::Office);
    }
    assert_eq!(s.phase, Phase::Ready);
    let mut restart = Status::default();
    env.run(None, &mut restart, &mut |s| {
        assert_eq!(s.phase, Phase::Ready);
    })?;
    assert_eq!(restart.office, s.office);
    assert_eq!(
        s.paths().map(|p| p.python),
        restart.paths().map(|p| p.python)
    );
    Ok(())
}

#[test]
fn marker_must_reference_a_complete_local_slot() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let pkg = &catalog::packages()?[1];
    let marker = dir.path().join("office.active");
    for bad in [
        "../office",
        "..\\office",
        "C:/office",
        "office-deadbeef-0000000000000000",
    ] {
        fs::write(&marker, bad)?;
        assert!(active(dir.path(), &marker, Component::Office, pkg).is_none());
    }
    let slot = format!("office-{}-0000000000000000", &pkg.sha256[..16]);
    let program = dir.path().join(&slot).join("run/program");
    fs::create_dir_all(&program)?;
    for f in ["soffice.com", "soffice.bin", "soffice.exe", "swlo.dll"] {
        fs::write(program.join(f), "test")?;
    }
    atomic_write_durable(&marker, slot.as_bytes())?;
    assert!(active(dir.path(), &marker, Component::Office, pkg).is_none());
    install::record_fingerprint(
        &dir.path().join(&slot).join("run"),
        Component::Office,
    )?;
    assert!(active(dir.path(), &marker, Component::Office, pkg).is_some());
    fs::write(program.join("soffice.exe"), "oops")?;
    assert!(active(dir.path(), &marker, Component::Office, pkg).is_none());
    fs::write(program.join("soffice.exe"), "test")?;
    assert!(active(dir.path(), &marker, Component::Office, pkg).is_some());
    fs::remove_file(program.join("swlo.dll"))?;
    assert!(active(dir.path(), &marker, Component::Office, pkg).is_none());
    Ok(())
}

#[test]
fn startup_probes_workspace_without_touching_downloads() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let service = Environment::new(dir.path());
    fs::create_dir_all(&service.root)?;
    // Any attempt to create the download cache will fail before networking.
    let cache = service.root.join("downloads");
    fs::write(&cache, "untouched")?;
    let mut events = Vec::new();
    service.prepare(None, |s| events.push(s));
    assert_eq!(events.len(), 1);
    assert!(events[0].workspace_ready);
    assert_eq!(events[0].phase, Phase::Ready);
    assert!(events[0].paths().is_none());
    assert!(fs::is_dir(dir.path().join("sessions/workspaces")));
    assert_eq!(fs::read_to_string(cache)?, "untouched");
    Ok(())
}

fn seed_slot(env: &Environment, part: Component) -> Result<PathBuf> {
    let packages = catalog::packages()?;
    let pkg = part.package(&packages);
    let slot = format!("{}-{}-0000000000000000", part.id(), &pkg.sha256[..16]);
    let base = env.root.join(&slot).join("run");
    for path in install::critical_paths(part) {
        let path = base.join(path);
        fs::create_dir_all(path.parent().ok_or(INVALID)?)?;
        fs::write(path, "fixture")?;
    }
    install::record_fingerprint(&base, part)?;
    fs::write(env.root.join(format!("{}.active", part.id())), slot)?;
    Ok(base)
}

#[test]
fn restart_reuses_only_intact_components_without_installing_missing_ones()
-> Result<()> {
    let dir = tempfile::tempdir()?;
    let service = Environment::new(dir.path());
    let core = seed_slot(&service, Component::Core)?;
    service.prepare(None, |s| assert_eq!(s.phase, Phase::Ready));
    let programs = service.programs(Component::Core).unwrap();
    assert_eq!(programs.python, core.join("python/python.exe"));
    assert!(programs.soffice.is_none());
    assert!(service.programs(Component::Office).is_err());
    let office = seed_slot(&service, Component::Office)?;
    service.prepare(None, |s| assert_eq!(s.phase, Phase::Ready));
    assert_eq!(
        service.programs(Component::Office).unwrap().soffice,
        Some(office.join("program/soffice.com"))
    );
    fs::write(programs.python, "changed")?;
    service.prepare(None, |s| assert_eq!(s.phase, Phase::Ready));
    assert!(service.programs(Component::Core).is_err());
    assert!(service.programs(Component::Office).is_err());
    assert!(
        fs::probe_symlink_metadata(&service.root.join("downloads"))?.is_none()
    );
    Ok(())
}

#[test]
fn manual_office_install_never_installs_missing_core() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let service = Environment::new(dir.path());
    fs::create_dir_all(&service.root)?;
    fs::write(service.root.join("downloads"), "blocked")?;
    let mut events = Vec::new();
    service.prepare(Some(Component::Office), |s| events.push(s));
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].component, Component::Office);
    assert_eq!(events[0].phase, Phase::Failed(Failure::Storage));
    Ok(())
}
