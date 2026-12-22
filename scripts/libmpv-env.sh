# Source this file to point Baham Bin at a privately extracted libmpv (see fetch-libmpv.sh):
#   source scripts/libmpv-env.sh [dest-dir]
# Sets CINEMA_LIBMPV_PATH (the .so file) and LD_LIBRARY_PATH (its sibling libraries).
_baham_dest="${1:-$HOME/.local/share/baham-bin/libmpv}"
_baham_lib=""
for _c in "$_baham_dest"/usr/lib/x86_64-linux-gnu "$_baham_dest"/usr/lib/aarch64-linux-gnu "$_baham_dest"/usr/lib; do
  if [ -e "$_c/libmpv.so.2" ]; then _baham_lib="$_c/libmpv.so.2"; break; fi
  if [ -e "$_c/libmpv.so.1" ]; then _baham_lib="$_c/libmpv.so.1"; break; fi
done
if [ -z "$_baham_lib" ]; then
  echo "libmpv not found under $_baham_dest (run scripts/fetch-libmpv.sh first)" >&2
else
  export CINEMA_LIBMPV_PATH="$_baham_lib"
  export LD_LIBRARY_PATH="$(dirname "$_baham_lib")${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
fi
unset _baham_dest _baham_lib _c
