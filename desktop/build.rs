use std::{fs, io, path::Path};

fn check_path(path: &Path) -> io::Result<fs::Metadata> {
    let metadata = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    let linked = {
        use std::os::windows::fs::MetadataExt;
        // Includes directory junctions as well as symbolic links.
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    };
    #[cfg(not(windows))]
    let linked = metadata.is_symlink();
    if linked {
        return Err(io::Error::other(
            "Linked frontend resources are unsupported",
        ));
    }
    Ok(metadata)
}

fn check_dist(path: &Path) -> io::Result<()> {
    for entry in fs::read_dir(path)? {
        let child = entry?.path();
        let metadata = check_path(&child)?;
        if metadata.is_dir() {
            check_dist(&child)?;
        } else if !metadata.is_file() {
            return Err(io::Error::other("Expected regular frontend files"));
        }
    }
    Ok(())
}

fn main() -> io::Result<()> {
    let web = Path::new("../frontend/assistant-web");
    let dist = web.join("dist");
    println!("cargo:rerun-if-changed={}", dist.display());
    if web.try_exists()? {
        // Tauri follows links when collecting every file below frontendDist.
        check_path(Path::new("../frontend"))?;
        check_path(web)?;
        check_path(&dist)?;
        check_dist(&dist)?;
        assert!(
            dist.join("index.html").is_file(),
            "Build frontend/assistant-web before packaging Flowy"
        );
    } else {
        // An isolated backend build can inspect its host but cannot open a UI.
        println!(
            r#"cargo:rustc-env=TAURI_CONFIG={{"build":{{"frontendDist":null}}}}"#
        );
        println!(
            "cargo:warning=Flowy web package absent. Desktop UI unavailable."
        );
    }
    tauri_build::build();
    Ok(())
}
