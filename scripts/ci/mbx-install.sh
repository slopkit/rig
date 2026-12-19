#!/usr/bin/env bash
# Sourced. Install the pinned mr boxington (`mbx`) client into a path of its
# own and put it on PATH for the rest of the job:
#
#   . scripts/ci/mbx-install.sh
#
# Not $HOME/.local/bin: a checkout that predates this pin still rewrites that
# file in place, and starting mbx while it is being extracted fails with
# ETXTBSY.
#
# Reads nothing. Exports MBX_BIN_DIR and PATH.
MBX_BIN_DIR="$(bash scripts/install-mbx.sh --path)"
export MBX_BIN_DIR
export PATH="$MBX_BIN_DIR:$PATH"
bash scripts/install-mbx.sh "$MBX_BIN_DIR"
