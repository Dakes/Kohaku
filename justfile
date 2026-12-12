# Kohaku development tasks. `just --list` shows them.

# Dev server on http://localhost:8080: restarts on changes, pages reload, mail is printed
dev:
    #!/bin/sh
    set -eu
    # The dev database's keycheck needs the same secret on every start.
    if [ ! -f .env.dev ]; then
        (umask 077; printf 'KOHAKU_SECRET=%s\n' "$(head -c 32 /dev/urandom | base64)" > .env.dev)
    fi
    mkdir -p data
    set -a
    . ./.env.dev
    set +a
    export KOHAKU_BASE_URL=http://localhost:8080
    export KOHAKU_TRUSTED_PROXIES=none
    export KOHAKU_SMTP_FROM=kohaku@localhost
    exec watchexec --restart --watch src --watch templates --watch static --watch migrations \
        --watch Cargo.toml -- cargo run --features dev -- serve

# Screenshots of a sample instance in target/shots/png, light and dark, 1440 and 320 px (Docker, port 8080 free): just shots 'report|login'
shots filter=".":
    #!/bin/sh
    set -eu
    if curl -s -o /dev/null http://localhost:8080/; then
        echo "port 8080 is in use: stop \`just dev\` first" >&2
        exit 1
    fi
    docker build --quiet --tag kohaku-shots --file scripts/shots.Dockerfile scripts > /dev/null
    cargo build --quiet --features dev
    bin="$(cd "${CARGO_TARGET_DIR:-target}" && pwd)/debug/kohaku"
    dir="$PWD/target/shots"
    rm -rf "$dir"
    mkdir -p "$dir/instance/data" "$dir/png"
    export KOHAKU_SECRET="$(head -c 32 /dev/urandom | base64)"
    export KOHAKU_BASE_URL=http://localhost:8080
    export KOHAKU_TRUSTED_PROXIES=none
    export KOHAKU_SMTP_FROM=kohaku@localhost
    (cd "$dir/instance" && exec "$bin" serve > serve.log 2>&1) &
    server=$!
    trap 'kill $server 2>/dev/null || true' EXIT
    until curl -sf -o /dev/null http://localhost:8080/healthz; do
        kill -0 "$server" 2>/dev/null || { cat "$dir/instance/serve.log" >&2; exit 1; }
        sleep 0.2
    done
    cd "$dir/instance"
    setup=$("$bin" admin create --email admin@example.org)
    "$bin" project create demo --name "Demo app" > /dev/null
    "$bin" project create website --name "Website" > /dev/null
    cd - > /dev/null
    run() {
        docker run --rm --network host --user "$(id -u):$(id -g)" -e HOME=/tmp \
            -v "$PWD/scripts:/scripts:ro" -v "$dir:/shots" kohaku-shots python3 /scripts/shots.py "$@"
    }
    run seed /shots/instance/data/kohaku.db
    run capture "$setup" /shots/png "{{filter}}"
    echo "Screenshots in $dir/png"

# Run a kohaku command against the `just dev` instance: just kohaku admin create --email you@example.org
[positional-arguments]
kohaku *args:
    #!/bin/sh
    set -eu
    if [ ! -f .env.dev ]; then
        echo "no .env.dev yet: run \`just dev\` once first" >&2
        exit 1
    fi
    set -a
    . ./.env.dev
    set +a
    export KOHAKU_BASE_URL=http://localhost:8080
    exec cargo run --quiet --features dev -- "$@"

# Build the image docker-compose.yml runs (`dakes/kohaku:<major>`) for amd64 or arm64
image arch="amd64":
    #!/bin/sh
    set -eu
    image=$(sed -n 's/^    image: \(dakes\/kohaku:[0-9][0-9]*\)$/\1/p' docker-compose.yml)
    [ -n "$image" ] || { echo "no dakes/kohaku image line in docker-compose.yml" >&2; exit 1; }
    case "{{arch}}" in
        amd64) target=x86_64-unknown-linux-musl ;;
        arm64) target=aarch64-unknown-linux-musl ;;
        *) echo "arch must be amd64 or arm64" >&2; exit 2 ;;
    esac
    cargo zigbuild --locked --release --target "$target"
    mkdir -p "dist/{{arch}}"
    cp "target/$target/release/kohaku" "dist/{{arch}}/kohaku"
    docker buildx build --platform "linux/{{arch}}" --tag "$image" --load .

# Release from main: bump the version, commit, tag and push main with the tag: just release minor
release bump:
    scripts/release.sh "{{bump}}"

# Compose stack at https://localhost:8443 with the local image; creates .env and ./data once
local: image
    #!/bin/sh
    set -eu
    if [ ! -f .env ]; then
        secret=$(head -c 32 /dev/urandom | base64)
        (umask 077; sed "s|^KOHAKU_SECRET=$|KOHAKU_SECRET=$secret|" .env.local.example > .env)
    fi
    if [ ! -d data ]; then
        mkdir data
        # From inside a container, so uid 65532 is the container's, also under rootless Docker.
        docker run --rm -v "$PWD/data:/data" alpine:3 sh -c 'chown 65532:65532 /data && chmod 700 /data'
    fi
    # Pulls Caddy if missing; the kohaku image was just built, so it is never pulled.
    docker compose up -d --pull missing
    echo "Starting: https://localhost:8443 (accept Caddy's local certificate). Stop with: docker compose down"

# Build the amd64 image and run the Compose smoke test (needs ports 80 and 443 free)
smoke: (image "amd64")
    ci/smoke.sh
