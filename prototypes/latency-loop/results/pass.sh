#!/bin/zsh
# usage: pass.sh NAME SECS "viewer flags" "sharer flags"
cd /Users/tonaco/www/ruda/prototypes/latency-loop
S=/private/tmp/claude-501/s/050325469605/scratchpad
B=./target/release/latency-loop
rm -f latency.ticket
$B view --csv $S/$1.csv $=3 > $S/$1.view.log 2>&1 &
V=$!
for i in {1..60}; do [ -f latency.ticket ] && break; sleep 0.5; done
$B share $=4 > $S/$1.share.log 2>&1 &
SH=$!
sleep $2
kill $SH $V 2>/dev/null; wait 2>/dev/null
echo "== $1"; grep -E "enc\]|encoder|error|ERR" $S/$1.share.log | grep -vE ": ok$"; tail -2 $S/$1.share.log | grep sharer
grep -A1 "^\[viewer\]" $S/$1.view.log | tail -4
