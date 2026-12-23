#!/bin/bash
# D65/D66 cross-check: same source through g++ and dcc(native), compare stdout.
# usage: ucross.sh FILE.cpp ...
status=0
for f in "$@"; do
  g++ -std=c++17 -w -o /tmp/_c_g "$f" 2>/tmp/_c_glog; grc=$?
  /root/dcc/target/release/dcc --cxx-native=on -std=c++17 -o /tmp/_c_d "$f" 2>/tmp/_c_dlog; drc=$?
  if [ $grc -ne 0 ] || [ $drc -ne 0 ]; then
    if [ $grc -ne 0 ] && [ $drc -ne 0 ]; then echo "OK   $f : both reject"; continue; fi
    if [ $grc -ne 0 ]; then echo "FAIL $f : g++ rejects, dcc accepts"; else echo "FAIL $f : dcc rejects: $(grep -m1 error /tmp/_c_dlog)"; fi
    status=1; continue
  fi
  gv=$(/tmp/_c_g 2>/dev/null); gret=$?
  dv=$(/tmp/_c_d 2>/dev/null); dret=$?
  if [ "$gv" = "$dv" ] && [ $gret -eq $dret ]; then
    echo "OK   $f : [${gv:-rc=$gret}]"
  else
    echo "FAIL $f : gcc=[${gv:-rc=$gret}] dcc=[${dv:-rc=$dret}]"; status=1
  fi
done
exit $status
