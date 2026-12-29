#!/bin/sh
# Runs as root in the FreeBSD guest: installs what a group of checks needs and starts the group.
# Usage: guest.sh GROUP EXPECTED-VERSION
set -u
export PATH=/sbin:/bin:/usr/sbin:/usr/bin:/usr/local/sbin:/usr/local/bin ASSUME_ALWAYS_YES=yes
group=$1
expected=$2
work=/var/tmp/app-test
out=$work/out
mkdir -p "$out"
echo "NOTE $group | $(freebsd-version -u) $(uname -m), $(sysctl -n hw.ncpu) processors, $(($(sysctl -n hw.physmem) / 1048576)) MiB"
pw useradd app-test -m -s /bin/sh
chmod 755 "$work"
chmod -R a+rX "$work"
chown -R app-test "$out"

x_tools="xorg-vfbserver openbox xdotool xclip scrot xwininfo setxkbmap dejavu liberation-fonts-ttf"
install() {
  began=$(date +%s)
  if ! pkg install -y "$@" > "$out/pkg-$1.log" 2>&1; then
    echo "FAIL $group | pkg install $* | $(tail -n 5 "$out/pkg-$1.log" | tr '\n' ' ')"
    exit 1
  fi
  echo "NOTE $group | installed $* in $(($(date +%s) - began)) s"
}
as_user() { su -l app-test -c "$1" < /dev/null; }
mkdir -p /tmp/.X11-unix
chmod 1777 /tmp/.X11-unix
app="/usr/local/bin/vectorcraft /usr/local/bin/vectorcraft-cli"

case "$group" in
  package)
    sh "$work/test/package.sh" "$work" "$expected" "$x_tools"
    exit $? ;;
  cli)
    install python3 dejavu liberation-fonts-ttf
    pkg install -y "$work/app.pkg" > "$out/install.log" 2>&1 || exit 1
    as_user "LANG=C.UTF-8 PYTHONUNBUFFERED=1 python3 '$work/test/cli.py' /usr/local/bin/vectorcraft-cli '$out/tested' '$work/tree' '$expected'"
    status=$?
    # A package compiled in a FreeBSD VM, to tell the effect of the build host and of the version apart.
    for other in "$work"/other/*.tar.gz; do
      [ -e "$other" ] || continue
      mkdir -p "$work/unpacked"
      tar -xzf "$other" -C "$work/unpacked"
      chmod -R a+rX "$work/unpacked"
      program=$(find "$work/unpacked" -type f -name vectorcraft-cli | head -n 1)
      as_user "LANG=C.UTF-8 PYTHONUNBUFFERED=1 python3 '$work/test/cli.py' '$program' '$out/compiled-in-vm' '$work/tree'" | sed 's/ cli / cli of the package compiled in a VM /'
    done
    # Removing a plug-in needs the key store of a desktop, which this system does not have yet.
    install gnome-keyring dbus
    dbus-uuidgen --ensure
    as_user "mkdir -p runtime && chmod 700 runtime && XDG_RUNTIME_DIR=/home/app-test/runtime LANG=C.UTF-8 timeout -k 10 600 dbus-run-session -- sh '$work/test/keyring.sh' /usr/local/bin/vectorcraft-cli '$out/tested' '$work/tree'" || status=1
    exit "$status" ;;
  dialog-zenity) extra=zenity ;;
  dialog-portal) extra="xdg-desktop-portal xdg-desktop-portal-gtk dbus" ;;
  *) extra= ;;
esac
# shellcheck disable=SC2086
install python3 $x_tools $extra
pkg install -y "$work/app.pkg" > "$out/install.log" 2>&1 || { tail "$out/install.log"; exit 1; }
start=
if [ "$group" = dialog-portal ]; then
  # The bus starts the portal, so the bus needs the display's name before the X server runs.
  start="env DISPLAY=:99 LANG=C.UTF-8 XDG_CURRENT_DESKTOP=GNOME XDG_RUNTIME_DIR=/home/app-test/runtime dbus-run-session --"
  dbus-uuidgen --ensure
  as_user "mkdir -p runtime .config/xdg-desktop-portal && chmod 700 runtime && cp '$work/test/portals.conf' .config/xdg-desktop-portal/"
fi
# An emulated processor needs much longer.
limit=2700
[ "$(uname -p)" = aarch64 ] && limit=9000
as_user "APPTEST_MINUTES=25 timeout -k 30 $limit $start sh '$work/test/session.sh' '$out' python3 '$work/test/gui.py' '$group' $app '$out' '$work/tree'"
