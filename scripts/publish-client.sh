#!/bin/sh
set -eu
source=$1
destination=$2
shift 2
static=false
brotli_enabled=false
for option do
    case "$option" in
        static) static=true ;;
        brotli) brotli_enabled=true ;;
        *) echo "Unknown publication option: $option" >&2; exit 1 ;;
    esac
done

# Reject dynamically linked Linux executables before replacing a deployment.
if "$static"; then
    headers=$(readelf -l "$source")
    dynamic=$(readelf -d "$source")
    case "$headers $dynamic" in
        *INTERP*|*NEEDED*) echo "Linux executable is dynamically linked: $source" >&2; exit 1 ;;
    esac
fi
mkdir -p "$(dirname "$destination")"
if "$brotli_enabled"; then
    trap 'rm -f "$destination.part" "$destination.br.part"' 0
else
    trap 'rm -f "$destination.part"' 0
fi
if ! cmp -s "$source" "$destination"; then
    cp "$source" "$destination.part"
    # Remove the old sidecar before publishing new bytes so retries rebuild it.
    if "$brotli_enabled"; then
        rm -f "$destination.br"
    fi
    mv "$destination.part" "$destination"
fi
if "$brotli_enabled" && { [ ! -f "$destination.br" ] || [ "$destination" -nt "$destination.br" ]; }; then
    brotli -q 11 -f -o "$destination.br.part" "$destination"
    mv "$destination.br.part" "$destination.br"
fi
