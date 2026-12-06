#!/bin/sh
# Compose smoke test (design §13, change foundation D29): runs the shipped docker-compose.yml
# and Caddyfile unchanged against the image built from dist/amd64/kohaku with the release
# Dockerfile, Caddy on its local CA. Needs Docker Engine 27+, free ports 80 and 443.
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
project=kohaku-smoke
domain=kohaku.smoke.test
compose() { docker compose --project-name "$project" --project-directory "$work" -f "$work/docker-compose.yml" "$@"; }
fail() { echo "smoke: FAIL: $*" >&2; exit 1; }
cleanup() {
    compose down -v --remove-orphans >/dev/null 2>&1 || true
    # The containers wrote ./data and ./caddy as other users.
    docker run --rm -v "$work:/work" alpine:3 rm -rf /work/data /work/caddy >/dev/null 2>&1 || true
    rm -rf "$work"
}
trap cleanup EXIT

engine=$(docker version --format '{{.Server.Version}}')
[ "${engine%%.*}" -ge 27 ] || fail "Docker Engine $engine is older than 27"
[ -x "$root/dist/amd64/kohaku" ] || fail "dist/amd64/kohaku is missing (just smoke builds it)"

cp "$root/docker-compose.yml" "$root/Caddyfile" "$work/"
# The data directory as the README prepares it: owned by the image's uid, mode 0700.
mkdir "$work/data"
docker run --rm -v "$work:/work" alpine:3 sh -c 'chown 65532:65532 /work/data && chmod 700 /work/data'

# The image under test, tagged as the shipped docker-compose.yml names it.
secret=$(head -c 32 /dev/urandom | base64)
cat > "$work/.env" <<ENV
KOHAKU_DOMAIN=$domain
KOHAKU_SECRET=$secret
KOHAKU_SMTP_HOST=smtp.smoke.test
KOHAKU_SMTP_PORT=587
KOHAKU_SMTP_TLS=starttls
KOHAKU_SMTP_USERNAME=kohaku
KOHAKU_SMTP_PASSWORD='smoke test password'
KOHAKU_SMTP_FROM=kohaku@$domain
KOHAKU_CADDY_CI="local_certs
skip_install_trust"
ENV
chmod 600 "$work/.env"
compose config --quiet || fail "docker compose config"
image=$(compose config --images | grep kohaku)
docker build --quiet --platform linux/amd64 -t "$image" "$root" >/dev/null
entrypoint=$(docker inspect --format '{{json .Config.Entrypoint}}' "$image")
[ "$entrypoint" = "null" ] || fail "the image declares an ENTRYPOINT: $entrypoint"

# An unedited template never runs: compose refuses each empty secret. Older Compose
# names only the first one it meets, so each is checked with the other filled in.
for missing in KOHAKU_SECRET KOHAKU_SMTP_PASSWORD; do
    grep -v -e '^KOHAKU_SECRET=' -e '^KOHAKU_SMTP_PASSWORD=' "$root/.env.example" > "$work/.env.template"
    printf 'KOHAKU_SECRET=filled\nKOHAKU_SMTP_PASSWORD=filled\n%s=\n' "$missing" >> "$work/.env.template"
    if docker compose --project-name "$project" --project-directory "$work" --env-file "$work/.env.template" \
        -f "$work/docker-compose.yml" config --quiet 2>"$work/err"; then
        fail "compose accepted .env.example with $missing empty"
    fi
    grep -q "$missing" "$work/err" || fail "the refusal does not name $missing"
done

wait_healthy() {
    for _ in $(seq 1 90); do
        state=$(docker inspect --format '{{.State.Health.Status}}' "$(compose ps -q kohaku)" 2>/dev/null || true)
        [ "$state" = healthy ] && return 0
        sleep 1
    done
    compose logs kohaku >&2
    fail "kohaku did not become healthy"
}

# Caddy comes from its registry; the kohaku image under test only exists locally.
compose pull --quiet caddy
compose up -d --pull never
wait_healthy

# Both containers run confined as docker-compose.yml says.
inspect() { docker inspect --format "$2" "$(compose ps -q "$1")"; }
[ "$(inspect kohaku '{{.Config.User}}')" = 65532 ] || fail "kohaku does not run as 65532"
for service in kohaku caddy; do
    [ "$(inspect $service '{{.HostConfig.ReadonlyRootfs}}')" = true ] || fail "$service root is writable"
    [ "$(inspect $service '{{json .HostConfig.CapDrop}}')" = '["ALL"]' ] || fail "$service keeps capabilities"
    [ "$(inspect $service '{{json .HostConfig.SecurityOpt}}')" = '["no-new-privileges:true"]' ] \
        || fail "$service may gain privileges"
    inspect $service '{{json .HostConfig.Tmpfs}}' | grep -q '"/tmp"' || fail "$service has no /tmp tmpfs"
done
[ "$(inspect kohaku '{{json .HostConfig.CapAdd}}')" = null ] || fail "kohaku adds capabilities"
[ "$(inspect caddy '{{json .HostConfig.CapAdd}}')" = '["CAP_NET_BIND_SERVICE"]' ] || fail "caddy capabilities"
[ "$(inspect kohaku '{{.HostConfig.Memory}}')" = $((640 * 1024 * 1024)) ] || fail "kohaku memory limit"
[ "$(inspect caddy '{{.HostConfig.Memory}}')" = $((256 * 1024 * 1024)) ] || fail "caddy memory limit"
[ "$(inspect kohaku '{{json .HostConfig.PortBindings}}')" = '{}' ] || fail "kohaku publishes a port"

compose cp caddy:/data/caddy/pki/authorities/local/root.crt "$work/root.crt"
curl_main() {
    curl --silent --show-error --noproxy '*' --cacert "$work/root.crt" \
        --resolve "$domain:443:127.0.0.1" "$@"
}
for _ in $(seq 1 30); do
    curl_main --output /dev/null "https://$domain/" 2>/dev/null && break
    sleep 1
done
curl_main --dump-header "$work/headers" --output "$work/landing" "https://$domain/"
grep -q '^HTTP/[0-9.]* 200' "$work/headers" || fail "landing page status"
grep -qi "^content-security-policy: default-src 'none'" "$work/headers" || fail "no CSP"
grep -qi '^strict-transport-security: max-age=31536000' "$work/headers" || fail "no HSTS"
grep -q '<h1>Kohaku</h1>' "$work/landing" || fail "not the landing page"
ask=$(curl_main --output /dev/null --write-out '%{http_code}' "https://$domain/.well-known/kohaku/tls-ask?domain=$domain")
[ "$ask" = 404 ] || fail "tls-ask reachable through Caddy ($ask)"
if curl --silent --noproxy '*' --cacert "$work/root.crt" --resolve "unknown.smoke.test:443:127.0.0.1" \
    --output /dev/null "https://unknown.smoke.test/"; then
    fail "TLS handshake succeeded for a name Kohaku does not serve"
fi

# The admin area answers through Caddy: the sign-in form, and a redirect to it.
curl_main --dump-header "$work/login.headers" --output "$work/login" "https://$domain/admin/login"
grep -q '^HTTP/[0-9.]* 200' "$work/login.headers" || fail "sign-in page status"
grep -q 'action="/admin/login"' "$work/login" || fail "not the sign-in page"
! grep -qi '^set-cookie' "$work/login.headers" || fail "the sign-in page sets a cookie"
admin=$(curl_main --output /dev/null --write-out '%{http_code} %{redirect_url}' "https://$domain/admin")
[ "$admin" = "303 https://$domain/admin/login" ] || fail "/admin without a session: $admin"

# The account commands run beside serve and refuse an unknown address with status 1.
for command in unlock reset-password; do
    if compose exec -T kohaku kohaku admin "$command" --email nobody@smoke.test \
        > "$work/admin.out" 2> "$work/admin.err"; then
        fail "admin $command accepted an unknown address"
    fi
    grep -q 'no account has that email address' "$work/admin.err" || fail "admin $command: $(cat "$work/admin.err")"
    [ ! -s "$work/admin.out" ] || fail "admin $command wrote to stdout"
done

# The first admin: `admin create` prints one setup link, which renders the setup form
# with the enrollment QR code; a second admin is refused.
compose exec -T kohaku kohaku admin create --email owner@smoke.test \
    > "$work/create.out" 2> "$work/create.err" || fail "admin create: $(cat "$work/create.err")"
[ "$(wc -l < "$work/create.out")" -eq 1 ] || fail "admin create printed $(wc -l < "$work/create.out") lines"
setup=$(cat "$work/create.out")
case "$setup" in
    "https://$domain/admin/setup/"*) ;;
    *) fail "admin create printed no setup link" ;;
esac
curl_main --dump-header "$work/setup.headers" --output "$work/setup" "$setup"
grep -q '^HTTP/[0-9.]* 200' "$work/setup.headers" || fail "setup page status"
grep -q '<svg class="qr"' "$work/setup" || fail "the setup page shows no QR code"
if compose exec -T kohaku kohaku admin create --email other@smoke.test \
    > "$work/create.out" 2> "$work/create.err"; then
    fail "admin create made a second admin"
fi
grep -q 'an admin account exists already' "$work/create.err" || fail "admin create: $(cat "$work/create.err")"
[ ! -s "$work/create.out" ] || fail "the refused admin create wrote to stdout"

# A project created beside serve: its domain reaches the running server's host map, gets
# a certificate from Caddy's local CA, and old main-host links follow it with a 308.
project_host=bugs.smoke.test
compose exec -T kohaku kohaku project create demo --name 'Smoke demo' --host "$project_host" \
    > "$work/project.out" 2> "$work/project.err" || fail "project create: $(cat "$work/project.err")"
[ ! -s "$work/project.out" ] || fail "project create wrote to stdout"
if compose exec -T kohaku kohaku project create demo --name 'Smoke demo' 2> "$work/project.err"; then
    fail "project create accepted a taken slug"
fi
grep -q 'slug is taken' "$work/project.err" || fail "project create: $(cat "$work/project.err")"
stylesheet=$(grep -o '/static/kohaku\.[0-9a-f]*\.css' "$work/landing" | head -n 1)
[ -n "$stylesheet" ] || fail "the landing page names no stylesheet"
curl_project() {
    curl --silent --show-error --noproxy '*' --cacert "$work/root.crt" \
        --resolve "$project_host:443:127.0.0.1" "$@"
}
for _ in $(seq 1 30); do
    curl_project --fail --output /dev/null "https://$project_host$stylesheet" 2>/dev/null && break
    sleep 1
done
curl_project --fail --output /dev/null "https://$project_host$stylesheet" \
    || fail "the project host serves no asset over TLS"
redirect=$(curl_main --output /dev/null --write-out '%{http_code} %{redirect_url}' \
    "https://$domain/p/demo/r/1?x=1")
[ "$redirect" = "308 https://$project_host/r/1?x=1" ] || fail "/p/demo: $redirect"

# A report through Caddy on the project host: challenge, proof of work (python3), JSON
# submission from a native client, then the stored pending report.
challenge=$(curl_project --fail "https://$project_host/api/v1/challenge?purpose=submit" \
    | python3 -c 'import json, sys; print(json.load(sys.stdin)["challenge"])') \
    || fail "no challenge on the project host"
solve() {
    python3 - "$1" <<'PY'
import hashlib, itertools, sys
challenge = sys.argv[1]
for n in itertools.count():
    if int.from_bytes(hashlib.sha256(f"{challenge}{n}".encode()).digest(), "big") >> 237 == 0:
        print(f"{challenge}.{n}")
        break
PY
}
pow=$(solve "$challenge")
submitted=$(curl_project --output /dev/null --write-out '%{http_code}' \
    --header 'Content-Type: application/json' \
    --data "{\"title\": \"Smoke report\", \"body\": \"From *smoke*\", \"pow\": \"$pow\"}" \
    "https://$project_host/api/v1/reports")
[ "$submitted" = 202 ] || fail "report submission: $submitted"
replayed=$(curl_project --output /dev/null --write-out '%{http_code}' \
    --header 'Content-Type: application/json' \
    --data "{\"title\": \"Replay\", \"pow\": \"$pow\"}" \
    "https://$project_host/api/v1/reports")
[ "$replayed" = 400 ] || fail "a replayed proof of work: $replayed"
form=$(curl_project --output /dev/null --write-out '%{http_code}' "https://$project_host/new")
[ "$form" = 200 ] || fail "report form: $form"

# Moderation through Caddy: the admin completes the setup link (two-factor login with
# the key the page shows), signs in, approves the report, and the project host lists it.
totp() {
    python3 - "$1" <<'PY'
import base64, hashlib, hmac, struct, sys, time
key = base64.b32decode(sys.argv[1] + "=" * (-len(sys.argv[1]) % 8))
mac = hmac.new(key, struct.pack(">Q", int(time.time()) // 30), hashlib.sha1).digest()
offset = mac[19] & 15
print("%06d" % ((struct.unpack(">I", mac[offset:offset + 4])[0] & 0x7fffffff) % 1000000))
PY
}
curl_main --output "$work/setup" "$setup"
seed=$(grep -o '<code class="secret">[A-Z2-7]*' "$work/setup" | sed 's/.*>//')
[ -n "$seed" ] || fail "the setup page shows no key"
admin_password='smoke admin password'
setup_done=$(curl_main --output /dev/null --write-out '%{http_code}' \
    --header "Origin: https://$domain" \
    --data-urlencode "password=$admin_password" --data-urlencode "password_again=$admin_password" \
    --data-urlencode "code=$(totp "$seed")" "$setup")
[ "$setup_done" = 200 ] || fail "completing the setup link: $setup_done"
# A code of a later step than the one setup used.
sleep $((31 - $(date +%s) % 30))
login=$(curl_main --output /dev/null --write-out '%{http_code}' --cookie-jar "$work/cookies" \
    --header "Origin: https://$domain" --data-urlencode "email=owner@smoke.test" \
    --data-urlencode "password=$admin_password" --data-urlencode "code=$(totp "$seed")" \
    "https://$domain/admin/login")
[ "$login" = 303 ] || fail "admin sign-in: $login"
csrf=$(curl_main --cookie "$work/cookies" "https://$domain/admin/p/demo?status=pending" \
    | grep -o 'name="csrf" value="[^"]*' | head -n 1 | sed 's/.*value="//')
[ -n "$csrf" ] || fail "no CSRF token on the moderation page"
approved=$(curl_main --output /dev/null --write-out '%{http_code}' --cookie "$work/cookies" \
    --header "Origin: https://$domain" --data-urlencode "csrf=$csrf" \
    "https://$domain/admin/p/demo/r/1/approve")
[ "$approved" = 303 ] || fail "approving the report: $approved"
curl_project --fail "https://$project_host/api/v1/reports" | grep -q '"title":"Smoke report"' \
    || fail "the approved report is not listed on the project host"
curl_project --fail "https://$project_host/" | grep -q 'Smoke report' \
    || fail "the project page does not list the approved report"

# Screenshots through Caddy: the admin switches them on, the form takes a PNG after its
# text fields, and once approved the WebP is served under its own sandbox policy.
settings=$(curl_main --output /dev/null --write-out '%{http_code}' --cookie "$work/cookies" \
    --header "Origin: https://$domain" --data-urlencode "csrf=$csrf" \
    --data-urlencode "name=Smoke demo" --data-urlencode "public_host=$project_host" \
    --data-urlencode "screenshots_enabled=on" --data-urlencode "plus_one_enabled=on" \
    --data-urlencode "theme=amber" "https://$domain/admin/p/demo/settings")
[ "$settings" = 303 ] || fail "switching screenshots on: $settings"
curl_project --fail "https://$project_host/new" | grep -q 'enctype="multipart/form-data"' \
    || fail "the form takes no screenshots"
python3 - "$work/shot.png" <<'PY'
import struct, sys, zlib
def chunk(kind, data):
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
rows = b"".join(b"\0" + bytes(v for x in range(64) for v in (x * 4, y * 5, 128)) for y in range(48))
png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 64, 48, 8, 2, 0, 0, 0))
open(sys.argv[1], "wb").write(png + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))
PY
challenge=$(curl_project --fail "https://$project_host/api/v1/challenge?purpose=submit" \
    | python3 -c 'import json, sys; print(json.load(sys.stdin)["challenge"])') \
    || fail "no challenge on the project host"
pow=$(solve "$challenge")
uploaded=$(curl_project --output /dev/null --write-out '%{http_code}' \
    --header "Origin: https://$project_host" --form "pow=$pow" --form "title=Smoke screenshot" \
    --form "body=With a picture" --form "screenshot=@$work/shot.png;type=image/png" \
    "https://$project_host/new")
[ "$uploaded" = 303 ] || fail "report with a screenshot: $uploaded"
approved=$(curl_main --output /dev/null --write-out '%{http_code}' --cookie "$work/cookies" \
    --header "Origin: https://$domain" --data-urlencode "csrf=$csrf" \
    "https://$domain/admin/p/demo/r/2/approve")
[ "$approved" = 303 ] || fail "approving the report with a screenshot: $approved"
shot=$(curl_project --fail "https://$project_host/api/v1/reports/2" \
    | python3 -c 'import json, sys; print(json.load(sys.stdin)["screenshots"][0])') \
    || fail "the report lists no screenshot"
curl_project --fail --dump-header "$work/shot.headers" --output "$work/shot.webp" "$shot" \
    || fail "fetching the screenshot"
grep -qi '^content-type: image/webp' "$work/shot.headers" || fail "screenshot content type"
grep -qi "^content-security-policy: default-src 'none'; frame-ancestors 'none'; sandbox" \
    "$work/shot.headers" || fail "screenshot CSP"
[ "$(head -c 4 "$work/shot.webp")" = RIFF ] || fail "the screenshot is no WebP"

# Forged X-Forwarded-For through Caddy: every request still counts against the client's
# own read budget (300 per minute), so a burst of 400 ends in 429s.
: > "$work/burst.conf"
for i in $(seq 1 400); do
    # `next` resets every option, so each transfer carries its own.
    [ "$i" -gt 1 ] && echo next >> "$work/burst.conf"
    cat >> "$work/burst.conf" <<CONF
url = "https://$domain/"
header = "X-Forwarded-For: 198.51.$((i / 250)).$((i % 250))"
noproxy = "*"
cacert = "$work/root.crt"
resolve = "$domain:443:127.0.0.1"
silent
output = "/dev/null"
write-out = "%{http_code}\\n"
CONF
done
curl --config "$work/burst.conf" > "$work/burst.codes"
admitted=$(grep -c '^200$' "$work/burst.codes" || true)
limited=$(grep -c '^429$' "$work/burst.codes" || true)
[ "$limited" -gt 0 ] && [ "$admitted" -lt 330 ] || fail "forged X-Forwarded-For escaped the rate limit ($admitted admitted)"
[ "$(tail -n 1 "$work/burst.codes")" = 429 ] || fail "the last request of the burst was not rate limited"

# Backup through exec, restore through run, as the README does.
compose exec -T kohaku kohaku backup - > "$work/backup.db"
head -c 16 "$work/backup.db" | grep -q 'SQLite format 3' || fail "backup is not a SQLite database"
compose stop kohaku
compose run --rm -T kohaku kohaku restore - < "$work/backup.db" || fail "restore"
compose start kohaku
wait_healthy
curl_main --output /dev/null --fail "https://$domain/" || fail "landing page after restore"

# A template with only its secrets filled in: kohaku refuses the example values. The
# main stack goes first: both use the same fixed subnets.
compose down -v >/dev/null 2>&1
docker run --rm -v "$work:/work" alpine:3 sh -c 'rm -rf /work/data/* /work/data/.[!.]*' >/dev/null
template=kohaku-smoke-template
sed -e "s|^KOHAKU_SECRET=.*|KOHAKU_SECRET=$secret|" -e "s|^KOHAKU_SMTP_PASSWORD=.*|KOHAKU_SMTP_PASSWORD='x'|" \
    "$root/.env.example" > "$work/.env.secrets-only"
template_compose() {
    docker compose --project-name "$template" --project-directory "$work" \
        --env-file "$work/.env.secrets-only" -f "$work/docker-compose.yml" "$@"
}
template_compose up -d --pull never kohaku
sleep 5
template_state=$(docker inspect --format '{{.State.Health.Status}}' "$(template_compose ps -aq kohaku)")
template_compose logs kohaku > "$work/template.log" 2>&1
template_compose down -v >/dev/null 2>&1
[ "$template_state" != healthy ] || fail "kohaku ran with the example values"
grep -q 'still has the example value' "$work/template.log" || fail "the refusal names no example value"

echo "smoke: OK"
