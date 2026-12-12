#!/bin/sh
# Releases from main: bumps the version in Cargo.toml, Cargo.lock, the README install snippet
# and docker-compose.yml's image tag, commits "Release X.Y.Z", tags it and pushes main and the
# tag in one atomic push, which starts .github/workflows/release.yml (docs/releasing.md).
# Usage: just release <patch|minor|major>
set -eu

usage() {
    echo "usage: just release <patch|minor|major>" >&2
    exit 2
}
fail() {
    echo "release: $*" >&2
    exit 1
}
# Rewrites a file through awk; the remaining arguments are awk's.
rewrite() {
    file=$1
    shift
    awk "$@" "$file" > "$file.release"
    mv "$file.release" "$file"
}

[ $# -eq 1 ] || usage
bump=$1
case $bump in
    patch | minor | major) ;;
    *) usage ;;
esac

cd "$(git rev-parse --show-toplevel)"
files="Cargo.toml Cargo.lock README.md docker-compose.yml"

command -v cargo > /dev/null || fail "cargo not found: run it in the dev shell (nix develop)"
[ "$(git symbolic-ref --quiet --short HEAD)" = main ] || fail "releases are made from main"
git diff --quiet HEAD -- || fail "commit or stash your changes first"
git fetch --quiet --tags origin main
[ "$(git rev-parse HEAD)" = "$(git rev-parse origin/main)" ] \
    || fail "main differs from origin/main: push or pull first, and let CI pass"

current=$(awk '/^\[/ { section = $0 }
    section == "[package]" && /^version = "/ { gsub(/^version = "|"$/, ""); print; exit }' Cargo.toml)
echo "$current" | grep -Eqx '[0-9]+\.[0-9]+\.[0-9]+' || fail "Cargo.toml version '$current' is not X.Y.Z"
major=${current%%.*}
rest=${current#*.}
minor=${rest%%.*}
patch=${rest#*.}
case $bump in
    patch) patch=$((patch + 1)) ;;
    minor) minor=$((minor + 1)) patch=0 ;;
    major) major=$((major + 1)) minor=0 patch=0 ;;
esac
new=$major.$minor.$patch
git rev-parse --quiet --verify "refs/tags/$new" > /dev/null && fail "tag $new already exists"
# The release workflow runs this too; advisories appear daily, so a green CI run can be stale.
cargo deny --locked check advisories || fail "fix the advisories above (cargo update), then release"

echo "release: $current -> $new, then push main and tag $new to origin"
printf 'release: starting in'
for i in 5 4 3 2 1; do
    printf ' %s' "$i"
    sleep 1
done
echo

# Until the commit exists, a failure puts the files back as they were.
trap 'git checkout --quiet -- $files' EXIT

rewrite Cargo.toml -v new="$new" '/^\[/ { section = $0 }
    section == "[package]" && !done && /^version = "/ { $0 = "version = \"" new "\""; done = 1 }
    { print }'
rewrite Cargo.lock -v new="$new" 'previous == "name = \"kohaku\"" && /^version = "/ { $0 = "version = \"" new "\"" }
    { print; previous = $0 }'
# Keeps the comment after V= in its column.
rewrite README.md -v new="$new" '/^V=[0-9]+\.[0-9]+\.[0-9]+ +#/ {
        hash = index($0, "#")
        line = "V=" new " "
        while (length(line) < hash - 1) line = line " "
        $0 = line substr($0, hash)
    }
    { print }'
rewrite docker-compose.yml -v major="$major" '/^    image: dakes\/kohaku:[0-9]+$/ { sub(/:[0-9]+$/, ":" major) }
    { print }'

new_re=$(echo "$new" | sed 's/\./\\./g')
grep -qx "version = \"$new_re\"" Cargo.toml || fail "Cargo.toml was not updated"
grep -A 1 -x 'name = "kohaku"' Cargo.lock | grep -qx "version = \"$new_re\"" || fail "Cargo.lock was not updated"
grep -q "^V=$new_re " README.md || fail "README.md has no V=$new line"
grep -qx "    image: dakes/kohaku:$major" docker-compose.yml || fail "docker-compose.yml has no dakes/kohaku image line"
cargo metadata --locked --format-version 1 > /dev/null || fail "Cargo.lock does not match Cargo.toml"

git commit --quiet -m "Release $new" -- $files
trap - EXIT
git tag -a "$new" -m "$new"
git --no-pager show --stat --format='%h %s' HEAD
git push --atomic origin main "refs/tags/$new" \
    || fail "push failed; commit and tag $new exist locally. Retry: git push --atomic origin main $new"
echo "release: pushed $new. Approve the publish job in GitHub Actions (Review deployments)."
