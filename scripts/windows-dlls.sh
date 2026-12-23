#!/usr/bin/env bash
# Lists the library DLLs that the given Windows programs need, directly or
# through another DLL. DLLs that are not in the library folder (Windows' own)
# are left out.
set -euo pipefail
bin="$("$(dirname "$0")/fetch-windows-libs.sh")/bin"
declare -A seen
todo=("$@")
while ((${#todo[@]})); do
    file="${todo[0]}"
    todo=("${todo[@]:1}")
    while read -r dll; do
        [[ -f "$bin/$dll" && -z "${seen[$dll]:-}" ]] || continue
        seen[$dll]=1
        todo+=("$bin/$dll")
        echo "$bin/$dll"
    done < <(llvm-objdump -p "$file" | sed -n 's/^ *DLL Name: //p')
done
