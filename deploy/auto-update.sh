#!/bin/sh
# Auto-update tftimer on the home server: deploy the newest release/x.y.z tag.
#
# Run it from the git checkout's deploy/ dir, by the systemd timer in this
# directory (or cron). Each run: fetch tags; if the newest release tag is not
# the one deployed, check it out, `docker compose build --pull` (fresh base
# images: Debian security fixes, current Rust) and `docker compose up -d --wait`.
# If the pull fails (e.g. Docker Hub unreachable), it builds from the cached
# base images instead.
# Compose profiles (e.g. the tunnel) come from COMPOSE_PROFILES in .env.
#
# State, in .deploy-state/ of the checkout (gitignored):
#   deployed  the tag that is running; written only after a healthy start
#   failed    a tag whose deploy failed; skipped until a newer tag appears
#             (delete the file to retry it)
#   paused    if this file exists, do nothing (e.g. after a manual rollback)
#   lock      held while a run is in progress
#
# If a deploy fails, the previously deployed tag is checked out and started
# again. Note that the new version may already have migrated the DB; its
# pre-migration backup is in /data (tftimer.db.bak.<timestamp>).

set -eu

log() {
    echo "$(date '+%F %T') $*"
}

# Build with freshly pulled base images; fall back to the cached ones.
build() {
    docker compose build --pull && return 0
    log "build with --pull failed, retrying with cached base images"
    docker compose build
}

main() {
    cd "$(dirname "$0")/.."
    state=.deploy-state
    mkdir -p "$state"

    exec 9>"$state/lock"
    if ! flock -n 9; then
        log "another update is still running, skipping"
        return 0
    fi

    [ -e "$state/paused" ] && return 0

    git fetch --quiet --tags origin
    latest=$(git tag -l 'release/*' --sort=-v:refname \
        | grep -E '^release/[0-9]+\.[0-9]+\.[0-9]+$' | head -n 1)
    if [ -z "$latest" ]; then
        log "no release/x.y.z tags found"
        return 1
    fi

    deployed=$(cat "$state/deployed" 2>/dev/null || true)
    failed=$(cat "$state/failed" 2>/dev/null || true)
    [ "$latest" = "$deployed" ] && return 0
    [ "$latest" = "$failed" ] && return 0

    log "deploying $latest (running: ${deployed:-unknown})"
    if git checkout --quiet "$latest" && build \
        && docker compose up -d --wait --wait-timeout 180; then
        echo "$latest" > "$state/deployed"
        rm -f "$state/failed"
        log "deployed $latest"
        docker image prune -f > /dev/null || true
        return 0
    fi

    echo "$latest" > "$state/failed"
    log "FAILED to deploy $latest; it will not be retried until a newer tag appears"
    if [ -n "$deployed" ]; then
        log "rolling back to $deployed"
        if git checkout --quiet "$deployed" \
            && docker compose up -d --build --wait --wait-timeout 180; then
            log "rolled back to $deployed"
        else
            log "ROLLBACK to $deployed FAILED, check 'docker compose ps' and logs"
        fi
    fi
    return 1
}

# On one line on purpose: `git checkout` rewrites this file while it runs,
# and sh reads a script as it goes. This line is read before main starts.
main "$@"; exit $?
