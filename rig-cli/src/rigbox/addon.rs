//! Add-ons of `rig box setup`: programs that run beside a box's runtime.
//!
//! An add-on belongs to a layer and its steps live in that layer's directory
//! (`layers/<name>/box/`). They change the user's own machine, outside any
//! sandbox, so they are compiled into `rig` from this checkout and never taken
//! from an image. The rest of the box knows an add-on only through [`AddOn`].

use std::collections::BTreeMap;

use crate::core::error::RigError;
use crate::rigbox::step::{Setup, State, StepStatus};

#[path = "../../../layers/t3-env/box/mod.rs"]
mod t3_env;

/// The `--set KEY=VALUE` pairs, by key.
pub type Settings = BTreeMap<String, String>;

pub trait AddOn {
    /// The layer's name, as in `--with <name>`.
    fn name(&self) -> &'static str;
    /// The keys `--set` takes and what each does.
    fn settings(&self) -> &'static [(&'static str, &'static str)];
    /// How many steps [`Self::setup`] prints.
    fn steps(&self) -> usize;
    /// Whether an earlier setup put it on this host. A rerun then includes it
    /// without `--with`.
    fn present(&self) -> bool;
    /// Check, ask and apply each step. `runtime` is where the runtime's own
    /// step ended.
    fn setup(&self, setup: &Setup, settings: &Settings, runtime: State) -> Vec<State>;
    /// One row per step for `rig box status`.
    fn status(&self) -> Vec<StepStatus>;
}

const ALL: &[&dyn AddOn] = &[&t3_env::T3Env];

/// The add-ons named in `with` and those already on this host.
pub fn select(with: &[String]) -> Result<Vec<&'static dyn AddOn>, RigError> {
    for name in with {
        if !ALL.iter().any(|addon| addon.name() == name) {
            let known: Vec<&str> = ALL.iter().map(|addon| addon.name()).collect();
            return Err(RigError::new(format!(
                "no box add-on '{name}'; there is {}",
                known.join(", ")
            )));
        }
    }
    Ok(ALL
        .iter()
        .copied()
        .filter(|addon| with.iter().any(|name| name == addon.name()) || addon.present())
        .collect())
}

/// Parse `--set` for the selected add-ons. A key none of them has is an error.
pub fn settings(addons: &[&dyn AddOn], set: &[String]) -> Result<Settings, RigError> {
    let known: Vec<_> = addons.iter().flat_map(|addon| addon.settings()).collect();
    let mut out = Settings::new();
    for pair in set {
        let Some((key, value)) = pair.split_once('=').filter(|(_, value)| !value.is_empty()) else {
            return Err(RigError::new(format!("--set {pair}: expected KEY=VALUE")));
        };
        if !known.iter().any(|(name, _)| *name == key) {
            let mut text = format!("--set {key}: no such setting");
            if known.is_empty() {
                text.push_str("; settings belong to an add-on, name it with --with");
            }
            for (name, what) in &known {
                text.push_str(&format!("\n  {name}: {what}"));
            }
            return Err(RigError::new(text));
        }
        out.insert(key.to_string(), value.to_string());
    }
    Ok(out)
}
