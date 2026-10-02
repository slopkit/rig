//! `rig publish <ref>` and `rig publish --all <repo>`.

use std::path::Path;

use crate::cli::args::PublishArgs;
use crate::core::output::Output;
use crate::registry::publish::{
    format_publish_line, parse_publish_args, publish_all, publish_image, PublishAllArgs,
    PublishOpts,
};

pub fn run(root: &Path, args: &PublishArgs, out: &Output) -> i32 {
    let parsed = match parse_publish_args(
        args.reference.as_deref(),
        args.all,
        &args.tags,
        args.system.as_deref(),
    ) {
        Ok(parsed) => parsed,
        Err(err) => {
            out.error(&err);
            return 1;
        }
    };
    match parsed {
        PublishAllArgs::All { repo, tags, system } => {
            match publish_all(root, &repo, &tags, PublishOpts { tags: None, system }) {
                Ok(results) => {
                    for result in results {
                        out.human(&format_publish_line(&result));
                    }
                    0
                }
                Err(err) => {
                    out.error(&err);
                    1
                }
            }
        }
        PublishAllArgs::One { image, system } => {
            match publish_image(root, &image, PublishOpts { tags: None, system }) {
                Ok(result) => {
                    out.human(&format_publish_line(&result));
                    0
                }
                Err(err) => {
                    out.error(&err);
                    1
                }
            }
        }
    }
}
