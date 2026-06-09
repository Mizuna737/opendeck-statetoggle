#!/usr/bin/env bash
set -euo pipefail

PLUGIN_ID="com.hef.statetoggle"
BUNDLE_DIR="$HOME/.config/opendeck/plugins/${PLUGIN_ID}.sdPlugin"

echo "==> Building release binary..."
cargo build --release

echo "==> Installing plugin bundle to ${BUNDLE_DIR}..."
rm -rf "$BUNDLE_DIR"
mkdir -p "$BUNDLE_DIR/bin"

cp -r sdPlugin/* "$BUNDLE_DIR/"

cp "target/release/statetoggle" "$BUNDLE_DIR/bin/statetoggle"
chmod +x "$BUNDLE_DIR/bin/statetoggle"

echo
echo "Done. Bundle installed at: ${BUNDLE_DIR}"
echo
echo "Next steps:"
echo "  1. Restart OpenDeck (kill it from the system tray or: pkill -f opendeck)"
echo "  2. In OpenDeck's UI, assign the 'Toggle State' action (under State Toggle)"
echo "     to your desired button on the Default profile."
echo "  3. Open the Property Inspector to configure readCommand, watch, and states."
echo "  4. Tail /tmp/statetoggle.log to verify the plugin started and is syncing."
