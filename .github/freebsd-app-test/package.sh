#!/bin/sh
# Tests the pkg(8) package and the tar.gz form in the FreeBSD guest, as root.
# Usage: package.sh WORK-FOLDER EXPECTED-VERSION TOOLS
set -u
work=$1
expected=$2
tools=$3
out=$work/out
name=vectorcraft
id=ai.storyteller.vectorcraft
failed=0
pass() { echo "PASS package | $1 | $2"; }
fail() { echo "FAIL package | $1 | $2"; failed=$((failed + 1)); }
# check NAME EVIDENCE COMMAND...: passes when the command succeeds.
check() {
  title=$1
  evidence=$2
  shift 2
  if "$@"; then pass "$title" "$evidence"; else fail "$title" "$evidence"; fi
}
empty() { [ ! -s "$1" ]; }
one_line() { tr '\n' ' ' < "$1" | cut -c1-700; }

pkg query -F "$work/app.pkg" 'name %n, version %v, ABI %q, origin %o, prefix %p, installed size %sh, license %L' > "$out/package.txt"
pkg query -F "$work/app.pkg" '%dn' | sort > "$out/declared.txt"
pass "package data" "$(one_line "$out/package.txt")"

# A system without any other package: what pkg takes from the repository has to be enough.
pkg info -q | sort > "$out/packages-clean.txt"
if pkg install -y "$work/app.pkg" > "$out/install-clean.log" 2>&1; then
  pass "pkg install on a system without other packages" "$(wc -l < "$out/packages-clean.txt" | tr -d ' ') packages before, $(pkg info -q | wc -l | tr -d ' ') after; $(grep -E 'to be installed|more space|to be downloaded' "$out/install-clean.log" | tr '\n' ' ')"
else
  fail "pkg install on a system without other packages" "$(tail -n 8 "$out/install-clean.log" | tr '\n' ' ')"
fi
for program in vectorcraft vectorcraft-cli; do
  ldd "/usr/local/bin/$program" > "$out/ldd-clean-$program.txt" 2>&1
  linked=$?
  text=$("/usr/local/bin/$program" --version 2>&1)
  status=$?
  check "with only its dependencies, $program finds its libraries and starts" "$text; status $status, ldd status $linked, not found: $(grep -c 'not found' "$out/ldd-clean-$program.txt")" sh -c "[ '$text $status $linked' = '$program $expected 0 0' ] && ! grep -q 'not found' '$out/ldd-clean-$program.txt'"
done
pkg delete -y "$name" > "$out/delete-clean.log" 2>&1

# shellcheck disable=SC2086
if ! pkg install -y python3 $tools > "$out/x-tools.log" 2>&1; then fail "pkg install of the test's tools" "$(tail -n 4 "$out/x-tools.log" | tr '\n' ' ')"; fi
# shared-mime-info and the two caches come first, as on a desktop, so that the package's triggers can run.
pkg install -y shared-mime-info desktop-file-utils gtk-update-icon-cache > "$out/tools.log" 2>&1
pkg info -q | sort > "$out/packages-before.txt"
if pkg install -y "$work/app.pkg" > "$out/install.log" 2>&1; then
  pass "pkg install" "$(grep -E 'packages? to be installed|more space' "$out/install.log" | tr '\n' ' ') $(tail -n 1 "$out/install.log")"
else
  fail "pkg install" "$(tail -n 8 "$out/install.log" | tr '\n' ' ')"
fi
missing=
while read -r dependency; do pkg info -e "$dependency" || missing="$missing $dependency"; done < "$out/declared.txt"
check "every declared dependency is installed" "$(one_line "$out/declared.txt"); missing:${missing:- none}" test -z "$missing"
pkg check -d -n "$name" > "$out/check-d.txt" 2>&1
status=$?
check "pkg check -d" "status $status: $(one_line "$out/check-d.txt")" sh -c "[ $status = 0 ] && ! grep -qi 'missing' '$out/check-d.txt'"
if pkg check -s "$name" > "$out/check-s.txt" 2>&1; then pass "pkg check -s (checksums)" "$(one_line "$out/check-s.txt")"; else fail "pkg check -s (checksums)" "$(one_line "$out/check-s.txt")"; fi

pkg info -lq "$name" > "$out/files.txt"
pass "files" "$(wc -l < "$out/files.txt" | tr -d ' ') files, $(grep -c '/fonts/' "$out/files.txt") of them fonts"
: > "$out/ldd.txt"
: > "$out/unowned.txt"
pkg info -dq "$name" > /dev/null
# The packages the app depends on, with those that they depend on.
printf '%s\n' "$name" > "$out/closure.txt"
while :; do
  sort -u "$out/closure.txt" > "$out/closure.old"
  while read -r p; do echo "$p"; pkg query '%dn' "$p"; done < "$out/closure.old" | sort -u > "$out/closure.txt"
  cmp -s "$out/closure.txt" "$out/closure.old" && break
done
programs=
while read -r file; do
  if [ "$(dd if="$file" bs=1 skip=1 count=3 2>/dev/null)" = ELF ]; then
    programs="$programs $file"
    { echo "$file:"; ldd "$file"; } >> "$out/ldd.txt" 2>&1
    ldd -f '%p\n' "$file" 2>/dev/null | sort -u | while read -r library; do
      case "$library" in
        /usr/local/*)
          owner=$(pkg which -q "$library" | sed 's/-[^-]*$//')
          grep -qx "$owner" "$out/closure.txt" || echo "$library of ${owner:-no package}" >> "$out/unowned.txt" ;;
      esac
    done
  fi
done < "$out/files.txt"
check "ldd finds every library of$programs" "$(grep -c '=>' "$out/ldd.txt") libraries, not found: $(grep -c 'not found' "$out/ldd.txt")" sh -c "[ -n '$programs' ] && ! grep -q 'not found' '$out/ldd.txt'"
check "the libraries come from the declared dependencies" "$(one_line "$out/unowned.txt")" empty "$out/unowned.txt"
for program in vectorcraft vectorcraft-cli; do
  text=$("/usr/local/bin/$program" --version 2>&1)
  check "$program --version" "$text" test "$text" = "$program $expected"
done
file /usr/local/bin/vectorcraft /usr/local/bin/vectorcraft-cli | sed 's/^/NOTE package | /'

desktop=/usr/local/share/applications/$id.desktop
desktop-file-validate "$desktop" > "$out/desktop.txt" 2>&1
status=$?
check "desktop-file-validate" "status $status $(one_line "$out/desktop.txt")" test "$status" = 0
try=$(sed -n 's/^TryExec=//p' "$desktop")
check "the desktop entry starts an installed program" "$(grep '^Exec=' "$desktop"), TryExec $try" sh -c "command -v '$try' > /dev/null"
icon=$(sed -n 's/^Icon=//p' "$desktop")
icons=$(grep -c "/icons/hicolor/.*/apps/$icon\." "$out/files.txt")
check "icons" "$icons files named $icon in hicolor: $(grep "/apps/$icon\." "$out/files.txt" | sed 's|.*/hicolor/\([^/]*\)/.*|\1|' | tr '\n' ' ')" test "$icons" -ge 5
grep 'vectorcraft' /usr/local/share/mime/globs2 > "$out/mime.txt" 2>/dev/null
check "MIME types are in the system's database" "$(one_line "$out/mime.txt")" grep -q 'application/x-vectorcraft:\*\.vectorcraft' "$out/mime.txt"
printf '<svg xmlns="http://www.w3.org/2000/svg"/>' > "$out/x.svg"
default=$(grep '^application/x-vectorcraft=' /usr/local/share/applications/mimeinfo.cache 2>/dev/null)
check "the desktop database opens .vectorcraft files with the app" "${default:-no line}" test -n "$default"

# The tar.gz form, unpacked by an ordinary user, while the package's files are there and again after they are gone.
su -l app-test -c "tar -xzf '$work/app.tar.gz' -C /home/app-test" > "$out/tar.txt" 2>&1
tree=$(find /home/app-test -maxdepth 1 -type d -name 'vectorcraft-*-freebsd-*')
text=$(su -l app-test -c "'$tree/bin/vectorcraft-cli' --version; echo status \$?" 2>&1 | tail -n 2 | tr '\n' ' ')
check "tar.gz: vectorcraft-cli --version" "$tree: $text" test "$text" = "vectorcraft-cli $expected status 0 "
different=0
while read -r file; do
  case "$file" in
    */share/doc/* | */share/licenses/* | */share/metainfo/* | */share/applications/*) continue ;;
  esac
  cmp -s "$file" "$tree/${file#/usr/local/}" || { different=$((different + 1)); echo "NOTE package | not alike in the tar.gz form: $file"; }
done < "$out/files.txt"
check "the package and the tar.gz form hold the same programs, icons and fonts" "$different files differ" test "$different" = 0

# Everything below /usr/local that the package does not own has to be there after pkg delete, and nothing else.
find /usr/local \( -type f -o -type l -o -type d \) | sort > "$out/tree-installed.txt"
sort "$out/files.txt" > "$out/files-sorted.txt"
if pkg delete -y "$name" > "$out/delete.log" 2>&1; then pass "pkg delete" "$(tail -n 1 "$out/delete.log")"; else fail "pkg delete" "$(one_line "$out/delete.log")"; fi
find /usr/local \( -type f -o -type l -o -type d \) | sort > "$out/tree-deleted.txt"
comm -12 "$out/files-sorted.txt" "$out/tree-deleted.txt" > "$out/left.txt"
check "pkg delete removes every file of the package" "left: $(one_line "$out/left.txt")" empty "$out/left.txt"
grep -i "$name" "$out/tree-deleted.txt" > "$out/left-names.txt"
check "no file or folder with the app's name is left" "$(one_line "$out/left-names.txt")" empty "$out/left-names.txt"
comm -13 "$out/files-sorted.txt" "$out/tree-installed.txt" | comm -23 - "$out/tree-deleted.txt" > "$out/other-removed.txt"
echo "NOTE package | folders removed with the package: $(one_line "$out/other-removed.txt")"
grep 'vectorcraft' /usr/local/share/mime/globs2 > "$out/mime-left.txt" 2>/dev/null
check "the MIME database forgets the app's types" "$(one_line "$out/mime-left.txt")" empty "$out/mime-left.txt"
if ! grep -qs '^application/x-vectorcraft=' /usr/local/share/applications/mimeinfo.cache; then pass "the desktop database forgets the app" "no line"; else fail "the desktop database forgets the app" "$(grep '^application/x-vectorcraft=' /usr/local/share/applications/mimeinfo.cache)"; fi

# The window from the tar.gz form alone, with the dependencies still installed.
su -l app-test -c "sh '$work/test/session.sh' '$out/tar' python3 '$work/test/gui.py' start '$tree/bin/vectorcraft' '$tree/bin/vectorcraft-cli' '$out/tar' '$work/tree'" < /dev/null || failed=$((failed + 1))
if pkg install -y "$work/app.pkg" > "$out/again.log" 2>&1 && [ -x /usr/local/bin/vectorcraft ]; then pass "install again" "$(tail -n 1 "$out/again.log")"; else fail "install again" "$(tail -n 3 "$out/again.log" | tr '\n' ' ')"; fi
echo "SUMMARY package | $failed failed"
[ "$failed" = 0 ]
