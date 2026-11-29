#!/usr/bin/env bash
# Exact A/B of the inflate backend under rusty_pdf's own workloads:
#   A = upstream zlib-rs (what rusty_pdf_core ships with)
#   B = a local rusty_zlib checkout, swapped in for `zlib-rs` through a shim
#       crate and a command-line patch (no manifest is edited; the lockfile
#       cargo touches is restored from git by the caller).
# Both arms are built and counted by this one script, in one invocation
# (instruction-counting section 2).
#
#   wsl.exe -e bash /mnt/f/coding/rusty_pdf/scripts/ir-zlib-ab.sh [VERSION | path/to/checkout]
#
# A version (e.g. 0.1.1) takes the published crate from crates.io, which is
# what a release decision must be made on; a path takes a local checkout.
set -euo pipefail
src=/mnt/f/coding/rusty_pdf
which=${1:-/mnt/f/coding/rusty_zlib}
if [[ -d $which ]]; then
  rz_dep="{ path = \"$which/zlib-rs\", default-features = false }"
else
  rz_dep="{ version = \"=$which\", default-features = false }"
fi
corpus=/root/rpdf-corpus/pdfs
export PATH=/root/.cargo/bin:$PATH
run_env=(env -i PATH=/usr/bin:/bin HOME=/root LANG=C)
shim=/root/zlibshim
mkdir -p $shim/src
cat > $shim/Cargo.toml <<EOF
[package]
name = "zlib-rs"
version = "0.6.9"
edition = "2021"
publish = false
[dependencies]
rusty_zlib = $rz_dep
[features]
default = ["std", "c-allocator"]
std = ["rusty_zlib/std"]
rust-allocator = ["rusty_zlib/rust-allocator"]
c-allocator = ["rusty_zlib/c-allocator"]
EOF
printf '#![no_std]\npub use rusty_zlib::*;\n' > $shim/src/lib.rs

(cd $src && CARGO_TARGET_DIR=/root/rpdf-target cargo build --release -q -p rusty_pdf_bench)
(cd $src && CARGO_TARGET_DIR=/root/rpdf-target-rz cargo build --release -q -p rusty_pdf_bench \
    --config "patch.crates-io.zlib-rs.path='$shim'")
echo "rusty_zlib arm: $rz_dep"
out=/root/rpdf-ir/zlib-ab
mkdir -p $out
for spec in "flate 400" "raw 400" "content 400"; do
  read -r class limit <<<"$spec"
  for arm in zlib-rs:/root/rpdf-target rusty_zlib:/root/rpdf-target-rz; do
    name=${arm%%:*}; target=${arm#*:}
    cg=$out/$class-$name.cg
    anchors=$("${run_env[@]}" valgrind --tool=callgrind --collect-atstart=no --toggle-collect='*ir_work*' \
        --callgrind-out-file="$cg" "$target/release/rusty_pdf_bench" "$corpus" --ir "$class" "$limit" 2>/dev/null | grep '^IR')
    ir=$(grep -m1 '^totals:' "$cg" | awk '{print $2}')
    printf '%-8s %-11s %15s   %s\n' "$class" "$name" "$ir" "$anchors"
  done
done
