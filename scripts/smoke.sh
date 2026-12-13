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

case "$D" in
  /*|[A-Za-z]:/*|[A-Za-z]:\\*) D_ABS="$D" ;;
  *) D_ABS="$(pwd)/$D" ;;
esac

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
printf '\357\273\277hello\r\nworld\r\n' > "$T/bom.txt"
t utf8fix  sh -c "out=\$(\"$D\" data utf8 \"$T/bom.txt\" -o \"$T/clean.txt\" --fix --minify) && echo \"\$out\" | grep -q '\"has_bom\":true' && echo \"\$out\" | grep -q '\"written\":true'"
if command -v sqlite3 >/dev/null 2>&1; then
  sqlite3 "$T/smoke.db" "CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT); INSERT INTO items VALUES (1, 'dakun');"
  t sqlite sh -c "\"$D\" data sqlite \"$T/smoke.db\" \"SELECT id, name FROM items;\" --minify | grep -q '\"name\":\"dakun\"'"
fi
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
# Images: an 8x8 RGBA PNG fixture plus edge-case PNG/JPEG/WebP fixtures.
b64dec() { base64 -d 2>/dev/null || base64 -D; }
echo 'iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAYAAADED76LAAAAXElEQVR42hXKMQEDQQgAsJPyUpCCFKQgBSk4acOQLe+9+n0ESdEMy3ufQJAUzbDfhRAIkqIZNi6kQJAUzbB5oQSCpGiGrQstECRFM2xfGIEgKZph58IKBEnRDMsf+pGXwU1D2IUAAAAASUVORK5CYII=' | b64dec > "$T/a.png"
echo 'iVBORw0KGgoAAAANSUhEUgAAAAQAAAAEEAYAAAD5YUI9AAAAP0lEQVR42iXKQREAMRACwUiJhJOAgmjAxLlBISaSrRo+/WDWmv3fvWdjhDXOfTYBRljjBBEBRljjBDUBRljjA5hmPtG7Y/VfAAAAAElFTkSuQmCC' | b64dec > "$T/p16.png"
echo 'iVBORw0KGgoAAAANSUhEUgAAAAgAAAAEAQAAAACbtkNdAAAADklEQVR42mNYxRDKAMQACKoB/y4b9jcAAAAASUVORK5CYII=' | b64dec > "$T/p1g.png"
echo 'iVBORw0KGgoAAAANSUhEUgAAAAQAAAAEBAMAAABb34NNAAAADFBMVEX/AAAA/wAAAP///wDWAo97AAAADUlEQVR42mNgVGaAIQADKACR0mVWlAAAAABJRU5ErkJggg==' | b64dec > "$T/p4p.png"
echo 'iVBORw0KGgoAAAANSUhEUgAAAAkAAAAHCAYAAADam2dgAAAAG0lEQVR4nGNkYGj4L8PAwIAPszCoMBAEQ1YRAMndA1HaXbtSAAAAAElFTkSuQmCC' | b64dec > "$T/padam.png"
echo '/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAYEBQYFBAYGBQYHBwYIChAKCgkJChQODwwQFxQYGBcUFhYaHSUfGhsjHBYWICwgIyYnKSopGR8tMC0oMCUoKSj/2wBDAQcHBwoIChMKChMoGhYaKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCj/wgARCAAQABADASIAAhEBAxEB/8QAFQABAQAAAAAAAAAAAAAAAAAABQb/xAAVAQEBAAAAAAAAAAAAAAAAAAABAv/aAAwDAQACEAMQAAABlGmGqP/EABYQAAMAAAAAAAAAAAAAAAAAAAADBP/aAAgBAQABBQJU4qcVOKnP/8QAFhEBAQEAAAAAAAAAAAAAAAAABQAx/9oACAEDAQE/ASkcv//EABYRAAMAAAAAAAAAAAAAAAAAAAADBP/aAAgBAgEBPwF9x//EABQQAQAAAAAAAAAAAAAAAAAAACD/2gAIAQEABj8CH//EABcQAAMBAAAAAAAAAAAAAAAAAAAhMWH/2gAIAQEAAT8hmjMmiaP/2gAMAwEAAgADAAAAEK//xAAVEQEBAAAAAAAAAAAAAAAAAAAAUf/aAAgBAwEBPxCp/8QAFhEAAwAAAAAAAAAAAAAAAAAAACEx/9oACAECAQE/EKM//8QAFxABAQEBAAAAAAAAAAAAAAAAAPExwf/aAAgBAQABPxCCw5QUF//Z' | b64dec > "$T/prog.jpg"
echo '/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAYEBQYFBAYGBQYHBwYIChAKCgkJChQODwwQFxQYGBcUFhYaHSUfGhsjHBYWICwgIyYnKSopGR8tMC0oMCUoKSj/wAALCAAQABABASIA/8QAHwAAAQUBAQEBAQEAAAAAAAAAAAECAwQFBgcICQoL/8QAtRAAAgEDAwIEAwUFBAQAAAF9AQIDAAQRBRIhMUEGE1FhByJxFDKBkaEII0KxwRVS0fAkM2JyggkKFhcYGRolJicoKSo0NTY3ODk6Q0RFRkdISUpTVFVWV1hZWmNkZWZnaGlqc3R1dnd4eXqDhIWGh4iJipKTlJWWl5iZmqKjpKWmp6ipqrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uHi4+Tl5ufo6erx8vP09fb3+Pn6/9oACAEBAAA/APKtJ8O/d+T9K7PSfDvT5P0rsdJ8O/d+T9K7PSfDv3fk/Sv/2Q==' | b64dec > "$T/gray22.jpg"
echo 'UklGRlQAAABXRUJQVlA4TEgAAAAvD8ADALkyRPQ/dhHR/wCjSJIU5eKX/NvFOwNm07YNaiudknYAQ5HbJkwncOQZNDyllFjunpXAiZ0jJud4RuO8/H/+/S+VEwA=' | b64dec > "$T/vp8l.webp"
t imginfo  sh -c "\"$D\" img info \"$T/a.png\" --minify | grep -q '\"width\":8'"
t imgjpg   "$D" img resize "$T/a.png" -o "$T/a.jpg" --max 4
t imgwebp  "$D" img resize "$T/a.png" -o "$T/a.webp" --max 4
t imgdiff  "$D" img diff "$T/a.png" "$T/a.png"
t imgblank "$D" img blank "$T/a.png"
t img16    "$D" img blank "$T/p16.png"
t img1g    "$D" img blank "$T/p1g.png"
t img4p    "$D" img blank "$T/p4p.png"
t imgadam  "$D" img blank "$T/padam.png"
t imgprog  "$D" img blank "$T/prog.jpg"
t imgg22   "$D" img blank "$T/gray22.jpg"
t imgvp8l  "$D" img blank "$T/vp8l.webp"
# A .gif/.bmp/.tiff must either be a real encoded file (and readable back) or be refused, never PNG bytes under the wrong name.
t imggif   sh -c "if \"$D\" img resize \"$T/a.png\" -o \"$T/a.gif\" >/dev/null 2>&1; then head -c 4 \"$T/a.gif\" | grep -q GIF8 && \"$D\" img info \"$T/a.gif\" --minify | grep -q '\"width\":8'; else test ! -s \"$T/a.gif\"; fi"
t imgbmp   sh -c "if \"$D\" img resize \"$T/a.png\" -o \"$T/a.bmp\" >/dev/null 2>&1; then head -c 2 \"$T/a.bmp\" | grep -q BM && \"$D\" img info \"$T/a.bmp\" --minify | grep -q '\"width\":8'; else test ! -s \"$T/a.bmp\"; fi"
t imgtiff  sh -c "if \"$D\" img resize \"$T/a.png\" -o \"$T/a.tiff\" >/dev/null 2>&1; then \"$D\" img info \"$T/a.tiff\" --minify | grep -q '\"width\":8'; else test ! -s \"$T/a.tiff\"; fi"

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
    # bin sign: package ownership is matched on exact absolute paths (multi-arch dpkg names, no relative globbing).
    if [ "$(uname -s)" = "Linux" ] && command -v dpkg >/dev/null 2>&1; then
      LIBZ=$(ls /usr/lib/*-linux-gnu/libz.so.1 /lib/*-linux-gnu/libz.so.1 2>/dev/null | head -1)
      if [ -n "$LIBZ" ]; then
        t signdpkg sh -c "out=\$(\"$D\" bin sign \"$LIBZ\" --minify) && echo \"\$out\" | grep -q '\"package\":\"zlib1g\"' && echo \"\$out\" | grep -q '\"verified\":true'"
      fi
      # BMP with biClrUsed = 0xFFFFFFFF must not loop over 4 billion palette entries.
      printf 'BM\072\000\000\000\000\000\000\000\066\000\000\000\050\000\000\000\001\000\000\000\001\000\000\000\001\000\010\000\000\000\000\000\004\000\000\000\000\000\000\000\000\000\000\000\377\377\377\377\000\000\000\000\000\000\000\000' > "$T/pal.bmp"
      t bmppal   sh -c "\"$D\" run --timeout 1 --minify -- \"$D_ABS\" img info \"$T/pal.bmp\" | grep -q '\"timed_out\":false'"
      mkdir -p "$T/signrel" && printf 'not packaged\n' > "$T/signrel/ls"
      t signrel  sh -c "cd \"$T/signrel\" && \"$D_ABS\" bin sign ls --minify | grep -q '\"package\":null'"
    fi
    # Linux X11 screen checks when Xvfb or DISPLAY is available.
    if [ "$(uname -s)" = "Linux" ]; then
      if command -v Xvfb >/dev/null 2>&1; then
        Xvfb :98 -screen 0 640x480x24 -ac +extension RANDR >/dev/null 2>&1 &
        XVFB_PID=$!
        sleep 0.4
        WM_PID=""
        APP_PID=""
        if command -v openbox >/dev/null 2>&1; then
          DISPLAY=:98 openbox >/dev/null 2>&1 &
          WM_PID=$!
          sleep 0.4
        fi
        if command -v xeyes >/dev/null 2>&1; then
          DISPLAY=:98 xeyes -geometry 160x120+40+50 -fg '#ff0000' >/dev/null 2>&1 &
          APP_PID=$!
          sleep 0.6
        fi
        t xdisplays sh -c "DISPLAY=:98 \"$D\" screen displays --minify | grep -q '\"width\":640'"
        t xcapbox   sh -c "DISPLAY=:98 \"$D\" screen capture --box 0,0,64,48 -o \"$T/xcap.png\" && \"$D\" img info \"$T/xcap.png\" --minify | grep -q '\"height\":48'"
        t xnegbox   sh -c "DISPLAY=:98 \"$D\" screen capture --box -10,-5,64,48 -o \"$T/xneg.png\" && \"$D\" img info \"$T/xneg.png\" --minify | grep -q '\"width\":54' && \"$D\" img info \"$T/xneg.png\" --minify | grep -q '\"height\":43'"
        if command -v ffmpeg >/dev/null 2>&1; then
          t xrecdisp sh -c "env -u DISPLAY \"$D\" screen record --display :98 --duration 1 --fps 5 -o \"$T/xrec.mp4\" >/dev/null && \"$D\" media probe \"$T/xrec.mp4\" --minify | grep -q '\"width\":640'"
        fi
        if [ -n "$APP_PID" ]; then
          t xwindows sh -c "DISPLAY=:98 \"$D\" screen windows --app xeyes --minify | grep -q '\"count\":1'"
          t xfocus   sh -c "DISPLAY=:98 \"$D\" screen focus xeyes --minify | grep -q '\"ok\":true'"
          t xmove    sh -c "DISPLAY=:98 \"$D\" screen move xeyes --box 80,90,200,140 --minify | grep -q '\"ok\":true'"
          sleep 0.2
          t xmoved   sh -c "DISPLAY=:98 \"$D\" screen windows --app xeyes --minify | grep -q '\"width\":200'"
          t xcapwin  sh -c "DISPLAY=:98 \"$D\" screen capture --window xeyes -o \"$T/xwin.png\" && \"$D\" img blank \"$T/xwin.png\" --minify | grep -q '\"is_blank\":false'"
        fi
        kill ${APP_PID:-} ${WM_PID:-} ${XVFB_PID:-} 2>/dev/null || true
      elif [ -n "${DISPLAY:-}" ] && (ldconfig -p 2>/dev/null | grep -q libX11.so.6 || ls /usr/lib*/libX11.so.6 /usr/lib/*-linux-gnu/libX11.so.6 >/dev/null 2>&1); then
        t xdisplays sh -c "\"$D\" screen displays --minify | grep -q '\"count\":[1-9]'"
      fi
    fi
    ;;
esac

t doctor   "$D" env doctor
t which    "$D" env which sh
t fetch    "$D" net fetch https://example.com -o "$T/e.html"
t probe    "$D" net probe https://example.com
t extract  "$D" net extract https://example.com
t bench    "$D" bench --runs 3 -- true

# Saved scripts (isolated in temp dir via DAKUN_SCRIPTS_DIR).
export DAKUN_SCRIPTS_DIR="$T/scripts"
t scsave   "$D" script save greet --lang sh --desc "greet test" --arg who --body 'printf "{\"env\":\"%s\",\"pos\":\"%s\",\"extra\":\"%s\"}\n" "$DAKUN_ARG_WHO" "$1" "$2"'
t scdup    sh -c "\"$D\" script save greet --lang sh --body 'echo x' >/dev/null 2>&1; test \$? -ne 0"
t scforce  "$D" script save greet --lang sh --desc "greet v2" --arg who --force --body 'printf "{\"env\":\"%s\",\"pos\":\"%s\",\"extra\":\"%s\"}\n" "$DAKUN_ARG_WHO" "$1" "$2"'
t scrun    sh -c "out=\$(\"$D\" script run greet who=dakun --minify) && echo \"\$out\" | grep -q '\"script\":\"greet\"' && echo \"\$out\" | grep -q '\"result\":{\"env\":\"dakun\",\"pos\":\"dakun\",\"extra\":\"\"}'"
t scrunarg sh -c "out=\$(\"$D\" script run greet --arg who=flagval --minify -- pos2) && echo \"\$out\" | grep -q '\"result\":{\"env\":\"flagval\",\"pos\":\"flagval\",\"extra\":\"pos2\"}'"
t scstdin  env D="$D" sh -c 'printf "%s\n" "#!/bin/sh" "printf \"plain %s %s\n\" \"\$DAKUN_ARG_K\" \"\$1\"" | "$D" script save plain - --minify >/dev/null && out=$("$D" script run plain --arg k=val pos1 --minify) && echo "$out" | grep -q "\"ok\":true" && echo "$out" | grep -q "plain val pos1" && ! echo "$out" | grep -q "\"result\":" && "$D" script rm plain >/dev/null'
t scnz     sh -c "\"$D\" script save failer --lang sh --body 'echo oops >&2; exit 7' >/dev/null && out=\$(\"$D\" script run failer --minify 2>&1); rc=\$?; test \$rc -eq 1 && echo \"\$out\" | grep -q '\"ok\":false' && echo \"\$out\" | grep -q '\"exit_code\":7' && \"$D\" script rm failer >/dev/null"
t scbadnm  sh -c "for n in ../evil a/b con nul com1 lpt9; do \"$D\" script save \"\$n\" --lang sh --body 'echo x' >/dev/null 2>&1 && exit 1; done; exit 0"
t scmiss   sh -c "\"$D\" script run greet >/dev/null 2>&1; test \$? -ne 0"
t sclist   sh -c "\"$D\" script list --minify | grep -q '\"name\":\"greet\"'"
t scshow   sh -c "\"$D\" script show greet --minify | grep -q '\"runs\":2'"
t scfkeep  sh -c "\"$D\" script save greet --lang sh --desc 'greet v3' --arg who --force --body 'printf \"{\\\"env\\\":\\\"%s\\\",\\\"pos\\\":\\\"%s\\\"}\\n\" \"\$DAKUN_ARG_WHO\" \"\$1\"' >/dev/null && out=\$(\"$D\" script show greet --minify) && echo \"\$out\" | grep -q '\"runs\":2' && echo \"\$out\" | grep -q '\"desc\":\"greet v3\"'"
t sccol1   sh -c "\"$D\" script save col --lang sh --arg foo-bar --arg foo_bar --body 'echo x' >/dev/null 2>&1; test \$? -ne 0"
t sccol2   sh -c "\"$D\" script save col --lang sh --arg who --arg Who --body 'echo x' >/dev/null 2>&1; test \$? -ne 0"
cat > "$T/utf8big.sh" << 'EOF'
s=$(printf '\346\227\245')
s="$s$s"; s="$s$s"; s="$s$s"; s="$s$s"; s="$s$s"
s="$s$s"; s="$s$s"; s="$s$s"; s="$s$s"; s="$s$s"; s="$s$s"
printf '%s\n' "$s"
EOF
t scutf8   sh -c "\"$D\" script save utf8big --file \"$T/utf8big.sh\" >/dev/null && out=\$(\"$D\" script run utf8big --minify) && echo \"\$out\" | grep -q '\"ok\":true' && echo \"\$out\" | grep -q 'truncated' && \"$D\" script rm utf8big >/dev/null"
t sctime   sh -c "\"$D\" script save slow --lang sh --timeout 1 --body \"(sleep 2 && touch '$T/leaked') & wait\" >/dev/null && out=\$(\"$D\" script run slow --minify 2>&1); rc=\$?; test \$rc -eq 1 && echo \"\$out\" | grep -q '\"timed_out\":true' && sleep 2 && test ! -e \"$T/leaked\""
mkdir -p "$T/proj/.git"
t sclocal  sh -c "cd \"$T/proj\" && \"$D_ABS\" script save greet --local --lang sh --body 'echo local-greet' >/dev/null && \"$D_ABS\" script list --minify | grep -q '\"shadows_global\":true' && \"$D_ABS\" script run greet --minify | grep -q 'local-greet'"
t scrmloc  sh -c "cd \"$T/proj\" && \"$D_ABS\" script rm greet --local"
mkdir -p "$T/fakehome/.dakun/scripts" "$T/fakehome/sub"
FH="$T/fakehome"
if command -v cygpath >/dev/null 2>&1; then FH_ENV=$(cygpath -w "$FH"); else FH_ENV="$FH"; fi
t schome   sh -c "(unset DAKUN_SCRIPTS_DIR; HOME=\"$FH_ENV\" USERPROFILE=\"$FH_ENV\" \"$D_ABS\" script save homeonly --lang sh --body 'echo home' >/dev/null) && cd \"$T/fakehome/sub\" && out=\$(HOME=\"$FH_ENV\" USERPROFILE=\"$FH_ENV\" \"$D_ABS\" script list --minify) && echo \"\$out\" | grep -q '\"local_dir\":null' && ! echo \"\$out\" | grep -q '\"homeonly\"'"
t scstats  sh -c "\"$D\" script save st --lang sh --body 'echo hi' >/dev/null && \"$D\" script run st >/dev/null && \"$D\" script run st >/dev/null && ! grep -q '\"runs\"' \"$T/scripts/st/meta.json\" && grep -q '\"runs\": *2' \"$T/scripts/st/stats.json\" && \"$D\" script show st --minify | grep -q '\"runs\":2' && \"$D\" script rm st >/dev/null"
t scnorm   sh -c "\"$D\" script save nm --lang sh --arg foo-bar --body 'echo \"v=\$DAKUN_ARG_FOO_BAR\"' >/dev/null && \"$D\" script run nm foo_bar=1 --minify | grep -q 'v=1' && \"$D\" script run nm --arg FOO-BAR=2 --minify | grep -q 'v=2' && \"$D\" script rm nm >/dev/null"
t scdeep   sh -c "\"$D\" script save deep --lang sh --body 'i=0; while [ \$i -lt 2000 ]; do printf \"[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[\"; i=\$((i+1)); done' >/dev/null && out=\$(\"$D\" script run deep --minify) && echo \"\$out\" | grep -q '\"ok\":true' && ! echo \"\$out\" | grep -q '\"result\":' && \"$D\" script rm deep >/dev/null"
mkdir -p "$T/scripts/notascript/keep"
t scrmdir  sh -c "! \"$D\" script rm notascript >/dev/null 2>&1 && test -d \"$T/scripts/notascript/keep\""
case "$(uname -s)" in
  MINGW*|MSYS*|CYGWIN*)
    SP_DIR="$T/scripts with space"
    mkdir -p "$SP_DIR"
    printf '@echo off\r\nsetlocal enabledelayedexpansion\r\necho V=!DAKUN_ARG_V!\r\necho P1=%%1\r\n' > "$T/echo_v.cmd"
    t sccmd    sh -c "cd \"$T\" && DAKUN_SCRIPTS_DIR=\"$SP_DIR\" \"$D_ABS\" script save cmdt --file \"$T/echo_v.cmd\" --arg v >/dev/null && out=\$(DAKUN_SCRIPTS_DIR=\"$SP_DIR\" \"$D_ABS\" script run cmdt 'v=ok&echo pwn>pwn.txt' --minify) && echo \"\$out\" | grep -q '\"ok\":true' && test ! -e \"$T/pwn.txt\" && out2=\$(DAKUN_SCRIPTS_DIR=\"$SP_DIR\" \"$D_ABS\" script run cmdt 'v=%OS%' --minify) && echo \"\$out2\" | grep -q '%OS%' && ! echo \"\$out2\" | grep -q 'Windows_NT' && DAKUN_SCRIPTS_DIR=\"$SP_DIR\" \"$D_ABS\" script rm cmdt >/dev/null"
    t sccmdrej env D="$D" SP_DIR="$SP_DIR" T="$T" sh -c 'DAKUN_SCRIPTS_DIR="$SP_DIR" "$D" script save cmdr --file "$T/echo_v.cmd" --arg v >/dev/null && NL=$(printf "a\nb") && ! DAKUN_SCRIPTS_DIR="$SP_DIR" "$D" script run cmdr "v=$NL" --minify >/dev/null 2>&1 && DAKUN_SCRIPTS_DIR="$SP_DIR" "$D" script rm cmdr >/dev/null'
    SP2="$T/sp %OS% dir"
    mkdir -p "$SP2"
    printf '@echo off\r\necho noarg-ok\r\n' > "$T/noarg.cmd"
    t sccmd0   sh -c "DAKUN_SCRIPTS_DIR=\"$SP2\" \"$D_ABS\" script save noarg --file \"$T/noarg.cmd\" >/dev/null && DAKUN_SCRIPTS_DIR=\"$SP2\" \"$D_ABS\" script run noarg --minify | grep -q 'noarg-ok' && DAKUN_SCRIPTS_DIR=\"$SP2\" \"$D_ABS\" script rm noarg >/dev/null"
    if command -v python >/dev/null 2>&1 || command -v python3 >/dev/null 2>&1 || command -v py >/dev/null 2>&1; then
      STUB_DIR="$T/Microsoft/WindowsApps"
      mkdir -p "$STUB_DIR"
      : > "$STUB_DIR/python3.exe"
      : > "$STUB_DIR/python.exe"
      t scpystub sh -c "\"$D\" script save pyt --lang python --body 'print(\"py-ok\")' >/dev/null && out=\$(PATH=\"$STUB_DIR:\$PATH\" \"$D\" script run pyt --minify) && echo \"\$out\" | grep -q 'py-ok' && \"$D\" script rm pyt >/dev/null"
    fi
    ;;
  *)
    if [ "$(id -u)" -ne 0 ]; then
      t scfro  sh -c "chmod 555 \"$T/scripts\"; \"$D\" script save greet --lang sh --force --body 'echo lost' >/dev/null 2>&1; rc=\$?; chmod 755 \"$T/scripts\"; test \$rc -ne 0 && out=\$(\"$D\" script show greet --minify) && echo \"\$out\" | grep -q '\"runs\":2' && echo \"\$out\" | grep -q '\"desc\":\"greet v3\"'"
    fi
    t runterm  env D="$D" sh -c '"$D" run --timeout 30 -- sh -c "sleep 3019" >/dev/null 2>&1 & P=$!; sleep 0.5; kill -TERM $P; wait $P; sleep 0.3; ! ps -axo command | grep -q "^sleep 3019"'
    if command -v setsid >/dev/null 2>&1; then
      t runsetsid env D="$D" sh -c '"$D" run --timeout 1 -- sh -c "setsid sleep 3021 & wait" >/dev/null 2>&1; sleep 0.3; ! ps -axo command | grep -q "^sleep 3021"'
    elif command -v perl >/dev/null 2>&1; then
      t runsetsid env D="$D" sh -c '"$D" run --timeout 1 -- sh -c "perl -e '"'"'use POSIX; POSIX::setsid(); exec \"sleep\", \"3021\"'"'"' & wait" >/dev/null 2>&1; sleep 0.3; ! ps -axo command | grep -q "^sleep 3021"'
    fi
    mkdir -p "$T/cwdbase/relbin" "$T/cwdother"
    printf '#!/bin/sh\nexec /bin/sh "$@"\n' > "$T/cwdbase/relbin/bash"
    chmod +x "$T/cwdbase/relbin/bash"
    t sccwd    sh -c "\"$D\" script save cwdt --lang bash --body 'pwd' >/dev/null && cd \"$T/cwdbase\" && out=\$(PATH=\"relbin:\$PATH\" \"$D_ABS\" script run cwdt --cwd \"$T/cwdother\" --minify) && echo \"\$out\" | grep -q '\"ok\":true' && echo \"\$out\" | grep -q 'cwdother' && \"$D_ABS\" script rm cwdt >/dev/null"
    ;;
esac
t scrm     "$D" script rm greet
t scrmslow "$D" script rm slow

# Listening-port discovery and kill-by-port against a real server.
P=$("$D" sys free-port --raw)
"$D" net serve "$T" --port "$P" >/dev/null 2>&1 &
"$D" net wait "127.0.0.1:$P" --timeout 10 >/dev/null 2>&1
t ports    sh -c "\"$D\" sys ports --port $P --minify | grep -q '\"port\":$P'"
t killport sh -c "\"$D\" sys kill :$P --minify | grep -q 'killed_pids\":\[[0-9]'"

# Managed server lifecycle: run --wait --then + guaranteed teardown.
PW=$("$D" sys free-port --raw)
if command -v cygpath >/dev/null 2>&1; then D_RUN=$(cygpath -wa "$D"); else D_RUN="$D_ABS"; fi
t runwait  env D="$D" D_RUN="$D_RUN" T="$T" PW="$PW" sh -c 'out=$("$D" run --wait "http://127.0.0.1:$PW/a.json" --wait-timeout 10 --timeout 10 --then "\"$D_RUN\" net probe http://127.0.0.1:$PW/a.json --minify" --minify -- "$D_RUN" net serve "$T" --port "$PW") && echo "$out" | grep -q "\"ok\":true" && echo "$out" | grep -q "\"exit_code\":0" && "$D" sys ports --port "$PW" --minify | grep -q "\"count\":0"'

# Media probe: native WAV fast-path (works with zero external tools) + MP4/WAV fixtures when ffmpeg is present.
echo 'UklGRoQAAABXQVZFZm10IBAAAAABAAEAgLsAAAB3AQACABAAZGF0YWAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=' | b64dec > "$T/tiny.wav"
t wavnat   env D="$D_ABS" T="$T" sh -c 'out=$(PATH="" "$D" media probe "$T/tiny.wav" --minify) && echo "$out" | grep -q "\"format\":\"wav\"" && echo "$out" | grep -q "\"codec\":\"pcm_s16le\"" && echo "$out" | grep -q "\"sample_rate\":\"48000\"" && echo "$out" | grep -q "\"channels\":1"'
if command -v ffmpeg >/dev/null 2>&1; then
  t mp4fix   "$D" media fixture video -o "$T/clip.mp4" --duration 0.5 --size 160x120 --fps 10 --minify
  t mp4nat   env D="$D_ABS" T="$T" sh -c 'out=$(PATH="" "$D" media probe "$T/clip.mp4" --minify) && echo "$out" | grep -q "\"codec\":\"h264\"" && echo "$out" | grep -q "\"width\":160" && echo "$out" | grep -q "\"height\":120" && echo "$out" | grep -q "\"fps\":\"10/1\"" && echo "$out" | grep -q "\"codec\":\"aac\""'
  t wavfix   "$D" media fixture audio -o "$T/tone.wav" --duration 0.2 --minify
  t wavfixp  env D="$D_ABS" T="$T" sh -c 'out=$(PATH="" "$D" media probe "$T/tone.wav" --minify) && echo "$out" | grep -q "\"format\":\"wav\"" && echo "$out" | grep -q "\"duration_sec\":0.2"'
  if command -v ffprobe >/dev/null 2>&1; then
    t mp4raw sh -c "\"$D\" media probe \"$T/clip.mp4\" --raw --minify | grep -q '\"codec_name\":\"h264\"'"
  fi
fi

echo "pass=$pass fail=$fail"
rm -rf "$T"
[ "$fail" -eq 0 ]
