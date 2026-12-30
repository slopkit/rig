---
title: "The T3 session view does not work with T3 0.1.19-nightly.20261228.6911"
status: "status::ready"
kind: task
---
The daily check runs the session view of `layers/t3-env` against the newest T3 nightly. It fails with T3 0.1.19-nightly.20261228.6911. See #2 for the failed checks.

## Goal

`layers/t3-env/view` works with T3 0.1.19-nightly.20261228.6911 and still with the nightly before it. Desktops ask for both.

## Steps

1. Run `T3_NIGHTLY_VERSION=0.1.19-nightly.20261228.6911 bash scripts/ci/t3-nightly.sh` and read which check fails.
2. Find what T3 changed: the calls are in `view/service.mjs` and `view/wire.mjs`, the prompt texts in `view/adapter.mjs`. T3's source is github.com/pingdotgg/t3code.
3. Change the layer. T3 itself stays as released: no patch, no fork. Rig's core learns nothing about T3.
4. When T3 can no longer do what a check asks for, say so on this merge request and ask. Do not weaken the check.

Design: `docs/superpowers/specs/2026-12-27-t3-session-view-design.md`.

## Acceptance

- `bash scripts/ci/t3-nightly.sh` passes for T3 0.1.19-nightly.20261228.6911 and for the version before it (`T3_NIGHTLY_VERSION`).