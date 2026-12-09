#!/usr/bin/env bash
set -euo pipefail

# Each grammar has its own namespace in the final static archive, including its C scanner.
if [[ ${1:-} == object ]]; then
    lang=$2
    src="$PACK_BUILD/tree_sitter_language_pack-0.13.0/parsers/$lang/src"
    objects="$PACK_BUILD/parts/$lang"
    mkdir -p "$objects"
    for unit in "$src"/*.c; do
        target=$(basename "$unit" .c)
        "$PACK_CC" -std=c11 -O1 -w -fPIC "-ffile-prefix-map=$PACK_BUILD=." -I "$src" "-Dtree_sitter_$lang=crg_pack_$lang" \
            -c "$unit" -o "$objects/$target.o"
    done
    result="$PACK_BUILD/objects/$lang.o"
    if [[ $(uname -s) == Darwin ]]; then
        ld -r -arch "$(uname -m)" -o "$result" "$objects"/*.o
        printf '_crg_pack_%s\n' "$lang" > "$objects/exports"
        nmedit -s "$objects/exports" "$result"
    else
        "$PACK_CC" -nostdlib -r -o "$result" "$objects"/*.o
        objcopy --keep-global-symbol="crg_pack_$lang" "$result"
    fi
    exit
fi

here=$(cd "$(dirname "$0")" && pwd)
cache=$1
out=$2
export PACK_CC=$3
parallel=$4
digest=032034c5e27b1f6e00730b9e7c2dbc8203b4700d0c681fd019d6defcf61183ec
url=https://files.pythonhosted.org/packages/c1/83/d1bc738d6f253f415ee54a8afb99640f47028871436f53f2af637c392c4f/tree_sitter_language_pack-0.13.0.tar.gz
sha() {
    if command -v sha256sum >/dev/null; then sha256sum "$@"; else shasum -a 256 "$@"; fi
}
mkdir -p "$cache"
archive=${CRG_GRAMMAR_SDIST:-"$cache/tree_sitter_language_pack-0.13.0.tar.gz"}
if [[ ! -f $archive && -z ${CRG_GRAMMAR_SDIST:-} ]]; then
    if [[ ${CARGO_NET_OFFLINE:-false} == true ]]; then
        echo "Offline build needs the pinned archive in $cache or CRG_GRAMMAR_SDIST." >&2
        exit 1
    fi
    download=$(mktemp "$cache/sdist.XXXXXX")
    trap 'rm -f "$download"' EXIT
    curl --proto '=https' --proto-redir '=https' --fail --location --silent --show-error --retry 2 "$url" -o "$download"
    [[ $(sha "$download" | cut -d' ' -f1) == "$digest" ]]
    mv "$download" "$archive"
    trap - EXIT
fi
if [[ ! -f $archive || $(sha "$archive" | cut -d' ' -f1) != "$digest" ]]; then
    echo "Pinned grammar source missing or SHA-256 verification failed: $archive" >&2
    exit 1
fi

key=$({ printf '%s\n' "$digest" "$PACK_CC" "$(uname -sm)" "${MACOSX_DEPLOYMENT_TARGET:-}"; "$PACK_CC" --version; cat "$0" "$here/languages.txt"; } | sha | cut -d' ' -f1)
cached="$cache/$key"
mkdir -p "$cached"
if [[ ! -f $cached/libcrg_pack.a || ! -f $cached/archive.sha256 || $(sha "$cached/libcrg_pack.a" | cut -d' ' -f1) != "$(cat "$cached/archive.sha256")" ]]; then
    PACK_BUILD=$(mktemp -d "$cache/pack.XXXXXX")
    export PACK_BUILD
    trap 'rm -rf "$PACK_BUILD"' EXIT
    mkdir -p "$PACK_BUILD/objects"
    tar -xzf "$archive" -C "$PACK_BUILD" tree_sitter_language_pack-0.13.0/parsers
    xargs -P "$parallel" -n 1 bash "$here/build.sh" object < "$here/languages.txt"
    ZERO_AR_DATE=1 ar rcs "$PACK_BUILD/libcrg_pack.a" "$PACK_BUILD"/objects/*.o
    sha "$PACK_BUILD/libcrg_pack.a" | cut -d' ' -f1 > "$PACK_BUILD/archive.sha256"
    mv -f "$PACK_BUILD/libcrg_pack.a" "$cached/libcrg_pack.a"
    mv -f "$PACK_BUILD/archive.sha256" "$cached/archive.sha256"
fi
# Link the verified archive in Cargo's per-build output directory. Avoid copying hundreds of MB when on one filesystem.
rm -f "$out/libcrg_pack.a"
ln "$cached/libcrg_pack.a" "$out/libcrg_pack.a" 2>/dev/null || cp "$cached/libcrg_pack.a" "$out/libcrg_pack.a"
