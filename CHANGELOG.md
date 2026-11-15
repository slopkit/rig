# Changelog

All notable changes to this project are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed

- Changed `rig workspace update` to report a `nix flake update` failure that prints nothing as `exit N` instead of `(no output)`, matching how `rig add` words the same failure.
- Changed `rig publish` to report a locked input it could not fetch, naming the layer, the ref as the lock holds it, and nix's own output, instead of the misleading "source directory is missing; cannot publish a flake archive".

### Fixed

- Fixed the runtime pages storing and showing accented characters from form input as mojibake, so a session named `renée`, an env value, or a prompt keeps the characters that were typed.
- Fixed the runtime pages failing a request when a cookie carried a percent escape whose following bytes were not ASCII. The escape now decodes as far as it can and stays literal where it cannot.

[Unreleased]: https://gitlab.techtailors.net/slopkit/rig/-/commits/main
