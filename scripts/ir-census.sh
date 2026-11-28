#!/usr/bin/env bash
# The censuses over one ir.sh run (instruction-counting section 5):
#   self   — self cost by function (where the instructions are)
#   calls  — call counts and inclusive cost per call (called a lot, or dear per call?)
#   lines  — line census (which line), inlined code attributed to its source
#
#   wsl.exe -e bash /mnt/f/coding/rusty_pdf/scripts/ir-census.sh <label> <instrument> [self|calls|lines] [rows]
set -euo pipefail
label=$1
name=$2
mode=${3:-self}
rows=${4:-25}
cg=/root/rpdf-ir/$label/$name.cg
clean() { sed -E 's/ \[[^]]*\]//g; s/  +/ /g' | cut -c1-200; }
case $mode in
  self)
    callgrind_annotate --threshold=97 "$cg" 2>/dev/null | grep -E '^ *[0-9,]+ \(' | head -n "$rows" | clean ;;
  lines)
    callgrind_annotate --auto=no --threshold=97 --inclusive=no "$cg" 2>/dev/null >/dev/null
    callgrind_annotate --tree=none --threshold=99 "$cg" 2>/dev/null | head -n "$rows" | clean ;;
  calls)
    # Inclusive cost and call counts per function, parsed from the raw file:
    # every `calls=N ...` line is followed by the inclusive cost of that call.
    awk '
      /^fn=\(/ { match($0, /^fn=\(([0-9]+)\)( (.*))?/, m); if (m[3] != "") names[m[1]] = m[3]; }
      /^cfn=\(/ { match($0, /^cfn=\(([0-9]+)\)( (.*))?/, m); if (m[3] != "") names[m[1]] = m[3]; callee = m[1]; }
      /^calls=/ { split($0, a, /[= ]/); n = a[2]; getline; split($0, c, " "); calls[callee] += n; incl[callee] += c[2]; }
      END { for (k in calls) printf "%12d %14d %10.1f  %s\n", calls[k], incl[k], incl[k] / calls[k], names[k]; }
    ' "$cg" | sort -k2 -n -r | head -n "$rows" | clean ;;
esac
