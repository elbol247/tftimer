#!/usr/bin/env bash
# Stable (always-on) instance.
#
# Runs the FROZEN release binary against an isolated database + frontend copy
# under data/stable/. Your dev edits (cargo run, frontend.html changes) never
# touch this instance because it does NOT read from the project root.
#
# To promote a new version to stable:
#   1. cargo build --release          # rebuild the frozen binary
#   2. cp frontend.html data/stable/  # freeze the new frontend
#   3. restart this script
#
# Run it in its own terminal. To run in the background instead:
#   nohup ./run-stable.sh > data/stable/server.log 2>&1 &
set -e
cd "$(dirname "$0")"

export TFTIMER_HOST="${TFTIMER_HOST:-127.0.0.1}"
export TFTIMER_PORT="${TFTIMER_PORT:-8081}"
export TFTIMER_DB="data/stable/tftimer.db"
export TFTIMER_FRONTEND="data/stable/frontend.html"

mkdir -p data/stable
echo "Starting STABLE tftimer on http://$TFTIMER_HOST:$TFTIMER_PORT"
echo "  DB=$TFTIMER_DB  FRONTEND=$TFTIMER_FRONTEND"
exec ./target/release/tftimer
