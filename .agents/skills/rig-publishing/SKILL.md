---
name: rig-publishing
description: "Use when publishing or unpublishing rig images (`rig publish`, `publish-images`, `rig agent push`, `publish = false`, moving a tag), changing publish, pull, card or OCI code, or when repo.slopkit.dev or its catalog page fails (CORS, credentials)."
---

# Publishing rig images

How images, cards, digests and the cache layout work:
[`docs/architecture/images-and-registries.md`](../../../docs/architecture/images-and-registries.md).
Read it before changing publish, pull or OCI code.

## Rules

- A requested tag is authoritative. Publish writes exactly the tags asked for: no implicit
  `:latest`, no added SHA tags. Move `latest` with `--tag latest`.
- No old formats: when the image or store format changes, republish. Do not detect and unpack
  an older layout. Changing the bytes of an image layer means bumping `LAYER_ENCODING`
  (`rig_core::oci`), the per-path cache key.
- Keep publish incremental: it copies and uploads only the closure of what it built, and skips
  a tag whose remote `card.json` already describes the same image. For a layer that means the
  same `storePath` and the same source hash (`flake.narHash`): a changed skill, model or egress
  rule can leave the store path as it was. A change that walks the whole local `nix-cache` or
  re-PUTs unchanged narinfos turns every publish into thousands of requests.
- An OCI push never adds a round trip: a declined cross-repository mount is the ordinary upload
  session.
- Never read, change and write `catalog.json`: publishers overlap, and that drops their images.
  Write the image's own entry through `CatalogStore` and call `rebuild`.
- Publish many images with one `rig publish` call (`REF... --tag latest --tag <sha>`). Each call
  evaluates the workspace again.

## Opting out: `publish = false`

A layer or agent with `publish = false` is left out of `--all`, and so is every agent that
composes such a layer (an agent root merges its layers' packages, so it would build the
opted-out one anyway). A layer built on top of an opted-out layer still publishes. `chromium`
opts out: it builds from source for about an hour and needs more disk than the CI runner has.
Publish it by name from a machine that can hold the build:

```bash
rig publish repo.slopkit.dev/chromium:latest
```

## `repo.slopkit.dev` infrastructure

The bucket, ingress and CORS headers belong to the Push static app `deploy/repo/deploy.nix`
(jobs `deploy:repo` / `wait:repo`). Change CORS there, never on the bucket. The header
comment of that file says where CI's publish key comes from; a publish failing with 403
"No such key" means the masked `AWS_*` CI variables still hold a key a redeploy replaced.
