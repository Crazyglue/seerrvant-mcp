#!/bin/sh
# Starts an image as locked down as compose.yaml does, and checks that it
# answers and doesn't run as root.
set -eu
image=$1
container=$(docker run -d --read-only --cap-drop ALL \
    --security-opt no-new-privileges:true \
    -e SEERR_URL=http://seerr.invalid:5055 \
    -e PUBLIC_URL=https://seerrvant-mcp.example.com "$image")
trap 'docker logs "$container"; docker rm -f "$container" >/dev/null' EXIT

user=$(docker inspect -f '{{.Config.User}}' "$container")
[ "$user" = 65532:65532 ] || { echo "runs as '$user'" >&2; exit 1; }

tries=0
until docker exec "$container" /usr/local/bin/seerrvant-mcp healthcheck; do
    tries=$((tries + 1))
    [ "$tries" -lt 10 ] || { echo "never became healthy" >&2; exit 1; }
    sleep 1
done
echo "$image is healthy"
