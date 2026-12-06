#!/usr/bin/env bash
# Smoke test of Proofkin's container image (issue #1057, docs/vps.md), run by CI on main and
# on pull requests that change what the image is built from, and by the release before an
# image is pushed:
#
#   scripts/image-smoke.sh IMAGE
#
# It checks that the image runs as a non-root user without a shell; that the agent's
# identity comes from a mounted owner-only file, is stable, is never stored in the profile
# or logged, and that a file readable by others is refused; that the agent starts and its
# health check passes; that /api/state refuses requests without a token, through a proxy at
# an allowed host as well as straight to the container; and that it stops on docker stop.
# Needs docker, curl, openssl and sudo (to give the key file to the image's user).
set -euo pipefail

image="${1:?usage: scripts/image-smoke.sh IMAGE}"
user="65532:65532"
work="$(mktemp -d)"
suffix="$$-$RANDOM"
name="proofkin-smoke-$suffix"
volume="proofkin-smoke-$suffix"
port=17420

cleanup() {
    docker rm -f "$name" >/dev/null 2>&1 || true
    docker volume rm "$volume" >/dev/null 2>&1 || true
    sudo rm -rf "$work" >/dev/null 2>&1 || rm -rf "$work" || true
}
trap cleanup EXIT

fail() {
    echo "image smoke test failed: $*" >&2
    docker logs "$name" 2>&1 | tail -n 60 >&2 || true
    exit 1
}

pass() {
    echo "ok: $*"
}

# An identity key file as docs/vps.md has you make one: owned by the image's user, mode 600.
identity_file() {
    local file="$1" key="$2" mode="$3"
    printf '%s\n' "$key" >"$file"
    chmod "$mode" "$file"
    sudo chown "$user" "$file"
}

key="$(openssl rand -hex 32)"
other_key="$(openssl rand -hex 32)"
identity_file "$work/identity" "$key" 600
identity_file "$work/other" "$other_key" 600
identity_file "$work/open" "$key" 644

run=(docker run --read-only --tmpfs /tmp --cap-drop ALL
    --security-opt no-new-privileges:true
    -v "$volume:/data"
    -e PROOFKIN_IDENTITY_FILE=/run/secrets/proofkin_identity)

# Non-root, and no shell.
configured_user="$(docker image inspect -f '{{.Config.User}}' "$image")"
[ "$configured_user" = "$user" ] || fail "the image runs as '$configured_user', not $user"
if docker run --rm --entrypoint /bin/sh "$image" -c true >/dev/null 2>&1; then
    fail "the image has a shell"
fi
pass "runs as $user, with no shell"

# The identity is the mounted file's: stable, another file gives another one.
peer_id() {
    "${run[@]}" --rm -v "$1:/run/secrets/proofkin_identity:ro" "$image" \
        peers id --profile boss | sed -n 's/^ *endpoint id: *//p'
}
first="$(peer_id "$work/identity")"
second="$(peer_id "$work/identity")"
other="$(peer_id "$work/other")"
[ -n "$first" ] || fail "peers id printed no endpoint id"
[ "$first" = "$second" ] || fail "the identity changed between runs: $first, $second"
[ "$first" != "$other" ] || fail "another identity file gave the same identity"
pass "the identity comes from the mounted file ($first)"

# A key file others may read is refused, without showing the key.
set +e
refused="$("${run[@]}" --rm -v "$work/open:/run/secrets/proofkin_identity:ro" "$image" \
    peers id --profile boss 2>&1)"
status=$?
set -e
[ "$status" -ne 0 ] || fail "an identity file readable by others was accepted"
grep -q "is readable by others" <<<"$refused" || fail "unexpected refusal: $refused"
if grep -q "$key" <<<"$refused"; then fail "the refusal shows the key"; fi
pass "an identity file readable by others is refused"

# The domain the reverse proxy forwards, with a GitHub sign-in.
"${run[@]}" --rm -v "$work/identity:/run/secrets/proofkin_identity:ro" "$image" \
    ui hosts add proofkin.test --profile boss >/dev/null
"${run[@]}" --rm -v "$work/identity:/run/secrets/proofkin_identity:ro" "$image" \
    ui github-app Ov23liFakeClient1234 --profile boss >/dev/null

"${run[@]}" -d --name "$name" \
    -v "$work/identity:/run/secrets/proofkin_identity:ro" \
    -p "127.0.0.1:$port:7420" \
    --health-interval 2s --health-start-period 60s \
    "$image" >/dev/null

health=""
for _ in $(seq 1 90); do
    health="$(docker inspect -f '{{.State.Health.Status}}' "$name" 2>/dev/null || true)"
    [ "$health" = "healthy" ] && break
    [ "$(docker inspect -f '{{.State.Running}}' "$name")" = "true" ] || fail "the agent stopped"
    sleep 1
done
[ "$health" = "healthy" ] || fail "the health check says '$health'"
pass "the agent starts and its health check passes"

status_of() {
    curl -s -o /dev/null -w '%{http_code}' --max-time 10 "$@" "http://127.0.0.1:$port/api/state"
}
# Through the reverse proxy, at the allowed host: needs a GitHub sign-in.
proxied="$(status_of -H 'Host: proofkin.test' -H 'X-Forwarded-Host: proofkin.test' \
    -H 'X-Forwarded-For: 203.0.113.7' -H 'X-Forwarded-Proto: https')"
[ "$proxied" = "401" ] || fail "/api/state through the proxy answered $proxied, not 401"
wrong_token="$(openssl rand -hex 32)"
proxied="$(status_of -H 'Host: proofkin.test' -H 'X-Forwarded-Host: proofkin.test' \
    -H 'X-Forwarded-For: 203.0.113.7' -H "Authorization: Bearer $wrong_token")"
[ "$proxied" = "401" ] || fail "/api/state with a wrong token answered $proxied, not 401"
# Straight to the container, as if it were the container itself: not from its loopback.
direct="$(status_of -H 'Host: 127.0.0.1:7420')"
[ "$direct" = "403" ] || fail "/api/state from outside the container answered $direct, not 403"
pass "/api/state refuses requests without a token"

logs="$(docker logs "$name" 2>&1)"
if grep -q "$key" <<<"$logs"; then fail "the agent's log shows the identity key"; fi
if grep -q '#t=' <<<"$logs"; then fail "the agent's log shows the web UI's link"; fi
pass "the log shows neither the key nor the link"

docker stop -t 20 "$name" >/dev/null
code="$(docker inspect -f '{{.State.ExitCode}}' "$name")"
[ "$code" != "137" ] || fail "the agent didn't stop on SIGINT within 20 seconds"
pass "the agent stops on docker stop (exit code $code)"

# Nothing in the profile holds the key.
if docker run --rm -v "$volume:/data:ro" busybox grep -rqs "$key" /data; then
    fail "the profile volume holds the identity key"
fi
pass "the profile volume doesn't hold the identity key"
echo "image smoke test passed: $image"
