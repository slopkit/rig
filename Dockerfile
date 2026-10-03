# Build the Rust runtime as a static musl binary, then run it on the nix image
# (which provides nix for agent builds, bubblewrap for the session sandbox, and
# git/cacert for clones). There is no Bun in the runtime.

FROM rust:1.85-bookworm AS builder
RUN rustup target add x86_64-unknown-linux-musl \
 && apt-get update \
 && apt-get install -y --no-install-recommends musl-tools \
 && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY VERSION ./VERSION
COPY runtime-rs ./runtime-rs
RUN cargo build --release -p rig-runtime \
      --manifest-path runtime-rs/Cargo.toml \
      --target x86_64-unknown-linux-musl

FROM nixos/nix:2.28.3
ENV PATH="/root/.nix-profile/bin:/usr/local/bin:${PATH}"
RUN set -eu \
 && printf '%s\n' \
      'experimental-features = nix-command flakes' \
      'filter-syscalls = false' \
      >> /etc/nix/nix.conf \
 && nix-env -iA nixpkgs.bashInteractive nixpkgs.bubblewrap nixpkgs.git nixpkgs.cacert nixpkgs.curl

COPY --from=builder /src/runtime-rs/target/x86_64-unknown-linux-musl/release/rig-runtime /usr/local/bin/rig-runtime

ENV RIG_RUNTIME_PLAIN=1 \
    RIG_RUNTIME_PORT=80 \
    RIG_DATA_DIR=/data \
    NIX_CONFIG="experimental-features = nix-command flakes"

EXPOSE 80
VOLUME ["/data"]

CMD ["rig-runtime"]
