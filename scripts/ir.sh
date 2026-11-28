#!/usr/bin/env bash
# Instruction counts (callgrind Ir) for rusty_pdf_core's single-threaded work.
#
# ONE script, invoked identically every time (instruction-counting section 2):
# a login shell and a plain shell give the process a different environment and
# move every count by a fixed pedestal, so never hand-type the command.
#
#   wsl.exe -e bash /mnt/f/coding/rusty_pdf/scripts/ir.sh [label]
#
# Builds the bench in WSL, then for each instrument runs it under callgrind
# with collection switched on only inside the counted function (`ir_work`, or
# `ir_load` for load), and prints the Ir beside the work anchors the bench
# reports. Anchors that move mean the experiment changed, not the code.
set -euo pipefail
label="${1:-run}"
src=/mnt/f/coding/rusty_pdf
corpus=/root/rpdf-corpus/pdfs
target=/root/rpdf-target
out=/root/rpdf-ir/$label
mkdir -p "$out"
export CARGO_TARGET_DIR=$target
export PATH=/root/.cargo/bin:$PATH
# A fixed, minimal environment for the measured processes.
run_env=(env -i PATH=/usr/bin:/bin HOME=/root LANG=C)

(cd "$src" && cargo build --release -q -p rusty_pdf_bench)
bin=$target/release/rusty_pdf_bench

# instrument: name class limit counted-function
instruments=(
  "content content 400 ir_work"
  "text    text    400 ir_work"
  "load    load    400 ir_load"
  "flate   flate   400 ir_work"
  "raw     raw     400 ir_work"
  "bilevel ccitt   989 ir_work"
)
for spec in "${instruments[@]}"; do
  read -r name class limit fn <<<"$spec"
  cg=$out/$name.cg
  anchors=$("${run_env[@]}" valgrind --tool=callgrind --collect-atstart=no \
      --toggle-collect="*$fn*" --callgrind-out-file="$cg" \
      "$bin" "$corpus" --ir "$class" "$limit" 2>/dev/null | grep '^IR')
  ir=$(grep -m1 '^totals:' "$cg" | awk '{print $2}')
  printf '%-8s %15s   %s\n' "$name" "$ir" "$anchors"
done
