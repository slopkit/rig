# Run the prebuilt static musl `rig-runtime` on the nix image (which provides
# nix for agent builds, bubblewrap for the session sandbox, passt and nftables
# for each session's own firewalled network, and git/cacert for
# clones). The binary is compiled by the `build-runtime-*` CI jobs (or
# `scripts/build-runtime-musl.sh` locally); this image never compiles it.
# There is no Bun in the runtime.

FROM nixos/nix:2.28.3
ENV PATH="/root/.nix-profile/bin:/usr/local/bin:${PATH}"
RUN set -eu \
 && printf '%s\n' \
      'experimental-features = nix-command flakes' \
      'filter-syscalls = false' \
      >> /etc/nix/nix.conf \
  && nix-env -iA nixpkgs.bashInteractive nixpkgs.bubblewrap nixpkgs.git nixpkgs.cacert nixpkgs.curl nixpkgs.gzip nixpkgs.passt nixpkgs.nftables

# Built by build-runtime-linux-x64 and gzipped to fit the artifact limit. The
# deploy job downloads it into dist/ via its `needs` before this build runs.
COPY dist/rig-runtime-linux-x64.gz /tmp/rig-runtime.gz
RUN mkdir -p /usr/local/bin \
 && gunzip /tmp/rig-runtime.gz \
 && chmod 0755 /tmp/rig-runtime \
 && mv /tmp/rig-runtime /usr/local/bin/rig-runtime

# rig-runtime verifies TLS against the system CA bundle (rustls-platform-verifier)
# and cannot build its HTTP clients without one. Name the cacert installed above
# instead of relying on the base image's SSL_CERT_FILE.
ENV SSL_CERT_FILE=/root/.nix-profile/etc/ssl/certs/ca-bundle.crt

ENV RIG_RUNTIME_PLAIN=1 \
    RIG_RUNTIME_PORT=80 \
    RIG_DATA_DIR=/data \
    NIX_CONFIG="experimental-features = nix-command flakes"

EXPOSE 80
VOLUME ["/data"]

CMD ["rig-runtime"]
