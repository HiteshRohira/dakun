#!/bin/sh
# Cross-platform smoke test: runs a representative command from each portable domain.
# usage: sh scripts/smoke.sh <path-to-dakun>   (POSIX sh; works in Git Bash on Windows)
D="$1"
T=$(mktemp -d)
pass=0
fail=0
t() {
  name="$1"; shift
  if out=$("$@" 2>&1); then
    pass=$((pass + 1))
  else
    fail=$((fail + 1))
    echo "FAIL $name: $(echo "$out" | head -c 300)"
  fi
}

t version  "$D" --version
t list     "$D" list --minify
t sysinfo  "$D" sys info
t freeport "$D" sys free-port
t ps       "$D" sys ps --limit 3
t psfields sh -c "\"$D\" sys ps --limit 3 --minify | grep -q '\"pid\":' && \"$D\" sys ps --limit 3 --minify | grep -q '\"ppid\":' && \"$D\" sys ps --limit 3 --minify | grep -q '\"rss_mb\":' && \"$D\" sys ps --limit 3 --minify | grep -q '\"cpu_pct\":' && \"$D\" sys ps --limit 3 --minify | grep -q '\"name\":' && \"$D\" sys ps --limit 3 --minify | grep -q '\"command\":'"
t du       "$D" sys du "$T"
t calc     "$D" data calc "1.5GB to mb"
echo '{"a":[1,2,3]}' > "$T/a.json"
echo '{"a":[1,2,4]}' > "$T/b.json"
t json     "$D" data json .a "$T/a.json"
t jdiff    "$D" data diff "$T/a.json" "$T/b.json"
t convert  "$D" data convert "$T/a.json" --to yaml
t hash     "$D" bin hash "$D"
t bininfo  "$D" bin info "$D"
t strings  "$D" bin strings "$D" --limit 3
t pack     "$D" bin pack "$T/a.json" -o "$T/x.zip"
t blist    "$D" bin list "$T/x.zip"
t unpack   "$D" bin unpack "$T/x.zip" -o "$T/un"
t run      "$D" run -- echo hi
t timeout  sh -c "\"$D\" run --timeout 1 -- sleep 3; test \$? -eq 1"
printf 'ok\nerror: boom\nerror: boom\npanic here\n' > "$T/l.log"
t log      "$D" log "$T/l.log"
# Images: an 8x8 RGBA PNG fixture.
echo 'iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAYAAADED76LAAAAXElEQVR42hXKMQEDQQgAsJPyUpCCFKQgBSk4acOQLe+9+n0ESdEMy3ufQJAUzbDfhRAIkqIZNi6kQJAUzbB5oQSCpGiGrQstECRFM2xfGIEgKZph58IKBEnRDMsf+pGXwU1D2IUAAAAASUVORK5CYII=' | base64 -d > "$T/a.png" 2>/dev/null || echo 'iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAYAAADED76LAAAAXElEQVR42hXKMQEDQQgAsJPyUpCCFKQgBSk4acOQLe+9+n0ESdEMy3ufQJAUzbDfhRAIkqIZNi6kQJAUzbB5oQSCpGiGrQstECRFM2xfGIEgKZph58IKBEnRDMsf+pGXwU1D2IUAAAAASUVORK5CYII=' | base64 -D > "$T/a.png"
t imginfo  sh -c "\"$D\" img info \"$T/a.png\" --minify | grep -q '\"width\":8'"
t imgjpg   "$D" img resize "$T/a.png" -o "$T/a.jpg" --max 4
t imgwebp  "$D" img resize "$T/a.png" -o "$T/a.webp" --max 4
t imgdiff  "$D" img diff "$T/a.png" "$T/a.png"
t imgblank "$D" img blank "$T/a.png"
# A .gif must either be a real GIF or be refused, never PNG bytes under the wrong name.
t imggif   sh -c "if \"$D\" img resize \"$T/a.png\" -o \"$T/a.gif\" >/dev/null 2>&1; then head -c 4 \"$T/a.gif\" | grep -q GIF8; else test ! -s \"$T/a.gif\"; fi"

t infofull sh -c "\"$D\" sys info --minify | grep -q '\"ram_gb\"'"

# Empty HOME must be treated as unset and fall through to an absolute path (not relative .dakun/tools/bin).
t emptyenv env D="$D" HOME="" sh -c 'out=$("$D" env path); case "$out" in /*|[A-Za-z]:[/\\]*) exit 0 ;; *) echo "got: $out"; exit 1 ;; esac'

# env which and env list must agree on a directory containing bare, .cmd, and .ps1 entries.
mkdir -p "$T/rankbin" "$T/rankhome"
printf '#!/bin/sh\n' > "$T/rankbin/jadx"
printf '@echo off\r\n' > "$T/rankbin/jadx.cmd"
printf 'Write-Host ok\r\n' > "$T/rankbin/jadx.ps1"
chmod +x "$T/rankbin/jadx" 2>/dev/null || true

case "$(uname -s)" in
  MINGW*|MSYS*|CYGWIN*)
    WIN_D=$(cygpath -wa "$D" 2>/dev/null || echo "$D")
    WIN_RHOME=$(cygpath -wa "$T/rankhome" 2>/dev/null || echo "$T/rankhome")
    t emptyup  env D="$D" HOME="" USERPROFILE="$WIN_RHOME" sh -c 'out=$("$D" env path); case "$out" in *rankhome*.dakun*tools*bin) exit 0 ;; *) echo "got: $out"; exit 1 ;; esac'
    t toolrank env D="$D" RANK="$T/rankbin" HOME="$WIN_RHOME" USERPROFILE="$WIN_RHOME" LOCALAPPDATA="$WIN_RHOME" sh -c 'w=$(PATH="$RANK" "$D" env which jadx --raw); l=$(PATH="$RANK" "$D" env list --minify); case "$w" in *jadx.cmd) ;; *) echo "which=$w"; exit 1 ;; esac; echo "$l" | grep -qi "jadx\.cmd"'
    t displays sh -c "\"$D\" screen displays --minify | grep -q '\"count\":[1-9]'"
    t winapp   sh -c "out=\$('$D' screen windows --minify); echo \"\$out\" | grep -q '\"windows\":\\[' && (echo \"\$out\" | grep -q '\"count\":0' || echo \"\$out\" | grep -q '\"app\":')"
    t capture  sh -c "\"$D\" screen capture --box 0,0,32,24 -o \"$T/s.png\" && \"$D\" img info \"$T/s.png\" --minify | grep -q '\"height\":24'"
    t settings sh -c "\"$D\" sys settings 'HKLM\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion' ProductName --minify | grep -q '\"value\":'"
    t settingsall sh -c "\"$D\" sys settings 'HKLM\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion' --minify | grep -q '\"ProductName\":'"
    t sign     sh -c "\"$D\" bin sign 'C:\\Windows\\System32\\cmd.exe' --minify | grep -q '\"signed\":true'"
    # Batch arg escaping: &, %PATH%, ^, and quotes must not inject or expand.
    printf '@echo off\r\necho A1=%%1\r\necho A2=%%2\r\necho A3=%%3\r\necho A4=%%4\r\n' > "$T/echo.cmd"
    WIN_CMD=$(cygpath -w "$T/echo.cmd" 2>/dev/null || echo "$T/echo.cmd")
    t batesc   env D="$D" C="$WIN_CMD" sh -c 'out=$("$D" run --minify -- "$C" "x&echo PWNED" "%PATH%" "a^b" "q\"u&echo PWNED"); echo "$out" | grep -q "\"ok\":true" && echo "$out" | grep -q "%PATH%" && echo "$out" | grep -q "a\^b" && ! echo "$out" | grep -qi "System32" && ! echo "$out" | grep -q "\\\\nPWNED"'
    # Output printed before a background daemon inherits stdout must still be captured after reader timeout.
    printf '@echo off\r\necho BEFORE_DAEMON\r\nstart /b "" cmd /c "ping -n 5 127.0.0.1 >nul"\r\n' > "$T/daemon.cmd"
    WIN_DAEMON=$(cygpath -w "$T/daemon.cmd" 2>/dev/null || echo "$T/daemon.cmd")
    t daemonout env D="$D" C="$WIN_DAEMON" sh -c 'out=$("$D" run --timeout 10 --minify -- "$C"); echo "$out" | grep -q "\"ok\":true" && echo "$out" | grep -q "BEFORE_DAEMON"'
    # Truncated WebP must be rejected, not zero-filled.
    head -c 24 "$T/a.webp" > "$T/trunc.webp"
    t webptrunc sh -c "! \"$D\" img info \"$T/trunc.webp\" >/dev/null 2>&1"
    # Process lookup and kill by name on Windows (including via a parent shell whose command line contains the target).
    sleep 3017.1 &
    sleep 0.2
    t psfind   sh -c "\"$D\" sys ps --match sleep --args --minify | grep -q '3017.1'"
    t killname env D="$D" K="3017.1" sh -c '"$D" sys kill "$K" --minify | grep -q "killed_pids\":\[[0-9]"'
    sleep 3017.2 &
    sleep 0.2
    t killshell env WIN_D="$WIN_D" sh -c 'out=$(cmd //c "$WIN_D" sys kill 3017.2 --minify); echo "$out" | grep -q "killed_pids\":\[[0-9]"'
    ;;
  *)
    t toolrank env D="$D" RANK="$T/rankbin" HOME="$T/rankhome" sh -c 'w=$(PATH="$RANK" "$D" env which jadx --raw); l=$(PATH="$RANK" "$D" env list --minify); case "$w" in */jadx) ;; *) echo "which=$w"; exit 1 ;; esac; echo "$l" | grep -q "\"path\":\"$w\""'
    # Process lookup and kill by name (Linux reads /proc; no procps needed), including via a parent shell containing the target.
    sleep 3017 &
    S=$!
    t psfind   sh -c "\"$D\" sys ps --match sleep --args --minify | grep -q '\"pid\":$S,'"
    t killname env D="$D" K="sleep 3017" sh -c '"$D" sys kill "$K" --minify | grep -q "killed_pids\":\[[0-9]"'
    sleep 3018 &
    sleep 0.2
    t killshell sh -c "\"$D\" sys kill \"sleep 3018\" --minify | grep -q 'killed_pids\":\\[[0-9]'"
    ;;
esac

t doctor   "$D" env doctor
t which    "$D" env which sh
t fetch    "$D" net fetch https://example.com -o "$T/e.html"
t probe    "$D" net probe https://example.com
t extract  "$D" net extract https://example.com
t bench    "$D" bench --runs 3 -- true

# Listening-port discovery and kill-by-port against a real server.
P=$("$D" sys free-port --raw)
"$D" net serve "$T" --port "$P" >/dev/null 2>&1 &
"$D" net wait "127.0.0.1:$P" --timeout 10 >/dev/null 2>&1
t ports    sh -c "\"$D\" sys ports --port $P --minify | grep -q '\"port\":$P'"
t killport sh -c "\"$D\" sys kill :$P --minify | grep -q 'killed_pids\":\[[0-9]'"

echo "pass=$pass fail=$fail"
rm -rf "$T"
[ "$fail" -eq 0 ]
