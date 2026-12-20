# The memory layer's `mem` service: the session's memory over MCP (slopkit/mem).
# mem-env.sh, prepended by default.nix, has set MEM_SYSTEM and the store.
# MEM_ROLE and the GIT_AUTHOR_*/GIT_COMMITTER_* identity come from the agent,
# and MEM_HARNESS (the caller mem logs reads under) from the harness wiring:
# `memory` sets flue.
exec mem mcp --system "$MEM_SYSTEM" --http "${MEM_LISTEN:-127.0.0.1:7341}"
