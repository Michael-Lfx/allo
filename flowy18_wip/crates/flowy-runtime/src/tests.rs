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
    service.prepare(Some(Component::Core), |status| notices.push(status));
    assert_eq!(notices.len(), 1);
    assert!(!notices[0].workspace_ready);
    assert_eq!(notices[0].phase, Phase::Failed(Failure::Storage));
    assert_eq!(fs::read_to_string(marker)?, "previous");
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
    env.run(None, &mut s, &mut |s| {
        println!("{:?} {:?}", s.component, s.phase);
    })?;
    assert_eq!(s.phase, Phase::Ready);
    let mut restart = Status::default();
    env.run(None, &mut restart, &mut |s| {
        assert_eq!(s.phase, Phase::Ready);
    })?;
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
fn multiple_waiters_resume_after_retry() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let service = Environment::new(dir.path());
    let mut state = Status {
        core: Some(dir.path().join("core")),
        component: Component::Office,
        phase: Phase::Failed(Failure::Download),
        ..Status::default()
    };
    service.state.send_replace(state.clone());
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()?;
    rt.block_on(async {
        let mut jobs = Vec::new();
        for _ in 0..2 {
            let handle = service.clone();
            jobs.push(tokio::spawn(async move {
                handle.wait_for(Component::Office).await
            }));
        }
        tokio::task::yield_now().await;
        assert!(jobs.iter().all(|task| !task.is_finished()));
        assert!(service.wait_for(Component::Core).await.soffice.is_none());
        state.office = Some(dir.path().join("office"));
        state.phase = Phase::Ready;
        service.state.send_replace(state);
        for job in jobs {
            let result =
                tokio::time::timeout(std::time::Duration::from_secs(2), job)
                    .await
                    .map_err(io::Error::other)?
                    .map_err(io::Error::other)?;
            assert!(result.soffice.is_some());
        }
        Ok(())
    })
}
