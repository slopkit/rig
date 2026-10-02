# containers
Provides the `docker` CLI and `podman`.

`DOCKER_AUTH_CONFIG` holds a `config.json` with registry auth. Run
`eval "$(bash .agent/bin/kit-docker-setup)"` to write `$HOME/.docker/config.json`
and export `DOCKER_CONFIG` / `REGISTRY_AUTH_FILE`. Optional.
