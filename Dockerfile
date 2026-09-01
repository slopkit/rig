FROM debian:bookworm-slim

RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates curl git unzip xz-utils sudo bubblewrap \
    && rm -rf /var/lib/apt/lists/*

# Baseline Bun — the omega VM has no AVX2 (nixpkgs.bun SIGILL).
ARG BUN_VERSION=1.4.0
RUN curl -fsSL "https://github.com/oven-sh/bun/releases/download/bun-v${BUN_VERSION}/bun-linux-x64-baseline.zip" \
      -o /tmp/bun.zip \
 && unzip -q /tmp/bun.zip -d /tmp \
 && mv /tmp/bun-linux-x64-baseline/bun /usr/local/bin/bun \
 && chmod +x /usr/local/bin/bun \
 && rm -rf /tmp/bun.zip /tmp/bun-linux-x64-baseline

ENV USER=root
RUN mkdir -p /etc/nix \
 && printf '%s\n' \
      'experimental-features = nix-command flakes' \
      'filter-syscalls = false' \
      'build-users-group =' \
      > /etc/nix/nix.conf \
 && curl -L https://nixos.org/nix/install | sh -s -- --no-daemon
ENV PATH="/root/.nix-profile/bin:/usr/local/bin:${PATH}"

WORKDIR /app

COPY package.json bun.lock ./
COPY rig/package.json rig/
COPY runtime/package.json runtime/
RUN bun install --frozen-lockfile

COPY . .

ENV RIG_RUNTIME_PLAIN=1 \
    RIG_RUNTIME_PORT=80 \
    RIG_DATA_DIR=/data \
    NIX_CONFIG="experimental-features = nix-command flakes"

EXPOSE 80
VOLUME ["/data"]

CMD ["bun", "run", "/app/runtime/src/server.ts"]
