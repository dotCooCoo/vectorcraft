#!/bin/sh
# Installs and removes a plug-in while a key store of the desktop runs, inside dbus-run-session.
# Usage: keyring.sh CLI OUTPUT-FOLDER SOURCE-TREE
set -u
cli=$1
out=$2
tree=$3
eval "$(printf 'app-test' | gnome-keyring-daemon --unlock --components=secrets)"
params="{\"path\": \"$tree/crates/plugins/tests/fixtures/desaturate.wasm\", \"grant\": [\"doc.read\", \"doc.write\", \"state\"]}"
"$cli" run --allow-plugin-grants --cmd plugin.install --params "$params" > "$out/keyring.log" 2>&1
one=$?
"$cli" run --allow-plugin-grants --cmd plugin.remove --params '{"id": "org.vectorcraft.example.desaturate"}' >> "$out/keyring.log" 2>&1
two=$?
"$cli" run --allow-plugin-grants --cmd plugin.list > "$out/keyring-list.log" 2>&1
three=$?
if [ "$one $two $three" = "0 0 0" ] && grep -q '"plugins"' "$out/keyring-list.log" && ! grep -q desaturate "$out/keyring-list.log"; then result=PASS; else result=FAIL; fi
echo "$result cli | remove the plug-in while gnome-keyring runs | install $one, remove $two: $(tail -n 3 "$out/keyring.log" | tr '\n' ' ' | cut -c1-500); then $(tr '\n' ' ' < "$out/keyring-list.log" | cut -c1-300)"
[ "$result" = PASS ]
