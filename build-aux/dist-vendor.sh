#!/bin/sh
# Since Meson invokes this script as
# "/bin/sh .../dist-vendor.sh DIST SOURCE_ROOT" we can't rely on bash features
set -eu
export DIST="$1"
export SOURCE_ROOT="$2"

cd "$SOURCE_ROOT"
mkdir "$DIST"/.cargo
cargo vendor > "$DIST/.cargo/config"
# Don't combine the previous and this line with a pipe because we can't catch
# errors with "set -o pipefail"
sed -i 's/^directory = ".*"/directory = "vendor"/g' "$DIST/.cargo/config"
if find vendor -maxdepth 1 -type d -name 'worker-*' | grep -q .; then
  echo "Worker dependencies leaked into desktop vendoring" >&2
  exit 1
fi
# Move vendor into dist tarball directory
mv vendor "$DIST"
rm -rf "$DIST/services/oauth-broker/target" "$DIST/services/oauth-broker/build" "$DIST/services/oauth-broker/.wrangler" "$DIST/services/oauth-broker/node_modules" "$DIST/services/oauth-broker/.dev.vars"
