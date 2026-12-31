use std::{fs, process::Command};

#[test]
fn readiness_commands_reject_invalid_metadata() {
    let project = tempfile::tempdir().unwrap();
    fs::create_dir(project.path().join("src")).unwrap();
    fs::write(project.path().join("src/main.rs"), "fn main() {}").unwrap();
    fs::write(
        project.path().join("Cargo.toml"),
        r#"[package]
name = "bad-readiness"
version = "0.1.0"
edition = "2021"

[package.metadata.irui-bundle]
identifier = "has space"
formats = ["nsis"]
"#,
    )
    .unwrap();

    for command in ["check", "doctor"] {
        let output = Command::new(env!("CARGO_BIN_EXE_irui-bundle"))
            .current_dir(project.path())
            .arg(command)
            .output()
            .unwrap();
        assert!(!output.status.success());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("identifier must"), "{stderr}");
    }
}

#[test]
fn package_checks_requested_formats_before_building() {
    let project = tempfile::tempdir().unwrap();
    fs::create_dir(project.path().join("src")).unwrap();
    fs::write(
        project.path().join("Cargo.toml"),
        r#"[package]
name = "bundle-preflight"
version = "0.1.0"
edition = "2021"

[package.metadata.irui-bundle]
identifier = "com.example.preflight"
formats = ["nsis"]
resources = ["resource.txt"]
"#,
    )
    .unwrap();
    fs::write(
        project.path().join("src/main.rs"),
        "compile_error!(\"package build started before validation\"); fn main() {}",
    )
    .unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_irui-bundle"))
        .current_dir(project.path())
        .args(["package", "--formats", "appimage"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{output:?}");
    assert!(
        stderr.contains("appimage format needs a square PNG icon"),
        "{stderr}"
    );
    assert!(
        !stderr.contains("package build started before validation"),
        "{stderr}"
    );

    for format in ["archive", "rpm"] {
        let output = Command::new(env!("CARGO_BIN_EXE_irui-bundle"))
            .current_dir(project.path())
            .args(["package", "--formats", format])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success());
        assert!(
            stderr.contains(&format!("the {format} format does not support resources")),
            "{stderr}"
        );
        assert!(!stderr.contains("package build started before validation"));
    }
}
