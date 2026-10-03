//! Bake the runtime contract version from `runtime/package.json`. Bumping that
//! version is how the CLI recycles a running background runtime.

fn main() {
    let path = "../../../runtime/package.json";
    println!("cargo:rerun-if-changed={path}");
    let raw = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("cannot read {path}: {e}"));
    let parsed: serde_json::Value =
        serde_json::from_str(&raw).unwrap_or_else(|e| panic!("cannot parse {path}: {e}"));
    let version = parsed
        .get("version")
        .and_then(|v| v.as_str())
        .unwrap_or("0.0.0");
    println!("cargo:rustc-env=RIG_RUNTIME_VERSION={version}");
}
