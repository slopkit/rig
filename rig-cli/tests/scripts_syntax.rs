use std::process::Command;

#[test]
fn shell_scripts_are_syntactically_valid() {
    for script in [
        "../scripts/build-rig-cli.sh",
        "../scripts/build-rig-musl.sh",
        "../scripts/build-runtime-musl.sh",
        "../scripts/build-rig-darwin.sh",
        "../scripts/lib/rust-toolchain.sh",
        "../scripts/rig-cli-metrics.sh",
        "../scripts/test-box-setup.sh",
    ] {
        let status = Command::new("bash")
            .args(["-n", script])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .status()
            .expect("run bash -n");
        assert!(status.success(), "{script} failed bash -n");
    }
}
