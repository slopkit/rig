//! Bake the runtime contract version from the repo-root `VERSION` file.

fn main() {
    let path = "../../../VERSION";
    println!("cargo:rerun-if-changed={path}");
    let version = std::fs::read_to_string(path)
        .map(|text| text.trim().to_string())
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "unknown".to_string());
    println!("cargo:rustc-env=RIG_RUNTIME_VERSION={version}");
}
