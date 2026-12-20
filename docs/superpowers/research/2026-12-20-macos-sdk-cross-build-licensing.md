# Research: licensing of macOS SDK stubs for the Linux cross-build of rig

Date: 2026-12-20  
Question: rig's macOS CLI is cross-linked on Linux GitLab runners with cargo-zigbuild + zig. Since reqwest 0.13,
`rustls-platform-verifier` links `Security` and `CoreFoundation` on Apple targets, and zig ships no framework stubs.
Three `.tbd` files from Apple's Command Line Tools SDK make the link work. Does Apple's licence allow that on
Linux, and is there a licence-clean route?

This note reports what the texts say and what other projects do. It is not legal advice.

## Short answer

- **Apple's own SDK on Linux is not clean under Apple's text.** The CLT SDK package that nixpkgs pins carries no
  licence of its own, but it is the macOS SDK, which the *Xcode and Apple SDKs Agreement* covers. That agreement
  says use is "AUTHORIZED ONLY FOR EXECUTION ON AN APPLE-BRANDED PRODUCT RUNNING MACOS" and, in §2.5, "You are
  expressly prohibited from separately using the Apple SDKs". It also forbids partial copies (§2.5) and
  redistribution (§2.7). Copying three `.tbd` files out of it onto a Linux runner goes against the text on every
  one of those points. Whether that text binds someone who downloaded the file from an unauthenticated CDN URL
  without clicking anything is an open question. No primary source settles it.
- **There is a licence-clean drop-in, and rig links with it.** [osxcross-open-sdk](https://github.com/tpoechtrager/osxcross-open-sdk)
  ships a macOS 15.5 SDK built only from Apple's open-source releases (APSL 2.0) plus its own 0BSD files. It
  includes `Security.tbd`, `CoreFoundation.tbd` and `libobjc.A.tbd`. I built rig on this branch for `aarch64-apple-darwin`
  with `SDKROOT` pointing at it, using the unchanged `scripts/build-rig-darwin.sh`. The build finished, and the
  binary loads `Security` and `CoreFoundation` (see [Test](#test-rig-against-the-open-sdk)). I did not run it on a
  Mac. The project is about four weeks old, so it is young.
- **Other clean routes:** build on Apple hardware (a self-hosted Mac runner, since rig's GitLab is self-managed), or
  drop the frameworks on macOS. The second means giving up the OS trust store, which `rig_core::core::tls` chose on
  purpose.

## 1. Which agreement governs the CLT SDK package

### What the package contains

The pkg nixpkgs pins for `apple-sdk_15` ([versions.json](https://github.com/NixOS/nixpkgs/blob/master/pkgs/by-name/ap/apple-sdk/metadata/versions.json),
key `"15"`, version `15.5`) is
`https://swcdn.apple.com/content/downloads/52/01/082-41241-A_0747ZN8FHV/dectd075r63pppkkzsb75qk61s0lfee22j/CLTools_macOSNMOS_SDK.pkg`
(58,513,026 bytes). I listed it with `xar -tf`:

```
Bom
PackageInfo
Payload
```

It is a bare *component* package. It has no `Distribution` file, no `Resources/` and no `License.rtf`. `PackageInfo`
holds only:

```xml
<pkg-info format-version="2" relocatable="true" overwrite-permissions="true"
  identifier="com.apple.pkg.CLTools_SDK_macOS_NMOS" useHFSPlusCompression="true" auth="root"
  version="16.4.0.0.1.1747106510">
```

The extracted payload (`Library/Developer/CommandLineTools/SDKs/MacOSX15.5.sdk`) has no licence file for the SDK
as a whole either. A search for `*licen*` finds only man pages and a RubyGems source file. Its `SDKSettings.json`
says `"DisplayName":"macOS 15.5"`.

So the package names no licence itself. The licence that covers it comes from Apple's general terms:

- The [Xcode and Apple SDKs Agreement](https://www.apple.com/legal/sla/docs/xcode.pdf) (my copy's footer:
  `EA2002 06/08/2026`) defines "macOS SDK" as *"the Apple-proprietary Software Development Kits (SDKs) provided
  hereunder, including but not limited to header files, APIs, libraries, … labeled as part of the macOS SDK and
  included in the Xcode Developer Tools package for purposes of targeting Apple-branded products running macOS"*.
  Its preamble covers more than clicking: *"BY CLICKING "AGREE" OR BY DOWNLOADING, USING OR COPYING ANY PART OF THIS
  APPLE SOFTWARE … YOU ARE AGREEING …"*.
- **Unverified:** that the CLT installer shows this same agreement. When CLT is installed on a Mac
  (`xcode-select --install` or the "Command Line Tools for Xcode" DMG), the licence comes from the outer
  product/distribution. That is not part of the component pkg nixpkgs fetches, and I did not fetch the
  softwareupdate catalog's `.dist` file. I found no separate "CLT licence" document on apple.com.

### Is accepting needed to download?

No. `curl -I` on the swcdn URL returns `HTTP/1.1 200 OK` with no cookie, no Apple ID and no click-through. nixpkgs
fetches it with a plain `fetchurl` and unpacks it with `pbzx | cpio`
([fetch-sdk.nix](https://github.com/NixOS/nixpkgs/blob/master/pkgs/by-name/ap/apple-sdk/common/fetch-sdk.nix)).
The agreement says downloading alone counts as agreeing. Whether that holds without any notice at the point of
download (a "browse-wrap" question) is a question of law. No primary source in scope answers it.

## 2. What the agreement says

All quotes are from the [Xcode and Apple SDKs Agreement](https://www.apple.com/legal/sla/docs/xcode.pdf).

**Non-Apple hardware.**

- Preamble: *"USE OF APPLE SOFTWARE IS GOVERNED BY THIS AGREEMENT AND IS AUTHORIZED ONLY FOR EXECUTION ON AN
  APPLE-BRANDED PRODUCT RUNNING MACOS. ANY OTHER DOWNLOAD OR USE OF APPLE SOFTWARE IS NOT AUTHORIZED AND IS IN
  BREACH OF THIS AGREEMENT."*
- §2.2.A: the licence is to *"Install a reasonable number of copies of the Apple Software on Apple-branded computers
  that are owned or controlled by You"*.
- §2.5: *"You may copy only the entire package or piece of the Apple Software and Services in its entirety … You may
  not alter the Apple Software or Services in any way in such copy, e.g., You are expressly prohibited from
  separately using the Apple SDKs or attempting to run any part of the Apple Software on non-Apple-branded
  hardware."*
- §2.7: *"The grants set forth in this Agreement do not permit You to, and You agree not to, install, use or run the
  Apple Software or Apple Services on any non-Apple-branded computer or device, or to enable others to do so."*

**Developing software.** §2.2.A(ii): *"You may use the macOS SDKs to test and develop application and other
software"*. That right sits inside §2.2.A, so it applies only to copies installed on Apple-branded computers.
§2.2.A(iii) restricts the other SDKs (iOS and so on) to Apple-platform apps but explicitly excludes the macOS SDK.
The agreement puts no limit on distributing a macOS binary built with the macOS SDK: *"You may not distribute any
Applications developed using the Apple SDKs (excluding the macOS SDK) absent …"*.

**Partial copies and redistribution.** §2.5 allows copies of *"the entire package … in its entirety"* only, so
three files taken out of the SDK are a partial copy. §2.7: *"You agree not to rent, lease, lend, upload to or host
on any website or server, sell, redistribute, or sublicense the Apple Software … in whole or in part"*. Committing
the three stubs to the rig repo, or caching them in a CI image, would fall under that sentence.

**Carve-outs.** §2.7 excepts its anti-copy/derivative list *"to the extent as may be permitted by licensing terms
governing use of open-sourced components or sample code included with the Apple Software"*. The SDK does contain
open-source files. For example, `usr/include/objc/objc.h` and `Security.framework/Headers/SecTrust.h` carry
`@APPLE_LICENSE_HEADER_START@ … Apple Public Source License Version 2.0`; 289 files under `usr/include` carry that
marker. `CoreFoundation.framework/Headers/CFBase.h` says *"Licensed under Apache License v2.0 with Runtime Library
Exception"*. The carve-out reaches those files under their own licences. Section 3 covers whether it reaches the
`.tbd` stubs.

## 3. The `.tbd` stubs

**What they are.** A `.tbd` file is a text stub, YAML tagged `--- !tapi-tbd`. It gives a library's install name,
versions, re-exports and the list of exported symbols, and the linker uses it in place of the binary dylib. From
the SDK:

```yaml
--- !tapi-tbd
tbd-version:     4
targets:         [ x86_64-macos, x86_64-maccatalyst, arm64-macos, arm64-maccatalyst,
                   arm64e-macos, arm64e-maccatalyst ]
install-name:    '/System/Library/Frameworks/Security.framework/Versions/A/Security'
current-version: 61439.120.27
exports:
  - targets: [ … ]
    symbols: [ _ApplyScopeDictionaryForID, _ApplyScopeListForID, _AuthorizationCopyInfo, …
```

Sizes: `Security.tbd` has 1,867 lines, `CoreFoundation.tbd` 1,298 and `libobjc.A.tbd` 177.

**Licence header.** None. None of the three files has a comment, copyright line or licence line. The only
`copyright`/`license` matches are symbol names (`_kCFSystemVersionProductCopyrightKey`,
`_AuthorizationCopyRights`). So the APSL carve-out does not reach them by a header. They count as part of the
"macOS SDK" (*"libraries … labeled as part of the macOS SDK"*). Their symbol lists also include private,
closed-source symbols (for example `_SOSFullPeerInfoCopyOctagonPublicEncryptionKey`, `_ApplyScopeListForID`), which
no open-source release covers.

**Copyrightability.** I found no authoritative source (court ruling, Apple statement or a project's documented
legal analysis) on whether a list of symbol names is copyrightable. The closest is a documented *policy*:
osxcross-open-sdk writes its own stubs with symbol names from Apple's open-source projects and public
documentation, and states the rule *"no file, header text or symbol list is taken from an SDK or a program made by
Apple"* ([README](https://github.com/tpoechtrager/osxcross-open-sdk/blob/master/README.md)). That is a project's
cautious rule, not a legal finding. Whether symbol lists are copyrightable is **unverified / no authoritative
answer**.

## 4. What other projects do

| Project | What it does | Stated position (primary source) |
|---|---|---|
| **nixpkgs `apple-sdk`** | Fetches the CLT SDK pkg from swcdn (above) | `meta` has `platforms = lib.platforms.darwin;` and **no `license` field** ([package.nix](https://github.com/NixOS/nixpkgs/blob/master/pkgs/by-name/ap/apple-sdk/package.nix)). So nixpkgs offers the SDK only on Darwin hosts. I found no maintainer statement on Linux use (unverified; an issue search turned up none). |
| **osxcross** | Cross toolchain for Linux/BSD; the user supplies an SDK | [docs/building/sdk.md](https://github.com/tpoechtrager/osxcross/blob/master/docs/building/sdk.md): *"Please ensure you have read and understood the Xcode license terms before continuing."* It recommends Apple's SDK extracted from Xcode or CLT and also points to the Open SDK, *"built from open source only"*. It ships no Apple SDK. |
| **osxcross-open-sdk** | SDK built from apple-oss-distributions (APSL 2.0), LLVM and others, with its own 0BSD stubs; tarballs on GitHub releases | *"It contains **nothing proprietary of Apple's** … so it can be shared, for example in public container images and in CI jobs."* It lists `CoreFoundation` and `Security` under "What works", and closes with *"This is a description of the facts, not legal advice."* ([README](https://github.com/tpoechtrager/osxcross-open-sdk/blob/master/README.md), [docs/SOURCES.md](https://github.com/tpoechtrager/osxcross-open-sdk/blob/master/docs/SOURCES.md)). Repo created 2026-11-25, GPL-2.0 generator, 4 stars at the time of writing. |
| **cargo-zigbuild** | Lists framework linking under known zig issues: *"Set the `SDKROOT` environment variable to a macOS SDK path to workaround it"* ([README](https://github.com/rust-cross/cargo-zigbuild/blob/main/README.md)) | Its own Docker image downloads `phracker/MacOSX-SDKs` 11.3 and sets `ENV SDKROOT=/opt/MacOSX11.3.sdk` ([Dockerfile](https://github.com/rust-cross/cargo-zigbuild/blob/main/Dockerfile)). It makes no licence statement. |
| **zig** | Bundles only `lib/libc/darwin/libSystem.tbd` and `SDKSettings.json` ([tree](https://github.com/ziglang/zig/tree/master/lib/libc/darwin)) plus macOS libc headers. Commits such as `93811942cf` "libc: Update macOS headers to SDK 27.2" update `libSystem.tbd`, so the stub is taken from Apple's SDK. The tool is [`tools/fetch_them_macos_headers.zig`](https://github.com/ziglang/zig/blob/master/tools/fetch_them_macos_headers.zig). | On frameworks, kubkon (member) wrote in [#18257](https://github.com/ziglang/zig/issues/18257#issuecomment-1851031656): *"framework headers are out of scope however. For frameworks, headers and dylib stubs, you will need to obtain on your own."* Asked why, he answered *"Licensing and the sheer size of the framework headers and stubs"* ([comment](https://github.com/ziglang/zig/issues/18257#issuecomment-1852945915)). In [#1349](https://github.com/ziglang/zig/issues/1349#issuecomment-1028332574) he says the sysroot is *"not bundled with Zig"*. I found no zig statement on the licence basis for shipping `libSystem.tbd` (unverified). |
| **cross-rs** | No darwin images | [cross-toolchains README](https://github.com/cross-rs/cross-toolchains/blob/main/README.md): *"Due to licensing [reasons](https://www.apple.com/legal/sla/docs/xcode.pdf), we cannot provide images of `*-apple-darwin` targets, nor host the macOS SDK. … Pre-packaged tarballs can also be found online, however, for legal reasons, we do not provide links here."* |
| **goreleaser-cross** | Docker image for CGO cross builds; *"Special thanks to osxcross"* ([README](https://github.com/goreleaser/goreleaser-cross/blob/master/README.md)) | Where its image gets the macOS SDK, and any licence statement: **unverified** (not found in the README or Dockerfiles I fetched). |
| **Rust (rust-lang/rust CI)** | Builds `dist-x86_64-apple` and `dist-aarch64-apple` with `--host=…-apple-darwin` on `os: macos-15` jobs ([jobs.yml](https://github.com/rust-lang/rust/blob/main/src/ci/github-actions/jobs.yml)) | Native macOS runners; no cross SDK. |
| **Go** | Without cgo, the runtime declares libSystem imports itself (`//go:cgo_import_dynamic libc_pthread_attr_init pthread_attr_init "/usr/lib/libSystem.B.dylib"`, [sys_darwin.go](https://github.com/golang/go/blob/master/src/runtime/sys_darwin.go)) and Go's linker writes the load commands, so no SDK is needed. cgo *"is disabled by default when cross-compiling"* and then needs a C cross-compiler ([cmd/cgo doc](https://github.com/golang/go/blob/master/src/cmd/cgo/doc.go)). | — |
| **Darling** | Runs macOS binaries on Linux. Low-level parts *"(XNU, libSystem, Security) are based on Apple's open-source releases"*; GPL-3.0 ([README](https://github.com/darlinghq/darling/blob/master/README.md)) | Evidence that the Security/CF sources Apple publishes are usable under their open licences. Not a build-time option for rig. |
| **Homebrew** | Not checked (unverified). | — |
| **hexops/xcode-frameworks** | kubkon cited it as *"An example of how this can be done in accordance with Apple eula"* | The repo now returns 404; its claim cannot be checked (unverified). |

**Apple's open-source releases.** [apple-oss-distributions](https://github.com/apple-oss-distributions) publishes
`CF` (latest public CF-lite: CF-1153.18), `Security` and `objc4` under APSL 2.0. The Open SDK's `LICENSES.md`
records the sources of its three stubs this way:

- `objc4-940.4`: APSL 2.0, "libobjc.tbd symbol names"
- `CF-1153.18`: APSL 2.0, "CoreFoundation.tbd symbol names"
- `Security-61439.120.27`: APSL 2.0, "Security.tbd", noting "no license file in the project; notice block copied from base/Security.h"

[swift-corelibs-foundation](https://github.com/swiftlang/swift-corelibs-foundation) is Apache-2.0 and also has CF
sources.

**Stub generators.** Apple publishes TAPI as open source ([apple-oss-distributions/tapi](https://github.com/apple-oss-distributions/tapi)).
LLVM ships `llvm-readtapi`. I did not fetch either tool's docs (the `llvm-readtapi.rst` fetch failed), so their
exact capabilities are **unverified** here. Both turn *binaries or headers you already have* into `.tbd`. If the
input is Apple's SDK or a Mac's dylibs, the licence question stays the same. The input has to be open source for
the output to be clean, and that is what osxcross-open-sdk does.

## 5. Options for rig

### Test: rig against the Open SDK

- **Inputs:** this branch; `MacOSX15.5-open-sdk-232a9d8.tar.xz` from
  [release 232a9d8](https://github.com/tpoechtrager/osxcross-open-sdk/releases/tag/232a9d8) (sha256
  `84e37bb5932ac46122b94a9b9b74c8aa984754d896ae1c3d7b2c61902182fb04`, 2.6 MB).
- **Command:**
  `SDKROOT=…/MacOSX15.5.sdk bash scripts/build-rig-darwin.sh aarch64-apple-darwin <out>`. The script was not
  modified.
- **Result:** `Finished release profile … in 1m 23s`. `llvm-objdump --macho --dylibs-used` on the binary shows:

```
/System/Library/Frameworks/Security.framework/Versions/A/Security (compatibility version 1.0.0, current version 61439.120.27)
/System/Library/Frameworks/CoreFoundation.framework/Versions/A/CoreFoundation (compatibility version 150.0.0, current version 1153.18.0)
/usr/lib/libSystem.B.dylib …
```

- **Not done:** I did not run the binary on macOS and did not build `x86_64-apple-darwin`. The Open SDK README
  warns: *"The Open SDK can list a few functions that not every macOS release has. A program that calls one links,
  and only stops at start with 'symbol not found'."* A smoke run on a Mac (`rig --version` plus one HTTPS call) is
  still needed.

### Each option

- **Open SDK (osxcross-open-sdk) as `SDKROOT`.** Its stated position is clean: APSL 2.0 and 0BSD, and it says it
  may be shared in CI. Effort is small: fetch a pinned tarball by hash (a nix `fetchurl`) and export `SDKROOT` in
  `build-rig-darwin.sh`. Risks: the project is new and has one maintainer. Its CF stub is versioned 1153.18 (2018
  source plus documentation-derived names). Problems would appear at load time, not at link time.
- **Self-generated stubs for the 3 files.** Clean only if the symbol names come from open sources (CF-1153.18,
  Security, objc4 headers) and not from Apple's `.tbd`. That is the Open SDK's method, done again by hand and limited
  to what `security-framework-sys`/`core-foundation-sys` reference. Medium effort, and the maintenance would fall on us.
- **Apple's CLT SDK on the Linux runner (current PoC).** Conflicts with the preamble, §2.2.A, §2.5 (partial copy,
  separate use, non-Apple hardware) and §2.7. Committing the stubs or baking them into an image adds the
  redistribution clause. Small effort, but legal risk; cross-rs and zig avoid exactly this.
- **macOS runner.** Clean, because the agreement allows it on Apple hardware. rig's GitLab is self-managed
  (gitlab.techtailors.net). [GitLab.com hosted macOS runners](https://docs.gitlab.com/ci/runners/hosted_runners/macos/)
  are *"Status: Beta"*, for *"Premium and Ultimate"* on GitLab.com only, and use compute-minute factor 6 (M1)
  ([compute minutes](https://docs.gitlab.com/ci/pipelines/compute_minutes/)). They do not serve a self-managed
  instance. Two ways in: register a self-hosted Mac (mini) as a runner, or build on GitHub Actions macOS runners
  (larger macOS 12-core $0.077/min per [runner pricing](https://docs.github.com/en/billing/reference/actions-runner-pricing);
  standard-runner pricing not checked) and copy the artifacts in.
- **Drop the frameworks on macOS.** Clean, since no Apple code is involved. Replace `rustls-platform-verifier` on
  `target_vendor = "apple"` with `rustls` plus `webpki-roots` (or `rustls-native-certs`, which itself uses
  `security-framework` on macOS, so that does not help). `rustls-platform-verifier` 0.7 has no feature that turns
  off the Apple deps ([Cargo.toml](https://github.com/rustls/rustls-platform-verifier/blob/main/rustls-platform-verifier/Cargo.toml):
  `[target.'cfg(any(target_vendor = "apple"))'.dependencies] core-foundation … security-framework …`). Patching the
  crate or adding a cfg branch in `rig_core::core::tls` is medium effort. The cost is behaviour: macOS users lose
  the Keychain trust store and corporate CAs, against the choice recorded in `tls.rs`.
- **dlopen the frameworks at runtime.** Clean in principle, because no stubs are needed at link time. In practice
  `security-framework-sys` links statically through `#[link(name = "Security", kind = "framework")]`, so this would
  need a forked binding layer. High effort and fragile. Not recommended.

## Options for rig

| Option | Licence position | Effort | Notes |
|---|---|---|---|
| osxcross-open-sdk 15.5 as `SDKROOT` | Clean by its stated sources (APSL 2.0 + 0BSD); meant for CI | Small: pin tarball by sha256, set `SDKROOT` | **Links rig today (tested, arm64).** Still needs a run on a Mac; young single-maintainer project |
| Own stubs from APSL sources (3 files) | Clean if names come only from open sources | Medium, ongoing | Re-implements what the Open SDK already does |
| Apple CLT SDK stubs on Linux (current PoC) | Conflicts with SLA preamble, §2.2.A, §2.5, §2.7; redistribution if committed | Small | Download has no click-through, but the SLA claims downloading = agreeing; no authoritative answer |
| Self-hosted Mac runner (or GitHub macOS runner) | Clean (Apple hardware) | Medium: hardware or a second CI | GitLab.com macOS runners are beta, Premium+, GitLab.com only |
| webpki-roots on macOS, no frameworks | Clean (no Apple code) | Medium | Loses OS trust store / corporate CAs on macOS |
| dlopen at runtime | Clean | High | Needs a fork of security-framework-sys; fragile |

## Sources

- Apple, Xcode and Apple SDKs Agreement (EA2002, 06/08/2026): https://www.apple.com/legal/sla/docs/xcode.pdf
- CLT SDK pkg (macOS 15.5), as pinned by nixpkgs: https://swcdn.apple.com/content/downloads/52/01/082-41241-A_0747ZN8FHV/dectd075r63pppkkzsb75qk61s0lfee22j/CLTools_macOSNMOS_SDK.pkg (contents inspected locally: `PackageInfo`, `SDKSettings.json`, the three `.tbd` files, `CFBase.h`, `objc/objc.h`, `SecTrust.h`)
- nixpkgs apple-sdk: https://github.com/NixOS/nixpkgs/blob/master/pkgs/by-name/ap/apple-sdk/metadata/versions.json, https://github.com/NixOS/nixpkgs/blob/master/pkgs/by-name/ap/apple-sdk/package.nix, https://github.com/NixOS/nixpkgs/blob/master/pkgs/by-name/ap/apple-sdk/common/fetch-sdk.nix
- osxcross: https://github.com/tpoechtrager/osxcross/blob/master/README.md, https://github.com/tpoechtrager/osxcross/blob/master/docs/building/sdk.md
- osxcross-open-sdk: https://github.com/tpoechtrager/osxcross-open-sdk/blob/master/README.md, https://github.com/tpoechtrager/osxcross-open-sdk/blob/master/docs/DETAILS.md, https://github.com/tpoechtrager/osxcross-open-sdk/blob/master/docs/SOURCES.md, https://github.com/tpoechtrager/osxcross-open-sdk/releases/tag/232a9d8 (tarball `README.LICENSE.txt` and `usr/share/licenses/open-sdk/LICENSES.md` inspected)
- cargo-zigbuild: https://github.com/rust-cross/cargo-zigbuild/blob/main/README.md, https://github.com/rust-cross/cargo-zigbuild/blob/main/Dockerfile
- zig: https://github.com/ziglang/zig/tree/master/lib/libc/darwin, https://github.com/ziglang/zig/commit/93811942cf, https://github.com/ziglang/zig/blob/master/tools/fetch_them_macos_headers.zig, https://github.com/ziglang/zig/issues/1349, https://github.com/ziglang/zig/issues/18257, https://github.com/ziglang/fetch-them-macos-headers
- cross-rs: https://github.com/cross-rs/cross/blob/main/README.md, https://github.com/cross-rs/cross-toolchains/blob/main/README.md
- goreleaser-cross: https://github.com/goreleaser/goreleaser-cross/blob/master/README.md
- Rust CI: https://github.com/rust-lang/rust/blob/main/src/ci/github-actions/jobs.yml
- Go: https://github.com/golang/go/blob/master/src/runtime/sys_darwin.go, https://github.com/golang/go/blob/master/src/cmd/cgo/doc.go
- Darling: https://github.com/darlinghq/darling/blob/master/README.md
- Apple open source: https://github.com/apple-oss-distributions (CF, Security, objc4, tapi); https://github.com/swiftlang/swift-corelibs-foundation
- rustls-platform-verifier: https://github.com/rustls/rustls-platform-verifier/blob/main/rustls-platform-verifier/Cargo.toml
- GitLab hosted macOS runners: https://docs.gitlab.com/ci/runners/hosted_runners/macos/, https://docs.gitlab.com/ci/pipelines/compute_minutes/
- GitHub Actions runner pricing: https://docs.github.com/en/billing/reference/actions-runner-pricing
