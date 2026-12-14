#!/bin/sh
# Auto-update tftimer on the home server: deploy the newest release/x.y.z tag.
#
# Run it from the git checkout's deploy/ dir, by the systemd timer in this
# directory (or cron). Each run: fetch the release tags; if the newest one is
# not the one deployed, check it out, `docker compose build --pull` (fresh base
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
# Before a deploy, the image of the running container is tagged
# tftimer:rollback. If the deploy fails, what was checked out before is
# checked out again and that image is started again (no rebuild); without a
# saved image it is rebuilt. This works on the first run too, when `deployed`
# is still empty. Note that the new version may already have migrated the DB;
# its pre-migration backup is in /data (tftimer.db.bak.<timestamp>).
#
# A deploy is not attempted (and the tag not marked failed; the next run
# tries again) while tracked files in the checkout have local changes or the
# checkout fails: fix the checkout, see the log for what is in the way.
# Release tags are force-fetched, so a tag moved on GitHub does not break
# the fetch; if the deployed tag moved, the run logs a warning instead of
# redeploying it.

set -eu

# The image docker-compose.yml builds, and where the running one is kept.
IMAGE=tftimer:latest
ROLLBACK_IMAGE=tftimer:rollback
# container_name in docker-compose.yml.
CONTAINER=tftimer

log() {
    echo "$(date '+%F %T') $*"
}

# Build with freshly pulled base images; fall back to the cached ones.
build() {
    docker compose build --pull && return 0
    log "build with --pull failed, retrying with cached base images"
    docker compose build
}

# The commit a ref points at, or nothing if it does not exist.
commit_of() {
    git rev-parse --quiet --verify "$1^{commit}" 2>/dev/null || true
}

# Go back to git ref $1 and the image saved in $ROLLBACK_IMAGE (if $2 is 1),
# or rebuild $1 when no image was saved.
restore() {
    if ! git checkout --quiet "$1"; then
        log "could not check out $1"
        [ "$2" = 1 ] || return 1
    fi
    if [ "$2" = 1 ]; then
        docker tag "$ROLLBACK_IMAGE" "$IMAGE" \
            && docker compose up -d --wait --wait-timeout 180
    else
        docker compose up -d --build --wait --wait-timeout 180
    fi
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

    # Without docker access nothing can be built or rolled back: stop before
    # touching the checkout or the state (a tag is never marked failed for
    # this). E.g. a system timer whose User= is not in the docker group.
    if ! docker info > /dev/null 2>&1; then
        log "cannot reach docker as $(id -un) (not in the 'docker' group," \
            "or DOCKER_HOST/context not set for this run): nothing done." \
            "Run this script as a user for which 'docker ps' works."
        return 1
    fi

    # Only release tags, force-updated: a plain `git fetch --tags` refuses to
    # update a tag that was moved on GitHub and would then fail on every run.
    if ! git fetch --quiet --no-tags origin \
        '+refs/tags/release/*:refs/tags/release/*'; then
        log "git fetch failed (network or GitHub access?), retrying on the next run"
        return 1
    fi
    latest=$(git tag -l 'release/*' --sort=-v:refname \
        | grep -E '^release/[0-9]+\.[0-9]+\.[0-9]+$' | head -n 1)
    if [ -z "$latest" ]; then
        log "no release/x.y.z tags found"
        return 1
    fi

    deployed=$(cat "$state/deployed" 2>/dev/null || true)
    failed=$(cat "$state/failed" 2>/dev/null || true)
    head=$(git rev-parse HEAD)

    if [ "$latest" = "$deployed" ]; then
        if [ "$(commit_of "$latest")" != "$head" ]; then
            log "WARNING: $latest is deployed, but the checkout ($head) is not" \
                "at $latest ($(commit_of "$latest")): the tag was moved on" \
                "GitHub or the checkout was changed by hand. Not redeploying;" \
                "to deploy $latest as it is now: rm $state/deployed"
        fi
        return 0
    fi
    [ "$latest" = "$failed" ] && return 0

    # Local edits to tracked files would make `git checkout` fail. Never
    # discard them; do not mark the tag failed either (it is not the tag's
    # fault): the next run deploys it once the checkout is clean.
    dirty=$(git status --porcelain --untracked-files=no)
    if [ -n "$dirty" ]; then
        log "NOT deploying $latest: tracked files in $(pwd) have local changes:"
        printf '%s\n' "$dirty"
        log "Move them to .env / docker-compose.override.yml (gitignored) or" \
            "git stash them; the next run deploys $latest once" \
            "'git status' is clean. Nothing was changed."
        return 1
    fi

    # What to roll back to: what is checked out now (built and running), even
    # when `deployed` is empty (first run, lost state). Exception: a checkout
    # left on a failed tag by a rollback that did not complete.
    prev=$(git tag -l 'release/*' --points-at HEAD --sort=-v:refname | head -n 1)
    [ -n "$prev" ] || prev=$head
    if [ -n "$deployed" ] && [ -n "$failed" ] \
        && [ "$(commit_of "$failed")" = "$head" ]; then
        prev=$deployed
    fi

    # Keep the running image, so a rollback needs no rebuild.
    saved=0
    running=$(docker inspect --format '{{.Image}}' "$CONTAINER" 2>/dev/null || true)
    if [ -n "$running" ] && docker tag "$running" "$ROLLBACK_IMAGE"; then
        saved=1
    fi

    log "deploying $latest (running: ${deployed:-unknown}, checkout: $prev)"
    if ! git checkout --quiet "$latest"; then
        log "NOT deploying $latest: git checkout failed (see above, e.g." \
            "untracked files in the way). Nothing was changed; retrying on" \
            "the next run."
        return 1
    fi

    if build && docker compose up -d --wait --wait-timeout 180; then
        echo "$latest" > "$state/deployed"
        rm -f "$state/failed"
        log "deployed $latest"
        docker image prune -f > /dev/null || true
        return 0
    fi

    echo "$latest" > "$state/failed"
    log "FAILED to deploy $latest; it will not be retried until a newer tag appears"
    if [ "$saved" = 1 ]; then
        log "rolling back to $prev (image $ROLLBACK_IMAGE)"
    else
        log "rolling back to $prev (no saved image, rebuilding it)"
    fi
    if restore "$prev" "$saved"; then
        log "rolled back to $prev"
    else
        log "ROLLBACK to $prev FAILED, check 'docker compose ps' and logs"
    fi
    return 1
}

# On one line on purpose: `git checkout` rewrites this file while it runs,
# and sh reads a script as it goes. This line is read before main starts.
main "$@"; exit $?
