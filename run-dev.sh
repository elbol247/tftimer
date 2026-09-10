#!/usr/bin/env bash
# Dev instance — reflects your current code and root frontend.html edits.
#
# Uses a SEPARATE database (data/dev/tftimer.db) so development never touches
# the stable data. TFTIMER_FRONTEND is intentionally left unset, so it serves
# the root frontend.html (your live edits) on every request.
#
# Run it in its own terminal alongside run-stable.sh.
set -e
cd "$(dirname "$0")"

export TFTIMER_HOST="${TFTIMER_HOST:-127.0.0.1}"
export TFTIMER_PORT="${TFTIMER_PORT:-8082}"
export TFTIMER_DB="data/dev/tftimer.db"
export TFTIMER_DISABLE_BACKUP="1"
# TFTIMER_FRONTEND unset -> serves ./frontend.html (your current edits)

mkdir -p data/dev
echo "Starting DEV tftimer on http://$TFTIMER_HOST:$TFTIMER_PORT"
echo "  DB=$TFTIMER_DB  FRONTEND=./frontend.html (live edits)"
exec cargo run
