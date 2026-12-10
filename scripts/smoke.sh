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
