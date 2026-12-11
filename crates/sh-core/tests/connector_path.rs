//! A connector spawned by a StrikeHub that started with a bare Finder or
//! .desktop PATH must still get the tool directories the preflight checks
//! search. Otherwise the wizard finds docker and Pick does not.
//!
//! In its own test target because it changes HOME and PATH for the process.
//! Takes ~15 s, like `connector_log_route`: the fake connector exits at once
//! and `start()` waits out its readiness deadline.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;

#[tokio::test]
async fn connector_gets_tool_dirs_missing_from_a_gui_launch_path() {
    let home = std::env::temp_dir().join(format!("strikehub-path-{}", std::process::id()));
    let tool_dir = home.join(".local/bin");
    std::fs::create_dir_all(&tool_dir).unwrap();
    // SAFETY: the only test in this process, before anything reads them.
    unsafe {
        std::env::set_var("HOME", &home);
        std::env::set_var("XDG_DATA_HOME", &home);
        std::env::set_var("PATH", "/usr/bin:/bin");
    }

    let seen = home.join("seen-path");
    let script = home.join("fake-connector");
    std::fs::write(
        &script,
        format!("#!/bin/sh\nprintf %s \"$PATH\" > '{}'\n", seen.display()),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    drop(sh_core::IpcConnectorRunner::start("path-test", &script, &[]).await);

    let path = std::fs::read_to_string(&seen).unwrap();
    std::fs::remove_dir_all(&home).unwrap();
    assert!(path.starts_with("/usr/bin:/bin:"), "{path}");
    assert!(
        path.split(':').any(|p| p == tool_dir.to_string_lossy()),
        "{path}"
    );
}
