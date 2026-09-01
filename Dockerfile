FROM nixos/nix:2.28.3

RUN printf '%s\n' \
      'experimental-features = nix-command flakes' \
      'filter-syscalls = false' \
      >> /etc/nix/nix.conf \
 && nix-env -iA nixpkgs.bun nixpkgs.bubblewrap nixpkgs.git nixpkgs.cacert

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
