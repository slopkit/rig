FROM nixos/nix:2.28.3

ARG BUN_VERSION=1.4.0
ENV BUN_INSTALL=/usr/local
ENV PATH="/usr/local/bin:${PATH}"

RUN set -eu \
 && printf '%s\n' \
      'experimental-features = nix-command flakes' \
      'filter-syscalls = false' \
      >> /etc/nix/nix.conf \
 && nix-env -iA nixpkgs.bashInteractive nixpkgs.bubblewrap nixpkgs.git nixpkgs.cacert nixpkgs.curl nixpkgs.unzip nixpkgs.patchelf \
 && set -o pipefail \
 && curl -fsSL https://bun.sh/install | bash -s "bun-v${BUN_VERSION}" \
 && INTERP="$(patchelf --print-interpreter "$(command -v nix)")" \
 && GCC_LIB="$(nix-build --no-out-link '<nixpkgs>' -A stdenv.cc.cc.lib)/lib" \
 && patchelf --set-interpreter "$INTERP" --set-rpath "$GCC_LIB:$(dirname "$INTERP")" /usr/local/bin/bun \
 && bun --version

WORKDIR /app

COPY package.json bun.lock ./
COPY rig/package.json rig/
COPY runtime/package.json runtime/
COPY runtime/web-transcript/package.json runtime/web-transcript/
COPY vendor/slopkit-analytics vendor/slopkit-analytics
COPY patches ./patches
RUN bun install --frozen-lockfile

COPY . .
RUN bun run build:transcript

ENV RIG_RUNTIME_PLAIN=1 \
    RIG_RUNTIME_PORT=80 \
    RIG_DATA_DIR=/data \
    NIX_CONFIG="experimental-features = nix-command flakes"

EXPOSE 80
VOLUME ["/data"]

CMD ["bun", "run", "/app/runtime/src/server.ts"]
