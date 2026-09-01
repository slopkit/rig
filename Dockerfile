FROM nixos/nix:2.28.3

RUN printf '%s\n' \
      'experimental-features = nix-command flakes' \
      'filter-syscalls = false' \
      >> /etc/nix/nix.conf \
 && nix-env -iA nixpkgs.bubblewrap nixpkgs.git nixpkgs.cacert nixpkgs.unzip

# Baseline Bun — nixpkgs.bun is AVX2-only and SIGILL on the omega VM.
ARG BUN_VERSION=1.4.0
RUN curl -fsSL "https://github.com/oven-sh/bun/releases/download/bun-v${BUN_VERSION}/bun-linux-x64-baseline.zip" \
      -o /tmp/bun.zip \
 && unzip -q /tmp/bun.zip -d /tmp \
 && mv /tmp/bun-linux-x64-baseline/bun /bin/bun \
 && chmod +x /usr/local/bin/bun \
 && rm -rf /tmp/bun.zip /tmp/bun-linux-x64-baseline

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
